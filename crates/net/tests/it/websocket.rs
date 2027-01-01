//! WebSocket через клиент: рукопожатие, эхо текста и двоичных сообщений, permessage-deflate,
//! закрытие с обеих сторон, соединение через прокси без прямого.

use crate::common::*;

use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress};
use sha1::{Digest, Sha1};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use untra_net::{Client, ResolveOverride, WebSocketRequest, WsCommand, WsConnection, WsEvent};

const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

fn base64(raw: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in raw.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= c.len() {
                out.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim().eq_ignore_ascii_case(name).then(|| v.trim())
    })
}

/// Принятые сервером рукопожатия (головы запросов) и сообщения клиента: текст, байты и
/// признак сжатия (RSV1).
#[derive(Default)]
struct Seen {
    heads: Vec<String>,
    messages: Vec<(u8, Vec<u8>, bool)>,
}

/// Эхо-сервер WebSocket (RFC 6455): подпротокол `chat`, если предложен; `permessage-deflate`,
/// если `deflate` и предложен. Текст `close-me` — закрытие сервером (4001 `bye`); Close
/// клиента — ответный Close с тем же телом.
async fn ws_server(deflate: bool) -> (SocketAddr, Arc<Mutex<Seen>>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let seen2 = seen.clone();
    tokio::spawn(async move {
        loop {
            let Ok((tcp, _)) = l.accept().await else { return };
            tokio::spawn(serve(tcp, deflate, seen2.clone()));
        }
    });
    (addr, seen)
}

async fn read_head(tcp: &mut TcpStream) -> String {
    let mut buf = Vec::new();
    let mut b = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") {
        if tcp.read(&mut b).await.unwrap_or(0) == 0 {
            break;
        }
        buf.push(b[0]);
    }
    String::from_utf8_lossy(&buf).into_owned()
}

/// Кадр клиента: FIN, RSV1, опкод, снятая маска.
async fn read_frame(tcp: &mut TcpStream) -> Option<(bool, bool, u8, Vec<u8>)> {
    let mut h = [0u8; 2];
    tcp.read_exact(&mut h).await.ok()?;
    assert_ne!(h[1] & 0x80, 0, "кадр клиента без маски");
    let len = match h[1] & 0x7F {
        126 => u64::from(tcp.read_u16().await.ok()?),
        127 => tcp.read_u64().await.ok()?,
        n => u64::from(n),
    };
    let mut mask = [0u8; 4];
    tcp.read_exact(&mut mask).await.ok()?;
    let mut p = vec![0u8; usize::try_from(len).unwrap()];
    tcp.read_exact(&mut p).await.ok()?;
    for (i, b) in p.iter_mut().enumerate() {
        *b ^= mask[i % 4];
    }
    Some((h[0] & 0x80 != 0, h[0] & 0x40 != 0, h[0] & 0x0F, p))
}

