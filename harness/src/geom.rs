//! Ворота `./x geom` (ADR 040): `geom text` — ширины строк в одну строку точно, как у Chrome на
//! Linux (ADR 011) или, при `UNTRA_GATE_PLATFORM=windows-x64`, на Windows (ADR 083); эталон
//! `reference/<платформа>/chrome-<версия>/geom.json` снимает `./x collect geom`.
//! `geom box` (он же `geom elements`) — прямоугольники всех элементов корпуса
//! `harness/pages/geom/` против Chrome, доля в пределах 1 px; эталон `geom-box.json` снимает
//! `./x collect geom box`. Уровень `style` — позже.

use crate::collect::{self, cfg, eval_in_chrome, pretty, sha_hex, Chrome};
use crate::{root, untra_bin, Out};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const GEOM_JS: &str = include_str!("../collect/geom.js");
/// Строка `geom.js` со списком семейств Linux; у эталона Windows на её месте — `WIN_FAMS`.
const FAMS_LINE: &str = "  const fams = [";
/// Семейства `geom text` для windows-x64 (ADR 083): из поставки Windows, есть в `fonts/local` эталона.
const WIN_FAMS: &[&str] = &[
    "Arial", "Segoe UI", "Consolas", "Times New Roman", "Courier New", "Cambria", "Tahoma", "Verdana",
    "Calibri", "Georgia", "Trebuchet MS", "sans-serif", "serif", "monospace",
];
pub(crate) const BOX_JS: &str = include_str!("../collect/geom_box.js");
pub(crate) const BOX_FILE: &str = "geom-box.json";
pub(crate) const PLATFORM: &str = "linux-x64";
/// Цель плана для `geom box` (PLAN.md, раздел 6, этап 4): доля элементов в пределах 1 px.
const BOX_TARGET_PCT: f64 = 95.0;
pub(crate) const BOX_TOL_PX: f64 = 1.0;
/// Предел одного запуска untra на странице корпуса.
const UNTRA_LIMIT_S: u64 = 120;

pub(crate) fn ref_file(platform: &str, version: &str) -> PathBuf {
    root().join("reference").join(platform).join(format!("chrome-{version}"))
}

/// Скрипт корпуса `geom text` для платформы эталона: у Linux — `geom.js` как есть.
fn geom_js(platform: &str) -> String {
    if platform != collect::WIN_PLATFORM {
        return GEOM_JS.to_string();
    }
    GEOM_JS
        .lines()
        .map(|l| {
            if l.starts_with(FAMS_LINE) { format!("  const fams = {};\n", json!(WIN_FAMS)) } else { format!("{l}\n") }
        })
        .collect()
}

/// Платформа эталона `geom`: windows-x64, если она задана воротам или сбору, иначе linux-x64.
pub(crate) fn ref_platform() -> &'static str {
    if collect::gate_platform() == collect::WIN_PLATFORM { collect::WIN_PLATFORM } else { PLATFORM }
}

fn items(text: &str, who: &str) -> Result<serde_json::Map<String, Value>, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("{who}: не JSON: {e}"))?;
    v["items"].as_object().cloned().ok_or(format!("{who}: нет items"))
}

pub fn collect_geom(out: &mut Out, args: &[String]) -> bool {
    match args.first().map(String::as_str) {
        Some("box") => return collect_box(out, &args[1..]),
        Some("style") => return crate::geom_why::collect_style(out, &args[1..]),
        _ => {}
    }
    // эталон Windows (ADR 076) снимается в свой каталог; иначе — только linux-x64
    let win = collect::collect_windows();
    if !win && collect::gate_platform() != PLATFORM {
        out.line(format!("collect geom: только {PLATFORM} (UNTRA_GATE_PLATFORM={PLATFORM})"));
        return false;
    }
    let c = match cfg() {
        Ok(c) => c,
        Err(e) => {
            out.line(e);
            return false;
        }
    };
    let script = geom_js(ref_platform());
    let (text, product) = match eval_in_chrome(&c, &script, 120) {
        Ok(r) => r,
        Err(e) => {
            out.line(format!("сбор: {e}"));
            return false;
        }
    };
    let n = match items(&text, "Chrome") {
        Ok(m) => m.len(),
        Err(e) => {
            out.line(e);
            return false;
        }
    };
    let dir = if win { collect::ref_dir(&c.version) } else { ref_file(PLATFORM, &c.version) };
    let Ok(mut meta) = std::fs::read_to_string(dir.join("meta.json"))
        .map_err(|e| e.to_string())
        .and_then(|t| serde_json::from_str::<Value>(&t).map_err(|e| e.to_string()))
    else {
        out.line("нет meta.json: сначала ./x collect values");
        return false;
    };
    if meta["chrome_product"] != json!(product) {
        out.line(format!("Chrome {product}, а эталон снят с {}", meta["chrome_product"]));
        return false;
    }
    let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    let text = pretty(&v);
    meta["files"]["geom.json"] = json!(sha_hex(text.as_bytes()));
    meta["geom_script_sha256"] = json!(sha_hex(script.as_bytes()));
    if let Err(e) = std::fs::write(dir.join("geom.json"), &text)
        .and_then(|_| std::fs::write(dir.join("meta.json"), pretty(&meta)))
    {
        out.line(format!("запись эталона: {e}"));
        return false;
    }
    out.line(format!("записано: {} ({n} строк)", dir.join("geom.json").display()));
    true
}

