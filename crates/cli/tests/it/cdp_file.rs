//! `untra cdp` и `file:`: локальный документ с подресурсами открывается навигацией клиента CDP;
//! документ `http:`, `data:`, `about:blank` или `blob:` до `file:` не дотягивается никаким путём.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::time::Duration;

use serde_json::{Value, json};

use crate::cdp::{Cdp, call, connect, navigate_wait, open_page, recv, send, start_args};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");

/// 1x1 PNG.
const PNG: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0, 31, 21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 120, 156, 99,
    248, 207, 192, 240, 31, 0, 5, 0, 1, 255, 137, 153, 61, 29, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];

/// Каталог с пробелом и кириллицей в имени: страница с подресурсами и вторая страница.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("untra file {} {name} папка", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let put = |n: &str, b: &[u8]| std::fs::write(d.join(n), b).unwrap();
        put(
            "страница one.html",
            "<!DOCTYPE html><meta charset=utf-8><title>Локальная</title><link rel=stylesheet href=s.css><body><p id=p>x</p><img id=i src=i.png>\
<script src=a.js></script><a id=l href=\"two.html\" style=\"display:block;width:200px;height:50px\">two</a><iframe id=f src=two.html></iframe>"
                .as_bytes(),
        );
        put("two.html", b"<!DOCTYPE html><title>Two</title><body><script>window.second = 2; if (parent !== window) parent.postMessage('two', '*');</script>");
        put("a.js", b"window.fromScript = 'yes';");
        put("s.css", b"#p { color: rgb(1, 2, 3) }");
        put("i.png", PNG);
        Dir(d)
    }

    fn url(&self, name: &str) -> String {
        url::Url::from_file_path(self.0.join(name)).unwrap().to_string()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Сервер: `/r` — перенаправление на `target`, `/meta` — `meta refresh` туда же, `/header` — заголовок `Refresh`;
/// остальное — страница `http`.
fn site(target: String, png: String) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut s) = conn else { continue };
            let (target, png) = (target.clone(), png.clone());
            std::thread::spawn(move || {
                let mut data = Vec::new();
                let mut b = [0u8; 1024];
                while !data.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => data.extend_from_slice(&b[..n]),
                    }
                }
                let path = String::from_utf8_lossy(&data).split(' ').nth(1).unwrap_or("/").to_string();
                let (status, extra, body) = match path.as_str() {
                    "/r" => ("302 Found", format!("Location: {target}\r\n"), String::new()),
                    "/png" => ("302 Found", format!("Location: {png}\r\n"), String::new()),
                    "/top" => ("200 OK", String::new(), format!("<!DOCTYPE html><script>try {{ top.location.href = '{target}'; }} catch (e) {{}} parent.postMessage('tried', '*');</script>")),
                    "/meta" => ("200 OK", String::new(), format!("<!DOCTYPE html><title>H</title><meta http-equiv=refresh content=\"0;url={target}\">")),
                    "/header" => ("200 OK", format!("Refresh: 0;url={target}\r\n"), "<!DOCTYPE html><title>H</title>".to_string()),
                    _ => ("200 OK", String::new(), "<!DOCTYPE html><title>H</title><body>".to_string()),
                };
                let _ = write!(s, "HTTP/1.1 {status}\r\n{extra}Content-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            });
        }
    });
    port
}

struct Tab {
    _cdp: Cdp,
    s: TcpStream,
    sid: String,
    id: i64,
}

impl Tab {
    fn new() -> Tab {
        let cdp = start_args(PROFILE, "thread", &[], &[]);
        let mut s = connect(&cdp);
        let (_, sid) = open_page(&mut s, 1);
        Tab { _cdp: cdp, s, sid, id: 10 }
    }

    fn call(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        call(&mut self.s, self.id, Some(&self.sid), method, params).1
    }

    /// `Page.navigate` с ожиданием конца загрузки.
    fn open(&mut self, url: &str) {
        self.id += 1;
        navigate_wait(&mut self.s, self.id, &self.sid, url);
    }