/// Кадр сервера (без маски, одним куском).
fn frame(opcode: u8, rsv1: bool, payload: &[u8]) -> Vec<u8> {
    let mut f = vec![0x80 | if rsv1 { 0x40 } else { 0 } | opcode];
    match payload.len() {
        n if n < 126 => f.push(n as u8),
        n if n <= 0xFFFF => {
            f.push(126);
            f.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            f.push(127);
            f.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    f.extend_from_slice(payload);
    f
}

/// Сообщение клиента: контекст распаковки — на всё соединение (клиент его не сбрасывает).
fn inflate(z: &mut Decompress, data: &[u8]) -> Vec<u8> {
    let mut input = data.to_vec();
    input.extend_from_slice(&[0, 0, 0xFF, 0xFF]);
    let mut out = Vec::with_capacity(1 << 16);
    let start = z.total_in();
    while z.total_in() - start < input.len() as u64 {
        let pos = (z.total_in() - start) as usize;
        if out.len() == out.capacity() {
            out.reserve(1 << 16);
        }
        z.decompress_vec(&input[pos..], &mut out, FlushDecompress::Sync).unwrap();
    }
    out
}

/// Сообщение сервера: свой контекст на сообщение, синхронный сброс, хвост `00 00 FF FF` снят
/// (RFC 7692 7.2.1).
fn deflate_message(data: &[u8]) -> Vec<u8> {
    let mut z = Compress::new(Compression::default(), false);
    let mut out = Vec::with_capacity(data.len() + 64);
    z.compress_vec(data, &mut out, FlushCompress::Sync).unwrap();
    assert_eq!(z.total_in(), data.len() as u64);
    assert!(out.ends_with(&[0, 0, 0xFF, 0xFF]));
    out.truncate(out.len() - 4);
    out
}

async fn serve(mut tcp: TcpStream, deflate: bool, seen: Arc<Mutex<Seen>>) {
    let head = read_head(&mut tcp).await;
    if head.is_empty() {
        return;
    }
    seen.lock().unwrap().heads.push(head.clone());
    let key = header(&head, "Sec-WebSocket-Key").unwrap_or_default();
    let mut h = Sha1::new();
    h.update(key.as_bytes());
    h.update(GUID.as_bytes());
    let mut resp = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n",
        base64(&h.finalize())
    );
    if header(&head, "Sec-WebSocket-Protocol").is_some_and(|p| p.split(',').any(|p| p.trim() == "chat")) {
        resp.push_str("Sec-WebSocket-Protocol: chat\r\n");
    }
    let deflate = deflate && header(&head, "Sec-WebSocket-Extensions").is_some_and(|e| e.contains("permessage-deflate"));
    if deflate {
        resp.push_str("Sec-WebSocket-Extensions: permessage-deflate\r\n");
    }
    if head.starts_with("GET /cookie") {
        resp.push_str("Set-Cookie: shaken=yes; Path=/; Max-Age=3600\r\n");
    }
    resp.push_str("\r\n");
    if head.starts_with("GET /cookie-refused") {
        resp = resp.replacen("101 Switching Protocols", "403 Forbidden", 1);
    }
    if tcp.write_all(resp.as_bytes()).await.is_err() {
        return;
    }
    let mut z = Decompress::new(false);
    // Сообщение из кадров продолжения.
    let mut message: Option<(u8, bool, Vec<u8>)> = None;
    while let Some((fin, rsv1, opcode, payload)) = read_frame(&mut tcp).await {
        match opcode {
            0x8 => {
                let _ = tcp.write_all(&frame(0x8, false, &payload)).await;
                return;
            }
            0x9 => {
                let _ = tcp.write_all(&frame(0xA, false, &payload)).await;
                continue;
            }
            0xA => continue,
            0x0 => message.as_mut().expect("продолжение без начала").2.extend_from_slice(&payload),
            op => message = Some((op, rsv1, payload)),
        }
        if !fin {
            continue;
        }
        let (op, compressed, data) = message.take().unwrap();
        let data = if compressed { inflate(&mut z, &data) } else { data };
        seen.lock().unwrap().messages.push((op, data.clone(), compressed));
        if op == 0x1 && data == b"close-me" {
            let mut body = 4001u16.to_be_bytes().to_vec();
            body.extend_from_slice(b"bye");
            let _ = tcp.write_all(&frame(0x8, false, &body)).await;
            // Ответный Close клиента — и конец.
            while let Some((_, _, op, _)) = read_frame(&mut tcp).await {
                if op == 0x8 {
                    break;
                }
            }
            return;
        }
        let out = if deflate { frame(op, true, &deflate_message(&data)) } else { frame(op, false, &data) };
        if tcp.write_all(&out).await.is_err() {
            return;
        }
    }
}

fn request(url: String, protocols: &[&str]) -> WebSocketRequest {
    WebSocketRequest {
        url,
        origin: "http://site.test".into(),
        top_frame: Some("http://site.test".into()),
        protocols: protocols.iter().map(|p| p.to_string()).collect(),
        opaque_top_level: None,
        extra_headers: Vec::new(),
        agent: None,
    }
}

fn client() -> Client {
    Client::builder(profile()).allow_private(true).build().unwrap()
}

/// `Set-Cookie` рукопожатия, принятого и отвергнутого, — в `cookies.json` без других запросов и до закрытия клиента;
/// отказ диска соединение не рвёт.
#[tokio::test]
async fn handshake_cookies_are_saved_at_once() {
    let (addr, _) = ws_server(false).await;
    let own = |path: &str| {
        let site = format!("http://{addr}");
        WebSocketRequest { origin: site.clone(), top_frame: Some(site), ..request(format!("ws://{addr}{path}"), &[]) }
    };
    for (path, opens) in [("/cookie", true), ("/cookie-refused", false)] {
        let dir = tempfile::tempdir().unwrap();
        let c = Client::builder(profile()).allow_private(true).session_dir(dir.path()).build().unwrap();
        assert_eq!(c.websocket(own(path)).await.is_ok(), opens, "{path}");
        let text = std::fs::read_to_string(dir.path().join("cookies.json")).unwrap_or_default();
        assert!(text.contains("shaken"), "{path}: {text}");
    }

    let dir = tempfile::tempdir().unwrap();
    let c = Client::builder(profile()).allow_private(true).session_dir(dir.path()).build().unwrap();
    // Каталог на месте файла: `rename` не удаётся и у root.
    std::fs::create_dir(dir.path().join("cookies.json")).unwrap();
    assert!(c.websocket(own("/cookie")).await.is_ok());
    assert!(c.cookies_error().is_some_and(|e| e.contains("cookies.json")), "{:?}", c.cookies_error());
}

/// Следующее событие, кроме `Sent`.
async fn next(c: &mut WsConnection) -> WsEvent {
    loop {
        match tokio::time::timeout(std::time::Duration::from_secs(10), c.events.recv()).await {
            Ok(Some(WsEvent::Sent(_))) => continue,
            Ok(Some(e)) => return e,
            Ok(None) => panic!("события кончились"),
            Err(_) => panic!("нет события"),
        }
    }
}

/// Рукопожатие как у Chrome: заголовки обновления, `Origin`, подпротоколы, предложение
/// `permessage-deflate`; эхо текста и двоичных сообщений (длины 7, 16 и 64 бит).
#[tokio::test]
async fn echo_text_and_binary() {
    let (addr, seen) = ws_server(false).await;
    let mut c = client().websocket(request(format!("ws://127.0.0.1:{}/echo?q=1", addr.port()), &["chat", "v2"])).await.unwrap();
    // Заголовки ответа — в регистре и порядке провода.
    let names: Vec<&str> = c.response_headers.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["Upgrade", "Connection", "Sec-WebSocket-Accept", "Sec-WebSocket-Protocol"]);
    assert_eq!(c.protocol, "chat");
    assert_eq!(c.extensions, "");
    c.commands.send(WsCommand::Text("привет".into())).unwrap();
    assert_eq!(next(&mut c).await, WsEvent::Text("привет".into()));
    for n in [0usize, 125, 300, 70_000] {
        let data: Vec<u8> = (0..n).map(|i| (i * 7) as u8).collect();
        c.commands.send(WsCommand::Binary(data.clone())).unwrap();
        assert_eq!(next(&mut c).await, WsEvent::Binary(data), "{n}");
    }
    let head = seen.lock().unwrap().heads[0].clone();
    assert!(head.starts_with("GET /echo?q=1 HTTP/1.1\r\n"), "{head}");
    assert_eq!(header(&head, "Host"), Some(format!("127.0.0.1:{}", addr.port()).as_str()));
    assert_eq!(header(&head, "Upgrade"), Some("websocket"));
    assert_eq!(header(&head, "Connection"), Some("Upgrade"));
    assert_eq!(header(&head, "Sec-WebSocket-Version"), Some("13"));
    assert_eq!(header(&head, "Origin"), Some("http://site.test"));
    assert_eq!(header(&head, "Sec-WebSocket-Protocol"), Some("chat, v2"));
    assert_eq!(header(&head, "Sec-WebSocket-Extensions"), Some("permessage-deflate; client_max_window_bits"));
    assert_eq!(header(&head, "Sec-WebSocket-Key").map(str::len), Some(24));
}

