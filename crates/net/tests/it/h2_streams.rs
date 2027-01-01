//! Потоки HTTP/2 на проводе как у Chrome 157 (`SpdySession`, net/spdy):
//! DATA тела запроса не длиннее `kMaxSpdyFrameChunkSize` = 16375
//! (spdy_session.h:76, spdy_session.cc:1143); WINDOW_UPDATE — когда
//! неподтверждённых байт больше половины окна (сессия 15 МиБ, поток 6 МиБ) или
//! прошло ≥ 5 с (spdy_session.cc:3395-3405, spdy_stream.cc:278-296; правило
//! 5 с — в `http2` `flow_control::untra_tests`); одновременно открытых потоков —
//! 100 без MAX_CONCURRENT_STREAMS сервера, иначе min(значение, 256)
//! (spdy_session.h:84, spdy_session.cc:383, :2357-2360).
//! Сервер на сырых кадрах пишет, что прислал клиент.

use crate::common;

use std::{
    net::SocketAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{Notify, mpsc},
};
use tokio_rustls::server::TlsStream;
use untra_net::{Client, FetchRequest};

const DATA: u8 = 0;
const HEADERS: u8 = 1;
const SETTINGS: u8 = 4;
const WINDOW_UPDATE: u8 = 8;
const END_STREAM: u8 = 0x1;
const ACK: u8 = 0x1;
/// HPACK `:status: 200` (статическая таблица, индекс 8).
const STATUS_200: &[u8] = &[0x88];

/// kMaxSpdyFrameChunkSize, net/spdy/spdy_session.h:76.
const MAX_SPDY_FRAME_CHUNK_SIZE: usize = 16 * 1024 - 9;
/// kSpdySessionMaxRecvWindowSize, net/http/http_network_session.h:70.
const SESSION_MAX: u32 = 15 * 1024 * 1024;
/// kSpdyStreamMaxRecvWindowSize, net/http/http_network_session.h:73.
const STREAM_MAX: u32 = 6 * 1024 * 1024;

/// Кадр клиента: тип, флаги, поток, тело.
type Frame = (u8, u8, u32, Vec<u8>);

fn frame(kind: u8, flags: u8, stream: u32, payload: &[u8]) -> Vec<u8> {
    let len = u32::try_from(payload.len()).unwrap().to_be_bytes();
    let mut f = vec![len[1], len[2], len[3], kind, flags];
    f.extend_from_slice(&stream.to_be_bytes());
    f.extend_from_slice(payload);
    f
}

fn settings(params: &[(u16, u32)]) -> Vec<u8> {
    let mut p = Vec::new();
    for (id, v) in params {
        p.extend_from_slice(&id.to_be_bytes());
        p.extend_from_slice(&v.to_be_bytes());
    }
    frame(SETTINGS, 0, 0, &p)
}

fn window_update(stream: u32, incr: u32) -> Vec<u8> {
    frame(WINDOW_UPDATE, 0, stream, &incr.to_be_bytes())
}

async fn read_frame<R: AsyncRead + Unpin>(rd: &mut R) -> Option<Frame> {
    let mut head = [0u8; 9];
    rd.read_exact(&mut head).await.ok()?;
    let len = usize::from(head[0]) << 16 | usize::from(head[1]) << 8 | usize::from(head[2]);
    let stream = u32::from_be_bytes([head[5], head[6], head[7], head[8]]) & 0x7fff_ffff;
    let mut payload = vec![0u8; len];
    rd.read_exact(&mut payload).await.ok()?;
    Some((head[3], head[4], stream, payload))
}

fn u32_at(p: &[u8], i: usize) -> u32 {
    u32::from_be_bytes([p[i], p[i + 1], p[i + 2], p[i + 3]])
}

