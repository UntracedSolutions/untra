//! Ворота `./x input` (ADR 015, 016). `chain`: одна и та же сырая последовательность
//! `Input.dispatchMouseEvent/dispatchKeyEvent/insertText` подаётся Chrome и `untra cdp`;
//! журналы событий страницы `harness/pages/input.html` и состояние после сценария совпадают.
//! Эталон `reference/linux-x64/chrome-<версия>/input-chain.json` снимает `./x collect input`.
//! Шум ввода (крейт `input`) не участвует: команды CDP подаются как есть.
//! `human` — статистика траекторий против записей людей; записей пока нет.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use crate::collect::{self, Chrome, cfg, chrome_bin, pretty, sha_hex};
use crate::{Out, root, untra_bin};

const PAGE: &str = include_str!("../pages/input.html");
const PLATFORM: &str = "linux-x64";
const FILE: &str = "input-chain.json";
const W: i64 = 800;
const H: i64 = 600;
/// Профиль, с которым ворота запускают `untra cdp`; из него — окно на экране.
const PROFILE: &str = "crates/profile/examples/linux-x64-cft157-ref.json";

fn ref_dir(version: &str) -> PathBuf {
    root().join("reference").join(PLATFORM).join(format!("chrome-{version}"))
}

/// Отдаёт страницы ворот `/input.html` и `/input_smoke.html`, остальное — 404.
pub(crate) fn page_server() -> Result<u16, String> {
    let l = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    let port = l.local_addr().map_err(|e| e.to_string())?.port();
    collect::win_wait_listen(port)?;
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut s) = conn else { continue };
            std::thread::spawn(move || {
                s.set_read_timeout(Some(Duration::from_secs(30))).ok();
                let mut data = Vec::new();
                let mut b = [0u8; 1024];
                while !data.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => data.extend_from_slice(&b[..n]),
                    }
                }
                let (status, body) = if data.starts_with(b"GET /input.html ") {
                    ("200 OK", PAGE)
                } else if data.starts_with(b"GET /input_smoke.html ") {
                    ("200 OK", crate::input_smoke::PAGE)
                } else {
                    ("404 Not Found", "")
                };
                let _ = write!(
                    s,
                    "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            });
        }
    });
    Ok(port)
}

// ---------- два клиента CDP ----------

pub(crate) trait Driver {
    fn call(&mut self, method: &str, params: Value, session: Option<&str>, secs: u64) -> Result<Value, String>;
    /// Задавать вьюпорт через `Emulation.setDeviceMetricsOverride`. Эталону — да, нам — нет: экран
    /// и окно берутся из профиля, ворота сверяют смещение screenX − clientX с ним.
    fn override_metrics(&self) -> bool {
        true
    }
}

impl Driver for Chrome {
    fn call(&mut self, method: &str, params: Value, session: Option<&str>, secs: u64) -> Result<Value, String> {
        Chrome::call(self, method, params, session, secs)
    }
}

/// `untra cdp` на свободном порту и клиент WebSocket к нему (кадры без фрагментации).
pub(crate) struct Untra {
    child: Child,
    s: TcpStream,
    next: u64,
    // читающий конец stderr живёт, пока жив сервер: закрытая труба ломает `eprintln!` сервера
    _stderr: BufReader<ChildStderr>,
}

impl Drop for Untra {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Untra {
    fn start() -> Result<Untra, String> {
        // Профиль ворот — linux-x64: шрифты хоста. Каталог шрифтов другой платформы
        // (`UNTRA_FONTS_DIR` поезда — шрифты Windows) оставил бы страницу без текста.
        Untra::spawn(&root().join(PROFILE), &[], true)
    }

    /// `untra cdp` с профилем `profile` и добавочными ключами `extra` (например `--resolve`, `--ca-file`).
    pub(crate) fn start_with(profile: &Path, extra: &[String]) -> Result<Untra, String> {
        Untra::spawn(profile, extra, false)
    }