/// Принятый `permessage-deflate`: сообщения клиента сжаты (RSV1), сжатые сервером — распакованы.
#[tokio::test]
async fn permessage_deflate() {
    let (addr, seen) = ws_server(true).await;
    let mut c = client().websocket(request(format!("ws://127.0.0.1:{}/", addr.port()), &[])).await.unwrap();
    assert_eq!(c.protocol, "");
    assert_eq!(c.extensions, "permessage-deflate");
    let text = "сжатие ".repeat(200);
    for _ in 0..2 {
        c.commands.send(WsCommand::Text(text.clone())).unwrap();
        assert_eq!(next(&mut c).await, WsEvent::Text(text.clone()));
    }
    let bin = vec![42u8; 5000];
    c.commands.send(WsCommand::Binary(bin.clone())).unwrap();
    assert_eq!(next(&mut c).await, WsEvent::Binary(bin.clone()));
    let messages = seen.lock().unwrap().messages.clone();
    assert_eq!(messages.len(), 3);
    assert!(messages.iter().all(|m| m.2), "сообщения клиента не сжаты");
    assert_eq!(messages[2].1, bin);
}

/// Закрытие клиентом (код и причина возвращаются эхом) и сервером (ответ, затем `Drop`).
#[tokio::test]
async fn close_both_ways() {
    let (addr, _) = ws_server(false).await;
    let url = format!("ws://127.0.0.1:{}/", addr.port());
    let mut c = client().websocket(request(url.clone(), &[])).await.unwrap();
    c.commands.send(WsCommand::Close { code: Some(1000), reason: "done".into() }).unwrap();
    assert_eq!(next(&mut c).await, WsEvent::Drop { was_clean: true, code: 1000, reason: "done".into() });

    let mut c = client().websocket(request(url.clone(), &[])).await.unwrap();
    c.commands.send(WsCommand::Close { code: None, reason: String::new() }).unwrap();
    assert_eq!(next(&mut c).await, WsEvent::Drop { was_clean: true, code: 1005, reason: String::new() });

    let mut c = client().websocket(request(url, &[])).await.unwrap();
    c.commands.send(WsCommand::Text("close-me".into())).unwrap();
    assert_eq!(next(&mut c).await, WsEvent::ClosingHandshake);
    assert_eq!(next(&mut c).await, WsEvent::Drop { was_clean: true, code: 4001, reason: "bye".into() });
}