/// Сервер h2 (TLS, ALPN h2): на каждое соединение — `serve` с его номером;
/// преамбула клиента прочитана, SETTINGS сервера `params` отправлен.
async fn listen<F, Fut>(params: Vec<(u16, u32)>, serve: F) -> (SocketAddr, common::Tls)
where
    F: Fn(usize, TlsStream<TcpStream>) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = ()> + Send + 'static,
{
    let tls = common::tls();
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let acceptor = tls.acceptor.clone();
    let serve = Arc::new(serve);
    let first = settings(&params);
    tokio::spawn(async move {
        let mut n = 0;
        while let Ok((tcp, _)) = l.accept().await {
            let (acceptor, serve, conn, first) = (acceptor.clone(), serve.clone(), n, first.clone());
            n += 1;
            tokio::spawn(async move {
                let Ok(mut io) = acceptor.accept(tcp).await else { return };
                if io.write_all(&first).await.is_err() {
                    return;
                }
                let mut preface = [0u8; 24];
                if io.read_exact(&mut preface).await.is_err() {
                    return;
                }
                serve(conn, io).await;
            });
        }
    });
    (addr, tls)
}

fn client(addr: SocketAddr, tls: &common::Tls) -> Client {
    let resolve: untra_net::ResolveOverride = format!("a.test:{}:{}", addr.port(), addr.ip()).parse().unwrap();
    Client::builder(common::profile())
        .ca_pem(tls.ca_pem.clone().into_bytes())
        .allow_private(true)
        .resolve(resolve)
        .build()
        .unwrap()
}

fn url(addr: SocketAddr, path: &str) -> String {
    format!("https://a.test:{}{path}", addr.port())
}

/// POST 100 КиБ: DATA-кадры тела не длиннее 16375 при max_frame_size сервера
/// 65536, последний — с END_STREAM (`CreateDataFrame`, spdy_session.cc:1143).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_request_body_data_frames_are_chunked_like_chrome() {
    const BODY: usize = 100 * 1024;
    let log: Arc<Mutex<Vec<(usize, bool)>>> = Arc::default();
    let data = log.clone();
    // SETTINGS_MAX_FRAME_SIZE (5) = 65536: предел кадра задаёт клиент, не сервер.
    let (addr, tls) = listen(vec![(5, 65536)], move |_, mut io| {
        let data = data.clone();
        async move {
            while let Some((kind, flags, stream, payload)) = read_frame(&mut io).await {
                let out = match kind {
                    SETTINGS if flags & ACK == 0 => frame(SETTINGS, ACK, 0, &[]),
                    DATA => {
                        data.lock().unwrap().push((payload.len(), flags & END_STREAM != 0));
                        let mut o = Vec::new();
                        if !payload.is_empty() {
                            let n = u32::try_from(payload.len()).unwrap();
                            o.extend(window_update(0, n));
                            o.extend(window_update(stream, n));
                        }
                        if flags & END_STREAM != 0 {
                            o.extend(frame(HEADERS, 0x4 | END_STREAM, stream, STATUS_200));
                        }
                        o
                    }
                    HEADERS if flags & END_STREAM != 0 => frame(HEADERS, 0x4 | END_STREAM, stream, STATUS_200),
                    _ => continue,
                };
                if io.write_all(&out).await.is_err() {
                    return;
                }
            }
        }
    })
    .await;
    let c = client(addr, &tls);
    let body: Vec<u8> = (0..BODY).map(|i| (i % 251) as u8).collect();
    let req = FetchRequest { method: "POST".into(), body: Some(body), ..FetchRequest::navigate(url(addr, "/")) };
    assert_eq!(c.fetch(req).await.expect("ответ").status, 200);

    let frames = log.lock().unwrap().clone();
    assert_eq!(frames.iter().map(|(n, _)| n).sum::<usize>(), BODY, "тело целиком: {frames:?}");
    assert!(frames.iter().all(|(n, _)| *n <= MAX_SPDY_FRAME_CHUNK_SIZE), "кадры не длиннее 16375: {frames:?}");
    assert_eq!(frames.iter().map(|(n, _)| *n).max(), Some(MAX_SPDY_FRAME_CHUNK_SIZE), "{frames:?}");
    let ends: Vec<bool> = frames.iter().map(|(_, e)| *e).collect();
    assert_eq!(ends.iter().filter(|e| **e).count(), 1, "один END_STREAM: {frames:?}");
    assert_eq!(ends.last(), Some(&true), "END_STREAM на последнем DATA: {frames:?}");
}

/// Окна, которые клиент открыл серверу: соединение и поток.
#[derive(Default)]
struct Windows {
    conn: i64,
    stream: i64,
}

