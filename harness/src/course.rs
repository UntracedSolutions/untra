//! Ворота `./x course`: `untra mcp` по stdio против локального HTTPS-сервера.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rcgen::{CertificateParams, KeyPair};
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use serde_json::{Value, json};

use crate::{Out, root};

const HOST: &str = "course.test";
/// Предел длины описания инструмента `fetch` (символов).
const DESCRIPTION_MAX: usize = 400;

type Case<'a> = Box<dyn Fn() -> Result<(), String> + 'a>;
type Hits = Arc<Mutex<HashMap<String, (u32, Option<String>)>>>;

struct Site {
    port: u16,
    ca_pem: String,
    hits: Hits,
}

fn page(status: &str, ctype: &str, extra: &[&str], body: &[u8]) -> Vec<u8> {
    let mut h = format!("HTTP/1.1 {status}\r\ncontent-type: {ctype}\r\ncontent-length: {}\r\nconnection: close\r\n", body.len());
    for e in extra {
        h.push_str(&format!("{e}\r\n"));
    }
    h.push_str("\r\n");
    let mut v = h.into_bytes();
    v.extend_from_slice(body);
    v
}

fn route(path: &str, cookie: Option<&str>, ua: Option<&str>) -> Vec<u8> {
    let html = "text/html; charset=utf-8";
    match path {
        "/" => page("200 OK", html, &[], concat!(
            "<!doctype html><html><head><title> Course  Page </title><script>var secret=1</script></head><body>",
            "<h1>Heading</h1><p>Hello <b>world</b>, <a href=\"/next\">Next</a>.</p><ul><li>one</li><li>two</li></ul>",
            "<img src=\"/logo.png\" alt=\"Logo\"><img src=\"/x.png\" alt=\"\"><div hidden>hidden-text</div>",
            "<noscript>noscript-text</noscript><pre>code  line</pre></body></html>").as_bytes()),
        "/redir" => page("302 Found", html, &["location: /"], b""),
        "/cookie" => page("200 OK", html, &["set-cookie: sid=abc123; Path=/"], b"<title>Cookie</title><p>set</p>"),
        "/whoami" => page("200 OK", "text/plain", &[], format!("cookie: {}", cookie.unwrap_or("none")).as_bytes()),
        "/ua" => page("200 OK", "text/plain", &[], ua.unwrap_or("none").as_bytes()),
        "/long" => {
            let body: String = (0..3000).map(|i| format!("<p>word{i} lorem ipsum dolor</p>")).collect();
            page("200 OK", html, &[], format!("<title>Long</title>{body}").as_bytes())
        }
        // «Привет» в windows-1251, кодировка только в заголовке.
        "/cp1251" => page("200 OK", "text/html; charset=windows-1251", &[], b"<title>\xCF\xF0\xE8\xE2\xE5\xF2</title><p>\xCF\xF0\xE8\xE2\xE5\xF2</p>"),
        "/data.bin" => page("200 OK", "application/octet-stream", &[], &[0, 1, 2, 3]),
        _ => page("404 Not Found", html, &[], b"<title>Gone</title><p>no</p>"),
    }
}

fn serve(tcp: TcpStream, cfg: Arc<ServerConfig>, hits: Hits) {
    let _ = tcp.set_read_timeout(Some(Duration::from_secs(5)));
    let Ok(conn) = ServerConnection::new(cfg) else { return };
    let mut s = StreamOwned::new(conn, tcp);
    let mut req = Vec::new();
    let mut buf = [0u8; 2048];
    while !req.windows(4).any(|w| w == b"\r\n\r\n") {
        match s.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => req.extend_from_slice(&buf[..n]),
        }
    }
    let text = String::from_utf8_lossy(&req).to_string();
    let path = text.split_whitespace().nth(1).unwrap_or("/").to_string();
    let header = |name: &str| {
        text.lines().find_map(|l| l.split_once(':').filter(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.trim().to_string()))
    };
    let (cookie, ua) = (header("cookie"), header("user-agent"));
    {
        let mut h = hits.lock().expect("журнал");
        let e = h.entry(path.clone()).or_insert((0, None));
        e.0 += 1;
        e.1 = cookie.clone();
    }
    let _ = s.write_all(&route(&path, cookie.as_deref(), ua.as_deref()));
    s.conn.send_close_notify();
    let _ = s.flush();
}