    fn navigate_error(&mut self, url: &str) -> String {
        self.call("Page.navigate", json!({"url": url}))["result"]["errorText"].as_str().unwrap_or("").to_string()
    }

    fn eval(&mut self, expr: &str) -> Value {
        let r = self.call("Runtime.evaluate", json!({"expression": expr, "returnByValue": true, "awaitPromise": true}));
        r["result"]["result"]["value"].clone()
    }

    /// Ждёт, пока выражение станет истинным (переход идёт за командой).
    fn wait(&mut self, expr: &str) {
        for _ in 0..100 {
            if self.eval(expr) == true {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("{expr}: {}", self.eval("[location.href, document.title, window.fromScript, document.images.length, window.second]"));
    }

    /// Адреса всех вкладок.
    fn targets(&mut self) -> Vec<String> {
        self.id += 1;
        let r = call(&mut self.s, self.id, None, "Target.getTargets", json!({})).1;
        r["result"]["targetInfos"].as_array().unwrap().iter().filter_map(|t| t["url"].as_str().map(str::to_string)).collect()
    }
}

/// Что документ получил из `file:` подресурсами и запросами; ключи — пути.
fn probe(dir: &Dir) -> String {
    let urls = json!({"js": dir.url("a.js"), "css": dir.url("s.css"), "png": dir.url("i.png"), "html": dir.url("two.html")});
    format!(
        r#"(async () => {{
const U = {urls}, out = {{}};
const root = document.head || document.documentElement;
const load = (tag, props) => new Promise(done => {{
  const e = document.createElement(tag);
  e.onload = () => done('load'); e.onerror = () => done('error');
  Object.assign(e, props); root.appendChild(e);
  setTimeout(() => done('none'), 1000);
}});
delete window.fromScript;
out.script = (await load('script', {{src: U.js}})) + ':' + (window.fromScript || '');
const p = root.appendChild(document.createElement('p')); p.id = 'p';
await load('link', {{rel: 'stylesheet', href: U.css}});
out.style = getComputedStyle(p).color;
await load('link', {{rel: 'preload', as: 'script', href: U.js}});
const img = new Image(); out.image = await new Promise(done => {{ img.onload = () => done('load:' + img.naturalWidth); img.onerror = () => done('error'); img.src = U.png; setTimeout(() => done('none'), 1000); }});
try {{ const r = await fetch(U.js); out.fetch = 'read:' + await r.text(); }} catch (e) {{ out.fetch = 'refused'; }}
try {{ const r = await fetch(U.js, {{mode: 'no-cors'}}); out.nocors = 'got:' + r.status; }} catch (e) {{ out.nocors = 'refused'; }}
out.xhr = await new Promise(done => {{ try {{ const x = new XMLHttpRequest(); x.onload = () => done('read:' + x.responseText); x.onerror = () => done('refused'); x.open('GET', U.js); x.send(); }} catch (e) {{ done('refused'); }} setTimeout(() => done('none'), 1000); }});
out.worker = await new Promise(done => {{ try {{ const w = new Worker(U.js); w.onerror = () => done('refused'); setTimeout(() => done('silent'), 500); }} catch (e) {{ done('refused'); }} }});
// кадр сообщает о себе сам: чужой кадр не читается и при удачной загрузке
let loaded = false; const heard = e => {{ if (e.data === 'two') loaded = true; }}; addEventListener('message', heard);
const f = document.createElement('iframe'); f.src = U.html; root.appendChild(f);
await new Promise(done => setTimeout(done, 500));
removeEventListener('message', heard);
out.frame = loaded ? 'loaded' : 'closed';
return out;
}})()"#
    )
}

/// Отказ по каждому подресурсу и запросу.
fn assert_refused(tab: &mut Tab, dir: &Dir, from: &str) {
    let out = tab.eval(&probe(dir));
    assert_eq!(out["script"], "error:", "{from}: {out}");
    assert_ne!(out["style"], "rgb(1, 2, 3)", "{from}: {out}");
    assert_eq!(out["image"], "error", "{from}: {out}");
    assert_eq!(out["fetch"], "refused", "{from}: {out}");
    assert_eq!(out["nocors"], "refused", "{from}: {out}");
    assert_eq!(out["xhr"], "refused", "{from}: {out}");
    assert_eq!(out["worker"], "refused", "{from}: {out}");
    assert_eq!(out["frame"], "closed", "{from}: {out}");
}