/// Загрузка 20 МиБ: каждый WINDOW_UPDATE после начального (15 МиБ − 65535) —
/// больше половины окна (сессия 15 МиБ, поток 6 МиБ), кроме посланных через
/// ≥ 5 с после предыдущего (spdy_session.cc:3398, spdy_stream.cc:282).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_window_updates_follow_chrome_rule() {
    const SIZE: usize = 20 * 1024 * 1024;
    const CHUNK: usize = 16384;
    let log: Arc<Mutex<Vec<(u32, u32, Instant)>>> = Arc::default();
    let updates = log.clone();
    let (addr, tls) = listen(vec![], move |_, io| {
        let updates = updates.clone();
        async move {
            let (mut rd, wr) = tokio::io::split(io);
            let wr = Arc::new(tokio::sync::Mutex::new(wr));
            let win = Arc::new(Mutex::new(Windows { conn: 65535, stream: 65535 }));
            let ready = Arc::new(Notify::new());
            let (streams_tx, mut streams_rx) = mpsc::unbounded_channel::<u32>();
            let (w, r) = (win.clone(), ready.clone());
            let out = wr.clone();
            tokio::spawn(async move {
                while let Some(stream) = streams_rx.recv().await {
                    if out.lock().await.write_all(&frame(HEADERS, 0x4, stream, STATUS_200)).await.is_err() {
                        return;
                    }
                    let mut left = SIZE;
                    while left > 0 {
                        let n = loop {
                            let n = {
                                let mut w = w.lock().unwrap();
                                let n = (left as i64).min(CHUNK as i64).min(w.conn).min(w.stream);
                                if n > 0 {
                                    w.conn -= n;
                                    w.stream -= n;
                                }
                                n
                            };
                            if n > 0 {
                                break usize::try_from(n).unwrap();
                            }
                            r.notified().await;
                        };
                        left -= n;
                        let flags = if left == 0 { END_STREAM } else { 0 };
                        let mut out = out.lock().await;
                        let data = frame(DATA, flags, stream, &vec![0; n]);
                        // Без flush конец остаётся в буфере TLS, если сокет был забит.
                        if out.write_all(&data).await.is_err() || out.flush().await.is_err() {
                            return;
                        }
                    }
                }
            });
            while let Some((kind, flags, stream, payload)) = read_frame(&mut rd).await {
                match kind {
                    SETTINGS if flags & ACK == 0 => {
                        for p in payload.as_chunks::<6>().0 {
                            // SETTINGS_INITIAL_WINDOW_SIZE (4) — окно потоков.
                            if u16::from_be_bytes([p[0], p[1]]) == 4 {
                                win.lock().unwrap().stream = i64::from(u32_at(p, 2));
                            }
                        }
                        if wr.lock().await.write_all(&frame(SETTINGS, ACK, 0, &[])).await.is_err() {
                            return;
                        }
                    }
                    WINDOW_UPDATE => {
                        let incr = u32_at(&payload, 0) & 0x7fff_ffff;
                        updates.lock().unwrap().push((stream, incr, Instant::now()));
                        let mut w = win.lock().unwrap();
                        if stream == 0 {
                            w.conn += i64::from(incr);
                        } else {
                            w.stream += i64::from(incr);
                        }
                        drop(w);
                        ready.notify_one();
                    }
                    HEADERS => {
                        let _ = streams_tx.send(stream);
                    }
                    _ => {}
                }
            }
        }
    })
    .await;
    let c = client(addr, &tls);
    let resp = c.fetch(FetchRequest::navigate(url(addr, "/"))).await.expect("ответ");
    assert_eq!((resp.status, resp.body.len()), (200, SIZE));

    let updates = log.lock().unwrap().clone();
    let of = |s: fn(u32) -> bool| -> Vec<(u32, Instant)> {
        updates.iter().filter(|(id, _, _)| s(*id)).map(|(_, incr, at)| (*incr, *at)).collect()
    };
    let conn = of(|id| id == 0);
    let stream = of(|id| id != 0);
    let sizes = |u: &[(u32, Instant)]| u.iter().map(|(n, _)| *n).collect::<Vec<_>>();
    assert_eq!(conn.first().map(|(n, _)| *n), Some(SESSION_MAX - 65535), "начальное окно сессии: {:?}", sizes(&conn));
    assert!(conn.len() >= 2, "сессия обновляется на 20 МиБ: {:?}", sizes(&conn));
    assert!(!stream.is_empty(), "поток обновляется на 20 МиБ");
    // Решение о WINDOW_UPDATE принимает клиент; моменты здесь — приход на сервер.
    let chrome_rule = |u: &[(u32, Instant)], max: u32| {
        u.windows(2).all(|p| p[1].0 > max / 2 || p[1].1.duration_since(p[0].1) >= Duration::from_secs(4))
    };
    assert!(chrome_rule(&conn, SESSION_MAX), "сессия: больше 7,5 МиБ: {:?}", sizes(&conn));
    assert!(stream[0].0 > STREAM_MAX / 2, "поток: больше 3 МиБ: {:?}", sizes(&stream));
    assert!(chrome_rule(&stream, STREAM_MAX), "поток: больше 3 МиБ: {:?}", sizes(&stream));
}