pub fn gate(out: &mut Out, args: &[String]) -> bool {
    match args.first().map(String::as_str) {
        None | Some("text") => text(out),
        Some("box" | "elements") => gate_box(out, &args[1..]),
        Some("why") => crate::geom_why::why(out, &args[1..]),
        Some("min") => crate::geom_why::min(out, &args[1..]),
        Some(l) => {
            out.line(format!(
                "geom {l}: не реализовано; есть: geom text, geom box [--ref <файл>] [<страница>], geom why, geom min"
            ));
            false
        }
    }
}

fn text(out: &mut Out) -> bool {
    let c = match cfg() {
        Ok(c) => c,
        Err(e) => {
            out.line(e);
            return false;
        }
    };
    let pl = ref_platform();
    let want = match std::fs::read_to_string(ref_file(pl, &c.version).join("geom.json")) {
        Ok(t) => t,
        Err(_) => {
            out.line(format!("нет эталона {pl}/geom.json: ./x collect geom"));
            return false;
        }
    };
    let script = geom_js(pl);
    let taken = std::fs::read_to_string(ref_file(pl, &c.version).join("meta.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .map(|m| m["geom_script_sha256"].clone());
    if taken != Some(json!(sha_hex(script.as_bytes()))) {
        out.line(format!("{pl}/geom.json снят другим скриптом: ./x collect geom"));
        return false;
    }
    let want = match items(&want, "эталон") {
        Ok(m) => m,
        Err(e) => {
            out.line(e);
            return false;
        }
    };
    let o = Command::new(untra_bin())
        .arg("run")
        .arg(root().join("harness/pages/geom.html"))
        .args(["--url", "http://127.0.0.1/geom.html", "--profile"])
        .arg(root().join("crates/profile/examples").join(format!("{pl}-cft157-ref.json")))
        .arg("--eval")
        .arg(script)
        .env("UNTRA_GATE_PLATFORM", pl)
        .output();
    let got = match o {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).trim_end().to_string(),
        Ok(o) => {
            out.line("untra run: ошибка");
            for l in crate::tail(&String::from_utf8_lossy(&o.stderr), 5) {
                out.line(format!("  {l}"));
            }
            return false;
        }
        Err(e) => {
            out.line(format!("запуск untra: {e}"));
            return false;
        }
    };
    let got = match items(&got, "untra") {
        Ok(m) => m,
        Err(e) => {
            out.line(e);
            return false;
        }
    };
    let (mut w_ok, mut h_ok, mut bad) = (0, 0, Vec::new());
    for (k, w) in &want {
        let g = got.get(k).cloned().unwrap_or(Value::Null);
        if g[0] == w[0] {
            w_ok += 1;
        } else {
            bad.push(format!("{k}: ширина {} ≠ {}", g[0], w[0]));
        }
        if g[1] == w[1] {
            h_ok += 1;
        }
    }
    let n = want.len();
    out.line(format!("geom text: ширины точно {w_ok}/{n}, высоты точно {h_ok}/{n}"));
    for b in bad.iter().take(12) {
        out.line(format!("  {b}"));
    }
    w_ok == n
}

// ---------- geom box: прямоугольники элементов ----------

/// Один элемент: путь (индексы детей от `<html>`), тег, display, x, y, ширина, высота.
pub(crate) struct Elem {
    pub(crate) path: String,
    pub(crate) tag: String,
    pub(crate) display: String,
    pub(crate) rect: [f64; 4],
}

/// Элементы по страницам корпуса, в порядке страниц.
type PageBoxes = Vec<(String, Vec<Elem>)>;

pub(crate) fn box_dir() -> PathBuf {
    root().join("harness/pages/geom")
}

pub(crate) fn box_profile() -> PathBuf {
    let pl = ref_platform();
    root().join("crates/profile/examples").join(format!("{pl}-cft157-ref.json"))
}

/// Страницы корпуса по имени: (имя файла, содержимое).
pub(crate) fn box_pages() -> Result<Vec<(String, Vec<u8>)>, String> {
    let dir = box_dir();
    let mut v = Vec::new();
    for e in std::fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let p = e.map_err(|e| e.to_string())?.path();
        let Some(name) = p.file_name().and_then(|n| n.to_str()).map(str::to_string) else { continue };
        if name.ends_with(".html") {
            v.push((name, std::fs::read(&p).map_err(|e| format!("{}: {e}", p.display()))?));
        }
    }
    v.sort();
    if v.is_empty() {
        return Err(format!("{}: нет страниц", dir.display()));
    }
    Ok(v)
}