    /// `host_fonts` — без `UNTRA_FONTS_DIR`: шрифты хоста, а не каталог из окружения.
    fn spawn(profile: &Path, extra: &[String], host_fonts: bool) -> Result<Untra, String> {
        let mut cmd = Command::new(untra_bin());
        cmd.arg("cdp").arg("--profile").arg(profile).args(["--allow-private", "--port", "0"]).args(extra);
        if host_fonts {
            cmd.env_remove("UNTRA_FONTS_DIR");
        }
        let mut child = cmd
            .env_remove("UNTRA_PROFILE")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("запуск untra: {e}"))?;
        let r = Self::connect(&mut child);
        if r.is_err() {
            let _ = child.kill();
            let _ = child.wait();
        }
        let (s, stderr) = r?;
        Ok(Untra {
            child,
            s,
            next: 0,
            _stderr: stderr,
        })
    }

    /// Ждёт строку адреса в stderr сервера и проходит рукопожатие WebSocket.
    fn connect(child: &mut Child) -> Result<(TcpStream, BufReader<ChildStderr>), String> {
        let mut stderr = BufReader::new(child.stderr.take().ok_or("нет stderr")?);
        let mut line = String::new();
        stderr.read_line(&mut line).map_err(|e| e.to_string())?;
        // строка сервера: «untra cdp: ws://<хост:порт>/devtools/browser/…»; точный путь — из /json/version
        let host = line
            .trim()
            .strip_prefix("untra cdp: ws://")
            .and_then(|u| u.split('/').next())
            .ok_or_else(|| format!("untra cdp: {}", line.trim()))?
            .to_string();
        let mut v = TcpStream::connect(&host).map_err(|e| e.to_string())?;
        v.set_read_timeout(Some(Duration::from_secs(30))).ok();
        write!(v, "GET /json/version HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n").map_err(|e| e.to_string())?;
        let mut resp = String::new();
        v.read_to_string(&mut resp).map_err(|e| format!("/json/version: {e}"))?;
        let body: Value = serde_json::from_str(resp.split_once("\r\n\r\n").map_or("", |p| p.1))
            .map_err(|e| format!("/json/version: {e}"))?;
        let path = body["webSocketDebuggerUrl"]
            .as_str()
            .and_then(|u| u.strip_prefix(&format!("ws://{host}/")))
            .ok_or("/json/version: нет webSocketDebuggerUrl")?
            .to_string();
        let mut s = TcpStream::connect(&host).map_err(|e| e.to_string())?;
        s.set_read_timeout(Some(Duration::from_secs(60))).ok();
        write!(
            s,
            "GET /{path} HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n"
        )
        .map_err(|e| e.to_string())?;
        let mut head = Vec::new();
        let mut b = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            s.read_exact(&mut b).map_err(|e| format!("рукопожатие ws: {e}"))?;
            head.push(b[0]);
        }
        if !head.starts_with(b"HTTP/1.1 101") {
            return Err("рукопожатие ws: не 101".into());
        }
        Ok((s, stderr))
    }

    fn send(&mut self, v: &Value) -> Result<(), String> {
        let p = v.to_string().into_bytes();
        let mask = [7u8, 1, 3, 5];
        let mut f = vec![0x81];
        match p.len() {
            n if n < 126 => f.push(0x80 | n as u8),
            n if n <= u16::MAX as usize => {
                f.push(0x80 | 126);
                f.extend_from_slice(&(n as u16).to_be_bytes());
            }
            n => {
                f.push(0x80 | 127);
                f.extend_from_slice(&(n as u64).to_be_bytes());
            }
        }
        f.extend_from_slice(&mask);
        f.extend(p.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
        self.s.write_all(&f).map_err(|e| e.to_string())
    }

    fn recv(&mut self) -> Result<Value, String> {
        loop {
            let mut h = [0u8; 2];
            self.s.read_exact(&mut h).map_err(|e| e.to_string())?;
            let len = match h[1] & 0x7F {
                126 => {
                    let mut l = [0u8; 2];
                    self.s.read_exact(&mut l).map_err(|e| e.to_string())?;
                    u16::from_be_bytes(l) as usize
                }
                127 => {
                    let mut l = [0u8; 8];
                    self.s.read_exact(&mut l).map_err(|e| e.to_string())?;
                    u64::from_be_bytes(l) as usize
                }
                n => n as usize,
            };
            let mut p = vec![0u8; len];
            self.s.read_exact(&mut p).map_err(|e| e.to_string())?;
            match h[0] & 0x0F {
                0x1 => return serde_json::from_slice(&p).map_err(|e| e.to_string()),
                0x8 => return Err("сервер закрыл ws".into()),
                _ => {}
            }
        }
    }
}