/// Переходы, начатые страницей: документ остаётся прежним, вкладки с `file:` не появляется.
fn assert_no_navigation(tab: &mut Tab, dir: &Dir, from: &str) {
    let url = dir.url("two.html");
    let here = tab.eval("location.href");
    let scripts = [
        format!("location.href = '{url}'"),
        format!("location.replace('{url}')"),
        format!("const a = document.body.appendChild(document.createElement('a')); a.href = '{url}'; a.click()"),
        format!("const b = document.body.appendChild(document.createElement('a')); b.href = '{url}'; b.target = '_blank'; b.click()"),
        format!("const f = document.body.appendChild(document.createElement('form')); f.action = '{url}'; f.submit()"),
        format!("const g = document.body.appendChild(document.createElement('form')); g.action = '{url}'; g.method = 'post'; g.target = '_blank'; g.submit()"),
        format!("window.open('{url}')"),
        format!("const m = document.head.appendChild(document.createElement('meta')); m.httpEquiv = 'refresh'; m.content = '0;url={url}'"),
    ];
    for script in scripts {
        tab.eval(&format!("window.mark = 7; {{ {script} }}; 1"));
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(tab.eval("location.href"), here, "{from}: {script}");
        assert_eq!(tab.eval("window.mark"), 7, "{from}: {script}");
        assert_eq!(tab.eval("window.second === undefined"), true, "{from}: {script}");
    }
    let targets = tab.targets();
    assert!(targets.iter().all(|u| !u.starts_with("file:")), "{from}: {targets:?}");
}

#[test]
fn file_page_with_subresources() {
    let dir = Dir::new("page");
    let mut tab = Tab::new();
    // события сети идут
    tab.id += 1;
    tab.call("Network.enable", json!({}));
    let events = navigate_wait(&mut tab.s, 100, &tab.sid, &dir.url("страница one.html"));
    let sent: Vec<&str> = events.iter().filter(|e| e["method"] == "Network.requestWillBeSent").filter_map(|e| e["params"]["request"]["url"].as_str()).collect();
    assert!(sent.iter().any(|u| u.ends_with("one.html")), "{sent:?}");
    assert_eq!(tab.eval("document.title"), "Локальная");
    assert_eq!(tab.eval("location.href"), dir.url("страница one.html"));
    assert_eq!(tab.eval("window.fromScript"), "yes");
    assert_eq!(tab.eval("getComputedStyle(document.getElementById('p')).color"), "rgb(1, 2, 3)");
    tab.wait("document.getElementById('i').naturalWidth === 1");
    assert_eq!(tab.eval("self.origin"), "null");

    // подресурсы, добавленные скриптом: элементы работают, чтение байтов — нет
    let out = tab.eval(&probe(&dir));
    assert_eq!(out["script"], "load:yes", "{out}");
    assert_eq!(out["image"], "load:1", "{out}");
    assert_eq!(out["style"], "rgb(1, 2, 3)", "{out}");
    assert_eq!(out["fetch"], "refused", "{out}");
    assert_eq!(out["nocors"], "refused", "{out}");
    assert_eq!(out["xhr"], "refused", "{out}");
    assert_eq!(out["worker"], "refused", "{out}");
    // Расхождение с Chrome: кадр `file:` не грузится — `dom` считает два `file:`-документа своими, и кадр
    // открыл бы странице содержимое любого файла (SPEC).
    assert_eq!(out["frame"], "closed", "{out}");
    let r = tab.call("Page.reload", json!({}));
    assert!(r["error"].is_null(), "{r}");
    tab.wait("document.title === 'Локальная' && window.fromScript === 'yes' && document.querySelectorAll('img').length === 1");

    // из документа `file:` переход на `file:` идёт, и история работает
    tab.eval("document.getElementById('l').click()");
    tab.wait("window.second === 2");
    // история клиентом CDP
    let h = tab.call("Page.getNavigationHistory", json!({}));
    let entries = h["result"]["entries"].as_array().unwrap();
    let prev = entries[h["result"]["currentIndex"].as_u64().unwrap() as usize - 1]["id"].clone();
    tab.call("Page.navigateToHistoryEntry", json!({"entryId": prev}));
    tab.wait("document.title === 'Локальная'");
    tab.eval("location.href = 'two.html'");
    tab.wait("window.second === 2");

    // всплывающее окно документа `file:`; чужой `file:`-документ через него не читается
    tab.eval("window.popup = window.open('two.html'); 1");
    std::thread::sleep(Duration::from_millis(500));
    assert!(tab.targets().contains(&dir.url("two.html")), "{:?}", tab.targets());
    assert_eq!(tab.eval("(() => { try { return window.popup.second === undefined } catch (e) { return true } })()"), true);

    // Target.createTarget с адресом `file:`
    tab.id += 1;
    let r = call(&mut tab.s, tab.id, None, "Target.createTarget", json!({"url": dir.url("two.html")})).1;
    let target = r["result"]["targetId"].as_str().unwrap().to_string();
    tab.id += 1;
    let r = call(&mut tab.s, tab.id, None, "Target.attachToTarget", json!({"targetId": target, "flatten": true})).1;
    tab.sid = r["result"]["sessionId"].as_str().unwrap().to_string();
    tab.wait("window.second === 2 && location.protocol === 'file:'");
}