/// Наибольшее число одновременно открытых клиентом потоков на соединении:
/// сервер держит ответы, пока 300 мс не приходит новых HEADERS, затем отвечает
/// на все открытые. Возвращает пики по соединениям.
async fn concurrency_peaks(params: Vec<(u16, u32)>) -> Vec<usize> {
    let peaks: Arc<Mutex<Vec<usize>>> = Arc::default();
    let conns = Arc::new(AtomicUsize::new(0));
    let (p, n) = (peaks.clone(), conns.clone());
    let (addr, tls) = listen(params, move |conn, io| {
        let (p, n) = (p.clone(), n.clone());
        async move {
            n.fetch_add(1, Ordering::SeqCst);
            p.lock().unwrap().push(0);
            let (mut rd, mut wr) = tokio::io::split(io);
            let (tx, mut rx) = mpsc::unbounded_channel::<Frame>();
            tokio::spawn(async move {
                while let Some(f) = read_frame(&mut rd).await {
                    if tx.send(f).is_err() {
                        return;
                    }
                }
            });
            let mut open: Vec<u32> = Vec::new();
            loop {
                let out = match tokio::time::timeout(Duration::from_millis(300), rx.recv()).await {
                    Ok(None) => return,
                    Ok(Some((kind, flags, stream, _))) => match kind {
                        SETTINGS if flags & ACK == 0 => frame(SETTINGS, ACK, 0, &[]),
                        HEADERS => {
                            open.push(stream);
                            let mut peaks = p.lock().unwrap();
                            peaks[conn] = peaks[conn].max(open.len());
                            continue;
                        }
                        _ => continue,
                    },
                    Err(_) => open.drain(..).flat_map(|s| frame(HEADERS, 0x4 | END_STREAM, s, STATUS_200)).collect(),
                };
                if !out.is_empty() && wr.write_all(&out).await.is_err() {
                    return;
                }
            }
        }
    })
    .await;
    let c = Arc::new(client(addr, &tls));
    // Прогрев: соединение h2 и SETTINGS сервера получены.
    assert_eq!(c.fetch(FetchRequest::navigate(url(addr, "/warm"))).await.expect("прогрев").status, 200);
    let tasks: Vec<_> = (0..300)
        .map(|i| {
            let (c, u) = (c.clone(), url(addr, &format!("/{i}")));
            tokio::spawn(async move { c.fetch(FetchRequest::navigate(u)).await })
        })
        .collect();
    for t in tasks {
        assert_eq!(t.await.unwrap().expect("ответ").status, 200);
    }
    assert_eq!(conns.load(Ordering::SeqCst), 1, "все потоки — на одном соединении");
    peaks.lock().unwrap().clone()
}

/// Без SETTINGS_MAX_CONCURRENT_STREAMS сервера — `kInitialMaxConcurrentStreams` = 100.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_max_concurrent_streams_default_100() {
    assert_eq!(concurrency_peaks(vec![]).await, [100]);
}

/// SETTINGS_MAX_CONCURRENT_STREAMS (3) = 1000 — не больше `kMaxConcurrentStreamLimit` = 256.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_max_concurrent_streams_capped_256() {
    assert_eq!(concurrency_peaks(vec![(3, 1000)]).await, [256]);
}
