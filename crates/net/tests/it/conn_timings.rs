//! Тайминги и повторы соединений как в Chrome 157.
//! Повтор запроса (`HttpNetworkTransaction::HandleIOError`, `ShouldResendRequest`,
//! http_network_transaction.cc:108-127,2124-2152,2388-2399): сброс соединения до заголовков
//! ответа повторяется, только если соединение уже обслуживало запрос; метод не важен; после
//! полученных заголовков повтора нет; ошибки соединения — до 50 раз.
//! TCP keepalive 45 с (`tcp_socket_win.cc:56`, `tcp_socket_posix.cc:519`): `unsafe` в крейте
//! запрещён, поэтому состояние сокета читается из ядра (`/proc/net/tcp`, таймер 2, тики USER_HZ=100).
//! Не покрыто тестами (через интерфейс net недостижимо без ожидания минут): простой 300 с,
//! интервал keepalive 45 с, connect 4 мин, TLS 30 с — значения в `third_party/wreq/src/client.rs`,
//! `tls/conn/service.rs`.

use crate::common;

#[cfg(target_os = "linux")]
use std::fs;
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use common::profile;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use untra_net::{Client, FetchRequest};

#[derive(Clone, Copy)]
enum Act {
    Ok,
    /// RST сразу после прочтения запроса, ответа нет.
    Rst,
    /// Заголовки и часть тела, затем RST.
    RstAfterHeaders,
}

#[derive(Default)]
struct Seen {
    conns: AtomicUsize,
    requests: AtomicUsize,
}

async fn read_request(tcp: &mut TcpStream) -> Option<()> {
    let mut buf = Vec::new();
    let mut b = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") {
        if tcp.read(&mut b).await.ok()? == 0 {
            return None;
        }
        buf.push(b[0]);
    }
    let head = String::from_utf8_lossy(&buf).to_ascii_lowercase();
    let len = head
        .lines()
        .find_map(|l| l.strip_prefix("content-length:"))
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = vec![0u8; len];
    tcp.read_exact(&mut body).await.ok()?;
    Some(())
}

fn rst(tcp: TcpStream) {
    // Закрытие без ответа (ERR_EMPTY_RESPONSE / ERR_CONNECTION_CLOSED — тот же класс повтора).
    drop(tcp);
}

/// HTTP/1.1 keep-alive; `act(номер соединения, номер запроса на нём)`.
async fn server(seen: Arc<Seen>, act: fn(usize, usize) -> Act) -> std::net::SocketAddr {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut tcp, _)) = l.accept().await else { return };
            let conn = seen.conns.fetch_add(1, Ordering::SeqCst);
            let seen = seen.clone();
            tokio::spawn(async move {
                let mut n = 0;
                while read_request(&mut tcp).await.is_some() {
                    seen.requests.fetch_add(1, Ordering::SeqCst);
                    match act(conn, n) {
                        Act::Ok => {
                            if n == 0 {
                                // Параллельные запросы прогрева не успевают переиспользовать соединение.
                                tokio::time::sleep(Duration::from_millis(100)).await;
                            }
                            let _ = tcp.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok").await;
                        }
                        Act::Rst => return rst(tcp),
                        Act::RstAfterHeaders => {
                            let _ = tcp.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabc").await;
                            tokio::time::sleep(Duration::from_millis(50)).await;
                            return rst(tcp);
                        }
                    }
                    n += 1;
                }
            });
        }
    });
    addr
}

fn client() -> Client {
    Client::builder(profile()).allow_private(true).build().unwrap()
}

