//! Потоковый `fetch_stream` пишет ответ в HTTP-кэш, как буферизующий `fetch`
//! (`HttpCache::Writers`): чистый конец тела — запись; сброс потока посередине —
//! запись не фиксируется (`Writers::RemoveTransaction(success=false)`, усечённая запись
//! без докачки по `Range` не живёт); вытесненный `Write` поток чужую запись не трогает.
//!
//! Сервер на 127.0.0.1: тело `hit N`; `bn=K` — у обращения K сервер шлёт заголовки и часть
//! тела, остальное ждёт сигнала (`Gates`); `cut=K` — у обращения K
//! соединение закрывается после части тела; `sz=N` — тело дополняется до N байт; `h=имя:значение` — заголовки ответа.

use crate::common;

use std::{
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};

use common::*;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::Semaphore,
};
use untra_net::{
    CacheMode, Client, Credentials, Destination, FetchRequest, FetchStream, RedirectMode, ReferrerPolicy,
    RequestMode, RequestSource, ResolveOverride, Subresource,
};

type Log = Arc<Mutex<Vec<String>>>;

struct Gates {
    accepted: Semaphore,
    release: Semaphore,
}

impl Gates {
    async fn accept(&self) {
        tokio::time::timeout(Duration::from_secs(10), self.accepted.acquire())
            .await
            .expect("запрос не дошёл до тела")
            .unwrap()
            .forget();
    }
}

async fn server() -> (SocketAddr, Log, Arc<Gates>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let log: Log = Arc::default();
    let gates = Arc::new(Gates { accepted: Semaphore::new(0), release: Semaphore::new(0) });
    let (shared, g) = (log.clone(), gates.clone());
    tokio::spawn(async move {
        loop {
            let Ok((mut tcp, _)) = l.accept().await else { return };
            let (log, gates) = (shared.clone(), g.clone());
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut b = [0u8; 1];
                while !buf.ends_with(b"\r\n\r\n") {
                    if tcp.read(&mut b).await.unwrap_or(0) == 0 {
                        return;
                    }
                    buf.push(b[0]);
                }
                let head = String::from_utf8_lossy(&buf).into_owned();
                let target = head.split(' ').nth(1).unwrap_or("/").to_string();
                let n = {
                    let mut log = log.lock().unwrap();
                    log.push(head);
                    log.iter().filter(|h| h.split(' ').nth(1) == Some(&target)).count()
                };
                let url = url::Url::parse(&format!("http://x{target}")).unwrap();
                let mut headers = String::new();
                let mut gated = false;
                let mut cut = false;
                let mut size = 0usize;
                for (k, v) in url.query_pairs() {
                    match &*k {
                        "sz" => size = v.parse().unwrap(),
                        "bn" => gated |= v.parse::<usize>().unwrap() == n,
                        "cut" => cut |= v.parse::<usize>().unwrap() == n,
                        "h" => {
                            let (name, value) = v.split_once(':').unwrap();
                            headers.push_str(&format!("{name}: {value}\r\n"));
                        }
                        _ => {}
                    }
                }
                let mut body = format!("hit {n}");
                while body.len() < size {
                    body.push('x');
                }
                let r = format!(
                    "HTTP/1.1 200 OK\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = tcp.write_all(r.as_bytes()).await;
                let (first, rest) = body.split_at(2);
                let _ = tcp.write_all(first.as_bytes()).await;
                let _ = tcp.flush().await;
                if cut {
                    return;
                }
                if gated {
                    gates.accepted.add_permits(1);
                    gates.release.acquire().await.unwrap().forget();
                }
                let _ = tcp.write_all(rest.as_bytes()).await;
            });
        }
    });
    (addr, log, gates)
}

async fn setup() -> (Client, String, Log, Arc<Gates>) {
    let (addr, log, gates) = server().await;
    let r: ResolveOverride = format!("a.test:{}:{}", addr.port(), addr.ip()).parse().unwrap();
    let c = Client::builder(profile())
        .allow_private(true)
        // Запись кэша — до восьмой части: 128 КиБ.
        .cache_size(1 << 20)
        .resolve(r)
        .build()
        .unwrap();
    (c, format!("http://a.test:{}", addr.port()), log, gates)
}

