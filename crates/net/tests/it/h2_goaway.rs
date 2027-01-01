//! GOAWAY клиента HTTP/2 как в Chrome 157: `SpdySession::DoDrainSession`
//! (net/spdy/spdy_session.cc:2723-2740) шлёт GOAWAY только при ошибке сессии —
//! с last_good_stream_id = 0 и кодом по `MapNetErrorToGoAwayStatus` (:547-563);
//! штатное закрытие (OK по окончании GOAWAY сервера, ERR_ABORTED/ERR_CONNECTION_CLOSED
//! простаивающей сессии) идёт без GOAWAY.
//! Сервер на сырых кадрах пишет всё, что прислал клиент, до закрытия соединения.

use crate::common;

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::oneshot,
};
use untra_net::{Client, FetchRequest};

/// Что сервер отвечает на HEADERS клиента.
#[derive(Clone, Copy)]
enum Reply {
    /// `:status: 200` с END_STREAM.
    Ok,
    /// `:status: 200` с END_STREAM, затем GOAWAY(NO_ERROR, last_stream_id = поток).
    OkThenGoAway,
    /// `:status: 200` без END_STREAM, затем GOAWAY(NO_ERROR, last_stream_id = поток),
    /// затем DATA "ok" с END_STREAM: GOAWAY приходит, пока поток в работе.
    GoAwayMidStream,
    /// `:status: 200` без END_STREAM, затем DATA на потоке 0 — ошибка соединения
    /// PROTOCOL_ERROR (RFC 9113 §6.1; у Chromium — SPDY_INVALID_STREAM_ID →
    /// ERR_HTTP2_PROTOCOL_ERROR, http2_frame_decoder_adapter.cc:363-367,
    /// spdy_session.cc:502-503).
    DataOnStreamZero,
}

/// Кадр клиента: тип, поток, тело.
type Frame = (u8, u32, Vec<u8>);

fn h2_frame(kind: u8, flags: u8, stream: u32, payload: &[u8]) -> Vec<u8> {
    let len = u32::try_from(payload.len()).unwrap().to_be_bytes();
    let mut f = vec![len[1], len[2], len[3], kind, flags];
    f.extend_from_slice(&stream.to_be_bytes());
    f.extend_from_slice(payload);
    f
}

/// Сервер h2 (TLS, ALPN h2) на одно соединение. Возвращает адрес, TLS, журнал кадров
/// клиента и сигнал закрытия соединения клиентом (EOF или ошибка чтения).
async fn h2_server(reply: Reply) -> (std::net::SocketAddr, common::Tls, Arc<Mutex<Vec<Frame>>>, oneshot::Receiver<()>) {
    let tls = common::tls();
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let acceptor = tls.acceptor.clone();
    let log = Arc::new(Mutex::new(Vec::new()));
    let (closed_tx, closed_rx) = oneshot::channel();
    let frames = log.clone();
    tokio::spawn(async move {
        let Ok((tcp, _)) = l.accept().await else { return };
        let Ok(mut io) = acceptor.accept(tcp).await else { return };
        let _ = io.write_all(&h2_frame(4, 0, 0, &[])).await;
        let mut preface = [0u8; 24];
        if io.read_exact(&mut preface).await.is_ok() {
            loop {
                let mut head = [0u8; 9];
                if io.read_exact(&mut head).await.is_err() {
                    break;
                }
                let len = usize::from(head[0]) << 16 | usize::from(head[1]) << 8 | usize::from(head[2]);
                let (kind, flags) = (head[3], head[4]);
                let stream = u32::from_be_bytes([head[5], head[6], head[7], head[8]]) & 0x7fff_ffff;
                let mut payload = vec![0u8; len];
                if io.read_exact(&mut payload).await.is_err() {
                    break;
                }
                frames.lock().unwrap().push((kind, stream, payload));
                let out = match kind {
                    4 if flags & 1 == 0 => h2_frame(4, 1, 0, &[]),
                    1 => match reply {
                        Reply::Ok => h2_frame(1, 0x5, stream, &[0x88]),
                        Reply::OkThenGoAway => {
                            let mut o = h2_frame(1, 0x5, stream, &[0x88]);
                            let mut p = stream.to_be_bytes().to_vec();
                            p.extend_from_slice(&0u32.to_be_bytes());
                            o.extend_from_slice(&h2_frame(7, 0, 0, &p));
                            o
                        }
                        Reply::GoAwayMidStream => {
                            let mut o = h2_frame(1, 0x4, stream, &[0x88]);
                            let mut p = stream.to_be_bytes().to_vec();
                            p.extend_from_slice(&0u32.to_be_bytes());
                            o.extend_from_slice(&h2_frame(7, 0, 0, &p));
                            o.extend_from_slice(&h2_frame(0, 0x1, stream, b"ok"));
                            o
                        }
                        Reply::DataOnStreamZero => {
                            let mut o = h2_frame(1, 0x4, stream, &[0x88]);
                            o.extend_from_slice(&h2_frame(0, 0, 0, b"x"));
                            o
                        }
                    },
                    _ => continue,
                };
                let _ = io.write_all(&out).await;
            }
        }
        let _ = closed_tx.send(());
    });
    (addr, tls, log, closed_rx)
}