fn start_site() -> Result<Site, String> {
    let key = KeyPair::generate().map_err(|e| e.to_string())?;
    let cert = CertificateParams::new(vec![HOST.to_string()])
        .and_then(|p| p.self_signed(&key))
        .map_err(|e| e.to_string())?;
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut cfg = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .and_then(|b| {
            b.with_no_client_auth().with_single_cert(
                vec![cert.der().clone()],
                PrivateKeyDer::from(PrivatePkcs8KeyDer::from(key.serialize_der())),
            )
        })
        .map_err(|e| e.to_string())?;
    cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    let cfg = Arc::new(cfg);
    let l = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    let port = l.local_addr().map_err(|e| e.to_string())?.port();
    let hits: Hits = Arc::default();
    let h = hits.clone();
    std::thread::spawn(move || {
        for c in l.incoming().flatten() {
            let (cfg, h) = (cfg.clone(), h.clone());
            std::thread::spawn(move || serve(c, cfg, h));
        }
    });
    Ok(Site { port, ca_pem: cert.pem(), hits })
}

/// Поля ответа инструмента MCP для программ: модель их не видит, её ответ — `content`.
pub(crate) fn fields(r: &Value) -> &Value {
    &r["_meta"]["untra"]
}

pub(crate) struct Mcp {
    pub(crate) child: Child,
    rx: Receiver<String>,
    id: u64,
    /// Срок ответа на один вызов (умолчание 40 с).
    pub(crate) timeout: Duration,
}

impl Mcp {
    pub(crate) fn spawn(args: &[String], env_profile: Option<&Path>) -> Result<Mcp, String> {
        let envs: Vec<(&str, PathBuf)> = env_profile.map(|p| ("UNTRA_PROFILE", p.to_path_buf())).into_iter().collect();
        Mcp::spawn_env(args, &envs)
    }