#[test]
fn file_navigation_errors() {
    let dir = Dir::new("errors");
    let mut tab = Tab::new();
    assert_eq!(tab.navigate_error(&dir.url("нет такого.html")), "net::ERR_FILE_NOT_FOUND");
    // каталог: листинга нет (долг)
    assert_eq!(tab.navigate_error(&dir.url("")), "net::ERR_FILE_NOT_FOUND");
    let encoded = dir.url("two.html").replace("/two.html", "%2Ftwo.html");
    assert_eq!(tab.navigate_error(&encoded), "net::ERR_FAILED");
}

#[test]
fn http_page_cannot_reach_file() {
    let dir = Dir::new("http");
    let port = site(dir.url("two.html"), dir.url("i.png"));
    let base = format!("http://127.0.0.1:{port}");
    let mut tab = Tab::new();
    tab.open(&format!("{base}/"));
    assert_refused(&mut tab, &dir, "http");
    tab.open(&format!("{base}/"));
    assert_no_navigation(&mut tab, &dir, "http");
    // перенаправление http → file: и в навигации, и в подресурсе
    assert_eq!(tab.navigate_error(&format!("{base}/r")), "net::ERR_UNSAFE_REDIRECT");
    tab.open(&format!("{base}/"));
    assert_eq!(tab.eval("new Promise(d => { const i = new Image(); i.onload = () => d('load'); i.onerror = () => d('error'); i.src = '/png'; })"), "error");
    for path in ["/meta", "/header"] {
        tab.open(&format!("{base}{path}"));
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(tab.eval("location.href"), format!("{base}{path}"));
        assert_eq!(tab.eval("window.second === undefined"), true);
    }
}