fn client(addr: std::net::SocketAddr, tls: &common::Tls) -> Client {
    let resolve: untra_net::ResolveOverride = format!("a.test:{}:{}", addr.port(), addr.ip()).parse().unwrap();
    Client::builder(common::profile())
        .ca_pem(tls.ca_pem.clone().into_bytes())
        .allow_private(true)
        .resolve(resolve)
        .build()
        .unwrap()
}

fn request(addr: std::net::SocketAddr) -> FetchRequest {
    FetchRequest::navigate(format!("https://a.test:{}/", addr.port()))
}

/// GOAWAY клиента из журнала: (last_stream_id, код ошибки).
fn go_aways(log: &Mutex<Vec<Frame>>) -> Vec<(u32, u32)> {
    log.lock()
        .unwrap()
        .iter()
        .filter(|(kind, _, _)| *kind == 7)
        .map(|(_, _, p)| {
            let last = u32::from_be_bytes([p[0], p[1], p[2], p[3]]) & 0x7fff_ffff;
            (last, u32::from_be_bytes([p[4], p[5], p[6], p[7]]))
        })
        .collect()
}

async fn wait_closed(closed: oneshot::Receiver<()>) {
    tokio::time::timeout(Duration::from_secs(10), closed)
        .await
        .expect("клиент закрыл соединение")
        .unwrap();
}

/// Клиент удалён — сессия закрывается без GOAWAY (ERR_ABORTED/ERR_CONNECTION_CLOSED
/// простаивающей сессии, spdy_session.cc:1583, :2728-2733).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_drop_closes_without_goaway() {
    let (addr, tls, log, closed) = h2_server(Reply::Ok).await;
    let c = client(addr, &tls);
    assert_eq!(c.fetch(request(addr)).await.expect("ответ").status, 200);
    drop(c);
    wait_closed(closed).await;
    assert!(log.lock().unwrap().iter().any(|(kind, _, _)| *kind == 1), "запрос дошёл");
    assert_eq!(go_aways(&log), [], "штатное закрытие без GOAWAY");
}

/// GOAWAY сервера, потоков не осталось — сессия простаивает и закрывается без GOAWAY
/// (OnGoAway → MaybeFinishGoingAway → DoDrainSession(OK), spdy_session.cc:2982, :1416-1420).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_idle_after_server_goaway_closes_without_goaway() {
    let (addr, tls, log, closed) = h2_server(Reply::OkThenGoAway).await;
    let c = client(addr, &tls);
    assert_eq!(c.fetch(request(addr)).await.expect("ответ").status, 200);
    wait_closed(closed).await;
    assert_eq!(go_aways(&log), [], "штатное закрытие без GOAWAY");
    drop(c);
}

/// GOAWAY сервера, пока поток в работе: поток с id ≤ last_stream_id завершается
/// (StartGoingAway закрывает только потоки выше last_good_stream_id, spdy_session.cc:1390-1400),
/// затем сессия закрывается без GOAWAY (MaybeFinishGoingAway → DoDrainSession(OK), :1416-1420).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_goaway_mid_stream_finishes_stream_without_goaway() {
    let (addr, tls, log, closed) = h2_server(Reply::GoAwayMidStream).await;
    let c = client(addr, &tls);
    let resp = c.fetch(request(addr)).await.expect("поток не выше last_stream_id завершается");
    assert_eq!((resp.status, resp.body.as_slice()), (200, &b"ok"[..]));
    wait_closed(closed).await;
    assert_eq!(go_aways(&log), [], "штатное закрытие без GOAWAY");
    drop(c);
}

/// Ошибка протокола — GOAWAY(last_stream_id = 0, PROTOCOL_ERROR) и закрытие
/// (spdy_session.cc:2735-2737, MapNetErrorToGoAwayStatus :551-552).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn h2_protocol_error_sends_goaway_with_zero_last_stream() {
    let (addr, tls, log, closed) = h2_server(Reply::DataOnStreamZero).await;
    let c = client(addr, &tls);
    let _ = c.fetch(request(addr)).await;
    wait_closed(closed).await;
    assert_eq!(go_aways(&log), [(0, 1)], "один GOAWAY(0, PROTOCOL_ERROR)");
    drop(c);
}
