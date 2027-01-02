//! Один сетевой запрос на ключ кэша: параллельные запросы одного ключа ждут
//! первый (`HttpCache::ActiveEntry`), затем берут запись или идут сами.
//!
//! Сервер на 127.0.0.1: `s` — статус, `h=имя:значение` — заголовки ответа,
//! `g` — ответ по сигналу теста: сервер сообщает «запрос принят» (`Gates::accepted`) и ждёт
//! разрешения (`Gates::release`); тело `hit N` — номер обращения к пути. Время нигде не меряется.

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
    CacheMode, Client, Credentials, Destination, FetchRequest, FetchResponse, RedirectMode, ReferrerPolicy,
    RequestMode, RequestSource, ResolveOverride, Subresource,
};

type Log = Arc<Mutex<Vec<String>>>;

struct Gates {
    accepted: Semaphore,
    release: Semaphore,
}

impl Gates {
    /// Ждёт следующий принятый запрос (с пределом: зависание — провал теста).
    async fn accept(&self) {
        tokio::time::timeout(Duration::from_secs(10), self.accepted.acquire())
            .await
            .expect("запрос не дошёл до сервера")
            .unwrap()
            .forget();
    }

    fn release(&self, n: usize) {
        self.release.add_permits(n);
    }
}

async fn server() -> (SocketAddr, Log, Arc<Gates>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let log: Log = Arc::default();
    let gates = Arc::new(Gates { accepted: Semaphore::new(0), release: Semaphore::new(0) });
    let shared = log.clone();
    let g = gates.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut tcp, _)) = l.accept().await else { return };
            let log = shared.clone();
            let gates = g.clone();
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
                    log.push(head.clone());
                    log.iter().filter(|h| h.split(' ').nth(1) == Some(&target)).count()
                };
                let url = url::Url::parse(&format!("http://x{target}")).unwrap();
                let mut status = 200;
                let mut headers = String::new();
                let mut gated = false;
                for (k, v) in url.query_pairs() {
                    match &*k {
                        "s" => status = v.parse().unwrap(),
                        "g" => gated = true,
                        // Держать только обращение с этим номером.
                        "gn" => gated |= v.parse::<usize>().unwrap() == n,
                        "h" => {
                            // `N/имя:значение` — заголовок только у обращения N.
                            let (only, v) = match v.split_once('/') {
                                Some((p, rest)) if p.parse::<usize>().is_ok() => (p.parse::<usize>().ok(), rest),
                                _ => (None, &*v),
                            };
                            if only.is_none_or(|o| o == n) {
                                let (name, value) = v.split_once(':').unwrap();
                                headers.push_str(&format!("{name}: {value}\r\n"));
                            }
                        }
                        _ => {}
                    }
                }
                if gated {
                    gates.accepted.add_permits(1);
                    gates.release.acquire().await.unwrap().forget();
                }
                let body = format!("hit {n}");
                let r = format!(
                    "HTTP/1.1 {status} OK\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = tcp.write_all(r.as_bytes()).await;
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
        .cache_size(untra_net::CACHE_MEMORY_BYTES)
        .resolve(r)
        .build()
        .unwrap();
    (c, format!("http://a.test:{}", addr.port()), log, gates)
}

fn hits(log: &Log, path: &str) -> usize {
    log.lock().unwrap().iter().filter(|h| h.split(' ').nth(1) == Some(path)).count()
}

/// Подресурс документа `doc` с режимом запроса `mode`; кадр верхнего уровня — `top`.
fn res(url: &str, doc: &str, top: &str, mode: RequestMode, credentials: Credentials) -> FetchRequest {
    let d = url::Url::parse(doc).unwrap();
    let mut req = FetchRequest::subresource(
        url,
        Subresource {
            destination: Destination::Empty,
            mode,
            credentials,
            initiator: d.origin().ascii_serialization(),
            referrer: Some(doc.to_string()),
            referrer_policy: ReferrerPolicy::StrictOriginWhenCrossOrigin,
            async_or_defer: false,
            synchronous: false,
            headers: Vec::new(),
            redirect: RedirectMode::Follow,
            source: RequestSource::Fetch,
            use_cors_preflight: false,
        },
    );
    req.top_frame = Some(top.to_string());
    req
}