    fn spawn_env(args: &[String], envs: &[(&str, PathBuf)]) -> Result<Mcp, String> {
        let mut cmd = Command::new(crate::untra_bin());
        // Профиль ворот — чужой архитектуры (x86_64 на хосте ARM64); course проверяет протокол, а не её (ADR 044).
        cmd.env("UNTRA_ALLOW_ARCH_MISMATCH", "1");
        cmd.arg("mcp").args(args).env_remove("UNTRA_PROFILE").envs(envs.iter().map(|(k, v)| (k, v)));
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("запуск: {e}"))?;
        let out = child.stdout.take().ok_or("нет stdout")?;
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            for l in BufReader::new(out).lines().map_while(Result::ok) {
                if tx.send(l).is_err() {
                    break;
                }
            }
        });
        Ok(Mcp { child, rx, id: 0, timeout: Duration::from_secs(40) })
    }

    fn send(&mut self, v: Value) -> Result<(), String> {
        let stdin = self.child.stdin.as_mut().ok_or("stdin закрыт")?;
        writeln!(stdin, "{v}").and_then(|_| stdin.flush()).map_err(|e| e.to_string())
    }

    pub(crate) fn rpc(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.id += 1;
        let id = self.id;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))?;
        loop {
            let line = self.rx.recv_timeout(self.timeout).map_err(|_| format!("{method}: нет ответа"))?;
            let v: Value = serde_json::from_str(&line).map_err(|e| format!("не JSON: {e}"))?;
            if v["id"] == json!(id) {
                return match v.get("error") {
                    Some(e) => Err(format!("{method}: {e}")),
                    None => Ok(v["result"].clone()),
                };
            }
        }
    }

    pub(crate) fn init(&mut self) -> Result<Value, String> {
        let r = self.rpc(
            "initialize",
            json!({"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "course", "version": "0"}}),
        )?;
        self.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))?;
        Ok(r)
    }

    /// `tools/call fetch`: (ошибка инструмента?, поля для программ, текст).
    pub(crate) fn fetch(&mut self, args: Value) -> Result<(bool, Value, String), String> {
        let r = self.rpc("tools/call", json!({"name": "fetch", "arguments": args}))?;
        let text = r["content"][0]["text"].as_str().unwrap_or("").to_string();
        Ok((r["isError"] == json!(true), fields(&r).clone(), text))
    }

    pub(crate) fn finish(mut self) -> Option<i32> {
        drop(self.child.stdin.take());
        let end = std::time::Instant::now() + Duration::from_secs(10);
        while std::time::Instant::now() < end {
            if let Ok(Some(s)) = self.child.try_wait() {
                return s.code();
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        None
    }
}

fn check(c: bool, what: &str) -> Result<(), String> {
    if c { Ok(()) } else { Err(what.to_string()) }
}

struct Env {
    site: Site,
    profile: PathBuf,
    ca: PathBuf,
    dir: PathBuf,
}

impl Env {
    fn args(&self, extra: &[&str]) -> Vec<String> {
        let mut a: Vec<String> = ["--profile", self.profile.to_str().unwrap_or(""), "--ca-file", self.ca.to_str().unwrap_or(""), "--resolve"]
            .map(String::from)
            .to_vec();
        a.push(format!("{HOST}:{}:127.0.0.1", self.site.port));
        a.extend(extra.iter().map(|s| s.to_string()));
        a
    }
    fn url(&self, p: &str) -> String {
        format!("https://{HOST}:{}{p}", self.site.port)
    }
    fn hits(&self, p: &str) -> u32 {
        self.site.hits.lock().map(|h| h.get(p).map_or(0, |e| e.0)).unwrap_or(0)
    }
}

fn main_session(e: &Env) -> Result<(), String> {
    let mut m = Mcp::spawn(&e.args(&["--allow-private"]), None)?;
    let init = m.init()?;
    check(init["serverInfo"]["name"] == "untra" && init["serverInfo"]["version"].as_str().is_some_and(|v| !v.is_empty()), "initialize: serverInfo")?;
    let tools = m.rpc("tools/list", json!({}))?;
    let list = tools["tools"].as_array().ok_or("tools/list: нет массива")?;
    // Без полевого слоя признаков профиля ОС сервер даёт только `fetch`; с ним (эталон
    // платформы есть) — ещё и инструменты страницы. Других составов нет.
    let names: Vec<&str> = list.iter().filter_map(|t| t["name"].as_str()).collect();
    check(names.len() == list.len() && names.contains(&"fetch"), "tools/list: есть fetch")?;
    check(names.len() == 1 || names.contains(&"navigate"), "tools/list: только fetch или полный набор с navigate")?;
    for t in list {
        let d = t["description"].as_str().unwrap_or("");
        check(!d.is_empty() && d.chars().count() <= DESCRIPTION_MAX, "tools/list: длина описания")?;
    }

    let (err, meta, text) = m.fetch(json!({"url": e.url("/")}))?;
    check(!err && meta["status"] == 200 && meta["title"] == "Course Page", "/: статус и заголовок")?;
    for want in ["# Heading", "Hello world, [Next](", "/next).", "- one", "![Logo](", "/logo.png)", "code  line"] {
        check(text.contains(want), &format!("/: нет {want:?}"))?;
    }
    for bad in ["secret", "hidden-text", "noscript-text", "x.png"] {
        check(!text.contains(bad), &format!("/: лишнее {bad:?}"))?;
    }
    let (_, t, _) = m.fetch(json!({"url": e.url("/"), "format": "text"}))?;
    check(t["status"] == 200, "/ text")?;
    let (_, _, text) = m.fetch(json!({"url": e.url("/"), "format": "text"}))?;
    check(!text.contains("# Heading") && text.contains("Heading"), "/ text: без разметки")?;
    let (_, _, text) = m.fetch(json!({"url": e.url("/"), "format": "html"}))?;
    check(text.contains("<h1>Heading</h1>"), "/ html: исходник")?;

    let (_, meta, _) = m.fetch(json!({"url": e.url("/redir")}))?;
    check(meta["redirects"] == 1 && meta["url"] == e.url("/"), "/redir: редирект")?;

    m.fetch(json!({"url": e.url("/cookie")}))?;
    let (_, _, text) = m.fetch(json!({"url": e.url("/whoami")}))?;
    check(text.contains("sid=abc123"), "/whoami: cookie не ушла")?;

    let mut got = 0;
    let mut cursor = 0;
    let mut pages = 0;
    loop {
        let (err, meta, text) = m.fetch(json!({"url": e.url("/long"), "max_chars": 5000, "cursor": cursor}))?;
        check(!err, "/long: ошибка")?;
        let body = text.split("\n\n").skip(1).collect::<Vec<_>>().join("\n\n");
        check(body.chars().count() <= 5000 && !body.ends_with("lorem ip"), "/long: размер или обрыв слова")?;
        got += body.chars().count();
        pages += 1;
        match meta["next_cursor"].as_u64() {
            Some(n) => cursor = n,
            None => break,
        }
        check(pages < 100, "/long: цикл")?;
    }
    check(pages > 2 && got > 60000, "/long: страницы")?;
    check(e.hits("/long") == 1, "/long: cursor ходит в сеть заново")?;

    let (_, meta, text) = m.fetch(json!({"url": e.url("/cp1251")}))?;
    check(meta["title"] == "Привет" && text.contains("Привет"), "/cp1251: кодировка")?;
    let (err, meta, _) = m.fetch(json!({"url": e.url("/data.bin")}))?;
    check(!err && meta["binary"] == true && meta["bytes"] == 4, "/data.bin: метаданные")?;
    let (err, _, text) = m.fetch(json!({"url": e.url("/missing")}))?;
    check(err && text.contains("404"), "/missing: ошибка 404")?;
    m.finish();
    Ok(())
}

fn private_refused(e: &Env) -> Result<(), String> {
    let mut m = Mcp::spawn(&e.args(&[]), None)?;
    m.init()?;
    let (err, _, text) = m.fetch(json!({"url": format!("http://127.0.0.1:{}/", e.site.port)}))?;
    check(err && text.contains("not allowed"), "частный адрес не отклонён")?;
    let (err, _, _) = m.fetch(json!({"url": e.url("/")}))?;
    check(err, "имя в частный адрес не отклонено")?;
    m.finish();
    Ok(())
}

/// Каталог настроек внутри `home`: окружение процесса и путь файла профиля по умолчанию.
fn settings(home: &Path) -> (Vec<(&'static str, PathBuf)>, PathBuf) {
    let base = if cfg!(windows) {
        home.join("appdata")
    } else if cfg!(target_os = "macos") {
        home.join("Library/Application Support")
    } else {
        home.join("xdg")
    };
    let envs = vec![("HOME", home.to_path_buf()), ("XDG_CONFIG_HOME", home.join("xdg")), ("APPDATA", home.join("appdata"))];
    (envs, base.join("untra").join("profile.json"))
}

/// Без `--profile`: файл создаётся в каталоге настроек, сеть идёт с его UA, второй запуск берёт
/// тот же файл. Явный отсутствующий файл — отказ, подмены профилем по умолчанию нет.
fn no_profile(e: &Env) -> Result<(), String> {
    let (envs, file) = settings(&e.dir.join("home"));
    let args = e.args(&["--allow-private"]);
    let mut first: Option<Vec<u8>> = None;
    for run in ["первый запуск", "второй запуск"] {
        let mut m = Mcp::spawn_env(&args[2..], &envs)?;
        m.init()?;
        let (err, _, text) = m.fetch(json!({"url": e.url("/ua")}))?;
        m.finish();
        let bytes = std::fs::read(&file).map_err(|x| format!("{run}: профиль по умолчанию не создан: {x}"))?;
        let profile = untra_profile::load(&String::from_utf8_lossy(&bytes)).map_err(|x| format!("{run}: профиль не читается: {x}"))?;
        let ua = Some(profile.net.user_agent.as_str()).filter(|u| !u.is_empty()).ok_or("в профиле нет UA")?;
        check(!err && text.contains(ua), &format!("{run}: UA в сети не из профиля по умолчанию"))?;
        check(first.get_or_insert_with(|| bytes.clone()) == &bytes, "второй запуск сменил профиль по умолчанию")?;
    }

    let (envs, file) = settings(&e.dir.join("home-missing"));
    let missing = e.dir.join("missing.json");
    let out = Command::new(crate::untra_bin())
        .arg("mcp")
        .arg("--profile")
        .arg(&missing)
        .env_remove("UNTRA_PROFILE")
        .envs(envs)
        .stdin(Stdio::null())
        .output()
        .map_err(|x| x.to_string())?;
    check(!out.status.success() && String::from_utf8_lossy(&out.stderr).contains("missing.json"), "явный отсутствующий профиль не отклонён")?;
    check(!file.exists(), "явный отсутствующий профиль подменён профилем по умолчанию")
}

fn persisted_session(e: &Env) -> Result<(), String> {
    let sess = e.dir.join("session");
    let sess = sess.to_str().ok_or("путь")?;
    let args = e.args(&["--allow-private", "--session", sess]);
    let mut a = Mcp::spawn(&args, Some(&e.profile))?;
    a.init()?;
    a.fetch(json!({"url": e.url("/cookie")}))?;
    a.finish();
    let mut b = Mcp::spawn(&args[2..], Some(&e.profile))?; // профиль — из UNTRA_PROFILE
    b.init()?;
    let (_, _, text) = b.fetch(json!({"url": e.url("/whoami")}))?;
    b.finish();
    check(text.contains("sid=abc123"), "сессия не пережила перезапуск")
}

pub fn gate(out: &mut Out) -> bool {
    let site = match start_site() {
        Ok(s) => s,
        Err(e) => return fail(out, "сервер", &e),
    };
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let dir = Path::new(crate::collect::TMP_BASE).join(format!("course-{}-{nanos}", std::process::id()));
    if let Err(e) = std::fs::create_dir_all(&dir) {
        return fail(out, "каталог", &e.to_string());
    }
    let ca = dir.join("ca.pem");
    let _ = std::fs::write(&ca, &site.ca_pem);
    let profile = root().join("crates/profile/examples/linux-chrome157-draft.json");
    let env = Env { site, profile, ca, dir };
    let mut ok = true;
    let cases: [(&str, Case); 4] = [
        ("сценарий", Box::new(|| main_session(&env))),
        ("частные адреса", Box::new(|| private_refused(&env))),
        ("без профиля", Box::new(|| no_profile(&env))),
        ("сессия на диске", Box::new(|| persisted_session(&env))),
    ];
    for (name, f) in cases {
        match f() {
            Ok(()) => out.line(format!("course {name}: зелёный")),
            Err(e) => {
                ok = false;
                out.line(format!("course {name}: КРАСНЫЙ: {e}"));
            }
        }
    }
    let _ = std::fs::remove_dir_all(&env.dir);
    ok
}

fn fail(out: &mut Out, what: &str, e: &str) -> bool {
    out.line(format!("course {what}: {e}"));
    false
}
