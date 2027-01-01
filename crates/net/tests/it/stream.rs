//! Потоковое тело: куски до конца ответа, отмена, противодавление.

use crate::common;

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use common::*;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::oneshot,
};
use untra_net::{Client, FetchRequest};

async fn read_head(s: &mut TcpStream) {
    let mut buf = Vec::new();
    let mut b = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") {
        if s.read(&mut b).await.unwrap() == 0 {
            return;
        }
        buf.push(b[0]);
    }
}

fn client() -> Client {
    Client::builder(profile()).allow_private(true).build().unwrap()
}

#[tokio::test]
async fn chunks_arrive_before_end_of_response() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let (go, wait) = oneshot::channel::<()>();
    tokio::spawn(async move {
        let (mut s, _) = l.accept().await.unwrap();
        read_head(&mut s).await;
        s.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\ntransfer-encoding: chunked\r\n\r\n5\r\nhello\r\n").await.unwrap();
        let _ = wait.await;
        s.write_all(b"5\r\nworld\r\n0\r\n\r\n").await.unwrap();
        let _ = s.shutdown().await;
    });
    let mut r = client()
        .fetch_stream(FetchRequest::navigate(format!("http://127.0.0.1:{}/", addr.port())))
        .await
        .unwrap();
    assert_eq!(r.status, 200);
    assert!(r.headers.iter().any(|(n, v)| n == "content-type" && v == "text/plain"));
    // Сервер ещё не закончил ответ, а первый кусок уже здесь.
    assert_eq!(r.body.next().await.unwrap().unwrap(), b"hello");
    go.send(()).unwrap();
    let mut rest = Vec::new();
    while let Some(c) = r.body.next().await {
        rest.extend(c.unwrap());
    }
    assert_eq!(rest, b"world");
}

#[tokio::test]
async fn dropping_receiver_closes_connection() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let closed = Arc::new(AtomicBool::new(false));
    let flag = closed.clone();
    tokio::spawn(async move {
        let (mut s, _) = l.accept().await.unwrap();
        read_head(&mut s).await;
        s.write_all(b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n").await.unwrap();
        let chunk = [b"400\r\n".as_slice(), &[b'x'; 0x400], b"\r\n"].concat();
        // Пишем, пока клиент не закроет соединение.
        while s.write_all(&chunk).await.is_ok() {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        flag.store(true, Ordering::SeqCst);
    });
    let mut r = client()
        .fetch_stream(FetchRequest::navigate(format!("http://127.0.0.1:{}/", addr.port())))
        .await
        .unwrap();
    assert!(r.body.next().await.unwrap().is_ok());
    r.body.cancel();
    for _ in 0..200 {
        if closed.load(Ordering::SeqCst) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("соединение не закрыто после сброса получателя");
}

#[tokio::test]
async fn backpressure_stops_reading_socket() {
    const TOTAL: usize = 256 << 20;
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let sent = Arc::new(AtomicUsize::new(0));
    let counter = sent.clone();
    tokio::spawn(async move {
        let (mut s, _) = l.accept().await.unwrap();
        read_head(&mut s).await;
        let head = format!("HTTP/1.1 200 OK\r\ncontent-length: {TOTAL}\r\n\r\n");
        s.write_all(head.as_bytes()).await.unwrap();
        let block = vec![b'y'; 64 << 10];
        let mut left = TOTAL;
        while left > 0 {
            let n = left.min(block.len());
            if s.write_all(&block[..n]).await.is_err() {
                return;
            }
            left -= n;
            counter.fetch_add(n, Ordering::SeqCst);
        }
    });
    let mut r = client()
        .fetch_stream(FetchRequest::navigate(format!("http://127.0.0.1:{}/", addr.port())))
        .await
        .unwrap();
    // Потребитель стоит: сервер упирается в полные буферы и не отдаёт всё тело.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let stalled = sent.load(Ordering::SeqCst);
    assert!(stalled < TOTAL / 2, "сервер записал {stalled} байт при стоящем потребителе");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(sent.load(Ordering::SeqCst), stalled, "чтение из сокета не остановлено");
    // Потребитель пошёл: приходит всё тело.
    let mut got = 0usize;
    while let Some(c) = r.body.next().await {
        got += c.unwrap().len();
    }
    assert_eq!(got, TOTAL);
}

#[tokio::test]
async fn limit_applies_to_stream() {
    let addr = http_server().await;
    let c = Client::builder(profile()).allow_private(true).max_body_bytes(4).build().unwrap();
    let mut r = c
        .fetch_stream(FetchRequest::navigate(format!("http://127.0.0.1:{}/echo", addr.port())))
        .await
        .unwrap();
    let mut err = None;
    while let Some(c) = r.body.next().await {
        if let Err(e) = c {
            err = Some(e);
        }
    }
    assert_eq!(err, Some(untra_net::NetError::BodyTooLarge(4)));
}

#[tokio::test]
async fn body_end_is_when_network_finished() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let (go, wait) = oneshot::channel::<()>();
    tokio::spawn(async move {
        let (mut s, _) = l.accept().await.unwrap();
        read_head(&mut s).await;
        s.write_all(b"HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n5\r\nhello\r\n").await.unwrap();
        let _ = wait.await;
        s.write_all(b"5\r\nworld\r\n0\r\n\r\n").await.unwrap();
        let _ = s.shutdown().await;
    });
    let mut r = client()
        .fetch_stream(FetchRequest::navigate(format!("http://127.0.0.1:{}/", addr.port())))
        .await
        .unwrap();
    let t = r.transfer.timing.clone().unwrap();
    assert_eq!(t.receive_body_end, -1.0, "на заголовках конца тела нет");
    assert_eq!(r.body.receive_body_end(), -1.0);
    assert_eq!(r.body.next().await.unwrap().unwrap(), b"hello");
    assert_eq!(r.body.receive_body_end(), -1.0, "тело не дочитано");
    // Момент до того, как сервер отправил последний кусок.
    let before_last = untra_net::time_ticks();
    go.send(()).unwrap();
    // Потребитель медлит: конец тела — факт сети, не выдачи.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let mut rest = Vec::new();
    while let Some(c) = r.body.next().await {
        rest.extend(c.unwrap());
    }
    assert_eq!(rest, b"world");
    let end = r.body.receive_body_end();
    assert!(end > t.receive_headers_end, "{end} {t:?}");
    assert!(t.request_time + end / 1000.0 >= before_last, "конец тела раньше отправки последнего куска");
    assert!(t.request_time + end / 1000.0 <= untra_net::time_ticks());
}