fn text(r: &FetchResponse) -> &str {
    std::str::from_utf8(&r.body).unwrap()
}

/// Два запроса разных режимов (no-cors с учётными данными и cors без), один ключ.
fn pair(base: &str, path: &str) -> (FetchRequest, FetchRequest) {
    let url = format!("{base}{path}");
    let doc = format!("{base}/");
    (
        res(&url, &doc, base, RequestMode::NoCors, Credentials::Include),
        res(&url, &doc, base, RequestMode::Cors, Credentials::SameOrigin),
    )
}

/// Оба запроса сразу; когда первый принят сервером, все ответы отпускаются.
/// Что второй ждал в очереди, а не обогнал первого, видно по `hits` и `from_cache`.
async fn both(c: &Client, gates: &Gates, a: FetchRequest, b: FetchRequest) -> (FetchResponse, FetchResponse) {
    let release = async {
        gates.accept().await;
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
        gates.release(8);
    };
    let (ra, rb, ()) = tokio::time::timeout(Duration::from_secs(20), async { tokio::join!(c.fetch(a), c.fetch(b), release) })
        .await
        .expect("запросы зависли");
    (ra.unwrap(), rb.unwrap())
}

#[tokio::test]
async fn concurrent_requests_share_one_network_request() {
    let (c, base, log, gates) = setup().await;
    let path = "/f?g=1&h=cache-control:max-age%3D60";
    let (a, b) = pair(&base, path);
    let second_done = std::sync::atomic::AtomicBool::new(false);
    let second = async {
        let r = c.fetch(b).await;
        second_done.store(true, std::sync::atomic::Ordering::SeqCst);
        r
    };
    let driver = async {
        gates.accept().await;
        // Второй запрос начат, первый держится сервером: на сервере одно обращение,
        // второй ответа не получил.
        for _ in 0..16 {
            tokio::task::yield_now().await;
        }
        assert_eq!(hits(&log, path), 1);
        assert!(!second_done.load(std::sync::atomic::Ordering::SeqCst));
        gates.release(1);
    };
    let (ra, rb, ()) = tokio::time::timeout(Duration::from_secs(20), async { tokio::join!(c.fetch(a), second, driver) })
        .await
        .expect("запросы зависли");
    let (ra, rb) = (ra.unwrap(), rb.unwrap());
    assert_eq!(hits(&log, path), 1);
    assert_eq!(ra.from_cache as u8 + rb.from_cache as u8, 1);
    assert_eq!(text(&ra), text(&rb));
}

#[tokio::test]
async fn vary_mismatch_gives_second_request() {
    // Ключ один, но `Vary: Origin` не совпал с запросом, пришедшим следом
    // (в нём `Origin` есть): запись не годится, второй идёт в сеть сам.
    let (c, base, log, gates) = setup().await;
    let path = "/v?g=1&h=cache-control:max-age%3D60&h=vary:Origin&h=access-control-allow-origin:*";
    let url = format!("{base}{path}");
    let first = res(&url, &format!("{base}/"), &base, RequestMode::NoCors, Credentials::Include);
    let second = res(&url, "http://b.test/", &base, RequestMode::Cors, Credentials::SameOrigin);
    both(&c, &gates, first, second).await;
    assert_eq!(hits(&log, path), 2);
}

#[tokio::test]
async fn uncacheable_first_response_sends_waiters_to_network() {
    let (c, base, log, gates) = setup().await;
    let path = "/n?g=1&h=cache-control:no-store";
    let (a, b) = pair(&base, path);
    let (ra, rb) = both(&c, &gates, a, b).await;
    assert!(!ra.from_cache && !rb.from_cache);
    assert_eq!(hits(&log, path), 2);
}

