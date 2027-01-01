//! Пределы соединений как в Chrome 157 (`ClientSocketPoolManager`: 6 сокетов на
//! группу) и придержка HTTP/2 (`HttpStreamFactory::Job::ShouldThrottleConnectForSpdy`)
//! на своих серверах: считаются принятые и одновременно открытые соединения.

use crate::common;

#[cfg(not(target_os = "linux"))]
use std::{future::Future, os::fd::AsFd};
use std::{
    convert::Infallible,
    net::SocketAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use bytes::Bytes;
use common::{profile, tls};
use http_body_util::Full;
use hyper::{Response, service::service_fn};
use hyper_util::rt::{TokioExecutor, TokioIo};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;
use untra_net::{Client, FetchRequest, ResolveOverride};

/// Состояния сокетов ядра (Linux): (локальный порт, порт собеседника) → код состояния TCP.
/// Читается синхронно, поэтому не зависит от планировщика tokio.
#[cfg(target_os = "linux")]
fn kernel_states() -> std::collections::HashMap<(u16, u16), u8> {
    let port = |a: &str| u16::from_str_radix(a.rsplit(':').next().unwrap_or(""), 16).unwrap_or(0);
    let table = std::fs::read_to_string("/proc/net/tcp").unwrap_or_default();
    table
        .lines()
        .skip(1)
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            let st = u8::from_str_radix(f.get(3)?, 16).ok()?;
            Some(((port(f.get(1)?), port(f.get(2)?)), st))
        })
        .collect()
}

/// Клиент закрыл свой конец (FIN или RST), даже если в буфере лежат непрочитанные данные
/// (последний пакет рукопожатия): сокет сервера уже не в ESTABLISHED. Не Linux: признак
/// `READ_CLOSED` второго дескриптора в реакторе tokio — он отстаёт под нагрузкой.
fn peer_closed(p: &Peer, #[cfg(target_os = "linux")] states: &std::collections::HashMap<(u16, u16), u8>) -> bool {
    #[cfg(target_os = "linux")]
    {
        const ESTABLISHED: u8 = 1;
        states.get(&p.ports).is_none_or(|st| *st != ESTABLISHED)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let mut ready = std::pin::pin!(p.probe.ready(tokio::io::Interest::READABLE));
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        matches!(
            ready.as_mut().poll(&mut cx),
            std::task::Poll::Ready(Ok(r)) if r.is_read_closed() || r.is_error()
        )
    }
}

/// Принятое соединение: признак «снято с учёта» и второй дескриптор того же сокета,
/// чтобы увидеть закрытие клиентом, не дожидаясь серверной задачи.
struct Peer {
    gone: Arc<AtomicBool>,
    #[cfg(not(target_os = "linux"))]
    probe: tokio::net::TcpStream,
    /// (порт сервера, порт клиента); читается только на Linux (таблица состояний TCP).
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    ports: (u16, u16),
}

/// Метка соединения; `Conns::close` снимает его с учёта один раз.
struct Open {
    n: usize,
    gone: Arc<AtomicBool>,
}

/// Счётчики сервера: принятые соединения, открытые сейчас и наибольшее число открытых.
///
/// Клиент закрывает лишние сокеты сразу, а серверная задача узнаёт об EOF, когда до неё
/// дойдёт очередь, поэтому под нагрузкой её `close` отстаёт. «Открыто» — то, что клиент
/// держит одновременно: при учёте нового соединения синхронно снимаются те, чей клиент уже
/// закрыл сокет. Ожидания нет: если пул откроет седьмой сокет, пока шесть открыты, это видно.
#[derive(Default)]
struct Conns {
    accepted: AtomicUsize,
    live: AtomicUsize,
    max_live: AtomicUsize,
    peers: Mutex<Vec<Peer>>,
}

impl Conns {
    fn open(&self, tcp: &tokio::net::TcpStream) -> Open {
        let gone = Arc::new(AtomicBool::new(false));
        let mut peers = self.peers.lock().unwrap();
        // Закрытые клиентом снимаются, только когда новое соединение могло бы стать сверх шести.
        if self.live.load(Ordering::SeqCst) >= 6 {
            #[cfg(target_os = "linux")]
            let states = kernel_states();
            peers.retain(|p| {
                #[cfg(target_os = "linux")]
                let closed = peer_closed(p, &states);
                #[cfg(not(target_os = "linux"))]
                let closed = peer_closed(p);
                if closed && !p.gone.swap(true, Ordering::SeqCst) {
                    self.live.fetch_sub(1, Ordering::SeqCst);
                }
                !p.gone.load(Ordering::SeqCst)
            });
        }
        let n = self.accepted.fetch_add(1, Ordering::SeqCst);
        let live = self.live.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_live.fetch_max(live, Ordering::SeqCst);
        peers.push(Peer {
            gone: gone.clone(),
            ports: (tcp.local_addr().unwrap().port(), tcp.peer_addr().unwrap().port()),
            #[cfg(not(target_os = "linux"))]
            probe: tokio::net::TcpStream::from_std(std::net::TcpStream::from(tcp.as_fd().try_clone_to_owned().unwrap()))
                .unwrap(),
        });
        Open { n, gone }
    }

    fn close(&self, open: &Open) {
        if !open.gone.swap(true, Ordering::SeqCst) {
            self.live.fetch_sub(1, Ordering::SeqCst);
        }
    }

    fn accepted(&self) -> usize {
        self.accepted.load(Ordering::SeqCst)
    }

    fn max_live(&self) -> usize {
        self.max_live.load(Ordering::SeqCst)
    }
}

async fn slow_ok() -> Result<Response<Full<Bytes>>, Infallible> {
    tokio::time::sleep(Duration::from_millis(30)).await;
    Ok(Response::new(Full::new(Bytes::from_static(b"ok"))))
}