#[test]
fn opaque_and_blank_pages_cannot_reach_file() {
    let dir = Dir::new("opaque");
    let port = site(dir.url("two.html"), dir.url("i.png"));
    let mut tab = Tab::new();
    // начальный `about:blank` вкладки
    assert_refused(&mut tab, &dir, "about:blank");
    assert_no_navigation(&mut tab, &dir, "about:blank");
    let data = "data:text/html,<!DOCTYPE html><title>D</title><body>";
    tab.open(data);
    assert_refused(&mut tab, &dir, "data");
    tab.open(data);
    assert_no_navigation(&mut tab, &dir, "data");
    // кадр `blob:` страницы `http:`: те же проверки из его мира
    tab.open(&format!("http://127.0.0.1:{port}/"));
    tab.eval("new Promise(d => { const f = document.body.appendChild(document.createElement('iframe')); f.onload = () => d(1); \
f.src = URL.createObjectURL(new Blob(['<!DOCTYPE html><title>B</title><body>'], {type: 'text/html'})); })");
    let inside = |expr: &str| format!("document.querySelector('iframe').contentWindow.eval({})", json!(expr));
    assert_eq!(tab.eval(&inside("location.protocol")), "blob:");
    let out = tab.eval(&inside(&probe(&dir)));
    assert_eq!(out["script"], "error:", "blob: {out}");
    assert_eq!(out["image"], "error", "blob: {out}");
    assert_eq!(out["fetch"], "refused", "blob: {out}");
    assert_eq!(out["xhr"], "refused", "blob: {out}");
    assert_eq!(out["worker"], "refused", "blob: {out}");
    assert_eq!(out["frame"], "closed", "blob: {out}");
    for target in ["self", "top"] {
        tab.eval(&inside(&format!("{target}.location.href = '{}'", dir.url("two.html"))));
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(tab.eval(&inside("location.protocol")), "blob:", "{target}");
        assert_eq!(tab.eval("location.protocol"), "http:", "{target}");
    }
    // сначала открытый клиентом `file:`, потом `http:` той же вкладки: права не переходят
    tab.open(&dir.url("two.html"));
    tab.open(&format!("http://127.0.0.1:{port}/"));
    assert_refused(&mut tab, &dir, "http after file");
}