impl Driver for Untra {
    fn override_metrics(&self) -> bool {
        false
    }

    fn call(&mut self, method: &str, params: Value, session: Option<&str>, secs: u64) -> Result<Value, String> {
        self.next += 1;
        let id = self.next;
        let mut msg = json!({"id": id, "method": method, "params": params});
        if let Some(s) = session {
            msg["sessionId"] = json!(s);
        }
        self.send(&msg)?;
        let deadline = Instant::now() + Duration::from_secs(secs);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(format!("{method}: нет ответа за {secs} с"));
            }
            self.s.set_read_timeout(Some(left)).ok();
            let v = self.recv().map_err(|e| format!("{method}: {e}"))?;
            if v.get("id").and_then(Value::as_u64) == Some(id) {
                if let Some(e) = v.get("error") {
                    return Err(format!("{method}: {e}"));
                }
                return Ok(v.get("result").cloned().unwrap_or(Value::Null));
            }
        }
    }
}

// ---------- сценарии ----------

const ALT: i64 = 1;
const CTRL: i64 = 2;
const SHIFT: i64 = 8;

type Step = (&'static str, Value);

fn mv(x: i64, y: i64, buttons: i64) -> Step {
    ("Input.dispatchMouseEvent", json!({"type": "mouseMoved", "x": x, "y": y, "button": "none", "buttons": buttons, "modifiers": 0}))
}

fn mask(button: &str) -> i64 {
    match button {
        "left" => 1,
        "right" => 2,
        "middle" => 4,
        _ => 0,
    }
}

/// Нажатие и отпускание кнопки как у Playwright: `buttons` до и после, `clickCount`.
fn press(x: i64, y: i64, button: &str, count: i64, mods: i64) -> Vec<Step> {
    let b = mask(button);
    vec![
        ("Input.dispatchMouseEvent", json!({"type": "mousePressed", "x": x, "y": y, "button": button, "buttons": b, "clickCount": count, "modifiers": mods})),
        ("Input.dispatchMouseEvent", json!({"type": "mouseReleased", "x": x, "y": y, "button": button, "buttons": 0, "clickCount": count, "modifiers": mods})),
    ]
}

fn click(x: i64, y: i64) -> Vec<Step> {
    let mut v = vec![mv(x, y, 0)];
    v.extend(press(x, y, "left", 1, 0));
    v
}

/// Клавиша US-раскладки: (key, code, keyCode, text, location).
fn desc(k: &str) -> (&str, String, i64, String, i64) {
    match k {
        "Shift" => ("Shift", "ShiftLeft".into(), 16, String::new(), 1),
        "Control" => ("Control", "ControlLeft".into(), 17, String::new(), 1),
        "Alt" => ("Alt", "AltLeft".into(), 18, String::new(), 1),
        "Backspace" => ("Backspace", "Backspace".into(), 8, String::new(), 0),
        "Enter" => ("Enter", "Enter".into(), 13, "\r".into(), 0),
        "Tab" => ("Tab", "Tab".into(), 9, String::new(), 0),
        "ArrowLeft" => ("ArrowLeft", "ArrowLeft".into(), 37, String::new(), 0),
        "ArrowRight" => ("ArrowRight", "ArrowRight".into(), 39, String::new(), 0),
        "Home" => ("Home", "Home".into(), 36, String::new(), 0),
        "End" => ("End", "End".into(), 35, String::new(), 0),
        c if c.len() == 1 && c.as_bytes()[0].is_ascii_alphabetic() => {
            let up = c.to_ascii_uppercase();
            (c, format!("Key{up}"), up.as_bytes()[0] as i64, c.into(), 0)
        }
        c if c.len() == 1 && c.as_bytes()[0].is_ascii_digit() => (c, format!("Digit{c}"), c.as_bytes()[0] as i64, c.into(), 0),
        other => (other, other.to_string(), 0, String::new(), 0),
    }
}

/// Нажатие клавиши как у Playwright: текст пропадает при модификаторах, кроме одного Shift.
fn key(k: &str, mods: i64) -> Vec<Step> {
    let (name, code, kc, text, location) = desc(k);
    let text = if mods & !SHIFT != 0 { String::new() } else { text };
    let down = if text.is_empty() { "rawKeyDown" } else { "keyDown" };
    let mut d = json!({"type": down, "modifiers": mods, "windowsVirtualKeyCode": kc, "code": code, "key": name,
        "autoRepeat": false, "location": location, "isKeypad": false});
    if !text.is_empty() {
        d["text"] = json!(text);
        d["unmodifiedText"] = json!(text);
    }
    vec![
        ("Input.dispatchKeyEvent", d),
        ("Input.dispatchKeyEvent", json!({"type": "keyUp", "modifiers": mods, "key": name, "windowsVirtualKeyCode": kc, "code": code, "location": location})),
    ]
}

fn key_down(k: &str, mods: i64) -> Step {
    key(k, mods).swap_remove(0)
}

fn key_up(k: &str, mods: i64) -> Step {
    key(k, mods).swap_remove(1)
}

fn insert(text: &str) -> Step {
    ("Input.insertText", json!({"text": text}))
}

struct Scenario {
    name: &'static str,
    preset: &'static str,
    steps: Vec<Step>,
}

fn scenarios() -> Vec<Scenario> {
    let sc = |name, preset, steps| Scenario { name, preset, steps };
    let cat = |parts: Vec<Vec<Step>>| parts.into_iter().flatten().collect::<Vec<_>>();
    vec![
        sc("hover", "", vec![mv(700, 500, 0), mv(30, 30, 0), mv(80, 80, 0), mv(100, 100, 0), mv(30, 30, 0), mv(700, 500, 0)]),
        sc("click_button", "", click(320, 40)),
        sc("dblclick", "", cat(vec![vec![mv(100, 100, 0)], press(100, 100, "left", 1, 0), press(100, 100, "left", 2, 0)])),
        sc("right_click", "", cat(vec![vec![mv(100, 100, 0)], press(100, 100, "right", 1, 0)])),
        sc("middle_click", "", cat(vec![vec![mv(100, 100, 0)], press(100, 100, "middle", 1, 0)])),
        sc("click_modifiers", "", cat(vec![vec![mv(320, 40, 0)], press(320, 40, "left", 1, CTRL | SHIFT), press(320, 40, "left", 1, ALT)])),
        sc(
            "drag_select",
            "",
            vec![
                mv(25, 270, 0),
                ("Input.dispatchMouseEvent", json!({"type": "mousePressed", "x": 25, "y": 270, "button": "left", "buttons": 1, "clickCount": 1, "modifiers": 0})),
                mv(100, 270, 1),
                mv(300, 270, 1),
                ("Input.dispatchMouseEvent", json!({"type": "mouseReleased", "x": 300, "y": 270, "button": "left", "buttons": 0, "clickCount": 1, "modifiers": 0})),
            ],
        ),
        sc(
            "wheel",
            "",
            vec![
                mv(100, 380, 0),
                ("Input.dispatchMouseEvent", json!({"type": "mouseWheel", "x": 100, "y": 380, "deltaX": 0, "deltaY": 100, "modifiers": 0})),
            ],
        ),
        sc(
            "type_text",
            "",
            cat(vec![
                click(500, 35),
                vec![key_down("Shift", 0)],
                key("A", SHIFT),
                vec![key_up("Shift", SHIFT)],
                key("b", 0),
                key("1", 0),
                key("Backspace", 0),
                key("Enter", 0),
            ]),
        ),
        sc("tab", "", cat(vec![click(500, 35), key("Tab", 0), key("Tab", 0)])),
        sc(
            "textarea_nav",
            "",
            cat(vec![
                click(500, 100),
                vec![insert("hello world")],
                key("ArrowLeft", 0),
                key("ArrowLeft", 0),
                key("Home", 0),
                key("End", 0),
                vec![key_down("Shift", 0)],
                key("ArrowLeft", SHIFT),
                key("ArrowLeft", SHIFT),
                vec![key_up("Shift", SHIFT)],
                key("Enter", 0),
            ]),
        ),
        sc(
            "select_all_delete",
            "preset",
            cat(vec![click(500, 35), vec![key_down("Control", 0)], key("a", CTRL), vec![key_up("Control", CTRL)], key("Backspace", 0)]),
        ),
        sc("contenteditable", "", cat(vec![click(500, 190), vec![insert("héllo")], key("x", 0), key("Backspace", 0)])),
        sc("label_click", "", click(300, 130)),
        sc("link_click", "", click(300, 90)),
        sc("focus_change", "", cat(vec![click(500, 35), click(320, 40), click(100, 100)])),
    ]
}

fn eval(d: &mut dyn Driver, sid: &str, expr: &str) -> Result<Value, String> {
    let r = d.call("Runtime.evaluate", json!({"expression": expr, "awaitPromise": true, "returnByValue": true}), Some(sid), 30)?;
    if let Some(e) = r.get("exceptionDetails") {
        return Err(format!("{expr}: {}", e["exception"]["description"]));
    }
    Ok(r["result"]["value"].clone())
}

/// Открывает страницу ворот во вьюпорте 800×600 и прогоняет все сценарии.
fn run_all(d: &mut dyn Driver, port: u16) -> Result<Value, String> {
    let t = d.call("Target.createTarget", json!({"url": "about:blank"}), None, 20)?;
    let target = t["targetId"].as_str().ok_or("нет targetId")?.to_string();
    let a = d.call("Target.attachToTarget", json!({"targetId": target, "flatten": true}), None, 20)?;
    let sid = a["sessionId"].as_str().ok_or("нет sessionId")?.to_string();
    let sid = sid.as_str();
    d.call("Page.enable", json!({}), Some(sid), 20)?;
    if d.override_metrics() {
        d.call(
            "Emulation.setDeviceMetricsOverride",
            // только вьюпорт: подмена экрана и позиции меняет window.screenX/outer*, но не screenX
            // событий (те — от настоящего окна), и смещение окна стало бы несверяемым
            json!({"width": W, "height": H, "deviceScaleFactor": 1, "mobile": false}),
            Some(sid),
            20,
        )?;
    }
    // фокус страницы не зависит от фокуса окна ОС (как в Playwright); у нас страница всегда в фокусе
    let _ = d.call("Emulation.setFocusEmulationEnabled", json!({"enabled": true}), Some(sid), 20);
    d.call("Page.navigate", json!({"url": format!("http://127.0.0.1:{port}/input.html")}), Some(sid), 40)?;
    let mut ready = false;
    for _ in 0..80 {
        if eval(d, sid, "document.readyState === 'complete' && typeof __dump === 'function'")? == json!(true) {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    if !ready {
        return Err("страница ворот не загрузилась".into());
    }
    let mut out = Map::new();
    for s in scenarios() {
        // мышь в нейтральную точку до сброса журнала: сценарий начинается с известного положения
        let (m, p) = mv(790, 590, 0);
        d.call(m, p, Some(sid), 20)?;
        eval(d, sid, &format!("__reset({})", json!(s.preset)))?;
        let mut errors = Vec::new();
        for (i, (m, p)) in s.steps.into_iter().enumerate() {
            if let Err(e) = d.call(m, p, Some(sid), 20) {
                errors.push(json!(format!("шаг {i}: {e}")));
            }
        }
        let dump = eval(d, sid, "__dump()")?;
        let mut v: Value = serde_json::from_str(dump.as_str().ok_or("__dump: не строка")?).map_err(|e| e.to_string())?;
        v["errors"] = json!(errors);
        out.insert(s.name.into(), v);
    }
    let _ = d.call("Target.closeTarget", json!({"targetId": target}), None, 10);
    Ok(Value::Object(out))
}

// ---------- сбор и ворота ----------

pub fn collect_input(out: &mut Out, _args: &[String]) -> bool {
    // эталон Windows (ADR 076) снимается в свой каталог: ввод идёт через CDP, не через ОС
    let win = collect::collect_windows();
    if !win && collect::gate_platform() != PLATFORM {
        out.line(format!("collect input: только {PLATFORM} (UNTRA_GATE_PLATFORM={PLATFORM})"));
        return false;
    }
    let r = (|| -> Result<(PathBuf, usize), String> {
        let c = cfg()?;
        let dir = if win { collect::ref_dir(&c.version) } else { ref_dir(&c.version) };
        let mut meta: Value = serde_json::from_str(
            &std::fs::read_to_string(dir.join("meta.json")).map_err(|_| "нет meta.json: сначала ./x collect values")?,
        )
        .map_err(|e| format!("meta.json: {e}"))?;
        let port = page_server()?;
        // headless, как Playwright по умолчанию: положение окна и фокус не зависят от оконной системы
        let mut ch = Chrome::start_args(&chrome_bin(&c)?, &["--headless=new"])?;
        let product = ch.call("Browser.getVersion", json!({}), None, collect::START_SECS).map(|v| v["product"].clone());
        let res = product.and_then(|p| run_all(&mut ch, port).map(|v| (p, v)));
        ch.shutdown();
        let (product, chains) = res?;
        if meta["chrome_product"] != product {
            return Err(format!("Chrome {product}, а эталон снят с {}", meta["chrome_product"]));
        }
        let n = chains.as_object().map_or(0, Map::len);
        let text = pretty(&json!({"chains": chains}));
        meta["files"][FILE] = json!(sha_hex(text.as_bytes()));
        meta["input_page_sha256"] = json!(sha_hex(PAGE.as_bytes()));
        std::fs::write(dir.join(FILE), &text)
            .and_then(|_| std::fs::write(dir.join("meta.json"), pretty(&meta)))
            .map_err(|e| format!("запись эталона: {e}"))?;
        Ok((dir.join(FILE), n))
    })();
    match r {
        Ok((p, n)) => {
            out.line(format!("записано: {} ({n} сценариев)", p.display()));
            true
        }
        Err(e) => {
            out.line(format!("collect input: {e}"));
            false
        }
    }
}

fn short(v: &Value) -> String {
    let s = v.to_string();
    if s.chars().count() > 220 { format!("{}…", s.chars().take(220).collect::<String>()) } else { s }
}

const BY_WINDOW: &str = "= начало окна просмотра + client";
// Метка записана в эталоны, поэтому текст не меняется; само решение теперь ADR 149 (прежний номер 064).
const BY_DEVICE: &str = "по устройству (ADR 064)";

/// Окно из профиля в тех же полях, что `state.win` страницы.
fn profile_window() -> Result<Value, String> {
    let p: Value = serde_json::from_str(&std::fs::read_to_string(root().join(PROFILE)).map_err(|e| format!("{PROFILE}: {e}"))?)
        .map_err(|e| format!("{PROFILE}: {e}"))?;
    let w = &p["screen"]["window"];
    Ok(json!({"screenX": w["screen_x"], "screenY": w["screen_y"], "outerWidth": w["outer_width"],
        "outerHeight": w["outer_height"], "innerWidth": w["inner_width"], "innerHeight": w["inner_height"]}))
}

/// Начало окна просмотра на экране по окну страницы: рамки слева, справа и снизу равны
/// `(outer − inner) / 2`, остальная разница высот — панели сверху.
fn viewport_origin(win: &Value) -> (f64, f64) {
    let f = |k: &str| win[k].as_f64().unwrap_or(0.0);
    let side = (f("outerWidth") - f("innerWidth")).max(0.0) / 2.0;
    let top = ((f("outerHeight") - f("innerHeight")).max(0.0) - side).max(0.0);
    (f("screenX") + side, f("screenY") + top)
}

/// Приводит сценарий к сравнимому виду.
/// - screenX/Y: вместо абсолютных значений — совпадение с началом окна просмотра + clientX/Y
///   (у нас — по окну профиля, у эталона — постоянное смещение его окна). PointerEvent (кроме click-подобных) — дробные,
///   остальные MouseEvent — целые (Blink округляет вниз).
/// - Поля устройства мыши (pressure, tangentialPressure, tilt, twist, width/height) у Chrome при
///   вводе через CDP идут из умолчаний вызова, а не от устройства: сверяются с правилом устройства
///   W3C, а не с эталоном (ADR 149). `profile` — у нашей стороны: её окно должно быть окном профиля.
fn normalize(scn: &Value, profile: Option<&Value>) -> Value {
    let mut v = scn.clone();
    let win = v["state"]["win"].clone();
    // У эталона (headless) геометрия окна несогласована: outer меньше inner, а screenX событий
    // идёт от настоящего окна, не от window.screenX. Поэтому у него сверяется только постоянство
    // смещения по всем событиям сценария (начало — по первому событию); у нас — окно профиля.
    let (ox, oy) = match profile {
        Some(_) => viewport_origin(&win),
        None => v["log"]
            .as_array()
            .and_then(|l| l.iter().find(|e| e["screenX"].is_number() && e["clientX"].is_number()))
            .map(|e| {
                let f = |k: &str| e[k].as_f64().unwrap_or(0.0);
                (f("screenX") - f("clientX"), f("screenY") - f("clientY"))
            })
            .unwrap_or((0.0, 0.0)),
    };
    v["state"]["win"] = match profile {
        Some(p) if *p != win => win,
        _ => json!("окно из профиля / окно эталона"),
    };
    for e in v["log"].as_array_mut().into_iter().flatten() {
        let ty = e["type"].as_str().unwrap_or("").to_string();
        let frac = ty.starts_with("pointer");
        for (s, c, o) in [("screenX", "clientX", ox), ("screenY", "clientY", oy)] {
            let (Some(sv), Some(cv)) = (e[s].as_f64(), e[c].as_f64()) else { continue };
            let want = if frac { o + cv } else { (o + cv).floor() };
            if sv == want {
                e[s] = json!(BY_WINDOW);
            } else {
                e[s] = json!(format!("{sv} (ожидалось {want})"));
            }
        }
        if e["pointerType"] == "mouse" {
            // Blink (mouse_event_manager.cc, DispatchMouseEvent): у click/auxclick/contextmenu pressure не ставится — 0.
            let down = e["buttons"].as_i64().unwrap_or(0) != 0 && !matches!(ty.as_str(), "click" | "auxclick" | "contextmenu");
            for (k, rule) in [("pressure", if down { 0.5 } else { 0.0 }), ("tangentialPressure", 0.0), ("tiltX", 0.0),
                ("tiltY", 0.0), ("twist", 0.0), ("width", 1.0), ("height", 1.0)]
            {
                if profile.is_none() || e[k].as_f64() == Some(rule) {
                    e[k] = json!(BY_DEVICE);
                }
            }
        }
    }
    v
}

/// Первое расхождение сценария: журнал по индексу, затем состояние и ошибки шагов.
fn first_diff(want: &Value, got: &Value) -> Option<String> {
    let (w, g) = (want["log"].as_array().cloned().unwrap_or_default(), got["log"].as_array().cloned().unwrap_or_default());
    for i in 0..w.len().max(g.len()) {
        let (a, b) = (w.get(i).unwrap_or(&Value::Null), g.get(i).unwrap_or(&Value::Null));
        if a != b {
            let what = match (a.as_object(), b.as_object()) {
                (Some(ao), Some(bo)) if ao.get("type") == bo.get("type") => {
                    let mut f: Vec<String> = ao
                        .iter()
                        .filter(|(k, v)| bo.get(*k) != Some(*v))
                        .map(|(k, v)| format!("{k}: {v} ≠ {}", bo.get(k).unwrap_or(&Value::Null)))
                        .collect();
                    f.extend(bo.keys().filter(|k| !ao.contains_key(*k)).map(|k| format!("лишнее {k}")));
                    format!("{} {}", a["type"].as_str().unwrap_or(""), f.join(", "))
                }
                _ => format!("Chrome {} / мы {}", short(a), short(b)),
            };
            return Some(format!("событие {i} (Chrome {}, мы {}): {what}", w.len(), g.len()));
        }
    }
    for k in ["state", "errors"] {
        if want[k] != got[k] {
            return Some(format!("{k}: Chrome {} / мы {}", short(&want[k]), short(&got[k])));
        }
    }
    None
}

pub fn gate(out: &mut Out, args: &[String]) -> bool {
    match args.first().map(String::as_str) {
        Some("chain") => chain(out),
        Some("smoke") => crate::input_smoke::smoke(out),
        Some("human") => {
            out.line("input human: нет записей людей (ADR 016)");
            false
        }
        _ => {
            out.line("input chain|smoke|human");
            false
        }
    }
}

fn chain(out: &mut Out) -> bool {
    let r = (|| -> Result<(Value, Value), String> {
        let c = cfg()?;
        let path = ref_dir(&c.version).join(FILE);
        let text = std::fs::read_to_string(&path).map_err(|_| format!("нет эталона {}: ./x collect input на Linux", path.display()))?;
        let want: Value = serde_json::from_str(&text).map_err(|e| format!("эталон: {e}"))?;
        let port = page_server()?;
        let mut u = Untra::start()?;
        let got = run_all(&mut u, port)?;
        // Наш снимок — рядом со сборкой (вне git), для разбора расхождений целиком.
        let dump = root().join("target").join("input-chain.got.json");
        let _ = std::fs::create_dir_all(dump.parent().unwrap_or(&dump)).and_then(|_| std::fs::write(&dump, pretty(&got)));
        Ok((want["chains"].clone(), got))
    })();
    let (want, got) = match r {
        Ok(v) => v,
        Err(e) => {
            out.line(format!("input chain: {e}"));
            return false;
        }
    };
    let Some(want) = want.as_object() else {
        out.line("input chain: в эталоне нет chains");
        return false;
    };
    let win = match profile_window() {
        Ok(v) => v,
        Err(e) => {
            out.line(format!("input chain: {e}"));
            return false;
        }
    };
    let mut bad = Vec::new();
    for (name, w) in want {
        let (w, g) = (normalize(w, None), normalize(&got[name], Some(&win)));
        if let Some(d) = first_diff(&w, &g) {
            bad.push(format!("{name}: {d}"));
        }
    }
    let n = want.len();
    out.line(format!("input chain: совпало {}/{n} сценариев", n - bad.len()));
    for b in &bad {
        out.line(format!("  {b}"));
    }
    bad.is_empty()
}