/// Отказ рукопожатия (не 101) — ошибка с текстом консоли Chrome.
#[tokio::test]
async fn handshake_refused() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        let Ok((mut tcp, _)) = l.accept().await else { return };
        let _ = read_head(&mut tcp).await;
        let _ = tcp.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\n\r\n").await;
    });
    let e = client().websocket(request(format!("ws://127.0.0.1:{}/", addr.port()), &[])).await.err().unwrap();
    assert_eq!(e.websocket_failure(), "Error during WebSocket handshake: Unexpected response code: 403");
}

/// Большие сообщения подряд: эхо-сервер не читает, пока пишет ответ, поэтому запись клиента не должна держать чтение.
#[tokio::test]
async fn large_messages_both_ways() {
    let (site, _) = ws_server(false).await;
    let mut ws = client().websocket(request(format!("ws://127.0.0.1:{}/", site.port()), &[])).await.unwrap();
    let message = |i: u8| vec![i; 16 << 20];
    for i in 0..4 {
        ws.commands.send(WsCommand::Binary(message(i))).unwrap();
    }
    for i in 0..4 {
        let e = next(&mut ws).await;
        assert!(matches!(&e, WsEvent::Binary(b) if *b == message(i)), "{i}");
    }
}

/// Через HTTP-прокси (CONNECT с авторизацией): эхо и закрытие; прямых соединений с сайтом нет,
/// хотя имя разрешилось бы прямо в него.
#[tokio::test]
async fn through_proxy_never_direct() {
    let (site, _) = ws_server(false).await;
    // «Прямой» адрес сайта для клиента: соединения сюда — прямые.
    let direct_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let direct = direct_listener.local_addr().unwrap();
    let direct_n = Arc::new(AtomicUsize::new(0));
    let n2 = direct_n.clone();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = direct_listener.accept().await {
            n2.fetch_add(1, Ordering::SeqCst);
            drop(tcp);
        }
    });
    let (proxy, log) = http_proxy(HashMap::from([("ws.test".to_string(), site)])).await;
    let resolve: ResolveOverride = format!("ws.test:{}:{}", direct.port(), direct.ip()).parse().unwrap();
    let c = Client::builder(profile())
        .proxy(format!("http://user:pass@127.0.0.1:{}", proxy.port()))
        .resolve(resolve)
        .allow_private(true)
        .build()
        .unwrap();
    let mut ws = c.websocket(request(format!("ws://ws.test:{}/", direct.port()), &[])).await.unwrap();
    ws.commands.send(WsCommand::Text("через прокси".into())).unwrap();
    assert_eq!(next(&mut ws).await, WsEvent::Text("через прокси".into()));
    ws.commands.send(WsCommand::Close { code: Some(1000), reason: String::new() }).unwrap();
    assert_eq!(next(&mut ws).await, WsEvent::Drop { was_clean: true, code: 1000, reason: String::new() });
    assert_eq!(direct_n.load(Ordering::SeqCst), 0, "прямое соединение");
    let targets = log.lock().unwrap().targets.clone();
    assert_eq!(targets.last().map(String::as_str), Some(format!("ws.test:{}", direct.port()).as_str()));
}
