//! `untra cdp`: `Runtime.consoleAPICalled` с настоящими аргументами и превью, `generatePreview` у `Runtime.evaluate`
//! и `callFunctionOn`, `Runtime.getProperties`, `Emulation.setScriptExecutionDisabled`. Формы — по `js_protocol.pdl`
//! (`ObjectPreview`, `PropertyPreview`, `EntryPreview`, `PropertyDescriptor`) и `V8ConsoleMessage::wrapArguments`
//! (`v8-console-message.cc:259-315`). Оба режима: поток и процесс-движок.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};

use serde_json::{Value, json};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");

/// `/doc`: функция `f` пишет в консоль строку, число, объект и массив; при загрузке — запись с объектом (буфер до
/// `Runtime.enable`). `/scripts`: встроенный скрипт, обработчик-атрибут `onload` и `<noscript>` с элементом.
const DOC: &str = "<!DOCTYPE html><title>doc</title><script>\
function f() { console.log('a', 1, {x: 1, y: 's'}, [1, 2, 3]); }\
console.info('boot', {k: true});\
</script>";
const SCRIPTS: &str = "<!DOCTYPE html><title>s</title><body onload=\"window.loaded = 1\">\
<script>window.ran = 1</script><noscript><p id=n>no</p></noscript></body>";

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
                let path = String::from_utf8_lossy(&data).split(' ').nth(1).unwrap_or("/").to_string();
                let (status, body) = match path.as_str() {
                    "/doc" => ("200 OK", DOC),
                    "/scripts" => ("200 OK", SCRIPTS),
                    _ => ("404 Not Found", ""),
                };
                let _ = write!(s, "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            });
        }
    });
    port
}