/// Окно и DPR из профиля, с которым идёт untra: (inner_width, inner_height, DPR).
pub(crate) fn box_view() -> Result<(u32, u32, f64), String> {
    let p = box_profile();
    let t = std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    let v: Value = serde_json::from_str(&t).map_err(|e| format!("{}: {e}", p.display()))?;
    let s = &v["screen"];
    let dim = |k: &str| {
        s["window"][k]
            .as_u64()
            .and_then(|x| u32::try_from(x).ok())
            .ok_or(format!("профиль: нет screen.window.{k}"))
    };
    let d = s["device_pixel_ratio"].as_f64().ok_or("профиль: нет screen.device_pixel_ratio")?;
    Ok((dim("inner_width")?, dim("inner_height")?, d))
}

/// Разбор результата `geom_box.js`; окно страницы обязано совпасть с профилем.
pub(crate) fn parse_box(text: &str, view: (u32, u32, f64), who: &str) -> Result<Vec<Elem>, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("{who}: не JSON: {e}"))?;
    let got = &v["view"];
    if got[0].as_f64() != Some(f64::from(view.0))
        || got[1].as_f64() != Some(f64::from(view.1))
        || got[2].as_f64() != Some(view.2)
    {
        return Err(format!("{who}: окно/DPR {got} не совпали с профилем [{},{},{}]", view.0, view.1, view.2));
    }
    parse_elems(&v["elements"], who)
}

pub(crate) fn parse_elems(v: &Value, who: &str) -> Result<Vec<Elem>, String> {
    let a = v.as_array().ok_or(format!("{who}: нет elements"))?;
    a.iter()
        .map(|e| {
            let s = |i: usize| e[i].as_str().map(str::to_string).ok_or(format!("{who}: плохой элемент {e}"));
            let f = |i: usize| e[i].as_f64().ok_or(format!("{who}: плохой элемент {e}"));
            Ok(Elem {
                path: s(0)?,
                tag: s(1)?,
                display: s(2)?,
                rect: [f(3)?, f(4)?, f(5)?, f(6)?],
            })
        })
        .collect()
}

fn elems_json(els: &[Elem]) -> Value {
    Value::Array(
        els.iter()
            .map(|e| json!([e.path, e.tag, e.display, e.rect[0], e.rect[1], e.rect[2], e.rect[3]]))
            .collect(),
    )
}

/// Страницы, которые отдаёт локальный сервер: `/<имя>` → содержимое; пополняется на ходу.
pub(crate) type Files = Arc<Mutex<HashMap<String, Vec<u8>>>>;

/// Отдаёт `files` по `GET /<имя>`; остальное — 404.
fn serve(files: Files) -> Result<u16, String> {
    let l = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    let port = l.local_addr().map_err(|e| e.to_string())?.port();
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut s) = conn else { continue };
            let files = files.clone();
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
                let text = String::from_utf8_lossy(&data).to_string();
                let path = text.split(' ').nth(1).unwrap_or("");
                let found = files.lock().ok().and_then(|f| f.get(path).cloned());
                let (status, body) = match found {
                    Some(b) if text.starts_with("GET ") => ("200 OK", b),
                    _ => ("404 Not Found", Vec::new()),
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = s.write_all(head.as_bytes()).and_then(|_| s.write_all(&body));
            });
        }
    });
    Ok(port)
}

/// Эталонный Chrome (headless, окно и DPR из профиля) с одной вкладкой и локальным сервером страниц.
pub(crate) struct ChromeTab {
    ch: Chrome,
    sid: String,
    port: u16,
    files: Files,
    pub(crate) product: String,
}

impl ChromeTab {
    pub(crate) fn open(c: &collect::Cfg, view: (u32, u32, f64)) -> Result<ChromeTab, String> {
        let bin = collect::chrome_bin(c)?;
        let flags = [
            "--headless=new".to_string(),
            format!("--window-size={},{}", view.0, view.1),
            format!("--force-device-scale-factor={}", view.2),
            "--disable-background-networking".to_string(),
            "--disable-component-update".to_string(),
        ];
        let refs: Vec<&str> = flags.iter().map(String::as_str).collect();
        let mut ch = Chrome::start_args(&bin, &refs)?;
        match Self::attach(&mut ch, c, view) {
            Ok((sid, product)) => {
                let files = Files::default();
                let port = serve(files.clone())?;
                collect::win_wait_listen(port)?;
                Ok(ChromeTab { ch, sid, port, files, product })
            }
            Err(e) => {
                ch.shutdown();
                Err(e)
            }
        }
    }

