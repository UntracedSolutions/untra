//! `untra cdp`: поток кадров `Page.startScreencast` (Chromium `page_handler.cc`: `StartScreencast`,
//! `OnFrameFromVideoConsumer`, `ScreencastFrameAck`, `DetermineSnapshotSize`). Оба режима: поток и процесс-движок.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");

/// Тишина, которую считаем отсутствием кадра: несколько периодов опроса.
const QUIET: Duration = Duration::from_millis(700);

fn site() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut s) = conn else { continue };
            std::thread::spawn(move || {
                let mut data = Vec::new();
                let mut b = [0u8; 1024];
                while !data.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => data.extend_from_slice(&b[..n]),
                    }
                }
                let body = "<!DOCTYPE html><html><head><title>t</title></head><body><p>screencast</p></body></html>";
                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            });
        }
    });
    port
}

struct Cdp {
    child: Child,
    port: u16,
    // Читающий конец stderr живёт, пока жив сервер: закрытая труба превращает `eprintln!` сервера в панику.
    _stderr: BufReader<std::process::ChildStderr>,
}

impl Drop for Cdp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start(engine: &str) -> Cdp {
    let mut child = Command::new(env!("CARGO_BIN_EXE_untra"))
        .env("UNTRA_ALLOW_ARCH_MISMATCH", if option_env!("UNTRA_GATE_PLATFORM").is_some_and(|v| !v.is_empty()) { "1" } else { "0" })
        .args(["cdp", "--profile", PROFILE, "--allow-private", "--port", "0", "--engine", engine])
        .env_remove("UNTRA_PROFILE")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    let mut stderr = BufReader::new(child.stderr.take().unwrap());
    // предупреждения загрузки профиля идут раньше адреса
    while stderr.read_line(&mut line).unwrap() > 0 && line.starts_with("untra: warning:") {
        line.clear();
    }
    assert!(line.starts_with("untra cdp: ws://"), "{line}");
    let port = line.split_once("ws://").unwrap().1.split('/').next().unwrap().rsplit(':').next().unwrap().parse().unwrap_or_else(|_| panic!("{line}"));
    Cdp { child, port, _stderr: stderr }
}

fn connect(cdp: &Cdp) -> TcpStream {
    let mut s = TcpStream::connect(("127.0.0.1", cdp.port)).unwrap();
    s.set_read_timeout(Some(std::time::Duration::from_secs(60))).unwrap();
    write!(s, "GET /json/version HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n", cdp.port).unwrap();
    let mut r = String::new();
    s.read_to_string(&mut r).unwrap();
    let v: Value = serde_json::from_str(r.split_once("\r\n\r\n").unwrap().1).unwrap();
    let ws = v["webSocketDebuggerUrl"].as_str().unwrap().to_string();
    let path = ws.split_once(&format!("127.0.0.1:{}", cdp.port)).unwrap().1.to_string();
    let mut s = TcpStream::connect(("127.0.0.1", cdp.port)).unwrap();
    s.set_read_timeout(Some(std::time::Duration::from_secs(60))).unwrap();
    write!(s, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n", cdp.port).unwrap();
    let mut head = Vec::new();
    let mut b = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        s.read_exact(&mut b).unwrap();
        head.push(b[0]);
    }
    s
}