fn req(addr: std::net::SocketAddr, method: &str) -> FetchRequest {
    let mut r = FetchRequest::navigate(format!("http://127.0.0.1:{}/", addr.port()));
    if method != "GET" {
        r.method = method.into();
        r.body = Some(b"payload".to_vec());
    }
    r
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reset_on_reused_connection_is_resent_for_any_method() {
    for method in ["GET", "POST"] {
        let seen = Arc::new(Seen::default());
        // Соединение 0: первый запрос — ответ, второй — RST; остальные здоровы.
        let addr = server(seen.clone(), |c, n| if c == 0 && n == 1 { Act::Rst } else { Act::Ok }).await;
        let client = client();
        assert_eq!(client.fetch(req(addr, method)).await.unwrap().status, 200);
        let r = client.fetch(req(addr, method)).await.expect("повтор на новом соединении");
        assert_eq!(r.status, 200, "{method}");
        assert_eq!(seen.conns.load(Ordering::SeqCst), 2, "{method}: новое соединение");
        assert_eq!(seen.requests.load(Ordering::SeqCst), 3, "{method}: запрос послан дважды");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_resend_on_fresh_connection() {
    let seen = Arc::new(Seen::default());
    let addr = server(seen.clone(), |_, _| Act::Rst).await;
    let client = client();
    assert!(client.fetch(req(addr, "GET")).await.is_err());
    assert_eq!(seen.requests.load(Ordering::SeqCst), 1, "свежее соединение не повторяется");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_resend_after_response_headers() {
    let seen = Arc::new(Seen::default());
    let addr = server(seen.clone(), |c, n| if c == 0 && n == 1 { Act::RstAfterHeaders } else { Act::Ok }).await;
    let client = client();
    assert_eq!(client.fetch(req(addr, "GET")).await.unwrap().status, 200);
    assert!(client.fetch(req(addr, "GET")).await.is_err(), "тело оборвано");
    assert_eq!(seen.requests.load(Ordering::SeqCst), 2, "после заголовков запрос не повторяется");
}

/// Ошибки соединения повторяются до 50 раз (не 2); 50 недостижимы: на группу не больше 6
/// простаивающих соединений, а повтор на свежем соединении не делается. Проверяем четыре мёртвых простаивающих
/// соединения подряд, затем свежее.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn connection_errors_are_retried_past_two() {
    let seen = Arc::new(Seen::default());
    // Соединения 0-3 после первого ответа рвутся на втором запросе.
    let addr = server(seen.clone(), |c, n| if c < 4 && n == 1 { Act::Rst } else { Act::Ok }).await;
    let client = Arc::new(client());
    // Прогрев: четыре одновременных запроса — четыре соединения; ответ ждёт всех.
    let warm: Vec<_> = (0..4)
        .map(|_| {
            let c = client.clone();
            tokio::spawn(async move { c.fetch(req(addr, "GET")).await })
        })
        .collect();
    for w in warm {
        assert_eq!(w.await.unwrap().unwrap().status, 200);
    }
    let conns = seen.conns.load(Ordering::SeqCst);
    if conns < 4 {
        // Запросы шли по одному соединению — условие теста не создано.
        panic!("прогрев дал {conns} соединений, нужно 4");
    }
    let r = client.fetch(req(addr, "GET")).await.expect("повторы до живого соединения");
    assert_eq!(r.status, 200);
    assert_eq!(seen.requests.load(Ordering::SeqCst), 4 + 4 + 1, "четыре сброса и успех");
}

/// `(таймер, оставшиеся тики)` клиентского сокета с локальным портом `port`.
#[cfg(target_os = "linux")]
fn timer_of(port: u16, remote_port: u16) -> Option<(u32, u64)> {
    let table = fs::read_to_string("/proc/net/tcp").ok()?;
    table.lines().skip(1).find_map(|l| {
        let f: Vec<&str> = l.split_whitespace().collect();
        let local_port = u16::from_str_radix(f.get(1)?.rsplit(':').next()?, 16).ok()?;
        let rem_port = u16::from_str_radix(f.get(2)?.rsplit(':').next()?, 16).ok()?;
        // Обе стороны: сокет прежнего запуска в TIME_WAIT может занимать тот же локальный порт.
        if local_port != port || rem_port != remote_port {
            return None;
        }
        let (tr, when) = f.get(5)?.split_once(':')?;
        Some((u32::from_str_radix(tr, 16).ok()?, u64::from_str_radix(when, 16).ok()?))
    })
}

#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tcp_keepalive_matches_chrome() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let (peer_tx, peer_rx) = tokio::sync::oneshot::channel();
    let (go_tx, go_rx) = tokio::sync::oneshot::channel::<()>();
    tokio::spawn(async move {
        let (mut tcp, peer) = l.accept().await.unwrap();
        let mut buf = [0u8; 4096];
        let _ = tcp.read(&mut buf).await;
        // Порт отдаём после чтения запроса: до этого клиент ещё может не дойти до записи.
        let _ = peer_tx.send(peer);
        let _ = go_rx.await;
        let _ = tcp
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
            .await;
    });
    let client = Client::builder(profile()).allow_private(true).build().unwrap();
    let url = format!("http://127.0.0.1:{}/", addr.port());
    let req = tokio::spawn(async move { client.fetch(FetchRequest::navigate(url)).await });

    // Порт клиента — адрес, который видит сервер.
    let peer = peer_rx.await.unwrap();
    // Пока запрос не подтверждён сервером (ACK на петле может задержаться на десятки мс),
    // у сокета взведён таймер повтора (1); keepalive (2) виден после подтверждения. Ждём его
    // не дольше 2 с — срок первой пробы за это время из допуска не выходит.
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    let (timer, ticks) = loop {
        let seen = timer_of(peer.port(), addr.port()).expect("клиентский сокет в /proc/net/tcp");
        if seen.0 == 2 || std::time::Instant::now() >= deadline {
            break seen;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    assert_eq!(timer, 2, "таймер keepalive не включён");
    assert!((4000..=4500).contains(&ticks), "первая проба через {ticks} тиков, ждём около 45 с");

    go_tx.send(()).unwrap();
    assert_eq!(req.await.unwrap().expect("запрос").status, 200);
}

// ---- HTTP/2: GOAWAY и REFUSED_STREAM (spdy_session.cc:2966, http_network_transaction.cc:2124-2152) ----

#[derive(Clone, Copy)]
enum H2Act {
    /// `:status: 200` с END_STREAM.
    Ok,
    /// GOAWAY(NO_ERROR, last_stream_id), затем закрытие соединения; ответа нет.
    GoAway(u32),
    /// RST_STREAM(REFUSED_STREAM).
    Refuse,
    /// Без ответа (запрос повисает).
    Hold,
    /// GOAWAY(NO_ERROR, id потока, взятого в `Hold`), затем `:status: 200` на этот поток
    /// и закрытие: текущий поток (id выше) отвергнут, повисший (id не выше) завершается.
    AnswerHeldThenGoAway,
}

fn h2_frame(kind: u8, flags: u8, stream: u32, payload: &[u8]) -> Vec<u8> {
    let len = u32::try_from(payload.len()).unwrap().to_be_bytes();
    let mut f = vec![len[1], len[2], len[3], kind, flags];
    f.extend_from_slice(&stream.to_be_bytes());
    f.extend_from_slice(payload);
    f
}

/// Сервер h2 (TLS, ALPN h2) на сырых кадрах. `act(соединение, запрос на нём)`; `heads` считает
/// HEADERS клиента, то есть сколько раз запрос дошёл до сервера; `conns` — принятые соединения.
async fn h2_server(
    heads: Arc<AtomicUsize>,
    conns: Arc<AtomicUsize>,
    act: fn(usize, usize) -> H2Act,
) -> (std::net::SocketAddr, common::Tls) {
    let tls = common::tls();
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let acceptor = tls.acceptor.clone();
    tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = l.accept().await else { return };
            let conn = conns.fetch_add(1, Ordering::SeqCst);
            let (acceptor, heads) = (acceptor.clone(), heads.clone());
            tokio::spawn(async move {
                let Ok(mut io) = acceptor.accept(tcp).await else { return };
                let _ = io.write_all(&h2_frame(4, 0, 0, &[])).await;
                let mut preface = [0u8; 24];
                if io.read_exact(&mut preface).await.is_err() {
                    return;
                }
                let mut n = 0;
                let mut held = 0u32;
                loop {
                    let mut head = [0u8; 9];
                    if io.read_exact(&mut head).await.is_err() {
                        return;
                    }
                    let len = usize::from(head[0]) << 16 | usize::from(head[1]) << 8 | usize::from(head[2]);
                    let (kind, flags) = (head[3], head[4]);
                    let stream = u32::from_be_bytes([head[5], head[6], head[7], head[8]]) & 0x7fff_ffff;
                    let mut payload = vec![0u8; len];
                    if io.read_exact(&mut payload).await.is_err() {
                        return;
                    }
                    match kind {
                        4 if flags & 1 == 0 => {
                            let _ = io.write_all(&h2_frame(4, 1, 0, &[])).await;
                        }
                        1 => {
                            heads.fetch_add(1, Ordering::SeqCst);
                            let a = act(conn, n);
                            n += 1;
                            let out = match a {
                                H2Act::Hold => {
                                    held = stream;
                                    continue;
                                }
                                H2Act::AnswerHeldThenGoAway => {
                                    let mut p = held.to_be_bytes().to_vec();
                                    p.extend_from_slice(&0u32.to_be_bytes());
                                    let mut o = h2_frame(7, 0, 0, &p);
                                    o.extend_from_slice(&h2_frame(1, 0x5, held, &[0x88]));
                                    o
                                }
                                H2Act::Ok => h2_frame(1, 0x5, stream, &[0x88]),
                                H2Act::Refuse => h2_frame(3, 0, stream, &7u32.to_be_bytes()),
                                H2Act::GoAway(last) => {
                                    let mut p = last.to_be_bytes().to_vec();
                                    p.extend_from_slice(&0u32.to_be_bytes());
                                    h2_frame(7, 0, 0, &p)
                                }
                            };
                            let _ = io.write_all(&out).await;
                            if matches!(a, H2Act::GoAway(_) | H2Act::AnswerHeldThenGoAway) {
                                let _ = io.shutdown().await;
                                return;
                            }
                        }
                        _ => {}
                    }
                }
            });
        }
    });
    (addr, tls)
}

fn h2_client(addr: std::net::SocketAddr, tls: &common::Tls) -> Client {
    let resolve: untra_net::ResolveOverride = format!("a.test:{}:{}", addr.port(), addr.ip()).parse().unwrap();
    Client::builder(profile())
        .ca_pem(tls.ca_pem.clone().into_bytes())
        .allow_private(true)
        .resolve(resolve)
        .build()
        .unwrap()
}

fn h2_post(addr: std::net::SocketAddr) -> FetchRequest {
    let mut r = FetchRequest::navigate(format!("https://a.test:{}/", addr.port()));
    r.method = "POST".into();
    r.body = Some(b"payload".to_vec());
    r
}

/// (а) GOAWAY с last_stream_id ниже потока: поток отвергнут (REFUSED_STREAM), запрос уходит на
/// новое соединение; сервер видит его дважды.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_goaway_below_stream_is_resent() {
    let (heads, conns) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let (addr, tls) = h2_server(heads.clone(), conns.clone(), |c, _| if c == 0 { H2Act::GoAway(0) } else { H2Act::Ok }).await;
    let client = h2_client(addr, &tls);
    assert_eq!(client.fetch(h2_post(addr)).await.expect("повтор после GOAWAY").status, 200);
    assert_eq!(heads.load(Ordering::SeqCst), 2, "запрос принят сервером дважды");
    assert_eq!(conns.load(Ordering::SeqCst), 2, "второй раз — на новом соединении");
}