    fn attach(ch: &mut Chrome, c: &collect::Cfg, view: (u32, u32, f64)) -> Result<(String, String), String> {
        let ver = ch.call("Browser.getVersion", json!({}), None, 120)?;
        let product = ver["product"].as_str().unwrap_or("").to_string();
        if product != format!("Chrome/{}", c.version) {
            return Err(format!("версия Chrome {product}, ожидалась {}", c.version));
        }
        let mut target = None;
        for _ in 0..40 {
            let t = ch.call("Target.getTargets", json!({}), None, 30)?;
            target = t["targetInfos"]
                .as_array()
                .and_then(|a| a.iter().find(|i| i["type"] == "page"))
                .and_then(|i| i["targetId"].as_str().map(str::to_string));
            if target.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        let target = target.ok_or("нет страницы about:blank")?;
        let a = ch.call("Target.attachToTarget", json!({"targetId": target, "flatten": true}), None, 30)?;
        let sid = a["sessionId"].as_str().ok_or("нет sessionId")?.to_string();
        ch.call(
            "Emulation.setDeviceMetricsOverride",
            json!({"width": view.0, "height": view.1, "deviceScaleFactor": view.2, "mobile": false}),
            Some(&sid),
            10,
        )?;
        Ok((sid, product))
    }

    /// Кладёт страницу на сервер под `/<имя>`.
    pub(crate) fn put(&self, name: &str, body: &[u8]) {
        if let Ok(mut f) = self.files.lock() {
            f.insert(format!("/{name}"), body.to_vec());
        }
    }

    /// Открывает `/<имя>` и ждёт `readyState === 'complete'` (до 30 с).
    pub(crate) fn load(&mut self, name: &str) -> Result<(), String> {
        let sid = self.sid.clone();
        self.ch.call("Page.navigate", json!({"url": format!("http://127.0.0.1:{}/{name}", self.port)}), Some(&sid), 30)?;
        let ready = format!("document.readyState === 'complete' && location.pathname === {}", json!(format!("/{name}")));
        for _ in 0..120 {
            let r = self.ch.call("Runtime.evaluate", json!({"expression": ready, "returnByValue": true}), Some(&sid), 10)?;
            if r["result"]["value"] == json!(true) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        Err(format!("{name}: не загрузилась за 30 с"))
    }

    /// Выражение в текущей странице; результат обязан быть строкой.
    pub(crate) fn eval(&mut self, expr: &str, what: &str) -> Result<String, String> {
        let sid = self.sid.clone();
        let ev = self.ch.call("Runtime.evaluate", json!({"expression": expr, "returnByValue": true}), Some(&sid), 60)?;
        if let Some(e) = ev.get("exceptionDetails") {
            return Err(format!("{what}: скрипт: {}", e["exception"]["description"]));
        }
        ev["result"]["value"].as_str().map(str::to_string).ok_or(format!("{what}: скрипт вернул не строку"))
    }

    pub(crate) fn close(self) {
        let mut ch = self.ch;
        ch.shutdown();
    }
}

/// Выполняет `script` на каждой странице корпуса в эталонном Chrome. Возвращает (продукт Chrome,
/// страница → текст результата).
pub(crate) fn chrome_pages(
    c: &collect::Cfg,
    pages: &[(String, Vec<u8>)],
    view: (u32, u32, f64),
    script: &str,
) -> Result<(String, Vec<(String, String)>), String> {
    let mut tab = ChromeTab::open(c, view)?;
    let r = (|| {
        for (name, html) in pages {
            tab.put(name, html);
        }
        let mut res = Vec::new();
        for (name, _) in pages {
            tab.load(name)?;
            res.push((name.clone(), tab.eval(script, name)?));
        }
        Ok(res)
    })();
    let product = tab.product.clone();
    tab.close();
    r.map(|res| (product, res))
}

/// Снимает прямоугольники всех страниц корпуса в эталонном Chrome (headless, окно и DPR из
/// профиля). Возвращает (продукт Chrome, страница → элементы).
fn chrome_boxes(
    c: &collect::Cfg,
    pages: &[(String, Vec<u8>)],
    view: (u32, u32, f64),
) -> Result<(String, PageBoxes), String> {
    let (product, texts) = chrome_pages(c, pages, view, BOX_JS)?;
    let mut res = Vec::new();
    for (name, text) in texts {
        let els = parse_box(&text, view, &format!("Chrome {name}"))?;
        res.push((name, els));
    }
    Ok((product, res))
}

/// `./x collect geom box [--out <файл>]`: эталон прямоугольников в
/// `reference/linux-x64/chrome-<версия>/geom-box.json` (и sha в `meta.json`) или в `--out`.
fn collect_box(out: &mut Out, args: &[String]) -> bool {
    let to = match args {
        [] => None,
        [f, p] if f == "--out" => Some(PathBuf::from(p)),
        _ => {
            out.line("collect geom box [--out <файл>]");
            return false;
        }
    };
    // эталон Windows (ADR 076) — в свой каталог, окно из профиля windows-x64
    let win = collect::collect_windows();
    if !win && collect::gate_platform() != PLATFORM {
        out.line(format!("collect geom box: только {PLATFORM} (UNTRA_GATE_PLATFORM={PLATFORM})"));
        return false;
    }
    let r = (|| -> Result<String, String> {
        let c = cfg()?;
        let pages = box_pages()?;
        let view = box_view()?;
        let dir = if win { collect::ref_dir(&c.version) } else { ref_file(PLATFORM, &c.version) };
        let mut meta: Value = std::fs::read_to_string(dir.join("meta.json"))
            .map_err(|e| e.to_string())
            .and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string()))
            .map_err(|_| "нет meta.json: сначала ./x collect values".to_string())?;
        let (product, res) = chrome_boxes(&c, &pages, view)?;
        if meta["chrome_product"] != json!(product) {
            return Err(format!("Chrome {product}, а эталон снят с {}", meta["chrome_product"]));
        }
        let n: usize = res.iter().map(|(_, e)| e.len()).sum();
        let mut pm = Map::new();
        for ((name, els), (_, html)) in res.iter().zip(&pages) {
            pm.insert(name.clone(), json!({"html_sha256": sha_hex(html), "elements": elems_json(els)}));
        }
        let v = json!({
            "chrome_product": product,
            "script_sha256": sha_hex(BOX_JS.as_bytes()),
            "view": [view.0, view.1, view.2],
            "pages": pm,
        });
        let text = pretty(&v);
        let file = match &to {
            Some(f) => f.clone(),
            None => dir.join(BOX_FILE),
        };
        std::fs::write(&file, &text).map_err(|e| format!("{}: {e}", file.display()))?;
        if to.is_none() {
            meta["files"][BOX_FILE] = json!(sha_hex(text.as_bytes()));
            std::fs::write(dir.join("meta.json"), pretty(&meta)).map_err(|e| format!("meta.json: {e}"))?;
        }
        Ok(format!("записано: {} ({} страниц, {n} элементов)", file.display(), pages.len()))
    })();
    match r {
        Ok(s) => {
            out.line(s);
            true
        }
        Err(e) => {
            out.line(e);
            false
        }
    }
}