fn hits(log: &Log, path: &str) -> usize {
    log.lock().unwrap().iter().filter(|h| h.split(' ').nth(1) == Some(path)).count()
}

fn req(base: &str, path: &str) -> FetchRequest {
    let mut r = FetchRequest::subresource(
        format!("{base}{path}"),
        Subresource {
            destination: Destination::Font,
            mode: RequestMode::Cors,
            credentials: Credentials::SameOrigin,
            initiator: base.to_string(),
            referrer: Some(format!("{base}/")),
            referrer_policy: ReferrerPolicy::StrictOriginWhenCrossOrigin,
            async_or_defer: false,
            synchronous: false,
            headers: Vec::new(),
            redirect: RedirectMode::Follow,
            source: RequestSource::Fetch,
            use_cors_preflight: false,
        },
    );
    r.top_frame = Some(base.to_string());
    r
}

async fn drain(s: &mut FetchStream) -> String {
    let mut out = Vec::new();
    while let Some(chunk) = s.body.next().await {
        out.extend(chunk.unwrap());
    }
    String::from_utf8(out).unwrap()
}

const FRESH: &str = "h=cache-control:max-age%3D60";

#[tokio::test]
async fn sequential_streams_share_one_network_request() {
    let (c, base, log, _) = setup().await;
    let path = format!("/f?{FRESH}");
    let mut a = c.fetch_stream(req(&base, &path)).await.unwrap();
    assert_eq!(drain(&mut a).await, "hit 1");
    assert!(!a.from_cache);
    let mut b = c.fetch_stream(req(&base, &path)).await.unwrap();
    assert!(b.from_cache);
    assert_eq!(drain(&mut b).await, "hit 1");
    assert_eq!(hits(&log, &path), 1);
    // Буферизующий путь видит ту же запись.
    assert!(c.fetch(req(&base, &path)).await.unwrap().from_cache);
    assert_eq!(hits(&log, &path), 1);
}

#[tokio::test]
async fn concurrent_streams_share_one_network_request() {
    let (c, base, log, gates) = setup().await;
    let path = format!("/p?bn=1&{FRESH}");
    let mut a = c.fetch_stream(req(&base, &path)).await.unwrap();
    gates.accept().await;
    let second = async {
        let mut b = c.fetch_stream(req(&base, &path)).await.unwrap();
        let body = drain(&mut b).await;
        (b.from_cache, body)
    };
    let driver = async {
        // Сервер держит остаток тела: запись не создана, второй стоит в очереди.
        gates.release.add_permits(1);
        drain(&mut a).await
    };
    let ((from_cache, body_b), body_a) = tokio::time::timeout(Duration::from_secs(20), async { tokio::join!(second, driver) })
        .await
        .expect("запросы зависли");
    assert_eq!(body_a, "hit 1");
    assert_eq!(body_b, "hit 1");
    assert!(from_cache);
    assert_eq!(hits(&log, &path), 1);
}

#[tokio::test]
async fn no_store_streams_go_to_network_each() {
    let (c, base, log, _) = setup().await;
    let path = "/n?h=cache-control:no-store";
    let mut a = c.fetch_stream(req(&base, path)).await.unwrap();
    assert_eq!(drain(&mut a).await, "hit 1");
    let mut b = c.fetch_stream(req(&base, path)).await.unwrap();
    assert!(!b.from_cache);
    assert_eq!(drain(&mut b).await, "hit 2");
    assert_eq!(hits(&log, path), 2);
}