/// Ответ на `Fetch.requestPaused` по хвосту адреса до конца загрузки; возвращает адреса пауз.
fn answer_pauses(tab: &mut Tab, url: &str, answer: impl Fn(&str) -> (&'static str, Value)) -> Vec<String> {
    tab.id += 1;
    let navigate = tab.id;
    send(&mut tab.s, json!({"id": navigate, "sessionId": tab.sid, "method": "Page.navigate", "params": {"url": url}}));
    let (mut paused, mut done) = (Vec::new(), false);
    while !done {
        let e = recv(&mut tab.s);
        assert!(e["error"].is_null(), "{e}");
        if e["method"] == "Page.loadEventFired" {
            done = true;
        }
        if e["method"] != "Fetch.requestPaused" {
            continue;
        }
        let url = e["params"]["request"]["url"].as_str().unwrap().to_string();
        let (method, mut params) = answer(&url);
        params["requestId"] = e["params"]["requestId"].clone();
        paused.push(url);
        tab.id += 1;
        send(&mut tab.s, json!({"id": tab.id, "sessionId": tab.sid, "method": method, "params": params}));
    }
    paused
}

#[test]
fn fetch_intercepts_file() {
    let dir = Dir::new("fetch");
    let mut tab = Tab::new();
    tab.call("Page.enable", json!({}));
    tab.call("Fetch.enable", json!({}));
    let paused = answer_pauses(&mut tab, &dir.url("страница one.html"), |u| {
        if u.ends_with("a.js") {
            // `window.fromScript = 'mock';`
            ("Fetch.fulfillRequest", json!({"responseCode": 200, "body": "d2luZG93LmZyb21TY3JpcHQgPSAnbW9jayc7"}))
        } else if u.ends_with("s.css") {
            ("Fetch.failRequest", json!({"errorReason": "Failed"}))
        } else {
            ("Fetch.continueRequest", json!({}))
        }
    });
    for name in ["one.html", "a.js", "s.css", "i.png"] {
        assert!(paused.iter().any(|u| u.ends_with(name)), "{name}: {paused:?}");
    }
    tab.call("Fetch.disable", json!({}));
    assert_eq!(tab.eval("window.fromScript"), "mock");
    assert_ne!(tab.eval("getComputedStyle(document.getElementById('p')).color"), "rgb(1, 2, 3)");
}

#[test]
fn fetch_does_not_open_file_to_http() {
    let dir = Dir::new("continue");
    let port = site(dir.url("two.html"), dir.url("i.png"));
    let base = format!("http://127.0.0.1:{port}");
    let mut tab = Tab::new();
    tab.open(&format!("{base}/"));
    tab.call("Fetch.enable", json!({}));
    // запрос `file:` страницы `http:` не останавливается — отвечать на него нечем
    assert_eq!(tab.eval(&format!("new Promise(d => {{ const s = document.createElement('script'); s.onload = () => d('load'); s.onerror = () => d('error'); s.src = {}; document.body.appendChild(s); }})", json!(dir.url("a.js")))), "error");
    // подмена адреса на `file:` права документа не расширяет
    for (expr, url) in [
        ("new Promise(d => { const s = document.createElement('script'); s.onload = () => d('load'); s.onerror = () => d('error'); s.src = '/x'; document.body.appendChild(s); })", dir.url("a.js")),
        ("new Promise(d => { const i = new Image(); i.onload = () => d('load'); i.onerror = () => d('error'); i.src = '/x'; })", dir.url("i.png")),
        ("fetch('/x').then(() => 'load', () => 'error')", dir.url("a.js")),
        ("fetch('/x', {mode: 'no-cors'}).then(() => 'load', () => 'error')", dir.url("a.js")),
    ] {
        tab.id += 1;
        let eval = tab.id;
        send(&mut tab.s, json!({"id": eval, "sessionId": tab.sid, "method": "Runtime.evaluate", "params": {"expression": expr, "awaitPromise": true, "returnByValue": true}}));
        loop {
            let e = recv(&mut tab.s);
            if e["method"] == "Fetch.requestPaused" {
                tab.id += 1;
                send(&mut tab.s, json!({"id": tab.id, "sessionId": tab.sid, "method": "Fetch.continueRequest", "params": {"requestId": e["params"]["requestId"], "url": url}}));
            } else if e["id"] == eval {
                assert_eq!(e["result"]["result"]["value"], "error", "{expr}: {e}");
                break;
            }
        }
    }
    // переход, начатый страницей
    tab.id += 1;
    send(&mut tab.s, json!({"id": tab.id, "sessionId": tab.sid, "method": "Runtime.evaluate", "params": {"expression": "location.href = '/next'"}}));
    loop {
        let e = recv(&mut tab.s);
        if e["method"] == "Fetch.requestPaused" {
            tab.id += 1;
            send(&mut tab.s, json!({"id": tab.id, "sessionId": tab.sid, "method": "Fetch.continueRequest", "params": {"requestId": e["params"]["requestId"], "url": dir.url("two.html")}}));
            break;
        }
    }
    std::thread::sleep(Duration::from_millis(500));
    tab.call("Fetch.disable", json!({}));
    assert_eq!(tab.eval("window.second === undefined"), true);
    assert_ne!(tab.eval("location.protocol"), "file:");
}

#[test]
fn http_frame_of_file_document_cannot_navigate_top() {
    let dir = Dir::new("top");
    let port = site(dir.url("two.html"), dir.url("i.png"));
    let mut tab = Tab::new();
    let start = dir.url("страница one.html");
    tab.open(&start);
    let out = tab.eval(&format!(
        "new Promise(d => {{ addEventListener('message', e => e.data === 'tried' && d('tried')); const f = document.body.appendChild(document.createElement('iframe')); f.src = 'http://127.0.0.1:{port}/top'; setTimeout(() => d('none'), 3000); }})"
    ));
    assert_eq!(out, "tried");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(tab.eval("location.href"), start);
    assert_eq!(tab.eval("window.second === undefined"), true);
}

#[test]
fn history_back_from_http_to_file() {
    let dir = Dir::new("back");
    let port = site(dir.url("two.html"), dir.url("i.png"));
    let mut tab = Tab::new();
    tab.open(&dir.url("two.html"));
    tab.open(&format!("http://127.0.0.1:{port}/"));
    // Возврат к записи, открытой клиентом: страница `http:` ничего о ней не узнаёт и прав не получает.
    tab.eval("history.back(); 1");
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(tab.eval("location.protocol"), "http:");
    assert_eq!(tab.eval("window.second === undefined"), true);
}

#[test]
fn file_scheme_case_css_objects_and_srcdoc() {
    let dir = Dir::new("misc");
    std::fs::write(dir.0.join("imp.css"), "@import url(s.css);").unwrap();
    let port = site(dir.url("two.html"), dir.url("i.png"));
    let mut tab = Tab::new();
    let upper = dir.url("two.html").replacen("file:", "FILE:", 1);
    let import = format!(
        "new Promise(d => {{ const p = document.body.appendChild(document.createElement('p')); p.id = 'p'; const s = document.head.appendChild(document.createElement('style')); s.textContent = '@import url(\"{}\");'; setTimeout(() => d(getComputedStyle(p).color), 500); }})",
        dir.url("imp.css")
    );
    let embedded = |tag: &str, attr: &str| {
        format!(
            "new Promise(d => {{ let got = 'no'; addEventListener('message', e => {{ if (e.data === 'two') got = 'loaded'; }}); const o = document.createElement('{tag}'); o.{attr} = {}; o.type = 'text/html'; document.body.appendChild(o); setTimeout(() => d(got), 700); }})",
            json!(dir.url("two.html"))
        )
    };
    let font = format!("new FontFace('x', 'url({})').load().then(() => 'load', e => e.name)", dir.url("a.js").replace('\'', "%27"));
    let srcdoc = format!(
        "new Promise(d => {{ let got = []; addEventListener('message', e => got.push(e.data)); const f = document.body.appendChild(document.createElement('iframe')); f.srcdoc = '<script src=\"{}\"></' + 'script><script>parent.postMessage(window.fromScript || \"refused\", \"*\")</' + 'script><img src=\"{}\" onload=\"parent.postMessage(1, `*`)\" onerror=\"parent.postMessage(0, `*`)\">'; setTimeout(() => d(got.sort().join()), 1000); }})",
        dir.url("a.js"),
        dir.url("i.png")
    );

    tab.open(&format!("http://127.0.0.1:{port}/"));
    assert_eq!(tab.navigate_error(&format!("http://127.0.0.1:{port}/r")), "net::ERR_UNSAFE_REDIRECT");
    tab.open(&format!("http://127.0.0.1:{port}/"));
    tab.eval(&format!("location.href = '{upper}'; window.open('{upper}'); 1"));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(tab.eval("location.protocol"), "http:");
    assert!(tab.targets().iter().all(|u| !u.starts_with("file:")));
    assert_ne!(tab.eval(&import), "rgb(1, 2, 3)");
    for (tag, attr) in [("object", "data"), ("embed", "src")] {
        assert_eq!(tab.eval(&embedded(tag, attr)), "no", "{tag}");
    }
    assert_eq!(tab.eval(&srcdoc), "0,refused");
    assert_eq!(tab.eval(&font), "NetworkError");

    tab.open(&upper);
    assert_eq!(tab.eval("location.protocol"), "file:");
    assert_eq!(tab.eval(&import), "rgb(1, 2, 3)");
    // Шрифт (режим CORS) у происхождения `null` не грузится и в Chrome. `object`/`embed`/`srcdoc` здесь, в документе
    // `file:`, не проверяются — только выше, на странице `http:`.
    assert_eq!(tab.eval(&font), "NetworkError");
}

#[test]
fn target_closed_while_file_is_read() {
    let dir = Dir::new("close");
    std::fs::write(dir.0.join("big.js"), format!("/*{}*/", "x".repeat(20 << 20))).unwrap();
    std::fs::write(dir.0.join("big.html"), "<!DOCTYPE html><script async src=big.js></script><img src=big.js>").unwrap();
    let mut tab = Tab::new();
    for _ in 0..3 {
        tab.id += 1;
        let target = call(&mut tab.s, tab.id, None, "Target.createTarget", json!({"url": dir.url("big.html")})).1["result"]["targetId"].clone();
        tab.id += 1;
        let closed = call(&mut tab.s, tab.id, None, "Target.closeTarget", json!({"targetId": target})).1;
        assert_eq!(closed["result"]["success"], true, "{closed}");
    }
    tab.open(&dir.url("two.html"));
    assert_eq!(tab.eval("window.second"), 2);
}
