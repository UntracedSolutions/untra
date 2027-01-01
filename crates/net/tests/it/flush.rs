//! `Client::flush_cookies`: запись cookies.json по запросу, без диска — пустой успех;
//! отказ записи после запроса его результата не меняет.

use crate::common::profile;

use tokio::{io::{AsyncReadExt, AsyncWriteExt}, net::TcpListener};
use untra_net::{Client, FetchRequest};

async fn set_cookie_server() -> u16 {
    server(b"HTTP/1.1 200 OK\r\nSet-Cookie: flushed=yes; Path=/; Max-Age=3600\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await
}

async fn plain_server() -> u16 {
    server(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await
}

async fn server(reply: &'static [u8]) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok((mut tcp, _)) = l.accept().await else { return };
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let _ = tcp.read(&mut buf).await;
                let _ = tcp.write_all(reply).await;
            });
        }
    });
    port
}

#[tokio::test]
async fn flush_writes_file_without_client() {
    let port = set_cookie_server().await;
    let dir = tempfile::tempdir().unwrap();
    let c = Client::builder(profile()).allow_private(true).session_dir(dir.path()).build().unwrap();
    c.fetch(FetchRequest::navigate(format!("http://127.0.0.1:{port}/"))).await.unwrap();
    let file = dir.path().join("cookies.json");
    let _ = std::fs::remove_file(&file);
    c.flush_cookies().unwrap();
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("flushed") && text.contains("yes"), "{text}");
    let parts = std::fs::read_dir(dir.path()).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().ends_with(".part")).count();
    assert_eq!(parts, 0);
}

#[tokio::test]
async fn flush_without_disk_is_ok() {
    let port = set_cookie_server().await;
    let c = Client::builder(profile()).allow_private(true).build().unwrap();
    assert!(!c.cookies_persistent());
    c.fetch(FetchRequest::navigate(format!("http://127.0.0.1:{port}/"))).await.unwrap();
    c.flush_cookies().unwrap();
}

/// Изменение через хранилище, взятое до чужой записи: запись снимает только то, что в неё вошло, и
/// следующий запрос пишет остальное.
#[tokio::test]
async fn change_after_a_save_is_written_by_the_next_request() {
    let plain = plain_server().await;
    let dir = tempfile::tempdir().unwrap();
    let c = Client::builder(profile()).allow_private(true).session_dir(dir.path()).build().unwrap();
    let file = dir.path().join("cookies.json");
    let page = format!("http://127.0.0.1:{plain}/");
    let jar = c.cookies();
    c.fetch(FetchRequest::navigate(page.clone())).await.unwrap();
    for name in ["first", "second"] {
        jar.set_cookie(&format!("{name}=1; Max-Age=3600"), &untra_url::Url::parse(&page));
        c.fetch(FetchRequest::navigate(page.clone())).await.unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains(name), "{name}: {text}");
    }
    jar.clear();
    c.fetch(FetchRequest::navigate(page)).await.unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap().trim(), "[]");
}

/// Диск не принимает cookies: оба запроса успешны, отказ виден в `cookies_error` и у явной
/// записи; диск вернулся — следующий запрос без `Set-Cookie` дописывает накопленное.
#[tokio::test]
async fn failed_write_does_not_fail_requests() {
    let port = set_cookie_server().await;
    let plain = plain_server().await;
    let dir = tempfile::tempdir().unwrap();
    let c = Client::builder(profile()).allow_private(true).session_dir(dir.path()).build().unwrap();
    // Каталог на месте файла: `rename` не удаётся и у root.
    let file = dir.path().join("cookies.json");
    std::fs::create_dir(&file).unwrap();
    std::fs::write(file.join("x"), "").unwrap();
    assert_eq!(c.cookies_error(), None);
    let set = c.fetch(FetchRequest::navigate(format!("http://127.0.0.1:{port}/"))).await.unwrap();
    assert_eq!(set.status, 200);
    let next = c.fetch(FetchRequest::navigate(format!("http://127.0.0.1:{plain}/"))).await.unwrap();
    assert_eq!(next.status, 200);
    let stream = c.fetch_stream(FetchRequest::navigate(format!("http://127.0.0.1:{plain}/"))).await.unwrap();
    assert_eq!(stream.status, 200);
    assert!(c.cookies_error().is_some_and(|e| e.contains("cookies.json")), "{:?}", c.cookies_error());
    assert!(c.flush_cookies().is_err());

    std::fs::remove_file(file.join("x")).unwrap();
    std::fs::remove_dir(&file).unwrap();
    c.fetch(FetchRequest::navigate(format!("http://127.0.0.1:{plain}/"))).await.unwrap();
    assert!(std::fs::read_to_string(&file).unwrap().contains("flushed"));
    assert_eq!(c.cookies_error(), None);
}

/// Изменение во время чужой записи — снимок уже снят, файл ещё не на месте — остаётся несохранённым, и
/// его пишет следующий запрос.
#[tokio::test]
async fn change_during_a_save_is_written_by_the_next_request() {
    let plain = plain_server().await;
    let dir = tempfile::tempdir().unwrap();
    let c = Client::builder(profile()).allow_private(true).session_dir(dir.path()).build().unwrap();
    let page = format!("http://127.0.0.1:{plain}/");
    let url = untra_url::Url::parse(&page);
    let jar = c.cookies();
    let saving = || {
        let names = std::fs::read_dir(dir.path()).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned());
        names.into_iter().any(|n| n.starts_with(".cookies-") || n.ends_with(".part"))
    };
    for round in 0..20 {
        jar.set_cookie(&format!("before{round}=1; Max-Age=3600"), &url);
        std::thread::scope(|s| {
            let save = s.spawn(|| c.flush_cookies().unwrap());
            while !saving() && !save.is_finished() {
                std::hint::spin_loop();
            }
            jar.set_cookie(&format!("during{round}=1; Max-Age=3600"), &url);
        });
        c.fetch(FetchRequest::navigate(page.clone())).await.unwrap();
        let text = std::fs::read_to_string(dir.path().join("cookies.json")).unwrap();
        assert!(text.contains(&format!("\"during{round}\"")), "{round}: {text}");
    }
}