#[tokio::test]
async fn dropped_stream_leaves_no_entry() {
    let (c, base, log, gates) = setup().await;
    let path = format!("/d?bn=1&{FRESH}");
    let mut a = c.fetch_stream(req(&base, &path)).await.unwrap();
    gates.accept().await;
    assert_eq!(a.body.next().await.unwrap().unwrap(), b"hi");
    // Сброс посередине тела: запись не фиксируется, ключ свободен.
    drop(a);
    let mut b = tokio::time::timeout(Duration::from_secs(20), c.fetch_stream(req(&base, &path)))
        .await
        .expect("ключ не освобождён")
        .unwrap();
    assert!(!b.from_cache);
    assert_eq!(drain(&mut b).await, "hit 2");
    assert_eq!(hits(&log, &path), 2);
    // Дочитанный второй поток запись создал.
    assert!(c.fetch(req(&base, &path)).await.unwrap().from_cache);
    assert_eq!(hits(&log, &path), 2);
}

#[tokio::test]
async fn dropped_stream_removes_stale_entry() {
    // Устаревшая запись с `ETag`, ответ 200 потоком, потребитель ушёл до конца
    // тела (канал при этом заполнен): прежняя запись снята, следующий запрос
    // безусловный (`WritersDoneWritingToEntry(success=false)` -> doom).
    let (c, base, log, gates) = setup().await;
    let path = "/s?bn=2&sz=100000&h=cache-control:max-age%3D0&h=etag:%22a%22";
    assert_eq!(&c.fetch(req(&base, path)).await.unwrap().body[..5], b"hit 1");
    let mut a = c.fetch_stream(req(&base, path)).await.unwrap();
    gates.accept().await;
    assert!(log.lock().unwrap()[1].to_lowercase().contains("if-none-match"));
    assert_eq!(a.body.next().await.unwrap().unwrap(), b"hi");
    drop(a);
    let r = tokio::time::timeout(Duration::from_secs(20), c.fetch(req(&base, path))).await.unwrap().unwrap();
    assert_eq!(&r.body[..5], b"hit 3");
    assert!(!log.lock().unwrap()[2].to_lowercase().contains("if-none-match"));
    assert_eq!(hits(&log, path), 3);
}

#[tokio::test]
async fn buffered_body_error_removes_stale_entry() {
    // Буферизующий `fetch`, как поток: ошибка тела после заголовков ответа 200 на
    // условный запрос снимает прежнюю запись, следующий запрос безусловный.
    let (c, base, log, _) = setup().await;
    let path = "/e?cut=2&sz=1000&h=cache-control:max-age%3D0&h=etag:%22a%22";
    assert_eq!(&c.fetch(req(&base, path)).await.unwrap().body[..5], b"hit 1");
    assert!(c.fetch(req(&base, path)).await.is_err(), "тело оборвано");
    assert!(log.lock().unwrap()[1].to_lowercase().contains("if-none-match"));
    let r = tokio::time::timeout(Duration::from_secs(20), c.fetch(req(&base, path))).await.unwrap().unwrap();
    assert_eq!(&r.body[..5], b"hit 3");
    assert!(!r.from_cache);
    assert!(!log.lock().unwrap()[2].to_lowercase().contains("if-none-match"), "прежняя запись снята");
    assert_eq!(hits(&log, path), 3);
}

#[tokio::test]
async fn unread_stream_does_not_block_waiter() {
    // Потребитель первого потока не читает вовсе: сеть читается в запись сама,
    // ключ освобождается по концу тела из сети, второй получает полное тело.
    let (c, base, log, _) = setup().await;
    let path = format!("/u?sz=100000&{FRESH}");
    let a = c.fetch_stream(req(&base, &path)).await.unwrap();
    let mut b = tokio::time::timeout(Duration::from_secs(20), c.fetch_stream(req(&base, &path)))
        .await
        .expect("второй завис за нечитающим потребителем")
        .unwrap();
    assert!(b.from_cache);
    assert_eq!(drain(&mut b).await.len(), 100_000);
    assert_eq!(hits(&log, &path), 1);
    drop(a);
}

