//! Выбор файлов под CDP: `DOM.setFileInputFiles` (`inspector_dom_agent.cc:1797`), `Page.setInterceptFileChooserDialog` и
//! `Page.fileChooserOpened` (`inspector_page_agent.cc:1938`), отправка файлов формой. Оба режима: поток и процесс-движок.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::cdp::{Cdp, call, connect, eval, navigate_wait, open_page, start_args};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");

const PAGE: &str = "<!DOCTYPE html><style>body{margin:0}input,iframe{display:block;border:0;width:300px;height:50px}</style>\
<form id=fm method=post enctype=multipart/form-data action=/post><input type=file id=f name=up><input type=file id=m name=many multiple></form>\
<iframe id=fr srcdoc=\"<style>body{margin:0}input{display:block;width:300px;height:50px}</style><input type=file id=g>\"></iframe>\
<script>var log = []; for (const t of ['input', 'change', 'cancel']) document.addEventListener(t, e => log.push(t + ':' + e.target.id + ':' + e.target.files.length), true);\
function take() { const s = log.join(); log = []; return s; }</script>";

/// Сервер: `GET` — страница, `POST` — тело запроса текстом.
fn serve() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for c in l.incoming().flatten() {
            std::thread::spawn(move || answer(c));
        }
    });
    port
}