pub(crate) struct Cdp {
    pub(crate) child: Child,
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

pub(crate) fn start(engine: &str) -> Cdp {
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
    // предупреждения загрузки профиля, если есть, идут раньше адреса
    while stderr.read_line(&mut line).unwrap() > 0 && line.starts_with("untra: warning:") {
        line.clear();
    }
    assert!(line.starts_with("untra cdp: ws://"), "{line}");
    let port = line.split_once("ws://").unwrap().1.split('/').next().unwrap().rsplit(':').next().unwrap().parse().unwrap_or_else(|_| panic!("{line}"));
    Cdp { child, port, _stderr: stderr }
}

pub(crate) fn connect(cdp: &Cdp) -> TcpStream {
    let mut s = TcpStream::connect(("127.0.0.1", cdp.port)).unwrap();
    s.set_read_timeout(Some(std::time::Duration::from_secs(60))).unwrap();
    write!(s, "GET /json/version HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n", cdp.port).unwrap();
    let mut r = String::new();
    s.read_to_string(&mut r).unwrap();
    let v: Value = serde_json::from_str(r.split_once("\r\n\r\n").unwrap().1).unwrap();
    let ws = v["webSocketDebuggerUrl"].as_str().unwrap().to_string();
    connect_to(cdp, ws.split_once(&format!("127.0.0.1:{}", cdp.port)).unwrap().1)
}

/// Веб-сокет по пути `path` (`/devtools/browser/…`, `/devtools/page/…`).
pub(crate) fn connect_to(cdp: &Cdp, path: &str) -> TcpStream {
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

pub(crate) fn send(s: &mut TcpStream, v: Value) {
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

pub(crate) fn recv(s: &mut TcpStream) -> Value {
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

/// Команда и события до ответа; ответ — как есть (с `error`).
pub(crate) fn call_raw(s: &mut TcpStream, id: i64, sid: &str, method: &str, params: Value) -> (Vec<Value>, Value) {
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

pub(crate) fn call(s: &mut TcpStream, id: i64, sid: &str, method: &str, params: Value) -> (Vec<Value>, Value) {
    let (events, v) = call_raw(s, id, sid, method, params);
    assert!(v["error"].is_null(), "{method}: {v}");
    (events, v)
}

pub(crate) fn eval(s: &mut TcpStream, id: i64, sid: &str, expr: &str) -> Value {
    let (_, r) = call(s, id, sid, "Runtime.evaluate", json!({"expression": expr, "returnByValue": true}));
    r["result"]["result"]["value"].clone()
}

/// Вкладка; номер сессии.
pub(crate) fn open_page(s: &mut TcpStream) -> String {
    send(s, json!({"id": 1, "method": "Target.createTarget", "params": {"url": "about:blank"}}));
    let tid = loop {
        let v = recv(s);
        if v["id"] == 1 {
            break v["result"]["targetId"].as_str().unwrap().to_string();
        }
    };
    send(s, json!({"id": 2, "method": "Target.attachToTarget", "params": {"targetId": tid, "flatten": true}}));
    loop {
        let v = recv(s);
        if v["id"] == 2 {
            break v["result"]["sessionId"].as_str().unwrap().to_string();
        }
    }
}

/// `Page.enable`, `Page.navigate` и события до `frameStoppedLoading`.
pub(crate) fn navigate_wait(s: &mut TcpStream, id: i64, sid: &str, url: &str) {
    call(s, id, sid, "Page.enable", json!({}));
    let (_, r) = call(s, id + 1, sid, "Page.navigate", json!({"url": url}));
    assert!(r["result"]["errorText"].is_null(), "{r}");
    while recv(s)["method"] != "Page.frameStoppedLoading" {}
}

/// События `Runtime.consoleAPICalled` команды и тех, что пришли до ответа на следующую.
fn console_of(s: &mut TcpStream, id: i64, sid: &str, method: &str, params: Value) -> Vec<Value> {
    let (mut evs, _) = call(s, id, sid, method, params);
    let (after, _) = call(s, id + 1, sid, "Runtime.evaluate", json!({"expression": "0"}));
    evs.extend(after);
    evs.into_iter().filter(|e| e["method"] == "Runtime.consoleAPICalled").map(|e| e["params"].clone()).collect()
}

/// `Runtime.evaluate` дескриптором; `result`.
fn remote(s: &mut TcpStream, id: i64, sid: &str, expr: &str, preview: bool) -> Value {
    let (_, r) = call(s, id, sid, "Runtime.evaluate", json!({"expression": expr, "generatePreview": preview}));
    r["result"]["result"].clone()
}

fn prop<'a>(list: &'a Value, name: &str) -> &'a Value {
    list.as_array().unwrap().iter().find(|p| p["name"] == name).unwrap_or_else(|| panic!("{name}: {list}"))
}

/// Буфер до `Runtime.enable` — без превью; живой вызов — аргументы как у V8: примитивы значением, объекты
/// дескриптором группы `console` с превью; стек и номер контекста; `console.table` — один аргумент с превью строк.
fn console_api_called_args_preview(engine: &str) {
    let port = site();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let sid = open_page(&mut s);
    navigate_wait(&mut s, 10, &sid, &format!("http://127.0.0.1:{port}/doc"));
    let boot = console_of(&mut s, 20, &sid, "Runtime.enable", json!({}));
    assert_eq!(boot.len(), 1, "{boot:?}");
    assert_eq!(boot[0]["type"], "info");
    assert_eq!(boot[0]["args"][0], json!({"type": "string", "value": "boot"}));
    let k = &boot[0]["args"][1];
    assert_eq!((&k["type"], &k["className"], &k["description"]), (&json!("object"), &json!("Object"), &json!("Object")), "{k}");
    assert!(k["objectId"].is_string() && k.get("preview").is_none(), "{k}");
    assert_eq!(boot[0]["stackTrace"]["callFrames"][0]["url"], format!("http://127.0.0.1:{port}/doc"), "{boot:?}");

    let live = console_of(&mut s, 30, &sid, "Runtime.evaluate", json!({"expression": "f()"}));
    assert_eq!(live.len(), 1, "{live:?}");
    let m = &live[0];
    assert_eq!(m["type"], "log");
    let args = m["args"].as_array().unwrap();
    assert_eq!(args[0], json!({"type": "string", "value": "a"}));
    assert_eq!(args[1], json!({"type": "number", "value": 1, "description": "1"}));
    assert_eq!(
        args[2]["preview"],
        json!({"type": "object", "description": "Object", "overflow": false, "properties": [
            {"name": "x", "type": "number", "value": "1"}, {"name": "y", "type": "string", "value": "s"}]})
    );
    assert_eq!(args[3]["subtype"], "array");
    assert_eq!(
        args[3]["preview"],
        json!({"type": "object", "subtype": "array", "description": "Array(3)", "overflow": false, "properties": [
            {"name": "0", "type": "number", "value": "1"}, {"name": "1", "type": "number", "value": "2"}, {"name": "2", "type": "number", "value": "3"}]})
    );
    let top = &m["stackTrace"]["callFrames"][0];
    assert_eq!((&top["functionName"], &top["url"]), (&json!("f"), &json!(format!("http://127.0.0.1:{port}/doc"))), "{m}");
    // Дескриптор аргумента живёт: тот же объект по `objectId`.
    let (_, r) = call(&mut s, 40, &sid, "Runtime.callFunctionOn", json!({"objectId": args[2]["objectId"], "functionDeclaration": "function() { return this.y }", "returnByValue": true}));
    assert_eq!(r["result"]["result"]["value"], "s");

    let table = console_of(&mut s, 50, &sid, "Runtime.evaluate", json!({"expression": "console.table([{a: 1, b: 2}], ['a'])"}));
    assert_eq!(table[0]["type"], "table");
    let args = table[0]["args"].as_array().unwrap();
    assert_eq!(args.len(), 1, "{args:?}");
    assert_eq!(
        args[0]["preview"]["properties"],
        json!([{"name": "0", "type": "object", "value": "Object", "valuePreview": {"type": "object", "description": "Object", "overflow": false,
            "properties": [{"name": "a", "type": "number", "value": "1"}]}}])
    );

    // Без аргументов — текст записи строкой; `console.context` — поле `context`.
    let ctx = console_of(&mut s, 60, &sid, "Runtime.evaluate", json!({"expression": "console.context('net').warn('w')"}));
    assert_eq!(ctx[0]["type"], "warning");
    assert!(ctx[0]["context"].as_str().is_some_and(|c| c.starts_with("net#")), "{ctx:?}");
    let count = console_of(&mut s, 70, &sid, "Runtime.evaluate", json!({"expression": "console.count()"}));
    assert_eq!(count[0]["args"], json!([{"type": "string", "value": "default: 1"}]), "{count:?}");
}

/// `generatePreview` у `evaluate` и `callFunctionOn`: свойства до 5 (`overflow`), функции — пустым значением, вложенные
/// объекты — описанием; встроенный геттер прототипа (`size` у `Map`) — значением, записи `Map`; по значению — без превью.
fn evaluate_and_call_generate_preview(engine: &str) {
    let port = site();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let sid = open_page(&mut s);
    navigate_wait(&mut s, 10, &sid, &format!("http://127.0.0.1:{port}/doc"));
    let o = remote(&mut s, 20, &sid, "({a: 1, b: 'x', c: {}, d: [1], e: function() {}, f: null})", true);
    assert_eq!(
        o["preview"],
        json!({"type": "object", "description": "Object", "overflow": true, "properties": [
            {"name": "a", "type": "number", "value": "1"},
            {"name": "b", "type": "string", "value": "x"},
            {"name": "c", "type": "object", "value": "Object"},
            {"name": "d", "type": "object", "value": "Array(1)", "subtype": "array"},
            {"name": "e", "type": "function", "value": ""}]})
    );
    assert!(remote(&mut s, 21, &sid, "({a: 1})", false).get("preview").is_none());
    let m = remote(&mut s, 22, &sid, "new Map([[1, 'one']])", true);
    assert_eq!(
        m["preview"],
        json!({"type": "object", "subtype": "map", "description": "Map(1)", "overflow": false, "properties": [
            {"name": "size", "type": "number", "value": "1"}], "entries": [
            {"key": {"type": "number", "description": "1", "overflow": false, "properties": []},
             "value": {"type": "string", "description": "one", "overflow": false, "properties": []}}]})
    );
    let (_, r) = call(&mut s, 23, &sid, "Runtime.callFunctionOn", json!({"objectId": m["objectId"], "functionDeclaration": "function() { return [...this.keys()] }", "generatePreview": true}));
    assert_eq!(r["result"]["result"]["preview"]["description"], "Array(1)", "{r}");
    let (_, r) = call(&mut s, 24, &sid, "Runtime.evaluate", json!({"expression": "({a: 1})", "generatePreview": true, "returnByValue": true}));
    assert_eq!(r["result"]["result"], json!({"type": "object", "value": {"a": 1}}));
}

/// `Runtime.getProperties`: свои свойства (значение с `writable`, аксессор с `get`/`set`, символ), цепочка прототипов
/// (`isOwn: false`), только аксессоры, внутренние `[[Prototype]]`/`[[PromiseState]]`; неверный `objectId` — ошибка.
fn get_properties_own_chain_internal(engine: &str) {
    let port = site();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let sid = open_page(&mut s);
    navigate_wait(&mut s, 10, &sid, &format!("http://127.0.0.1:{port}/doc"));
    let o = remote(&mut s, 20, &sid, "({a: 1, get g() { return 2 }, [Symbol('s')]: 3})", false);
    let (_, r) = call(&mut s, 21, &sid, "Runtime.getProperties", json!({"objectId": o["objectId"], "ownProperties": true}));
    let res = &r["result"]["result"];
    assert_eq!(res.as_array().unwrap().len(), 3, "{r}");
    assert_eq!(
        prop(res, "a"),
        &json!({"name": "a", "value": {"type": "number", "value": 1, "description": "1"}, "writable": true, "configurable": true, "enumerable": true, "isOwn": true})
    );
    let g = prop(res, "g");
    assert_eq!((&g["get"]["type"], &g["set"], g.get("value"), g.get("writable")), (&json!("function"), &json!({"type": "undefined"}), None, None), "{g}");
    assert_eq!(prop(res, "Symbol(s)")["symbol"]["type"], "symbol");
    let internal = &r["result"]["internalProperties"];
    assert_eq!(prop(internal, "[[Prototype]]")["value"]["description"], "Object", "{internal}");

    let (_, r) = call(&mut s, 22, &sid, "Runtime.getProperties", json!({"objectId": o["objectId"], "ownProperties": false}));
    let res = &r["result"]["result"];
    assert_eq!(prop(res, "toString")["isOwn"], false);
    assert_eq!(prop(res, "a")["isOwn"], true);
    let (_, r) = call(&mut s, 23, &sid, "Runtime.getProperties", json!({"objectId": o["objectId"], "ownProperties": true, "accessorPropertiesOnly": true}));
    let names: Vec<&Value> = r["result"]["result"].as_array().unwrap().iter().map(|p| &p["name"]).collect();
    assert_eq!(names, [&json!("g")], "{r}");
    assert!(r["result"].get("internalProperties").is_none(), "{r}");

    let p = remote(&mut s, 30, &sid, "Promise.resolve(7)", false);
    let (_, r) = call(&mut s, 31, &sid, "Runtime.getProperties", json!({"objectId": p["objectId"], "ownProperties": true}));
    let internal = &r["result"]["internalProperties"];
    assert_eq!(prop(internal, "[[PromiseState]]")["value"], json!({"type": "string", "value": "fulfilled"}), "{internal}");
    assert_eq!(prop(internal, "[[PromiseResult]]")["value"], json!({"type": "number", "value": 7, "description": "7"}), "{internal}");

    let a = remote(&mut s, 40, &sid, "[10, 20]", false);
    let (_, r) = call(&mut s, 41, &sid, "Runtime.getProperties", json!({"objectId": a["objectId"], "ownProperties": true, "generatePreview": true, "nonIndexedPropertiesOnly": true}));
    let names: Vec<&Value> = r["result"]["result"].as_array().unwrap().iter().map(|p| &p["name"]).collect();
    assert_eq!(names, [&json!("length")], "{r}");

    let (_, e) = call_raw(&mut s, 50, &sid, "Runtime.getProperties", json!({"objectId": "x"}));
    assert_eq!(e["error"]["message"], "Invalid remote object id", "{e}");
}

/// `Emulation.setScriptExecutionDisabled`: скрипты документа, обработчики-атрибуты не исполняются, `<noscript>` разбирается
/// разметкой; `Runtime.evaluate` по-прежнему работает (как V8 inspector). Выключение — снова как обычно.
fn script_execution_disabled(engine: &str) {
    let port = site();
    let cdp = start(engine);
    let mut s = connect(&cdp);
    let sid = open_page(&mut s);
    let (_, e) = call_raw(&mut s, 5, &sid, "Emulation.setScriptExecutionDisabled", json!({}));
    assert_eq!(e["error"]["code"], -32602, "{e}");
    call(&mut s, 6, &sid, "Emulation.setScriptExecutionDisabled", json!({"value": true}));
    let url = format!("http://127.0.0.1:{port}/scripts");
    navigate_wait(&mut s, 10, &sid, &url);
    let probe = "[typeof window.ran, typeof window.loaded, document.querySelector('noscript').children.length].join()";
    assert_eq!(eval(&mut s, 20, &sid, probe), "undefined,undefined,1");
    call(&mut s, 30, &sid, "Emulation.setScriptExecutionDisabled", json!({"value": false}));
    navigate_wait(&mut s, 40, &sid, &url);
    assert_eq!(eval(&mut s, 50, &sid, probe), "number,number,0");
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

both_engines!(console_api_called_args_preview, evaluate_and_call_generate_preview, get_properties_own_chain_internal, script_execution_disabled);