#[tokio::test]
async fn several_waiters_after_uncacheable_response_go_one_by_one() {
    // Ждавшие после некешируемого ответа снова встают в очередь: один идёт в
    // сеть, остальные за ним (`ProcessEntryFailure`, `ERR_CACHE_RACE`).
    let (c, base, log, gates) = setup().await;
    let path = "/q?g=1&h=cache-control:no-store";
    let (a, b) = pair(&base, path);
    let reqs = [a, b, pair(&base, path).0, pair(&base, path).1];
    let driver = async {
        for k in 1..=4 {
            gates.accept().await;
            // Принят ровно k-й запрос: остальные ждут его конца.
            for _ in 0..8 {
                tokio::task::yield_now().await;
            }
            assert_eq!(hits(&log, path), k);
            gates.release(1);
        }
    };
    let all = futures_join(&c, reqs);
    let (rs, ()) = tokio::time::timeout(Duration::from_secs(20), async { tokio::join!(all, driver) })
        .await
        .expect("запросы зависли");
    assert!(rs.iter().all(|r| !r.from_cache));
    assert_eq!(hits(&log, path), 4);
}

async fn futures_join(c: &Client, reqs: [FetchRequest; 4]) -> Vec<FetchResponse> {
    let [a, b, d, e] = reqs;
    let (a, b, d, e) = tokio::join!(c.fetch(a), c.fetch(b), c.fetch(d), c.fetch(e));
    vec![a.unwrap(), b.unwrap(), d.unwrap(), e.unwrap()]
}

#[tokio::test]
async fn different_partitions_do_not_wait() {
    let (c, base, log, gates) = setup().await;
    let path = "/p?g=1&h=cache-control:max-age%3D60";
    let url = format!("{base}{path}");
    let doc = format!("{base}/");
    let a = res(&url, &doc, &base, RequestMode::Cors, Credentials::SameOrigin);
    let b = res(&url, &doc, "http://b.test", RequestMode::Cors, Credentials::SameOrigin);
    // Оба запроса дошли до сервера, пока ни один не отпущен: друг друга не ждут.
    let driver = async {
        gates.accept().await;
        gates.accept().await;
        gates.release(2);
    };
    let (ra, rb, ()) = tokio::time::timeout(Duration::from_secs(20), async { tokio::join!(c.fetch(a), c.fetch(b), driver) })
        .await
        .expect("запросы разных ключей ждали друг друга");
    ra.unwrap();
    rb.unwrap();
    assert_eq!(hits(&log, path), 2);
}

#[tokio::test]
async fn reload_does_not_wait_for_running_request() {
    // `cache: reload` (режим `WRITE`) не ждёт идущего: запись реестра вытесняется
    // (`DoInitEntry` -> `DoomEntry`).
    let (c, base, log, gates) = setup().await;
    let path = "/w?g=1&h=cache-control:max-age%3D60";
    let (a, mut b) = pair(&base, path);
    b.cache = CacheMode::Reload;
    let driver = async {
        gates.accept().await;
        // Первый ещё не отпущен — второй обязан дойти до сервера сам.
        gates.accept().await;
        gates.release(2);
    };
    let (ra, rb, ()) = tokio::time::timeout(Duration::from_secs(20), async { tokio::join!(c.fetch(a), c.fetch(b), driver) })
        .await
        .expect("reload ждал идущий запрос");
    ra.unwrap();
    rb.unwrap();
    assert_eq!(hits(&log, path), 2);
}

#[tokio::test]
async fn no_store_mode_bypasses_the_queue() {
    let (c, base, log, gates) = setup().await;
    let path = "/s?g=1&h=cache-control:max-age%3D60";
    let (mut a, mut b) = pair(&base, path);
    a.cache = CacheMode::NoStore;
    b.cache = CacheMode::NoStore;
    let driver = async {
        gates.accept().await;
        gates.accept().await;
        gates.release(2);
    };
    let (ra, rb, ()) = tokio::time::timeout(Duration::from_secs(20), async { tokio::join!(c.fetch(a), c.fetch(b), driver) })
        .await
        .expect("NoStore ждал очередь");
    ra.unwrap();
    rb.unwrap();
    assert_eq!(hits(&log, path), 2);
}