fn answer(mut c: TcpStream) {
    let mut req = Vec::new();
    let mut buf = [0u8; 4096];
    let head = loop {
        if let Some(i) = req.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
        match c.read(&mut buf) {
            Ok(n) if n > 0 => req.extend_from_slice(&buf[..n]),
            _ => return,
        }
    };
    let text = String::from_utf8_lossy(&req[..head]).to_lowercase();
    let len: usize = text.lines().find_map(|l| l.strip_prefix("content-length:")).map_or(0, |v| v.trim().parse().unwrap());
    while req.len() < head + len {
        match c.read(&mut buf) {
            Ok(n) if n > 0 => req.extend_from_slice(&buf[..n]),
            _ => return,
        }
    }
    let (kind, body) = if text.starts_with("post") { ("text/plain", req[head..].to_vec()) } else { ("text/html", PAGE.as_bytes().to_vec()) };
    let _ = write!(c, "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
    let _ = c.write_all(&body);
}

/// Файлы теста: каталог стирается вместе со значением.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("untra-cdp-files-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }

    fn file(&self, name: &str, body: &str) -> String {
        let p = self.0.join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, body).unwrap();
        p.to_str().unwrap().to_string()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn open(engine: &str) -> (Cdp, TcpStream, String, String) {
    let cdp = start_args(PROFILE, engine, &[], &[]);
    let mut s = connect(&cdp);
    let (tid, sid) = open_page(&mut s, 10);
    call(&mut s, 12, Some(&sid), "Page.enable", json!({}));
    navigate_wait(&mut s, 13, &sid, &format!("http://127.0.0.1:{}/", serve()));
    (cdp, s, tid, sid)
}

fn object(s: &mut TcpStream, id: i64, sid: &str, expr: &str) -> String {
    let (_, r) = call(s, id, Some(sid), "Runtime.evaluate", json!({"expression": expr}));
    r["result"]["result"]["objectId"].as_str().unwrap_or_else(|| panic!("{expr}: {r}")).to_string()
}

fn message(r: &Value) -> &str {
    r["error"]["data"].as_str().or(r["error"]["message"].as_str()).unwrap_or_else(|| panic!("нет ошибки: {r}"))
}

/// Щелчок мышью: события обеих команд.
fn click(s: &mut TcpStream, id: i64, sid: &str, y: f64) -> Vec<Value> {
    let mut evs = Vec::new();
    for (i, (kind, buttons)) in [("mousePressed", 1), ("mouseReleased", 0)].into_iter().enumerate() {
        let p = json!({"type": kind, "x": 20, "y": y, "button": "left", "buttons": buttons, "clickCount": 1});
        let (e, r) = call(s, id + i as i64, Some(sid), "Input.dispatchMouseEvent", p);
        assert!(r["error"].is_null(), "{r}");
        evs.extend(e);
    }
    evs.extend(call(s, id + 2, Some(sid), "Runtime.evaluate", json!({"expression": "0"})).0);
    evs
}

fn opened(evs: &[Value]) -> Vec<&Value> {
    evs.iter().filter(|e| e["method"] == "Page.fileChooserOpened").map(|e| &e["params"]).collect()
}

fn set_file_input_files(engine: &str) {
    let d = Dir::new(&format!("set-{engine}"));
    let (a, b) = (d.file("note.txt", "hello"), d.file("b.html", "<b>"));
    let (_cdp, mut s, _, sid) = open(engine);
    let sid = sid.as_str();
    let f = object(&mut s, 20, sid, "f");
    let (_, r) = call(&mut s, 21, Some(sid), "DOM.setFileInputFiles", json!({"files": [a], "objectId": f}));
    assert_eq!(r["result"], json!({}), "{r}");
    let src = "take() + ' ' + [...f.files].map(x => [x.name, x.size, x.type].join()).join(';') + ' ' + f.value";
    assert_eq!(eval(&mut s, 22, sid, src), r"input:f:1,change:f:1 note.txt,5,text/plain C:\fakepath\note.txt");
    // `backendNodeId` и `nodeId`.
    let m = object(&mut s, 23, sid, "m");
    let (_, r) = call(&mut s, 24, Some(sid), "DOM.describeNode", json!({"objectId": m}));
    let backend = r["result"]["node"]["backendNodeId"].clone();
    let (_, r) = call(&mut s, 25, Some(sid), "DOM.setFileInputFiles", json!({"files": [a, b], "backendNodeId": backend}));
    assert_eq!(r["result"], json!({}), "{r}");
    assert_eq!(eval(&mut s, 26, sid, "take() + ' ' + [...m.files].map(x => x.name).join()"), "input:m:2,change:m:2 note.txt,b.html");
    call(&mut s, 27, Some(sid), "DOM.getDocument", json!({}));
    let (_, r) = call(&mut s, 28, Some(sid), "DOM.requestNode", json!({"objectId": m}));
    let (_, r) = call(&mut s, 29, Some(sid), "DOM.setFileInputFiles", json!({"files": [a, b], "nodeId": r["result"]["nodeId"]}));
    assert_eq!(r["result"], json!({}), "{r}");
    assert_eq!(eval(&mut s, 30, sid, "take()"), "cancel:m:2");
    // Отказы.
    let form = object(&mut s, 31, sid, "fm");
    let (_, r) = call(&mut s, 32, Some(sid), "DOM.setFileInputFiles", json!({"files": [a], "objectId": form}));
    assert_eq!(message(&r), "Node is not a file input element");
    let (_, r) = call(&mut s, 33, Some(sid), "DOM.setFileInputFiles", json!({"files": [a]}));
    assert_eq!(message(&r), "Either nodeId, backendNodeId or objectId must be specified");
    let (_, r) = call(&mut s, 34, Some(sid), "DOM.setFileInputFiles", json!({"objectId": f}));
    assert!(message(&r).contains("files"), "{r}");
    for (id, node, text) in [(37, "nodeId", "Could not find node with given id"), (38, "backendNodeId", "No node found for given backend id")] {
        let (_, r) = call(&mut s, id, Some(sid), "DOM.setFileInputFiles", json!({"files": [a], node: 99999}));
        assert_eq!(message(&r), text);
    }
    // Содержимое читается с диска и уходит формой.
    let (_, r) = call(&mut s, 35, Some(sid), "Runtime.evaluate", json!({"expression": "f.files[0].text()", "awaitPromise": true, "returnByValue": true}));
    assert_eq!(r["result"]["result"]["value"], "hello", "{r}");
    let post = "fetch('/post', {method: 'POST', body: new FormData(fm)}).then(r => r.text())";
    let (_, r) = call(&mut s, 36, Some(sid), "Runtime.evaluate", json!({"expression": post, "awaitPromise": true, "returnByValue": true}));
    let body = r["result"]["result"]["value"].as_str().unwrap_or_else(|| panic!("{r}")).to_string();
    for part in [
        "name=\"up\"; filename=\"note.txt\"\r\nContent-Type: text/plain\r\n\r\nhello\r\n",
        "name=\"many\"; filename=\"note.txt\"\r\nContent-Type: text/plain\r\n\r\nhello\r\n",
        "name=\"many\"; filename=\"b.html\"\r\nContent-Type: text/html\r\n\r\n<b>\r\n",
    ] {
        assert!(body.contains(part), "нет {part:?} в {body:?}");
    }
    // Отправка формы: кавычка имени — `%22`.
    let q = d.file("q\"q.txt", "quote");
    let (_, r) = call(&mut s, 39, Some(sid), "DOM.setFileInputFiles", json!({"files": [q], "objectId": f}));
    assert_eq!(r["result"], json!({}), "{r}");
    call(&mut s, 40, Some(sid), "Runtime.evaluate", json!({"expression": "fm.submit()"}));
    let end = Instant::now() + Duration::from_secs(20);
    let body = loop {
        let v = eval(&mut s, 41, sid, "location.pathname === '/post' && document.body ? document.body.textContent : ''");
        if let Some(v) = v.as_str().filter(|v| v.ends_with("--\r\n") || v.ends_with("--\n")) {
            break v.to_string();
        }
        assert!(Instant::now() < end, "форма не отправлена: {v}");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(body.contains("name=\"up\"; filename=\"q%22q.txt\""), "{body:?}");
    assert!(body.contains("quote"), "{body:?}");
}

fn intercept(engine: &str) {
    let d = Dir::new(&format!("intercept-{engine}"));
    let a = d.file("note.txt", "hello");
    let (_cdp, mut s, tid, sid) = open(engine);
    let sid = sid.as_str();
    // Без перехвата события нет.
    assert_eq!(opened(&click(&mut s, 20, sid, 25.0)), Vec::<&Value>::new());
    let (_, r) = call(&mut s, 30, Some(sid), "Page.setInterceptFileChooserDialog", json!({"enabled": true}));
    assert_eq!(r["result"], json!({}), "{r}");
    let evs = click(&mut s, 31, sid, 25.0);
    let o = opened(&evs);
    assert_eq!(o.len(), 1, "{evs:?}");
    assert_eq!((&o[0]["frameId"], &o[0]["mode"]), (&json!(tid), &json!("selectSingle")));
    // Номер узла события годится для выбора файлов.
    let (_, r) = call(&mut s, 34, Some(sid), "DOM.setFileInputFiles", json!({"files": [a], "backendNodeId": o[0]["backendNodeId"]}));
    assert_eq!(r["result"], json!({}), "{r}");
    assert_eq!(eval(&mut s, 35, sid, "take() + ' ' + f.files[0].name"), "input:f:1,change:f:1 note.txt");
    let evs = click(&mut s, 36, sid, 75.0);
    assert_eq!(opened(&evs)[0]["mode"], "selectMultiple");
    // Поле вложенного кадра — его `frameId`.
    let evs = click(&mut s, 40, sid, 125.0);
    let frame = opened(&evs)[0]["frameId"].clone();
    let (_, r) = call(&mut s, 44, Some(sid), "Page.getFrameTree", json!({}));
    assert_eq!(frame, r["result"]["frameTree"]["childFrames"][0]["frame"]["id"], "{r}");
    // `cancel` — поле получает `cancel`.
    let (_, r) = call(&mut s, 45, Some(sid), "Page.setInterceptFileChooserDialog", json!({"enabled": true, "cancel": true}));
    assert_eq!(r["result"], json!({}), "{r}");
    assert_eq!(opened(&click(&mut s, 46, sid, 25.0)).len(), 1);
    assert_eq!(eval(&mut s, 49, sid, "take()"), "cancel:f:1");
    let (_, r) = call(&mut s, 50, Some(sid), "Page.setInterceptFileChooserDialog", json!({}));
    assert!(message(&r).contains("enabled"), "{r}");
    // `Page.disable` сбрасывает перехват.
    call(&mut s, 51, Some(sid), "Page.disable", json!({}));
    call(&mut s, 52, Some(sid), "Page.enable", json!({}));
    assert_eq!(opened(&click(&mut s, 53, sid, 25.0)), Vec::<&Value>::new());
    assert_eq!(eval(&mut s, 56, sid, "take()"), "");
}

/// Каталог полю `webkitdirectory`: ответ сразу, файлы и события — после обхода.
fn directory(engine: &str) {
    let d = Dir::new(&format!("directory-{engine}"));
    d.file("dir/x.txt", "x");
    d.file("dir/in/y.txt", "yy");
    let (_cdp, mut s, tid, sid) = open(engine);
    let sid = sid.as_str();
    eval(&mut s, 20, sid, "m.webkitdirectory = true");
    // Playwright берёт кадр поля из `frameId` корневого элемента; без него каталог не отправляет.
    let root = object(&mut s, 25, sid, "document.documentElement");
    let (_, r) = call(&mut s, 26, Some(sid), "DOM.describeNode", json!({"objectId": root}));
    assert_eq!(r["result"]["node"]["frameId"], json!(tid), "{r}");
    let m = object(&mut s, 21, sid, "m");
    let (_, r) = call(&mut s, 22, Some(sid), "DOM.setFileInputFiles", json!({"files": [d.0.join("dir")], "objectId": m}));
    assert_eq!(r["result"], json!({}), "{r}");
    let end = Instant::now() + Duration::from_secs(20);
    while eval(&mut s, 23, sid, "m.files.length") != 2 {
        assert!(Instant::now() < end, "каталог не выбран");
        std::thread::sleep(Duration::from_millis(50));
    }
    let src = "take() + ' ' + [...m.files].map(f => f.webkitRelativePath).join()";
    assert_eq!(eval(&mut s, 24, sid, src), "input:m:2,change:m:2 dir/x.txt,dir/in/y.txt");
}

/// Ссылки в каталоге страница не получает: чужой файл по ним не читается.
#[cfg(unix)]
fn directory_links(engine: &str) {
    use std::os::unix::fs::symlink;
    let d = Dir::new(&format!("links-{engine}"));
    d.file("dir/x.txt", "x");
    d.file("dir/in/y.txt", "yy");
    let secret = d.file("out/secret.txt", "secret");
    let dir = d.0.join("dir");
    symlink(&secret, dir.join("a.txt")).unwrap();
    symlink(d.0.join("out"), dir.join("linked")).unwrap();
    symlink(&secret, dir.join("in/deep.txt")).unwrap();
    symlink(&dir, d.0.join("chosen")).unwrap();
    let (_cdp, mut s, _, sid) = open(engine);
    let sid = sid.as_str();
    eval(&mut s, 20, sid, "m.webkitdirectory = true");
    let m = object(&mut s, 21, sid, "m");
    for (id, name, want) in [(30, "dir", "change:m:2 dir/x.txt,dir/in/y.txt"), (40, "chosen", "change:m:0 ")] {
        let (_, r) = call(&mut s, id, Some(sid), "DOM.setFileInputFiles", json!({"files": [d.0.join(name)], "objectId": m}));
        assert_eq!(r["result"], json!({}), "{r}");
        let end = Instant::now() + Duration::from_secs(20);
        while eval(&mut s, id + 1, sid, "log.length") != 2 {
            assert!(Instant::now() < end, "каталог не выбран");
            std::thread::sleep(Duration::from_millis(50));
        }
        let src = "log[1] + ' ' + (take(), [...m.files].map(f => f.webkitRelativePath).join())";
        assert_eq!(eval(&mut s, id + 2, sid, src), want);
    }
}

/// Номера объектов вместо `$имён` записи.
fn fill(v: &mut Value, ids: &[(&str, &str)]) {
    match v {
        Value::String(x) => {
            if let Some((_, id)) = ids.iter().find(|(n, _)| n == x) {
                *x = id.to_string();
            }
        }
        Value::Array(a) => a.iter_mut().for_each(|x| fill(x, ids)),
        Value::Object(o) => o.values_mut().for_each(|x| fill(x, ids)),
        _ => {}
    }
}

/// Файлы содержимым, как их ставит Playwright: команды и скрипты его записи в изолированном мире (`new DataTransfer`,
/// `items.add`, `input.files = dt.files`); вид поля и события — съёмка Chrome 157 той же записью.
fn playwright_buffers(engine: &str) {
    let rec: Value = serde_json::from_str(include_str!("cdp_files_playwright.json")).unwrap();
    let (_cdp, mut s, tid, sid) = open(engine);
    let sid = sid.as_str();
    eval(&mut s, 20, sid, "globalThis.evs = []; for (const t of ['input', 'change', 'cancel']) document.addEventListener(t, e => \
        evs.push([e.type, e.target.id, e.target.files.length, e.constructor.name, e.isTrusted, e.bubbles, e.composed, e.cancelable].join()), true); 0");
    let world = json!({"frameId": tid, "grantUniveralAccess": true, "worldName": "__playwright_utility_world_page"});
    let (_, r) = call(&mut s, 21, Some(sid), "Page.createIsolatedWorld", world);
    let ctx = r["result"]["executionContextId"].clone();
    assert!(ctx.is_number(), "{r}");
    let handle = |s: &mut TcpStream, id: i64, method: &str, params: Value| {
        let (_, r) = call(s, id, Some(sid), method, params);
        assert!(r["result"]["exceptionDetails"].is_null(), "{r}");
        r["result"]["result"]["objectId"].as_str().unwrap_or_else(|| panic!("{method}: {r}")).to_string()
    };
    let injected = handle(&mut s, 22, "Runtime.evaluate", json!({"expression": rec["injected"], "contextId": ctx}));
    let utility = handle(&mut s, 23, "Runtime.evaluate", json!({"expression": rec["utility"], "contextId": ctx}));
    let cases = rec["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 4);
    for (id, c) in (30..).step_by(10).zip(cases) {
        let (name, field) = (&c["name"], c["id"].as_str().unwrap());
        let node = format!("document.getElementById('{field}')");
        let node = handle(&mut s, id, "Runtime.evaluate", json!({"expression": node, "contextId": ctx}));
        let mut ids = vec![("$utility", utility.as_str()), ("$injected", injected.as_str()), ("$node", node.as_str())];
        let mut p = c["retarget"].clone();
        fill(&mut p, &ids);
        let input = handle(&mut s, id + 1, "Runtime.callFunctionOn", p);
        ids.push(("$input", input.as_str()));
        let mut p = c["set"].clone();
        fill(&mut p, &ids);
        let (_, r) = call(&mut s, id + 2, Some(sid), "Runtime.callFunctionOn", p);
        // Отказ `setInputFiles` Playwright — строка.
        assert!(r["error"].is_null() && r["result"]["exceptionDetails"].is_null() && !r["result"]["result"]["value"].is_string(), "{name}: {r}");
        let src = format!("(async i => ({{log: evs.splice(0), value: i.value, \
            fresh: [...i.files].every(f => Math.abs(Date.now() - f.lastModified) < 60000), files: await Promise.all([...i.files].map(async f => \
            [f.constructor.name, f.name, f.size, f.type, f.webkitRelativePath, [...new Uint8Array(await f.arrayBuffer())].join(' ')]))}}))({field})");
        let (_, r) = call(&mut s, id + 3, Some(sid), "Runtime.evaluate", json!({"expression": src, "awaitPromise": true, "returnByValue": true}));
        assert_eq!(r["result"]["result"]["value"], c["want"], "{name}: {r}");
    }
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

both_engines!(set_file_input_files, intercept, directory, playwright_buffers);

#[cfg(unix)]
mod links {
    #[test]
    fn thread() {
        super::directory_links("thread")
    }
    #[test]
    fn process() {
        super::directory_links("process")
    }
}