#[tokio::test]
async fn oversized_unread_stream_releases_key() {
    // Тело больше записи кэша: кэширование прекращено, ключ свободен сразу;
    // второй идёт в сеть сам и не ждёт нечитающего потребителя.
    let (c, base, log, _) = setup().await;
    let path = format!("/b?sz=600000&{FRESH}");
    let a = c.fetch_stream(req(&base, &path)).await.unwrap();
    let mut b = tokio::time::timeout(Duration::from_secs(20), c.fetch_stream(req(&base, &path)))
        .await
        .expect("второй завис за нечитающим потребителем")
        .unwrap();
    assert!(!b.from_cache);
    assert_eq!(drain(&mut b).await.len(), 600_000);
    assert_eq!(hits(&log, &path), 2);
    drop(a);
}

#[tokio::test]
async fn range_stream_does_not_touch_cache() {
    let (c, base, log, _) = setup().await;
    let path = format!("/g?{FRESH}");
    let mut r = req(&base, &path);
    if let untra_net::RequestKind::Subresource(s) = &mut r.kind {
        s.headers.push(("range".into(), "bytes=0-1".into()));
    }
    let mut a = c.fetch_stream(r).await.unwrap();
    drain(&mut a).await;
    let mut b = c.fetch_stream(req(&base, &path)).await.unwrap();
    assert!(!b.from_cache);
    drain(&mut b).await;
    assert_eq!(hits(&log, &path), 2);
}

#[tokio::test]
async fn displaced_stream_does_not_overwrite_entry() {
    // `Write`-запрос вытесняет идущий поток (`DoomEntry`): запись ключа — его;
    // вытесненный, дочитавшись, её не затирает.
    let (c, base, log, gates) = setup().await;
    let path = format!("/x?bn=1&{FRESH}");
    let mut a = c.fetch_stream(req(&base, &path)).await.unwrap();
    gates.accept().await;
    let mut reload = req(&base, &path);
    reload.cache = CacheMode::Reload;
    let mut b = c.fetch_stream(reload).await.unwrap();
    assert_eq!(drain(&mut b).await, "hit 2");
    gates.release.add_permits(1);
    assert_eq!(drain(&mut a).await, "hit 1");
    let r = c.fetch(req(&base, &path)).await.unwrap();
    assert!(r.from_cache);
    assert_eq!(r.body, b"hit 2");
    assert_eq!(hits(&log, &path), 2);
}

#[tokio::test]
async fn displaced_stream_dropped_keeps_other_entry() {
    let (c, base, log, gates) = setup().await;
    let path = format!("/y?bn=1&{FRESH}");
    let mut a = c.fetch_stream(req(&base, &path)).await.unwrap();
    gates.accept().await;
    let mut reload = req(&base, &path);
    reload.cache = CacheMode::Reload;
    let mut b = c.fetch_stream(reload).await.unwrap();
    assert_eq!(drain(&mut b).await, "hit 2");
    drop(a.body.next().await);
    drop(a);
    let r = c.fetch(req(&base, &path)).await.unwrap();
    assert!(r.from_cache);
    assert_eq!(r.body, b"hit 2");
    assert_eq!(hits(&log, &path), 2);
}

#[tokio::test]
async fn only_if_cached_and_no_store_modes_do_not_write() {
    let (c, base, log, _) = setup().await;
    let path = format!("/o?{FRESH}");
    // `only-if-cached` без записи — `CacheMiss`; `no-store`-режим не пишет.
    let mut miss = req(&base, &path);
    miss.cache = CacheMode::OnlyIfCached;
    assert!(c.fetch_stream(miss).await.is_err());
    let mut ns = req(&base, &path);
    ns.cache = CacheMode::NoStore;
    let mut s = c.fetch_stream(ns).await.unwrap();
    assert_eq!(drain(&mut s).await, "hit 1");
    let mut miss = req(&base, &path);
    miss.cache = CacheMode::OnlyIfCached;
    assert!(c.fetch_stream(miss).await.is_err());
    assert_eq!(hits(&log, &path), 1);
}
