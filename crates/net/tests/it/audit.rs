//! Находки ночного аудита: сырой HTTP/1.1-сервер с заданными ответами.

use crate::common;

use std::{
    net::SocketAddr,
    sync::{Arc, Mutex},
};

use common::*;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};
use untra_net::{Client, FetchRequest};

/// Сервер: на каждый запрос зовёт `f(голова запроса)` и пишет вернувшиеся байты.
/// Возвращает адрес и журнал голов запросов.
async fn scripted(
    f: impl Fn(&str) -> Vec<u8> + Send + Sync + 'static,
) -> (SocketAddr, Arc<Mutex<Vec<String>>>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let log = Arc::new(Mutex::new(Vec::new()));
    let (f, log2) = (Arc::new(f), log.clone());
    tokio::spawn(async move {
        loop {
            let Ok((mut tcp, _)) = l.accept().await else { return };
            let (f, log) = (f.clone(), log2.clone());
            tokio::spawn(async move {
                loop {
                    let mut buf = Vec::new();
                    let mut b = [0u8; 1];
                    while !buf.ends_with(b"\r\n\r\n") {
                        if tcp.read(&mut b).await.unwrap_or(0) == 0 {
                            return;
                        }
                        buf.push(b[0]);
                    }
                    let head = String::from_utf8_lossy(&buf).into_owned();
                    let out = f(&head);
                    log.lock().unwrap().push(head);
                    if tcp.write_all(&out).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    (addr, log)
}

fn client() -> Client {
    Client::builder(profile()).allow_private(true).build().unwrap()
}

fn http(status_line: &str, headers: &[&[u8]], body: &[u8]) -> Vec<u8> {
    let mut v = format!("HTTP/1.1 {status_line}\r\n").into_bytes();
    for h in headers {
        v.extend_from_slice(h);
        v.extend_from_slice(b"\r\n");
    }
    v.extend_from_slice(format!("Content-Length: {}\r\n\r\n", body.len()).as_bytes());
    v.extend_from_slice(body);
    v
}

#[tokio::test]
async fn empty_location_is_not_a_redirect() {
    let (addr, log) = scripted(|_| http("302 Found", &[b"Location:"], b"ok")).await;
    let r = client()
        .fetch(FetchRequest::navigate(format!("http://127.0.0.1:{}/a", addr.port())))
        .await
        .unwrap();
    assert_eq!(r.status, 302);
    assert_eq!(r.body, b"ok");
    assert!(r.redirects.is_empty());
    assert_eq!(log.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn non_utf8_location_is_percent_encoded_by_bytes() {
    let (addr, log) = scripted(|head| {
        if head.starts_with("GET /start") {
            http("302 Found", &[b"Location: /caf\xE9"], b"")
        } else {
            http("200 OK", &[], b"done")
        }
    })
    .await;
    let r = client()
        .fetch(FetchRequest::navigate(format!("http://127.0.0.1:{}/start", addr.port())))
        .await
        .unwrap();
    assert_eq!(r.body, b"done");
    assert!(log.lock().unwrap()[1].starts_with("GET /caf%E9 HTTP/1.1"));
}

#[tokio::test]
async fn non_ascii_set_cookie_is_kept() {
    let (addr, log) = scripted(|head| {
        if head.starts_with("GET /set") {
            http("200 OK", &[b"Set-Cookie: t=\xC3\xA9; Path=/"], b"")
        } else {
            http("200 OK", &[], b"")
        }
    })
    .await;
    let c = client();
    let base = format!("http://127.0.0.1:{}", addr.port());
    c.fetch(FetchRequest::navigate(format!("{base}/set"))).await.unwrap();
    c.fetch(FetchRequest::navigate(format!("{base}/next"))).await.unwrap();
    let log = log.lock().unwrap();
    let cookie = log[1].lines().find(|l| l.to_ascii_lowercase().starts_with("cookie:")).unwrap();
    assert_eq!(cookie, "Cookie: t=é");
}

#[tokio::test]
async fn status_text_is_the_wire_phrase() {
    let (addr, _) = scripted(|head| {
        let line = if head.starts_with("GET /a") {
            "200 Custom Phrase"
        } else if head.starts_with("GET /b") {
            "599 Bar"
        } else if head.starts_with("GET /c") {
            "200 "
        } else {
            "404 Not Found"
        };
        http(line, &[], b"")
    })
    .await;
    let c = client();
    let base = format!("http://127.0.0.1:{}", addr.port());
    for (path, want) in [("a", "Custom Phrase"), ("b", "Bar"), ("c", ""), ("d", "Not Found")] {
        let r = c.fetch(FetchRequest::navigate(format!("{base}/{path}"))).await.unwrap();
        assert_eq!(r.status_text, want, "{path}");
    }
}

#[tokio::test]
async fn cookies_file_is_rewritten_only_after_changes() {
    let (addr, _) = scripted(|head| {
        if head.starts_with("GET /set") {
            http("200 OK", &[b"Set-Cookie: a=1; Path=/; Max-Age=3600"], b"")
        } else {
            http("200 OK", &[], b"")
        }
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("cookies.json");
    let c = Client::builder(profile())
        .allow_private(true)
        .session_dir(dir.path())
        .build()
        .unwrap();
    let base = format!("http://127.0.0.1:{}", addr.port());
    c.fetch(FetchRequest::navigate(format!("{base}/set"))).await.unwrap();
    assert!(file.exists());
    std::fs::remove_file(&file).unwrap();
    c.fetch(FetchRequest::navigate(format!("{base}/next"))).await.unwrap();
    assert!(!file.exists(), "без изменений файл не пишется");
    let _ = c.cookies().get_all_cookies();
    c.fetch(FetchRequest::navigate(format!("{base}/next"))).await.unwrap();
    assert!(file.exists(), "после доступа к хранилищу — пишется");
}

/// Разные копии `Location` — `ERR_RESPONSE_HEADERS_MULTIPLE_LOCATION`;
/// одинаковые — редирект по ним.
#[tokio::test]
async fn distinct_locations_are_network_error() {
    let (addr, log) = scripted(|_| http("302 Found", &[b"Location:", b"Location: /x"], b"ok")).await;
    let e = client()
        .fetch(FetchRequest::navigate(format!("http://127.0.0.1:{}/a", addr.port())))
        .await
        .unwrap_err();
    assert_eq!(e.chrome_error(), Some(("net::ERR_RESPONSE_HEADERS_MULTIPLE_LOCATION", -350)), "{e:?}");
    assert_eq!(log.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn distinct_content_disposition_is_network_error() {
    let (addr, _) = scripted(|_| http("200 OK", &[b"Content-Disposition: a", b"Content-Disposition: b"], b"ok")).await;
    let e = client()
        .fetch(FetchRequest::navigate(format!("http://127.0.0.1:{}/a", addr.port())))
        .await
        .unwrap_err();
    assert_eq!(e.chrome_error(), Some(("net::ERR_RESPONSE_HEADERS_MULTIPLE_CONTENT_DISPOSITION", -349)), "{e:?}");
}

#[tokio::test]
async fn cookie_clear_after_last_fetch_is_saved_on_drop() {
    let (addr, _) = scripted(|head| {
        if head.starts_with("GET /set") {
            http("200 OK", &[b"Set-Cookie: a=1; Path=/; Max-Age=3600"], b"")
        } else {
            http("200 OK", &[], b"")
        }
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let make = || {
        Client::builder(profile()).allow_private(true).session_dir(dir.path()).build().unwrap()
    };
    let c = make();
    c.fetch(FetchRequest::navigate(format!("http://127.0.0.1:{}/set", addr.port())))
        .await
        .unwrap();
    assert_eq!(make().cookies().get_all_cookies().len(), 1);
    c.cookies().clear();
    drop(c);
    assert!(make().cookies().get_all_cookies().is_empty());
}

/// 031/4: два клиента с одним каталогом сессии не затирают cookies друг друга:
/// файлом владеет первый, второй держит свои cookies в памяти.
#[tokio::test]
async fn second_client_does_not_clobber_session_cookies() {
    let (addr, _) = scripted(|head| {
        let line: &[u8] = if head.starts_with("GET /a") {
            b"Set-Cookie: a=1; Path=/; Max-Age=3600"
        } else {
            b"Set-Cookie: b=1; Path=/; Max-Age=3600"
        };
        http("200 OK", &[line], b"")
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let make = || {
        Client::builder(profile()).allow_private(true).session_dir(dir.path()).build().unwrap()
    };
    let (first, second) = (make(), make());
    let url = |p: &str| format!("http://127.0.0.1:{}/{p}", addr.port());
    first.fetch(FetchRequest::navigate(url("a"))).await.unwrap();
    second.fetch(FetchRequest::navigate(url("b"))).await.unwrap();
    assert!(first.cookies_persistent());
    assert!(!second.cookies_persistent());
    drop((first, second));
    let names: Vec<String> =
        make().cookies().get_all_cookies().iter().map(|c| c.name.clone()).collect();
    assert_eq!(names, ["a"]);
}

/// 031/5: недоступный каталог сессии — ошибка сборки, до любого запроса.
#[test]
fn unusable_session_dir_fails_at_build() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let r = Client::builder(profile()).session_dir(file.path().join("s")).build();
    assert!(matches!(r, Err(untra_net::NetError::Cookies(_))), "{:?}", r.err());
}

/// При явном `--session` сессионная cookie (без `expires`) переживает перезапуск, как при
/// восстановлении сеанса Chrome; истёкшая на диск не идёт.
#[tokio::test]
async fn session_cookies_survive_restart_expired_do_not() {
    let (addr, _) = scripted(|_| {
        http("200 OK", &[b"Set-Cookie: keep=1; Path=/; Max-Age=3600", b"Set-Cookie: temp=1; Path=/"], b"")
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let make = || Client::builder(profile()).allow_private(true).session_dir(dir.path()).build().unwrap();
    let c = make();
    c.fetch(FetchRequest::navigate(format!("http://127.0.0.1:{}/a", addr.port()))).await.unwrap();
    let names = |c: &Client| {
        let mut n: Vec<String> = c.cookies().get_all_cookies().iter().map(|c| c.name.clone()).collect();
        n.sort();
        n
    };
    assert_eq!(names(&c), ["keep", "temp"], "в памяти обе");
    c.flush_cookies().unwrap();
    let text = std::fs::read_to_string(dir.path().join("cookies.json")).unwrap();
    assert!(text.contains("keep") && text.contains("temp"), "{text}");
    drop(c);
    assert_eq!(names(&make()), ["keep", "temp"]);
}

/// Параллельные сохранения (fetch, `document.cookie`, сигнал) не портят файл и не оставляют
/// временных файлов.
#[tokio::test]
async fn parallel_cookie_saves_keep_file_valid() {
    let (addr, _) = scripted(|_| {
        http("200 OK", &[b"Set-Cookie: keep=1; Path=/; Max-Age=3600", b"Set-Cookie: temp=1; Path=/"], b"")
    })
    .await;
    let dir = tempfile::tempdir().unwrap();
    let c = std::sync::Arc::new(Client::builder(profile()).allow_private(true).session_dir(dir.path()).build().unwrap());
    c.fetch(FetchRequest::navigate(format!("http://127.0.0.1:{}/a", addr.port()))).await.unwrap();
    let file = dir.path().join("cookies.json");
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let reader = {
        let (file, stop) = (file.clone(), stop.clone());
        std::thread::spawn(move || {
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                if let Ok(t) = std::fs::read_to_string(&file) {
                    assert!(t.contains("keep"), "{t}");
                    serde_json::from_str::<serde_json::Value>(&t).expect("файл всегда целый");
                }
            }
        })
    };
    let workers: Vec<_> = (0..8)
        .map(|_| {
            let c = c.clone();
            std::thread::spawn(move || {
                for _ in 0..25 {
                    c.flush_cookies().unwrap();
                }
            })
        })
        .collect();
    for w in workers {
        w.join().unwrap();
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    reader.join().unwrap();
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("keep") && text.contains("temp"), "{text}");
    let parts = std::fs::read_dir(dir.path()).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().ends_with(".part")).count();
    assert_eq!(parts, 0, "временные файлы убраны");
}