/// (б) GOAWAY с last_stream_id ≥ потока на свежем соединении и закрытие: сервер мог обработать
/// запрос, повтора нет (ERR_CONNECTION_CLOSED, соединение не переиспользовано).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_goaway_covering_stream_on_fresh_connection_is_not_resent() {
    let (heads, conns) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let (addr, tls) = h2_server(heads.clone(), conns.clone(), |_, _| H2Act::GoAway(1)).await;
    let client = h2_client(addr, &tls);
    assert!(client.fetch(h2_post(addr)).await.is_err());
    assert_eq!(heads.load(Ordering::SeqCst), 1, "POST дошёл до сервера ровно один раз");
    assert_eq!(conns.load(Ordering::SeqCst), 1);
}

/// То же на переиспользованном соединении: общее правило Chrome (ShouldResendRequest) повторяет.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_goaway_covering_stream_on_reused_connection_is_resent() {
    let (heads, conns) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let (addr, tls) = h2_server(heads.clone(), conns.clone(), |c, n| {
        if c == 0 && n == 1 { H2Act::GoAway(3) } else { H2Act::Ok }
    })
    .await;
    let client = h2_client(addr, &tls);
    assert_eq!(client.fetch(h2_post(addr)).await.unwrap().status, 200);
    assert_eq!(client.fetch(h2_post(addr)).await.expect("повтор").status, 200);
    assert_eq!(conns.load(Ordering::SeqCst), 2, "второй запрос шёл по переиспользованному соединению");
    assert_eq!(heads.load(Ordering::SeqCst), 3);
}