/// Последняя непустая строка вывода `--eval`: JSON или строка с JSON.
pub(crate) fn eval_text(stdout: &str) -> Option<String> {
    let line = stdout.lines().rev().find(|l| !l.trim().is_empty())?.trim();
    match serde_json::from_str::<Value>(line) {
        Ok(Value::String(s)) => Some(s),
        Ok(Value::Object(_)) => Some(line.to_string()),
        _ => None,
    }
}

/// untra на странице корпуса с профилем платформы эталона; предел `UNTRA_LIMIT_S`.
fn untra_boxes(name: &str, view: (u32, u32, f64)) -> Result<Vec<Elem>, String> {
    let text = untra_eval(&box_dir().join(name), name, BOX_JS)?;
    parse_box(&text, view, "untra")
}

/// `untra run <файл> --url http://127.0.0.1/<имя> --eval <script>` с профилем платформы эталона;
/// предел `UNTRA_LIMIT_S`. Возвращает текст результата.
pub(crate) fn untra_eval(file: &std::path::Path, name: &str, script: &str) -> Result<String, String> {
    let mut child = Command::new(untra_bin())
        .arg("run")
        .arg(file)
        .args(["--url", &format!("http://127.0.0.1/{name}"), "--profile"])
        .arg(box_profile())
        .arg("--eval")
        .arg(script)
        .env("UNTRA_GATE_PLATFORM", ref_platform())
        .env_remove("UNTRA_PROFILE")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("запуск untra: {e}"))?;
    let (mut so, mut se) = (child.stdout.take().ok_or("stdout")?, child.stderr.take().ok_or("stderr")?);
    let t_out = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = so.read_to_string(&mut s);
        s
    });
    let t_err = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = se.read_to_string(&mut s);
        s
    });
    let end = Instant::now() + Duration::from_secs(UNTRA_LIMIT_S);
    let status = loop {
        if let Some(s) = child.try_wait().map_err(|e| e.to_string())? {
            break Some(s);
        }
        if Instant::now() > end {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let (so, se) = (t_out.join().unwrap_or_default(), t_err.join().unwrap_or_default());
    let last_err = || crate::tail(&se, 1).join(" ");
    match status {
        None => Err(format!("таймаут {UNTRA_LIMIT_S} с")),
        Some(s) if !s.success() => Err(format!("код {:?}: {}", s.code(), last_err())),
        Some(_) => eval_text(&so).ok_or_else(|| format!("нет результата: {}", last_err())),
    }
}

pub(crate) fn within(a: &[f64; 4], b: &[f64; 4]) -> bool {
    a.iter().zip(b).all(|(x, y)| (x - y).abs() <= BOX_TOL_PX)
}

pub(crate) fn fmt_rect(r: &[f64; 4]) -> String {
    let f = |v: f64| {
        let s = format!("{v:.2}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    };
    format!("[{} {} {} {}]", f(r[0]), f(r[1]), f(r[2]), f(r[3]))
}

/// Промах: элемент вне 1 px или без пары; `want`/`got` — прямоугольники Chrome и untra.
pub(crate) struct Miss {
    pub(crate) path: String,
    pub(crate) tag: String,
    pub(crate) display: String,
    pub(crate) want: Option<[f64; 4]>,
    pub(crate) got: Option<[f64; 4]>,
}

/// Итог сравнения одной страницы.
#[derive(Default)]
pub(crate) struct PageCmp {
    pub(crate) total: usize,
    pub(crate) ok: usize,
    pub(crate) miss: Vec<Miss>,
}

fn miss(e: &Elem, want: Option<[f64; 4]>, got: Option<[f64; 4]>) -> Miss {
    Miss {
        path: e.path.clone(),
        tag: e.tag.clone(),
        display: e.display.clone(),
        want,
        got,
    }
}

/// Сопоставление по пути: элемент засчитан, если путь и тег совпали и все четыре числа
/// в пределах 1 px. Несопоставленные с обеих сторон — промахи.
pub(crate) fn compare(want: &[Elem], got: &[Elem]) -> PageCmp {
    let by_path: HashMap<&str, &Elem> = got.iter().map(|e| (e.path.as_str(), e)).collect();
    let mut c = PageCmp::default();
    let mut seen = std::collections::HashSet::new();
    for w in want {
        c.total += 1;
        match by_path.get(w.path.as_str()) {
            Some(g) if g.tag == w.tag => {
                seen.insert(g.path.as_str());
                if within(&w.rect, &g.rect) {
                    c.ok += 1;
                } else {
                    c.miss.push(miss(w, Some(w.rect), Some(g.rect)));
                }
            }
            _ => c.miss.push(miss(w, Some(w.rect), None)),
        }
    }
    for g in got {
        if !seen.contains(g.path.as_str()) {
            c.total += 1;
            c.miss.push(miss(g, None, Some(g.rect)));
        }
    }
    c
}

/// Промахи-источники: без сдвигов, унаследованных от предка или предыдущего соседа. Размер —
/// расходится, а у детей размеры совпали; место — первый среди соседей, кто смещён относительно
/// родителя, когда все предыдущие соседи совпали и размером, и местом. Ключ — `тег/display вид`.
fn sources(want: &[Elem], got: &[Elem]) -> Vec<String> {
    let got: HashMap<&str, &Elem> = got.iter().map(|e| (e.path.as_str(), e)).collect();
    let want_by: HashMap<&str, &Elem> = want.iter().map(|e| (e.path.as_str(), e)).collect();
    let off = |a: f64, b: f64| (a - b).abs() > BOX_TOL_PX;
    let parent = |p: &str| p.rsplit_once('/').map(|(a, _)| a.to_string());
    let (mut size, mut place) = (HashMap::new(), HashMap::new());
    for w in want {
        let Some(g) = got.get(w.path.as_str()).filter(|g| g.tag == w.tag) else { continue };
        size.insert(w.path.as_str(), off(w.rect[2], g.rect[2]) || off(w.rect[3], g.rect[3]));
        let base = parent(&w.path).and_then(|p| Some((want_by.get(p.as_str())?.rect, got.get(p.as_str())?.rect)));
        let (wp, gp) = base.unwrap_or(([0.0; 4], [0.0; 4]));
        let moved = (0..2).any(|i| off(w.rect[i] - wp[i], g.rect[i] - gp[i]));
        place.insert(w.path.as_str(), moved);
    }
    let mut child_size = std::collections::HashSet::new();
    for (p, bad) in &size {
        if let (true, Some(up)) = (*bad, parent(p)) {
            child_size.insert(up);
        }
    }
    // want идёт в порядке документа: соседи — слева направо
    let mut dirty = std::collections::HashSet::new();
    let mut v = Vec::new();
    for w in want {
        let (Some(&s), Some(&m)) = (size.get(w.path.as_str()), place.get(w.path.as_str())) else { continue };
        let up = parent(&w.path).unwrap_or_default();
        if s && !child_size.contains(&w.path) {
            v.push(format!("{}/{} размер", w.tag, w.display));
        }
        if m && !dirty.contains(&up) {
            v.push(format!("{}/{} место", w.tag, w.display));
        }
        if s || m {
            dirty.insert(up);
        }
    }
    v
}

pub(crate) fn pct(ok: usize, n: usize) -> f64 {
    if n == 0 {
        100.0
    } else {
        ok as f64 * 100.0 / n as f64
    }
}

fn top(m: &BTreeMap<String, usize>, n: usize) -> String {
    let mut v: Vec<(&String, &usize)> = m.iter().collect();
    v.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
    v.iter().take(n).map(|(k, c)| format!("{k} {c}")).collect::<Vec<_>>().join(", ")
}

/// `./x geom box [--ref <файл>] [<страница>]`: таблица по страницам и итог; со страницей —
/// её промахи в порядке документа. Код 0 — итог не ниже цели плана.
fn gate_box(out: &mut Out, args: &[String]) -> bool {
    let mut reff = None;
    let mut only = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--ref" if i + 1 < args.len() => {
                reff = Some(PathBuf::from(&args[i + 1]));
                i += 1;
            }
            p if !p.starts_with("--") && only.is_none() => only = Some(p.to_string()),
            _ => {
                out.line("geom box [--ref <файл>] [<страница>]");
                return false;
            }
        }
        i += 1;
    }
    let r = (|| -> Result<Value, String> {
        let file = match reff {
            Some(f) => f,
            None => ref_file(ref_platform(), &cfg()?.version).join(BOX_FILE),
        };
        let t = std::fs::read_to_string(&file)
            .map_err(|_| format!("нет эталона {}: ./x collect geom box на Linux", file.display()))?;
        serde_json::from_str(&t).map_err(|e| format!("{}: {e}", file.display()))
    })();
    let want = match r {
        Ok(v) => v,
        Err(e) => {
            out.line(e);
            return false;
        }
    };
    let (pages, view) = match box_pages().and_then(|p| box_view().map(|v| (p, v))) {
        Ok(x) => x,
        Err(e) => {
            out.line(e);
            return false;
        }
    };
    // эталон снят с того же корпуса, скрипта и окна, иначе сравнение бессмысленно
    let mut stale = Vec::new();
    if want["script_sha256"] != json!(sha_hex(BOX_JS.as_bytes())) {
        stale.push("geom_box.js".to_string());
    }
    if want["view"] != json!([view.0, view.1, view.2]) {
        stale.push(format!("окно {} ≠ профиль", want["view"]));
    }
    let wp = want["pages"].as_object().cloned().unwrap_or_default();
    for (name, html) in &pages {
        if wp.get(name).map(|p| &p["html_sha256"]) != Some(&json!(sha_hex(html))) {
            stale.push(name.clone());
        }
    }
    for name in wp.keys() {
        if !pages.iter().any(|(n, _)| n == name) {
            stale.push(format!("{name} (нет в корпусе)"));
        }
    }
    if !stale.is_empty() {
        out.line(format!("эталон geom box устарел: {}; ./x collect geom box", stale.join(", ")));
        return false;
    }
    let selected: Vec<&String> = pages
        .iter()
        .map(|(n, _)| n)
        .filter(|n| only.as_ref().is_none_or(|o| n.starts_with(o.as_str())))
        .collect();
    if selected.is_empty() {
        out.line(format!("нет страницы {}", only.unwrap_or_default()));
        return false;
    }
    let mut rows = Vec::new();
    let (mut total, mut ok) = (0, 0);
    let (mut by_tag, mut by_disp, mut by_coord) = (BTreeMap::new(), BTreeMap::new(), BTreeMap::new());
    let mut by_src = BTreeMap::new();
    let (mut empty, mut empty_ok) = (0, 0);
    for name in &selected {
        let w = match parse_elems(&want["pages"][name.as_str()]["elements"], "эталон") {
            Ok(w) => w,
            Err(e) => {
                out.line(format!("{name}: {e}"));
                return false;
            }
        };
        let (cmp, err) = match untra_boxes(name, view) {
            Ok(g) => {
                for k in sources(&w, &g) {
                    *by_src.entry(k).or_insert(0) += 1;
                }
                (compare(&w, &g), None)
            }
            Err(e) => (compare(&w, &[]), Some(e)),
        };
        total += cmp.total;
        ok += cmp.ok;
        let bad: std::collections::HashSet<&str> =
            cmp.miss.iter().filter(|m| m.want.is_some()).map(|m| m.path.as_str()).collect();
        for e in w.iter().filter(|e| e.rect[2] == 0.0 && e.rect[3] == 0.0) {
            empty += 1;
            empty_ok += usize::from(!bad.contains(e.path.as_str()));
        }
        for m in &cmp.miss {
            *by_tag.entry(m.tag.clone()).or_insert(0) += 1;
            *by_disp.entry(m.display.clone()).or_insert(0) += 1;
            let k = match (&m.want, &m.got) {
                (Some(a), Some(b)) => {
                    for (j, c) in ["x", "y", "w", "h"].iter().enumerate() {
                        if (a[j] - b[j]).abs() > BOX_TOL_PX {
                            *by_coord.entry((*c).to_string()).or_insert(0) += 1;
                        }
                    }
                    continue;
                }
                (Some(_), None) => "нет у untra",
                _ => "лишний у untra",
            };
            *by_coord.entry(k.to_string()).or_insert(0) += 1;
        }
        rows.push((name.to_string(), cmp, err));
    }
    let p = pct(ok, total);
    if let [(name, cmp, err)] = rows.as_slice() {
        out.line(format!("geom box {name}: в 1 px {}/{} — {:.1}%", cmp.ok, cmp.total, pct(cmp.ok, cmp.total)));
        if let Some(e) = err {
            out.line(format!("untra: {e}"));
        }
        out.line(format!("по координате: {}", top(&by_coord, 6)));
        out.line("путь тег display: Chrome [x y w h] / untra".to_string());
        for m in &cmp.miss {
            let r = |r: &Option<[f64; 4]>| r.as_ref().map_or("—".to_string(), fmt_rect);
            out.line(format!("{} {} {}: {} / {}", m.path, m.tag, m.display, r(&m.want), r(&m.got)));
        }
    } else {
        out.line(format!(
            "geom box: {} страниц, в 1 px {ok}/{total} — {p:.1}% (цель плана ≥{BOX_TARGET_PCT}%)",
            rows.len()
        ));
        for (name, cmp, err) in &rows {
            let e = err.as_ref().map_or(String::new(), |e| format!("  untra: {}", short(e, 60)));
            out.line(format!(
                "{:<22} {:>4}/{:<4} {:>5.1}%{e}",
                name.trim_end_matches(".html"),
                cmp.ok,
                cmp.total,
                pct(cmp.ok, cmp.total)
            ));
        }
        out.line(format!("промахи по тегу: {}", top(&by_tag, 12)));
        out.line(format!("промахи по display: {}", top(&by_disp, 10)));
        out.line(format!("по координате: {}", top(&by_coord, 6)));
        out.line(format!("источники (без унаследованных сдвигов): {}", top(&by_src, 15)));
        out.line(format!(
            "0×0 в эталоне (head, display:none…): в 1 px {empty_ok}/{empty}; остальные {}/{} — {:.1}%",
            ok - empty_ok,
            total - empty,
            pct(ok - empty_ok, total - empty)
        ));
    }
    p >= BOX_TARGET_PCT
}