fn send(s: &mut TcpStream, v: Value) {
    let p = v.to_string().into_bytes();
    let mask = [1u8, 2, 3, 4];
    let mut f = vec![0x81];
    match p.len() {
        n if n < 126 => f.push(0x80 | n as u8),
        n => {
            f.push(0x80 | 126);
            f.extend_from_slice(&(n as u16).to_be_bytes());
        }
    }
    f.extend_from_slice(&mask);
    f.extend(p.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
    s.write_all(&f).unwrap();
}

fn recv(s: &mut TcpStream) -> Value {
    let mut h = [0u8; 2];
    s.read_exact(&mut h).unwrap();
    let len = match h[1] & 0x7F {
        126 => {
            let mut l = [0u8; 2];
            s.read_exact(&mut l).unwrap();
            u16::from_be_bytes(l) as usize
        }
        127 => {
            let mut l = [0u8; 8];
            s.read_exact(&mut l).unwrap();
            u64::from_be_bytes(l) as usize
        }
        n => n as usize,
    };
    let mut p = vec![0u8; len];
    s.read_exact(&mut p).unwrap();
    serde_json::from_slice(&p).unwrap()
}

/// Команда сессии: события до ответа и ответ (с ошибкой или без).
fn call(s: &mut TcpStream, id: i64, sid: &str, method: &str, params: Value) -> (Vec<Value>, Value) {
    send(s, json!({"id": id, "method": method, "params": params, "sessionId": sid}));
    let mut events = Vec::new();
    loop {
        let v = recv(s);
        if v["id"] == id {
            return (events, v);
        }
        events.push(v);
    }
}

/// Команда без ошибки: события и `result`.
fn ok(s: &mut TcpStream, id: i64, sid: &str, method: &str, params: Value) -> (Vec<Value>, Value) {
    let (evs, r) = call(s, id, sid, method, params);
    assert!(r["error"].is_null(), "{method}: {r}");
    (evs, r["result"].clone())
}

/// Сообщение ошибки команды.
fn err(s: &mut TcpStream, id: i64, sid: &str, method: &str, params: Value) -> String {
    let (_, r) = call(s, id, sid, method, params);
    r["error"]["message"].as_str().unwrap_or_else(|| panic!("{method}: нет ошибки: {r}")).to_string()
}

fn names(evs: &[Value]) -> Vec<&str> {
    evs.iter().filter_map(|e| e["method"].as_str()).collect()
}

/// Вкладка на странице сайта с `Page.enable`: цель и сессия.
fn open(s: &mut TcpStream, port: u16) -> (String, String) {
    send(s, json!({"id": 1, "method": "Target.createTarget", "params": {"url": "about:blank"}}));
    let tid = loop {
        let v = recv(s);
        if v["id"] == 1 {
            break v["result"]["targetId"].as_str().unwrap().to_string();
        }
    };
    send(s, json!({"id": 2, "method": "Target.attachToTarget", "params": {"targetId": tid, "flatten": true}}));
    let sid = loop {
        let v = recv(s);
        if v["id"] == 2 {
            break v["result"]["sessionId"].as_str().unwrap().to_string();
        }
    };
    ok(s, 3, &sid, "Page.enable", json!({}));
    navigate(s, 4, &sid, &format!("http://127.0.0.1:{port}/"));
    (tid, sid)
}

/// `Page.navigate` и события до `frameStoppedLoading` включительно.
fn navigate(s: &mut TcpStream, id: i64, sid: &str, url: &str) -> Vec<Value> {
    let (mut evs, r) = ok(s, id, sid, "Page.navigate", json!({"url": url}));
    assert!(r["errorText"].is_null(), "{r}");
    loop {
        let v = recv(s);
        let end = v["method"] == "Page.frameStoppedLoading";
        evs.push(v);
        if end {
            return evs;
        }
    }
}

/// Следующее сообщение не позже `wait`; `None` — тишина.
fn recv_within(s: &mut TcpStream, wait: Duration) -> Option<Value> {
    s.set_read_timeout(Some(wait)).unwrap();
    let mut h = [0u8; 1];
    let r = match s.peek(&mut h) {
        Ok(0) => panic!("соединение закрыто"),
        Ok(_) => Some(recv(s)),
        Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => None,
        Err(e) => panic!("{e}"),
    };
    s.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
    r
}

/// Ближайший `Page.screencastFrame` не позже `wait`.
fn frame(s: &mut TcpStream, wait: Duration) -> Option<Value> {
    let end = Instant::now() + wait;
    loop {
        let left = end.checked_duration_since(Instant::now())?;
        let v = recv_within(s, left.max(Duration::from_millis(1)))?;
        if v["method"] == "Page.screencastFrame" {
            return Some(v["params"].clone());
        }
    }
}

fn frame_or_panic(s: &mut TcpStream) -> Value {
    frame(s, Duration::from_secs(30)).expect("кадра нет")
}

fn b64(data: &str) -> Vec<u8> {
    let val = |c: u8| match c {
        b'A'..=b'Z' => c - b'A',
        b'a'..=b'z' => c - b'a' + 26,
        b'0'..=b'9' => c - b'0' + 52,
        b'+' => 62,
        b'/' => 63,
        _ => 64,
    };
    let mut out = Vec::new();
    let (mut acc, mut bits) = (0u32, 0);
    for v in data.bytes().map(val).filter(|v| *v < 64) {
        acc = acc << 6 | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    out
}

/// Ширина и высота из заголовка IHDR PNG.
fn png_size(data: &str) -> (u32, u32) {
    let b = b64(data);
    assert_eq!(&b[..8], b"\x89PNG\r\n\x1a\n");
    (u32::from_be_bytes(b[16..20].try_into().unwrap()), u32::from_be_bytes(b[20..24].try_into().unwrap()))
}

/// Окно 300×200 при плотности 1: кадры маленькие и быстрые.
fn small_viewport(s: &mut TcpStream, id: i64, sid: &str) {
    ok(s, id, sid, "Emulation.setDeviceMetricsOverride", json!({"width": 300, "height": 200, "deviceScaleFactor": 1, "mobile": false}));
}

/// Меняет картинку страницы: цвет фона `body` по номеру.
fn repaint(s: &mut TcpStream, id: i64, sid: &str, n: u32) {
    ok(s, id, sid, "Runtime.evaluate", json!({"expression": format!("document.body.style.background='rgb({},40,40)'", 10 + n * 20)}));
}

fn first_frame_png_metadata_and_visibility(engine: &str) {
    let port = site();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let (_, sid) = open(&mut s, port);
    small_viewport(&mut s, 10, &sid);
    let (evs, _) = ok(&mut s, 11, &sid, "Page.startScreencast", json!({}));
    assert_eq!(names(&evs), ["Page.screencastVisibilityChanged"], "{evs:?}");
    assert_eq!(evs[0]["params"], json!({"visible": true}));
    let f = frame_or_panic(&mut s);
    assert_eq!(f["sessionId"], 1, "{f}");
    assert_eq!(png_size(f["data"].as_str().unwrap()), (300, 200));
    let m = &f["metadata"];
    assert_eq!((m["deviceWidth"].as_f64(), m["deviceHeight"].as_f64()), (Some(300.0), Some(200.0)), "{m}");
    assert_eq!((m["scrollOffsetX"].as_f64(), m["scrollOffsetY"].as_f64()), (Some(0.0), Some(0.0)), "{m}");
    assert_eq!((m["offsetTop"].as_f64(), m["pageScaleFactor"].as_f64()), (Some(0.0), Some(1.0)), "{m}");
    let wall = m["timestamp"].as_f64().unwrap();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
    assert!((0.0..60.0).contains(&(now - wall)), "{m}");
    assert!(m["monotonicTimestamp"].as_f64().is_some(), "{m}");
    // Без смены картинки новых кадров нет, даже при подтверждении.
    ok(&mut s, 12, &sid, "Page.screencastFrameAck", json!({"sessionId": 1}));
    assert!(frame(&mut s, QUIET).is_none());
    // Смена картинки — новый кадр.
    repaint(&mut s, 13, &sid, 1);
    assert_eq!(frame_or_panic(&mut s)["sessionId"], 1);
}

fn jpeg_format_and_quality(engine: &str) {
    let port = site();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let (_, sid) = open(&mut s, port);
    small_viewport(&mut s, 10, &sid);
    ok(&mut s, 11, &sid, "Page.startScreencast", json!({"format": "jpeg", "quality": 30}));
    let f = frame_or_panic(&mut s);
    assert_eq!(&b64(f["data"].as_str().unwrap())[..3], b"\xFF\xD8\xFF", "{f}");
}

fn unacknowledged_frames_stop_at_max_in_flight(engine: &str) {
    let port = site();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let (_, sid) = open(&mut s, port);
    small_viewport(&mut s, 10, &sid);
    ok(&mut s, 11, &sid, "Page.startScreencast", json!({"maxFramesInFlight": 2}));
    frame_or_panic(&mut s);
    repaint(&mut s, 12, &sid, 1);
    frame_or_panic(&mut s);
    // Два кадра без подтверждения: третий не снимают (`EnoughScreencastFramesInFlight`).
    repaint(&mut s, 13, &sid, 2);
    assert!(frame(&mut s, QUIET).is_none());
    // Подтверждение чужого номера сессии ничего не освобождает.
    ok(&mut s, 14, &sid, "Page.screencastFrameAck", json!({"sessionId": 99}));
    assert!(frame(&mut s, QUIET).is_none());
    ok(&mut s, 15, &sid, "Page.screencastFrameAck", json!({"sessionId": 1}));
    assert_eq!(frame_or_panic(&mut s)["sessionId"], 1);
}

fn send_last_frame_goes_out_on_ack(engine: &str) {
    let port = site();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let (_, sid) = open(&mut s, port);
    small_viewport(&mut s, 10, &sid);
    ok(&mut s, 11, &sid, "Page.startScreencast", json!({"maxFramesInFlight": 1, "sendLastFrame": true}));
    frame_or_panic(&mut s);
    repaint(&mut s, 12, &sid, 1);
    assert!(frame(&mut s, QUIET).is_none());
    // Кадр снят и ждёт: уходит с подтверждением (новый опрос дал бы ту же картинку).
    ok(&mut s, 13, &sid, "Page.screencastFrameAck", json!({"sessionId": 1}));
    assert!(frame(&mut s, Duration::from_secs(2)).is_some());
}

fn every_nth_frame_skips_frames(engine: &str) {
    let port = site();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let (_, sid) = open(&mut s, port);
    small_viewport(&mut s, 10, &sid);
    ok(&mut s, 11, &sid, "Page.startScreencast", json!({"everyNthFrame": 2, "maxFramesInFlight": 100}));
    // Первый кадр — первый по счёту: не отправляется.
    assert!(frame(&mut s, QUIET).is_none());
    let mut got = Vec::new();
    for n in 1..=4 {
        repaint(&mut s, 20 + i64::from(n), &sid, n);
        got.push(frame(&mut s, QUIET).is_some());
    }
    assert_eq!(got, [true, false, true, false]);
}

fn blocked_queue_counts_each_picture_once(engine: &str) {
    let port = site();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let (_, sid) = open(&mut s, port);
    small_viewport(&mut s, 10, &sid);
    ok(&mut s, 11, &sid, "Page.startScreencast", json!({"everyNthFrame": 2, "maxFramesInFlight": 1}));
    let mut other = Vec::new();
    let mut step = |s: &mut TcpStream, id: i64, n: u32, wait: Duration| repaint_and_collect(s, id, &sid, n, wait, &mut other).len();
    // Счёт 1 (первый кадр) — не отправлен; счёт 2 — отправлен, очередь полна.
    assert!(frame(&mut s, QUIET).is_none());
    assert_eq!(step(&mut s, 21, 1, Duration::from_secs(5)), 1);
    // Счёт 3 при полной очереди; та же картинка, пока очередь полна, счёт не двигает.
    assert_eq!(step(&mut s, 22, 2, QUIET * 2), 0);
    ok(&mut s, 23, &sid, "Page.screencastFrameAck", json!({"sessionId": 1}));
    assert!(frame(&mut s, QUIET).is_none(), "кадр 3 не выбран everyNthFrame");
    // Счёт 4 — отправлен.
    assert_eq!(step(&mut s, 24, 3, Duration::from_secs(5)), 1);
    // Счёт 5 — нет, счёт 6 — выбран, но очередь полна: уходит после подтверждения, без нового счёта.
    assert_eq!(step(&mut s, 25, 4, QUIET), 0);
    assert_eq!(step(&mut s, 26, 5, QUIET * 2), 0);
    ok(&mut s, 27, &sid, "Page.screencastFrameAck", json!({"sessionId": 1}));
    assert!(frame(&mut s, Duration::from_secs(5)).is_some());
    ok(&mut s, 28, &sid, "Page.screencastFrameAck", json!({"sessionId": 1}));
    // Счёт 7 — нет, счёт 8 — да.
    assert_eq!(step(&mut s, 29, 6, QUIET), 0);
    assert_eq!(step(&mut s, 30, 7, Duration::from_secs(5)), 1);
}

/// Ошибка разбора параметров диспетчером: код -32602, сообщение «Invalid parameters», текст — в `data`.
fn invalid(s: &mut TcpStream, id: i64, sid: &str, method: &str, params: Value) -> String {
    let (_, r) = call(s, id, sid, method, params);
    assert_eq!((r["error"]["code"].as_i64(), r["error"]["message"].as_str()), (Some(-32602), Some("Invalid parameters")), "{r}");
    r["error"]["data"].as_str().unwrap().to_string()
}

fn start_arguments_and_double_start_errors(engine: &str) {
    let port = site();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let (_, sid) = open(&mut s, port);
    small_viewport(&mut s, 10, &sid);
    assert_eq!(err(&mut s, 11, &sid, "Page.startScreencast", json!({"everyNthFrame": 0})), "everyNthFrame must be a positive integer");
    assert_eq!(err(&mut s, 12, &sid, "Page.startScreencast", json!({"maxFramesInFlight": -1})), "maxFramesInFlight must be a positive integer");
    assert_eq!(err(&mut s, 13, &sid, "Page.startScreencast", json!({"format": "gif"})), "Invalid image format");
    // Неудачные запуски поток не включают.
    assert!(frame(&mut s, QUIET).is_none());
    ok(&mut s, 14, &sid, "Page.startScreencast", json!({}));
    assert_eq!(err(&mut s, 15, &sid, "Page.startScreencast", json!({})), "Screencast is already active");
    assert_eq!(
        invalid(&mut s, 16, &sid, "Page.screencastFrameAck", json!({})),
        "Failed to deserialize params.sessionId - BINDINGS: mandatory field missing"
    );
    // Тип поля — ошибка разбора, она раньше проверок обработчика.
    assert_eq!(
        invalid(&mut s, 17, &sid, "Page.startScreencast", json!({"everyNthFrame": 0, "quality": "x"})),
        "Failed to deserialize params.quality - BINDINGS: int32 value expected"
    );
}

fn stop_silences_stream_and_restart_renumbers(engine: &str) {
    let port = site();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let (_, sid) = open(&mut s, port);
    small_viewport(&mut s, 10, &sid);
    // Остановка без запуска — успех.
    ok(&mut s, 11, &sid, "Page.stopScreencast", json!({}));
    ok(&mut s, 12, &sid, "Page.startScreencast", json!({}));
    assert_eq!(frame_or_panic(&mut s)["sessionId"], 1);
    ok(&mut s, 13, &sid, "Page.stopScreencast", json!({}));
    repaint(&mut s, 14, &sid, 1);
    assert!(frame(&mut s, QUIET).is_none());
    // Новый запуск — новый номер сессии и первый кадр сразу.
    ok(&mut s, 15, &sid, "Page.startScreencast", json!({}));
    assert_eq!(frame_or_panic(&mut s)["sessionId"], 2);
}

fn max_width_and_height_shrink_frames(engine: &str) {
    let port = site();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let (_, sid) = open(&mut s, port);
    small_viewport(&mut s, 10, &sid);
    // `DetermineSnapshotSize`: масштаб по меньшей из сторон, без увеличения.
    ok(&mut s, 11, &sid, "Page.startScreencast", json!({"maxWidth": 150}));
    let f = frame_or_panic(&mut s);
    assert_eq!(png_size(f["data"].as_str().unwrap()), (150, 100));
    // Метаданные — размер окна, а не кадра.
    assert_eq!(f["metadata"]["deviceWidth"].as_f64(), Some(300.0));
    ok(&mut s, 12, &sid, "Page.stopScreencast", json!({}));
    ok(&mut s, 13, &sid, "Page.startScreencast", json!({"maxWidth": 1000, "maxHeight": 50}));
    assert_eq!(png_size(frame_or_panic(&mut s)["data"].as_str().unwrap()), (75, 50));
    ok(&mut s, 14, &sid, "Page.stopScreencast", json!({}));
    ok(&mut s, 15, &sid, "Page.startScreencast", json!({"maxWidth": 5000, "maxHeight": 5000}));
    assert_eq!(png_size(frame_or_panic(&mut s)["data"].as_str().unwrap()), (300, 200));
}

fn scroll_offset_in_metadata(engine: &str) {
    let port = site();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let (_, sid) = open(&mut s, port);
    small_viewport(&mut s, 10, &sid);
    ok(&mut s, 11, &sid, "Runtime.evaluate", json!({"expression": "document.body.style.height='3000px';window.scrollTo(0,120)"}));
    ok(&mut s, 12, &sid, "Page.startScreencast", json!({}));
    let m = frame_or_panic(&mut s)["metadata"].clone();
    assert_eq!(m["scrollOffsetY"].as_f64(), Some(120.0), "{m}");
}

fn scroll_offset_follows_page_scroll(engine: &str) {
    let port = site();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let (_, sid) = open(&mut s, port);
    small_viewport(&mut s, 10, &sid);
    ok(&mut s, 11, &sid, "Runtime.evaluate", json!({"expression": "document.body.style.width='3000px';document.body.style.height='3000px'"}));
    ok(&mut s, 12, &sid, "Page.startScreencast", json!({"maxFramesInFlight": 100}));
    let m = frame(&mut s, Duration::from_secs(30)).expect("первого кадра нет")["metadata"].clone();
    assert_eq!((m["scrollOffsetX"].as_f64(), m["scrollOffsetY"].as_f64()), (Some(0.0), Some(0.0)), "{m}");
    // Прокрутка страницей во время потока: кадр несёт новое смещение.
    let (evs, r) = ok(&mut s, 13, &sid, "Runtime.evaluate", json!({"expression": "window.scrollTo(30,250);[scrollX,scrollY]", "returnByValue": true}));
    let m = frame(&mut s, Duration::from_secs(30)).unwrap_or_else(|| panic!("кадра после прокрутки нет: {r} {evs:?}"))["metadata"].clone();
    assert_eq!((m["scrollOffsetX"].as_f64(), m["scrollOffsetY"].as_f64()), (Some(30.0), Some(250.0)), "{m}");
}

/// Смена картинки и всё, что пришло до ответа и за `wait` после: кадры потока и прочие сообщения.
fn repaint_and_collect(s: &mut TcpStream, id: i64, sid: &str, n: u32, wait: Duration, other: &mut Vec<Value>) -> Vec<Value> {
    let (evs, _) = ok(s, id, sid, "Runtime.evaluate", json!({"expression": format!("document.body.style.background='rgb({},40,40)'", 10 + n * 20)}));
    let mut frames = Vec::new();
    let mut take = |v: Value, other: &mut Vec<Value>| {
        if v["method"] == "Page.screencastFrame" { frames.push(v["params"].clone()) } else { other.push(v) }
    };
    for v in evs {
        take(v, other);
    }
    let end = Instant::now() + wait;
    while let Some(left) = end.checked_duration_since(Instant::now()) {
        let Some(v) = recv_within(s, left.max(Duration::from_millis(1))) else { break };
        take(v, other);
    }
    frames
}

/// Имена контекстов из событий `Runtime.executionContextCreated`.
fn created_contexts(msgs: &[Value]) -> Vec<String> {
    msgs.iter()
        .filter(|v| v["method"] == "Runtime.executionContextCreated")
        .map(|v| v["params"]["context"]["name"].as_str().unwrap().to_string())
        .collect()
}

fn screencast_creates_no_contexts(engine: &str) {
    let port = site();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let (tid, sid) = open(&mut s, port);
    small_viewport(&mut s, 10, &sid);
    let mut msgs = ok(&mut s, 11, &sid, "Runtime.enable", json!({})).0;
    assert_eq!(created_contexts(&msgs), [""], "{msgs:?}");
    let (evs, _) = ok(&mut s, 12, &sid, "Page.startScreencast", json!({"maxFramesInFlight": 1}));
    msgs.extend(evs);
    frame_or_panic(&mut s);
    // Несколько кадров с подтверждением, затем iframe, добавленный во время потока.
    for n in 1..=3 {
        ok(&mut s, 20 + i64::from(n), &sid, "Page.screencastFrameAck", json!({"sessionId": 1}));
        let frames = repaint_and_collect(&mut s, 30 + i64::from(n), &sid, n, Duration::from_secs(5), &mut msgs);
        assert!(!frames.is_empty(), "кадра нет после смены картинки {n}");
    }
    ok(&mut s, 40, &sid, "Page.screencastFrameAck", json!({"sessionId": 1}));
    let (evs, _) = ok(&mut s, 41, &sid, "Runtime.evaluate", json!({"expression": "const f=document.createElement('iframe');f.src='/child';document.body.append(f)"}));
    msgs.extend(evs);
    let frames = repaint_and_collect(&mut s, 42, &sid, 4, Duration::from_secs(5), &mut msgs);
    assert!(!frames.is_empty(), "кадра нет после iframe");
    // События контекстов страницы во время потока доходят: главный мир iframe (Chrome 157 linux: `Runtime.enable`
    // включает `ForceMainWorldInitialization`) и мир клиента объявляются, мира потока нет.
    let (evs, r) = ok(&mut s, 43, &sid, "Page.createIsolatedWorld", json!({"frameId": tid, "worldName": "probe"}));
    assert_eq!(created_contexts(&evs), ["probe"], "{evs:?}");
    assert!(r["executionContextId"].as_i64().is_some(), "{r}");
    msgs.extend(evs);
    assert_eq!(created_contexts(&msgs), ["", "", "probe"], "{msgs:?}");
    // `Runtime.enable` после кадров: живые контексты — главные миры страницы и iframe и мир клиента, служебного нет.
    ok(&mut s, 44, &sid, "Runtime.disable", json!({}));
    let (evs, _) = ok(&mut s, 45, &sid, "Runtime.enable", json!({}));
    assert_eq!(created_contexts(&evs), ["", "", "probe"], "{evs:?}");
}

macro_rules! both_engines {
    ($($name:ident),* $(,)?) => {
        mod thread {
            $(#[test] fn $name() { super::$name("thread") })*
        }
        mod process {
            $(#[test] fn $name() { super::$name("process") })*
        }
    };
}

both_engines!(
    first_frame_png_metadata_and_visibility,
    jpeg_format_and_quality,
    unacknowledged_frames_stop_at_max_in_flight,
    send_last_frame_goes_out_on_ack,
    every_nth_frame_skips_frames,
    blocked_queue_counts_each_picture_once,
    start_arguments_and_double_start_errors,
    stop_silences_stream_and_restart_renumbers,
    max_width_and_height_shrink_frames,
    scroll_offset_in_metadata,
    scroll_offset_follows_page_scroll,
    screencast_creates_no_contexts,
);