#[tokio::test]
async fn cancelled_first_request_does_not_hang_waiter() {
    let (c, base, log, gates) = setup().await;
    let path = "/c?g=1&h=cache-control:max-age%3D60";
    let (a, b) = pair(&base, path);
    let go = tokio::sync::Notify::new();
    let first = async {
        let mut first = Box::pin(c.fetch(a));
        tokio::select! {
            _ = &mut first => panic!("первый должен ждать сигнала сервера"),
            () = gates.accept() => {}
        }
        // Первый принят сервером и держит ключ: второй может вставать в очередь.
        go.notify_one();
        for _ in 0..16 {
            tokio::task::yield_now().await;
        }
        drop(first);
        gates.release(8);
    };
    let second = async {
        go.notified().await;
        c.fetch(b).await
    };
    let ((), r) = tokio::time::timeout(Duration::from_secs(20), async { tokio::join!(first, second) })
        .await
        .expect("ждущий завис");
    let r = r.unwrap();
    assert!(!r.from_cache);
    assert_eq!(hits(&log, path), 2);
}

#[tokio::test]
async fn unrevalidatable_stale_response_makes_second_fetch_again() {
    // Нет `ETag`/`Last-Modified`, `max-age=0`: запись нужна, но проверить её нечем.
    let (c, base, log, gates) = setup().await;
    let path = "/z?g=1&h=cache-control:max-age%3D0";
    let (a, b) = pair(&base, path);
    let (ra, rb) = both(&c, &gates, a, b).await;
    assert!(!ra.from_cache && !rb.from_cache);
    assert_eq!(hits(&log, path), 2);
}

#[tokio::test]
async fn displaced_get_does_not_overwrite_newer_reload() {
    // GET идёт; `reload` завершился и записан; GET дочитал позже — его старый
    // ответ под ключ не попадает (запись doomed).
    let (c, base, log, gates) = setup().await;
    let path = "/o?gn=1&h=cache-control:max-age%3D60";
    let url = format!("{base}{path}");
    let doc = format!("{base}/");
    let get = || res(&url, &doc, &base, RequestMode::Cors, Credentials::SameOrigin);
    let mut reload = get();
    reload.cache = CacheMode::Reload;
    let driver = async {
        gates.accept().await;
        let r = c.fetch(reload).await.unwrap();
        gates.release(1);
        r
    };
    let (ra, rb) = tokio::time::timeout(Duration::from_secs(20), async { tokio::join!(c.fetch(get()), driver) })
        .await
        .expect("зависли");
    assert_eq!((text(&ra.unwrap()), text(&rb)), ("hit 1", "hit 2"));
    let third = c.fetch(get()).await.unwrap();
    assert!(third.from_cache);
    assert_eq!(text(&third), "hit 2");
    assert_eq!(hits(&log, path), 2);
}

#[tokio::test]
async fn waiter_of_displaced_get_gets_its_response() {
    // Второй GET стоял за первым; `reload` с `no-store` вытеснил первого. Ждавший
    // получает ответ первого (его doomed-запись), серверу — ровно 2 запроса.
    let (c, base, log, gates) = setup().await;
    let path = "/d?gn=1&h=cache-control:max-age%3D60&h=2/cache-control:no-store";
    let url = format!("{base}{path}");
    let doc = format!("{base}/");
    let get = || res(&url, &doc, &base, RequestMode::Cors, Credentials::SameOrigin);
    let mut reload = get();
    reload.cache = CacheMode::Reload;
    let go = tokio::sync::Notify::new();
    let waiter = async {
        go.notified().await;
        c.fetch(get()).await
    };
    let driver = async {
        gates.accept().await;
        go.notify_one();
        for _ in 0..16 {
            tokio::task::yield_now().await;
        }
        assert_eq!(hits(&log, path), 1, "второй GET должен стоять в очереди");
        let r = c.fetch(reload).await.unwrap();
        gates.release(1);
        r
    };
    let (ra, rw, rr) = tokio::time::timeout(Duration::from_secs(20), async { tokio::join!(c.fetch(get()), waiter, driver) })
        .await
        .expect("зависли");
    let (ra, rw) = (ra.unwrap(), rw.unwrap());
    assert_eq!(text(&ra), "hit 1");
    assert_eq!(text(&rw), "hit 1");
    assert!(rw.from_cache);
    assert_eq!(text(&rr), "hit 2");
    assert_eq!(hits(&log, path), 2);
}