pub(crate) fn short(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(n).collect::<String>())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geom_js_swaps_only_the_family_line_for_windows() {
        assert_eq!(geom_js(PLATFORM), GEOM_JS);
        let win = geom_js(collect::WIN_PLATFORM);
        let changed: Vec<(&str, &str)> = GEOM_JS.lines().zip(win.lines()).filter(|(a, b)| a != b).collect();
        assert_eq!(GEOM_JS.lines().count(), win.lines().count());
        assert_eq!(changed.len(), 1);
        assert!(changed[0].0.starts_with(FAMS_LINE) && changed[0].1.contains("\"Segoe UI\""), "{changed:?}");
    }

    fn el(path: &str, tag: &str, r: [f64; 4]) -> Elem {
        Elem {
            path: path.into(),
            tag: tag.into(),
            display: "block".into(),
            rect: r,
        }
    }

    #[test]
    fn compare_counts_tolerance_and_unmatched() {
        let want = [
            el("0", "html", [0.0, 0.0, 945.0, 100.0]),
            el("0/1", "body", [8.0, 8.0, 929.0, 84.0]),
            el("0/1/0", "p", [8.0, 8.0, 929.0, 19.0]),
            el("0/1/1", "div", [8.0, 30.0, 929.0, 10.0]),
        ];
        let got = [
            el("0", "html", [0.0, 0.0, 945.0, 101.0]),
            el("0/1", "body", [8.0, 8.0, 929.0, 85.5]),
            el("0/1/0", "span", [8.0, 8.0, 929.0, 19.0]),
            el("0/1/2", "div", [8.0, 30.0, 929.0, 10.0]),
        ];
        let c = compare(&want, &got);
        // html в пределах 1 px; body +1.5 по высоте; p ≠ span; div 0/1/1 нет у untra; 0/1/0 и 0/1/2 лишние
        assert_eq!((c.ok, c.total), (1, 6));
        let kinds: Vec<(&str, bool, bool)> =
            c.miss.iter().map(|m| (m.path.as_str(), m.want.is_some(), m.got.is_some())).collect();
        assert_eq!(
            kinds,
            [("0/1", true, true), ("0/1/0", true, false), ("0/1/1", true, false), ("0/1/0", false, true), ("0/1/2", false, true)]
        );
    }
    #[test]
    fn sources_skip_inherited_shifts() {
        // p выше на 5 px: источник — он; body вырос из-за него, второй div сдвинут им, span внутри div не смещён
        let want = [
            el("0", "body", [0.0, 0.0, 900.0, 30.0]),
            el("0/0", "p", [0.0, 0.0, 900.0, 10.0]),
            el("0/1", "div", [0.0, 10.0, 900.0, 20.0]),
            el("0/1/0", "span", [0.0, 10.0, 50.0, 20.0]),
            el("0/1/1", "b", [50.0, 10.0, 50.0, 20.0]),
        ];
        let got = [
            el("0", "body", [0.0, 0.0, 900.0, 35.0]),
            el("0/0", "p", [0.0, 0.0, 900.0, 15.0]),
            el("0/1", "div", [0.0, 15.0, 900.0, 20.0]),
            el("0/1/0", "span", [0.0, 15.0, 50.0, 20.0]),
            el("0/1/1", "b", [54.0, 15.0, 50.0, 20.0]),
        ];
        assert_eq!(sources(&want, &got), ["p/block размер", "b/block место"]);
    }
}