/// HTTP/1.1 с keep-alive; ответ через 30 мс. Соединения считаются во всех счётчиках.
async fn h1_server(counters: Vec<Arc<Conns>>) -> SocketAddr {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = l.accept().await else { return };
            let opens: Vec<_> = counters.iter().map(|c| c.open(&tcp)).collect();
            let counters = counters.clone();
            tokio::spawn(async move {
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(tcp), service_fn(|_| slow_ok()))
                    .await;
                counters.iter().zip(&opens).for_each(|(c, o)| c.close(o));
            });
        }
    });
    addr
}

/// HTTPS только с HTTP/2. Первое соединение закрывается (GOAWAY) после первого
/// ответа, если `close_first`.
async fn h2_server(acceptor: TlsAcceptor, conns: Arc<Conns>, close_first: bool) -> SocketAddr {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = l.accept().await else { return };
            let open = conns.open(&tcp);
            let n = open.n;
            let conns = conns.clone();
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                if let Ok(tls) = acceptor.accept(tcp).await {
                    let (done, mut answered) = tokio::sync::mpsc::unbounded_channel::<()>();
                    let svc = service_fn(move |_| {
                        let done = done.clone();
                        async move {
                            let r = slow_ok().await;
                            let _ = done.send(());
                            r
                        }
                    });
                    let conn = hyper::server::conn::http2::Builder::new(TokioExecutor::new())
                        .serve_connection(TokioIo::new(tls), svc);
                    let mut conn = std::pin::pin!(conn);
                    if close_first && n == 0 {
                        tokio::select! {
                            _ = conn.as_mut() => {}
                            _ = answered.recv() => {
                                conn.as_mut().graceful_shutdown();
                                let _ = conn.as_mut().await;
                            }
                        }
                    } else {
                        let _ = conn.await;
                    }
                }
                conns.close(&open);
            });
        }
    });
    addr
}

async fn parallel(client: &Arc<Client>, urls: Vec<String>) {
    let tasks: Vec<_> = urls
        .into_iter()
        .map(|url| {
            let client = client.clone();
            tokio::spawn(async move { client.fetch(FetchRequest::navigate(url)).await })
        })
        .collect();
    for t in tasks {
        let r = t.await.unwrap().expect("запрос");
        assert_eq!(r.status, 200);
        assert_eq!(r.body, b"ok");
    }
}

fn http_client() -> Arc<Client> {
    Arc::new(Client::builder(profile()).allow_private(true).build().unwrap())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn h1_at_most_six_connections_per_group() {
    let conns = Arc::new(Conns::default());
    let addr = h1_server(vec![conns.clone()]).await;
    let client = http_client();
    let urls = (0..50).map(|i| format!("http://127.0.0.1:{}/r{i}", addr.port())).collect();
    parallel(&client, urls).await;
    assert_eq!(conns.max_live(), 6, "одновременно открытые соединения");
    assert_eq!(conns.accepted(), 6, "лишние соединения сверх предела группы");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn groups_have_separate_limits() {
    let a = Arc::new(Conns::default());
    let b = Arc::new(Conns::default());
    let both = Arc::new(Conns::default());
    let addr_a = h1_server(vec![a.clone(), both.clone()]).await;
    let addr_b = h1_server(vec![b.clone(), both.clone()]).await;
    let client = http_client();
    let urls = (0..50)
        .flat_map(|i| {
            [
                format!("http://127.0.0.1:{}/a{i}", addr_a.port()),
                format!("http://127.0.0.1:{}/b{i}", addr_b.port()),
            ]
        })
        .collect();
    parallel(&client, urls).await;
    assert_eq!(a.max_live(), 6);
    assert_eq!(b.max_live(), 6);
    assert_eq!(both.max_live(), 12, "пределы групп раздельные");
}

fn https_client(ca_pem: String, addr: SocketAddr) -> Arc<Client> {
    let resolve: ResolveOverride = format!("target.test:{}:{}", addr.port(), addr.ip()).parse().unwrap();
    Arc::new(
        Client::builder(profile())
            .ca_pem(ca_pem.into_bytes())
            .allow_private(true)
            .resolve(resolve)
            .build()
            .unwrap(),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn h2_server_known_gets_one_handshake() {
    let t = tls();
    let conns = Arc::new(Conns::default());
    let addr = h2_server(t.acceptor, conns.clone(), true).await;
    let client = https_client(t.ca_pem, addr);
    let url = |i: usize| format!("https://target.test:{}/r{i}", addr.port());
    // Первое соединение: сервер узнан как HTTP/2, затем закрывает соединение.
    parallel(&client, vec![url(0)]).await;
    while conns.live.load(Ordering::SeqCst) > 0 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    parallel(&client, (1..=50).map(url).collect()).await;
    assert_eq!(conns.accepted(), 2, "к известному серверу HTTP/2 — одно рукопожатие");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn h2_unknown_server_within_group_limit() {
    let t = tls();
    let conns = Arc::new(Conns::default());
    let addr = h2_server(t.acceptor, conns.clone(), false).await;
    let client = https_client(t.ca_pem, addr);
    let urls = (0..50).map(|i| format!("https://target.test:{}/r{i}", addr.port())).collect();
    parallel(&client, urls).await;
    assert!(conns.max_live() <= 6, "открыто {}", conns.max_live());
    // Дальше — мультиплексирование: новых рукопожатий нет.
    let before = conns.accepted();
    parallel(&client, (50..100).map(|i| format!("https://target.test:{}/r{i}", addr.port())).collect()).await;
    assert_eq!(conns.accepted(), before);
}