/// (в) REFUSED_STREAM повторяется, но не более двух раз (kMaxRetryAttempts): три HEADERS.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_refused_stream_is_resent_at_most_twice() {
    let (heads, conns) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let (addr, tls) = h2_server(heads.clone(), conns, |_, _| H2Act::Refuse).await;
    let client = h2_client(addr, &tls);
    assert!(client.fetch(h2_post(addr)).await.is_err());
    assert_eq!(heads.load(Ordering::SeqCst), 3, "первая попытка и два повтора");
}

/// GOAWAY(NO_ERROR, last_stream_id) при двух потоках на одном соединении (spdy_session.cc:1390,
/// 2965-2966, StartGoingAway): закрываются только потоки с id > last_stream_id
/// (ERR_HTTP2_SERVER_REFUSED_STREAM, повтор); поток с id ≤ last_stream_id доживает до ответа и
/// не повторяется. Всего HEADERS: прогрев 1 + два параллельных 2 + повтор отвергнутого 1 = 4.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_goaway_resends_only_streams_above_last_stream_id() {
    let (heads, conns) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let (addr, tls) = h2_server(heads.clone(), conns.clone(), |c, n| match (c, n) {
        (0, 1) => H2Act::Hold,
        (0, 2) => H2Act::AnswerHeldThenGoAway,
        _ => H2Act::Ok,
    })
    .await;
    let client = h2_client(addr, &tls);
    assert_eq!(client.fetch(h2_post(addr)).await.unwrap().status, 200);
    let (a, b) = tokio::join!(client.fetch(h2_post(addr)), client.fetch(h2_post(addr)));
    assert_eq!(a.expect("первый поток").status, 200);
    assert_eq!(b.expect("второй поток").status, 200);
    assert_eq!(heads.load(Ordering::SeqCst), 4, "поток с id ≤ last_stream_id не повторён");
    assert_eq!(conns.load(Ordering::SeqCst), 2);
}
