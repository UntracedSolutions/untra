//! Сбор `untra mcp`: консоль с местом и стеком, запросы с телами, исходники.

use std::io::{Read, Write};
use std::net::TcpListener;

use serde_json::{Value, json};

use super::mcp_tabs::Mcp;

mod spill;
mod wire;

const PAGE: &str = "<!DOCTYPE html><title>cap</title><link rel=stylesheet href=/a.css><script src=/app.js></script>\
<body><script>document.title = 'after scripts'</script><button>Send</button>";

const APP: &str = "console.log('first');\nfunction inner() { console.error('err here'); }\nfunction outer() { inner(); }\n\
function send() { return fetch('/api/save', { method: 'POST', body: '{\"q\":1}' }).then(r => r.text()); }\n";

const EARLY: &str = "<!DOCTYPE html><title>early</title><script>function said() { console.warn('w'); } function start() { said(); throw new Error('e'); } start();</script>";

const THROWS: &str = "<!DOCTYPE html><title>throws</title><script src=/throws.js></script>";

/// Любое исполнение кода страницы при сборе видно в `hits`.
const THROWS_JS: &str = "globalThis.hits = 0;
const hit = () => { hits++; return 'page'; };
Error.prepareStackTrace = hit;
function inner() { throw new Error('deep'); }
function outer() { inner(); }
async function lost() { await null; inner(); }
async function waits() { await lost(); }
function frozen() { throw Object.freeze(new Error('ice')); }
function text() { throw 'only text'; }
function plain() { throw { get name() { return hit(); }, get message() { return hit(); }, get stack() { return hit(); } }; }
function proxy() { throw new Proxy(new Error('target'), { get: hit, has: hit, getOwnPropertyDescriptor: hit, getPrototypeOf: hit }); }
function none() { const n = Error.stackTraceLimit; Error.stackTraceLimit = 0; const e = new Error('no frames'); Error.stackTraceLimit = n; throw e; }
function used() { const e = new Error('used'); e.stack; hits = 0; throw e; }
for (const f of [inner, frozen, plain, proxy]) Object.defineProperty(f, 'name', { get: hit });
const later = (...all) => new Promise(r => { for (const f of all) setTimeout(f, 0); setTimeout(() => r(hits === 0), 100); });
";

const OTHER: &str = "<!DOCTYPE html><title>other</title>";

/// HTTP/1.1 на 127.0.0.1: страница, её стиль и скрипт, `/api/*` (ответ — тело запроса), 404 и 204.
fn server() -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://127.0.0.1:{}", l.local_addr().unwrap().port());
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(mut s) = conn else { continue };
            std::thread::spawn(move || {
                let mut data = Vec::new();
                let mut b = [0u8; 4096];
                let (head, body) = loop {
                    if let Some(at) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&data[..at]).to_string();
                        let len = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length: ")?.trim().parse().ok()).unwrap_or(0usize);
                        if data.len() >= at + 4 + len {
                            break (head, data[at + 4..].to_vec());
                        }
                    }
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => data.extend_from_slice(&b[..n]),
                    }
                };
                let path = head.split(' ').nth(1).unwrap_or("").to_string();
                let (status, kind, reply): (&str, &str, Vec<u8>) = match path.as_str() {
                    "/" => ("200 OK", "text/html", PAGE.into()),
                    "/other" | "/other?tab" => ("200 OK", "text/html", OTHER.into()),
                    "/early" => ("200 OK", "text/html", EARLY.into()),
                    "/throws" => ("200 OK", "text/html", THROWS.into()),
                    "/throws.js" => ("200 OK", "text/javascript", THROWS_JS.into()),
                    "/a.css" => ("200 OK", "text/css", "p { color: red }".into()),
                    "/app.js" => ("200 OK", "text/javascript", APP.into()),
                    "/w.js" => ("200 OK", "text/javascript", "importScripts('/dep.js'); postMessage(1)".into()),
                    "/dep.js" => ("200 OK", "text/javascript", "var dep = 1;".into()),
                    "/big" => ("200 OK", "text/plain", "x".repeat(50_000).into()),
                    "/bin" => ("200 OK", "application/octet-stream", vec![0, 0xFF, 0xFE, 7]),
                    "/empty" | "/favicon.ico" => ("204 No Content", "", Vec::new()),
                    p if p.starts_with("/api/") => ("200 OK", "application/json", [b"{\"got\":".as_slice(), &body, b"}"].concat()),
                    _ => ("404 Not Found", "text/plain", "no".into()),
                };
                let mut out = format!("HTTP/1.1 {status}\r\nConnection: close\r\n");
                if status.starts_with("204") {
                    out.push_str("\r\n");
                } else {
                    out.push_str(&format!("Content-Type: {kind}\r\nContent-Length: {}\r\n\r\n", reply.len()));
                }
                let _ = s.write_all(&[out.as_bytes(), &reply].concat());
            });
        }
    });
    base
}

fn open(base: &str, path: &str) -> Mcp {
    let mut m = Mcp::start("thread");
    m.ok("navigate", json!({"url": format!("{base}{path}")}));
    m
}

/// Текст отказа инструмента.
fn refusal(m: &mut Mcp, name: &str, args: Value) -> String {
    let r = m.request("tools/call", json!({"name": name, "arguments": args}));
    assert_eq!(r["result"]["isError"], true, "{name}: {r}");
    r["result"]["content"][0]["text"].as_str().unwrap().to_string()
}

fn messages(m: &mut Mcp, args: Value) -> (String, Vec<Value>, u64) {
    let (text, v) = m.ok("console_messages", args);
    (text, v["messages"].as_array().unwrap().clone(), v["next_since"].as_u64().unwrap_or(0))
}

/// Имена функций стека записи, сверху вниз.
fn functions(entry: &Value) -> Vec<&str> {
    entry["stack"].as_array().unwrap().iter().map(|f| f["function"].as_str().unwrap()).collect()
}

/// Стек исключения и отклонения — кадры, которые V8 запомнил в ошибке: вложенные вызовы, ожидающие `async`-функции, ошибка из
/// другого кадра, замороженная. Не ошибка, предел 0 и прочитанный `stack` — без кадров или с одним. Код страницы не исполнен.
#[test]
fn exceptions_keep_the_frames_of_their_error() {
    let base = server();
    let mut m = open(&base, "/throws");
    let mut run = |code: &str| -> Value {
        let mark = messages(&mut m, json!({})).2;
        let (answer, _) = m.ok("evaluate", json!({"expression": code, "await_promise": true}));
        let (text, all, _) = messages(&mut m, json!({"since": mark}));
        assert_eq!(all.len(), 1, "{code}: {text}");
        assert!(answer.contains("true"), "{code}: код страницы исполнен {answer}");
        all[0].clone()
    };
    let e = run("later(outer)");
    assert_eq!((&e["text"], functions(&e)), (&json!("Uncaught Error: deep"), vec!["inner", "outer"]), "{e}");
    let places: Vec<(&str, u64, u64)> = e["stack"].as_array().unwrap().iter().map(|f| (f["url"].as_str().unwrap(), f["line"].as_u64().unwrap(), f["column"].as_u64().unwrap())).collect();
    let js = format!("{base}/throws.js");
    assert_eq!(places, [(js.as_str(), 4, 26), (js.as_str(), 5, 20)], "{e}");
    assert_eq!((&e["line"], &e["column"]), (&json!(4), &json!(26)), "{e}");

    let e = run("later(waits)");
    assert_eq!((&e["type"], functions(&e)), (&json!("unhandledrejection"), vec!["inner", "lost", "waits"]), "{e}");
    let e = run("later(frozen)");
    assert_eq!((&e["text"], functions(&e)), (&json!("Uncaught Error: ice"), vec!["frozen"]), "{e}");

    // Место — строка броска; кадров у значения нет.
    let e = run("later(text)");
    assert_eq!((&e["text"], functions(&e), &e["line"]), (&json!("Uncaught only text"), vec![], &json!(9)), "{e}");
    for (code, line) in [("later(plain)", 10), ("later(proxy)", 11)] {
        let e = run(code);
        assert!(e["text"].as_str().unwrap().starts_with("Uncaught ") && !e["text"].as_str().unwrap().contains("page"), "{e}");
        assert_eq!((functions(&e), &e["line"]), (vec![], &json!(line)), "{e}");
    }
    for (code, message, line) in [("later(none)", "Uncaught Error: no frames", 12), ("later(used)", "Uncaught Error: used", 13)] {
        let e = run(code);
        assert_eq!((&e["text"], &e["line"]), (&json!(message), &json!(line)), "{e}");
        assert!(functions(&e).iter().all(|f| f.is_empty()) && functions(&e).len() <= 1, "{e}");
    }

    let frame = "new Promise(r => { const f = document.createElement('iframe'); f.src = '/throws'; f.onload = () => r(f.contentWindow); document.body.append(f); })";
    let e = run(&format!("{frame}.then(w => later(() => w.outer()).then(own => own && w.hits === 0))"));
    assert_eq!((&e["text"], &functions(&e)[..2]), (&json!("Uncaught Error: deep"), ["inner", "outer"].as_slice()), "{e}");
}

/// Скрипт другого происхождения без CORS: кадров ошибки в журнале нет, только место.
#[test]
fn a_foreign_script_keeps_its_frames_to_itself() {
    let (base, foreign) = (server(), server());
    let mut m = open(&base, "/other");
    let code = |cors: &str| {
        format!("new Promise(r => {{ const s = document.createElement('script'); {cors} s.src = '{foreign}/throws.js'; s.onload = () => later(outer, waits).then(r); document.head.append(s); }})")
    };
    m.ok("evaluate", json!({"expression": code(""), "await_promise": true}));
    let (text, all, _) = messages(&mut m, json!({}));
    assert_eq!(all.len(), 2, "{text}");
    assert!(all.iter().all(|e| functions(e) == [""]), "{text}");
}

/// Ранняя ошибка — до загрузки документа — стек не теряет, как и ранний вызов консоли.
#[test]
fn a_script_of_the_parser_keeps_its_stack() {
    let base = server();
    let mut m = open(&base, "/early");
    let (text, all, _) = messages(&mut m, json!({}));
    assert_eq!(all.iter().map(functions).collect::<Vec<_>>(), [vec!["said", "start", ""], vec!["start", ""]], "{text}");
}

/// `console.error` виден без фильтров, с местом в исходнике и стеком; `since` отдаёт только новое.
#[test]
fn console_error_has_its_place_and_stack() {
    let base = server();
    let mut m = open(&base, "/");
    let (text, all, mark) = messages(&mut m, json!({}));
    assert_eq!((all.len(), &all[0]["text"], &all[0]["line"]), (1, &json!("first"), &json!(1)), "{text}");
    m.eval("outer()");
    let (text, new, next) = messages(&mut m, json!({"since": mark}));
    assert_eq!((new.len(), &new[0]["text"], &new[0]["level"], &new[0]["type"]), (1, &json!("err here"), &json!("error"), &json!("console")), "{text}");
    assert_eq!((&new[0]["url"], &new[0]["line"], &new[0]["column"]), (&json!(format!("{base}/app.js")), &json!(2), &json!(28)), "{text}");
    let names: Vec<&str> = new[0]["stack"].as_array().unwrap().iter().take(2).map(|f| f["function"].as_str().unwrap()).collect();
    assert_eq!(names, ["inner", "outer"], "{text}");
    assert!(text.contains(&format!("at outer ({base}/app.js:3:")), "{text}");
    assert!(messages(&mut m, json!({"since": next})).1.is_empty());
    assert_eq!(messages(&mut m, json!({})).1.len(), 2);
}

/// Исключение и отклонение без обработчика — на своих местах между вызовами консоли.
#[test]
fn console_keeps_exceptions_and_rejections() {
    let base = server();
    let mut m = open(&base, "/");
    let mark = messages(&mut m, json!({})).2;
    m.eval("setTimeout(() => { console.info('before'); setTimeout(() => { Promise.reject(new Error('lost')); }, 20); nope(); }, 0); 1");
    m.ok("evaluate", json!({"expression": "new Promise(r => setTimeout(() => r(1), 200))", "await_promise": true}));
    let (text, all, _) = messages(&mut m, json!({"since": mark}));
    let kinds: Vec<(&str, &str)> = all.iter().map(|e| (e["type"].as_str().unwrap(), e["level"].as_str().unwrap())).collect();
    assert_eq!(kinds, [("console", "info"), ("exception", "error"), ("unhandledrejection", "error")], "{text}");
    assert!(all[1]["text"].as_str().unwrap().contains("nope is not defined") && all[2]["text"].as_str().unwrap().contains("lost"), "{text}");
}

/// `console.clear()` стирает прочитанное страницей, а записи воркера живут: второй раз они не отдаются. Номер новой записи —
/// больше прежних, и новый документ читается с начала.
#[test]
fn console_clear_does_not_repeat_what_was_read() {
    let base = server();
    let mut m = open(&base, "/other");
    m.ok(
        "evaluate",
        json!({"expression": "new Promise(r => { globalThis.w = new Worker(URL.createObjectURL(new Blob([\"console.log('from worker'); postMessage(1)\"]))); w.onmessage = () => r(1); })", "await_promise": true}),
    );
    m.eval("console.log('from page'); 1");
    let (text, all, mark) = messages(&mut m, json!({}));
    let texts = |all: &[Value]| all.iter().map(|e| e["text"].as_str().unwrap().to_string()).collect::<Vec<_>>();
    assert_eq!(texts(&all), ["from worker", "from page"], "{text}");
    m.eval("console.clear(); console.log('after'); 1");
    let (text, new, mark) = messages(&mut m, json!({"since": mark}));
    assert_eq!((new.len(), &new[0]["level"], &new[1]["text"]), (2, &json!("clear"), &json!("after")), "{text}");
    assert_eq!(messages(&mut m, json!({"since": mark})).1.len(), 0);
    // У нового документа номера снова с 1.
    m.ok("navigate", json!({"url": format!("{base}/")}));
    let (text, new, _) = messages(&mut m, json!({"since": mark}));
    assert_eq!(texts(&new), ["first"], "{text}");
}

/// `console.dir` и `table` — описание объекта, как в `RemoteObject.description` (V8 `value-mirror.cc`: `descriptionForObject` —
/// имя конструктора, `descriptionForCollection` — с длиной; снято при вызове); геттеры страницы не вызваны, у ошибки и примитива — текст V8.
#[test]
fn console_dir_describes_its_object() {
    let base = server();
    let mut m = open(&base, "/other");
    let calls = "class Point { constructor() { this.x = 1; } get y() { hits++; } } const a = [1, 2, 3];
        const own = Object.defineProperty({}, 'constructor', { get() { hits++; return Point; } });
        console.dir({ c: 'dir' }); console.dir(a); a.push(4); console.dir(new Point()); console.dir(own); console.table([{}]); console.dir('s'); console.dir(new Error('e')); console.log({});";
    m.eval(&format!("globalThis.hits = 0; {{ {calls} }} 1"));
    let (text, all, _) = messages(&mut m, json!({}));
    let texts: Vec<&str> = all.iter().map(|e| e["text"].as_str().unwrap()).collect();
    assert_eq!(texts, ["Object", "Array(3)", "Point", "Object", "Array(1)", "s", "Error: e", "[object Object]"], "{text}");
    assert!(m.eval("hits === 0").contains("true"), "геттеры страницы");
}

/// Чтение консоли не исполняет JS страницы: геттеры `Error.prototype`, класса ошибки и самого брошенного объекта не вызваны ни
/// инструментом, ни другой вкладкой, ни уходом. Счётчики — в `localStorage`: они переживают уход. `before` страница снимает сама
/// тем же заданием, что бросает: до него сбор исключений не видел, и там только то, что сделал при броске V8.
#[test]
fn reading_exceptions_runs_no_page_code() {
    let base = server();
    let mut m = open(&base, "/other");
    let first = m.tabs()[0].0;
    m.eval(
        "globalThis.hit = k => localStorage.setItem(k, +(localStorage.getItem(k) || 0) + 1);
        for (const k of ['name', 'message', 'stack']) Object.defineProperty(Error.prototype, k, { configurable: true, get() { hit('error'); return k; } });
        class E extends Error { get message() { hit('error'); return 'own'; } }
        const own = () => Object.defineProperty(new Error(), 'message', { get() { hit('error'); return 'own'; } });
        const plain = () => ({ get name() { hit('plain'); return 'n'; }, get message() { hit('plain'); return 'm'; }, get stack() { hit('plain'); return 's'; }, toString() { hit('plain'); return 'plain'; } });
        const counts = () => localStorage.getItem('error') + '/' + localStorage.getItem('plain');
        globalThis.fail = () => new Promise(r => {
            for (const make of [() => new Error(), () => new E(), own, plain]) { setTimeout(() => { throw make(); }, 0); setTimeout(() => { Promise.reject(make()); }, 0); }
            setTimeout(() => { localStorage.setItem('before', counts()); r(1); }, 100);
        }); 1",
    );
    let fail = |m: &mut Mcp| m.ok("evaluate", json!({"expression": "fail()", "await_promise": true}));
    let unchanged = |m: &mut Mcp, after: &str| {
        let e = "(b => (n => (b === n && n.startsWith('null/') ? 'same: ' : 'differ: ') + b + ' ' + n)(localStorage.getItem('error') + '/' + localStorage.getItem('plain')))(localStorage.getItem('before'))";
        let text = m.eval(e);
        assert!(text.contains("same: "), "{after}: было и стало {text}");
    };
    let thrown = |all: &[Value]| all.iter().filter(|e| e["type"] != "console").count();

    fail(&mut m);
    let (text, all, mark) = messages(&mut m, json!({}));
    assert_eq!(thrown(&all), 8, "{text}");
    unchanged(&mut m, "console_messages");

    fail(&mut m);
    m.ok("tabs", json!({"action": "new", "url": format!("{base}/other")}));
    messages(&mut m, json!({}));
    m.ok("tabs", json!({"action": "select", "id": first}));
    unchanged(&mut m, "другая вкладка");

    fail(&mut m);
    m.ok("navigate", json!({"url": format!("{base}/other?tab")}));
    let (text, all, _) = messages(&mut m, json!({"since": mark}));
    assert_eq!(thrown(&all), 16, "{text}");
    unchanged(&mut m, "уход");
}

/// Записанное при уходе со страницы не теряется: в консоли нового документа его нет, в `since` — есть.
#[test]
fn console_since_reaches_the_page_left_behind() {
    let base = server();
    let mut m = open(&base, "/");
    let mark = messages(&mut m, json!({})).2;
    m.eval("addEventListener('pagehide', () => console.warn('bye')); 1");
    m.ok("navigate", json!({"url": format!("{base}/other")}));
    assert_eq!(messages(&mut m, json!({})).1.len(), 0);
    let (text, all, _) = messages(&mut m, json!({"since": mark}));
    assert!(all.iter().any(|e| e["text"] == "bye" && e["level"] == "warning"), "{text}");
}

/// Консоль — своя у каждой вкладки; отметка, взятая у одной, не прячет непрочитанного у другой.
#[test]
fn console_belongs_to_its_tab() {
    let base = server();
    let mut m = open(&base, "/other");
    let first = m.tabs()[0].0;
    m.eval("console.log('one')");
    m.ok("tabs", json!({"action": "new", "url": format!("{base}/other")}));
    m.eval("console.log('two')");
    let (text, second, mark) = messages(&mut m, json!({}));
    assert_eq!((second.len(), &second[0]["text"]), (1, &json!("two")), "{text}");
    m.ok("tabs", json!({"action": "select", "id": first}));
    let (text, own, _) = messages(&mut m, json!({"since": mark}));
    assert_eq!((own.len(), &own[0]["text"]), (1, &json!("one")), "{text}");
}

/// У записи — вид вызова, место и стек; у сообщения браузера строки нет. Фильтр — по важности.
#[test]
fn console_keeps_every_kind_of_call() {
    let base = server();
    let mut m = open(&base, "/");
    m.eval(
        "setTimeout(() => { console.count('c'); console.group('g'); console.groupEnd(); console.time('t'); console.timeEnd('t'); console.assert(false, 'no');
        console.table([1]); console.trace('tr'); fetch('/none'); (async function loser() { throw new Error('lost'); })(); (function thrower() { throw new Error('boom'); })(); }, 0); 1",
    );
    m.ok("evaluate", json!({"expression": "new Promise(r => setTimeout(() => r(1), 500))", "await_promise": true}));
    let (text, all, next) = messages(&mut m, json!({"limit": 200}));
    let levels: Vec<&str> = all.iter().map(|v| v["level"].as_str().unwrap()).collect();
    for l in ["count", "startGroup", "endGroup", "timeEnd", "assert", "table", "trace"] {
        assert!(levels.contains(&l), "{l}: {levels:?}");
    }
    let thrown = |kind: &str| all.iter().find(|v| v["type"] == kind).unwrap_or_else(|| panic!("{kind}: {text}"));
    for (kind, message, function) in [("exception", "Uncaught Error: boom", "thrower"), ("unhandledrejection", "Uncaught (in promise) Error: lost", "loser")] {
        let e = thrown(kind);
        assert_eq!((&e["text"], functions(e), &e["stack"][0]["line"]), (&json!(message), vec![function, ""], &json!(2)), "{text}");
        assert_eq!((&e["line"], &e["column"]), (&e["stack"][0]["line"], &e["stack"][0]["column"]), "{text}");
    }
    let browser = all.iter().find(|v| v["source"] == "browser").unwrap_or_else(|| panic!("{text}"));
    assert_eq!((&browser["url"], &browser["line"], &browser["column"]), (&json!(format!("{base}/none")), &Value::Null, &Value::Null), "{text}");
    assert!(text.contains("/none") && !text.contains("/none:0"), "{text}");
    let errors = messages(&mut m, json!({"level": "error", "limit": 200})).1;
    assert!(errors.iter().any(|v| v["level"] == "assert") && errors.iter().all(|v| v["level"] != "count"), "{errors:#?}");
    assert_eq!(next, all.last().unwrap()["id"].as_u64().unwrap());
}

/// Страница хранит тысячу последних записей, сессия — пять тысяч: остальные названы числом, в документе и после отметки.
#[test]
fn lost_console_messages_are_counted() {
    let base = server();
    let mut m = open(&base, "/other");
    let burst = |m: &mut Mcp, n: u32| m.eval(&format!("for (let i = 0; i < {n}; i++) console.log(i); 1"));
    burst(&mut m, 10);
    // Ожидание обещания берёт номер у общего счёта событий страницы: исключению после него терять нечего.
    for code in ["Promise.resolve(1)", "new Promise(r => { setTimeout(() => { setTimeout(r, 0, 1); throw new Error('x'); }, 0); })"] {
        m.ok("evaluate", json!({"expression": code, "await_promise": true}));
    }
    let (text, v) = m.ok("console_messages", json!({}));
    assert!(v["dropped"].is_null() && !text.contains("no longer kept"), "{text}");
    let first = v["next_since"].clone();
    burst(&mut m, 1500);
    for args in [json!({}), json!({"since": first}), json!({"filter": "no such text"})] {
        let (text, v) = m.ok("console_messages", args);
        assert!(v["dropped"] == 500 && text.contains("\n[500 older messages are no longer kept"), "{text}");
    }
    let second = m.ok("console_messages", json!({"since": first})).1["next_since"].clone();
    for _ in 0..5 {
        burst(&mut m, 1000);
    }
    let (text, v) = m.ok("console_messages", json!({}));
    assert_eq!((&v["total"], &v["dropped"]), (&json!(5000), &json!(1511)), "{text}");
    let v = m.ok("console_messages", json!({"since": second})).1;
    assert_eq!((&v["total"], &v["dropped"]), (&json!(5000), &Value::Null));
}

/// Отметка есть и у пустого ответа: с неё читают то, что появится потом.
#[test]
fn an_empty_console_gives_the_mark() {
    let base = server();
    let mut m = open(&base, "/");
    let mark = |m: &mut Mcp, args: Value| m.ok("console_messages", args).1["next_since"].as_u64();
    let last = mark(&mut m, json!({})).unwrap();
    assert!(last > 0);
    assert_eq!(mark(&mut m, json!({"since": last})), Some(last));
    m.ok("navigate", json!({"url": format!("{base}/other")}));
    assert_eq!(messages(&mut m, json!({})).1, Vec::<Value>::new());
    assert_eq!(mark(&mut m, json!({})), Some(last), "документ молчит — отметка по всей книге");
    m.eval("console.log('later'); 1");
    let all = messages(&mut m, json!({"since": last})).1;
    assert_eq!(all.iter().map(|v| v["text"].clone()).collect::<Vec<_>>(), [json!("later")]);
}

/// Строка списка с адресом на `end`.
fn request_to(m: &mut Mcp, end: &str) -> Value {
    let (text, v) = m.ok("network_requests", json!({"limit": 100}));
    v["requests"].as_array().unwrap().iter().find(|r| r["url"].as_str().unwrap().ends_with(end)).unwrap_or_else(|| panic!("нет {end}: {text}")).clone()
}

/// Запросы под номерами, фильтры и `since`; номера не сбрасывает навигация.
#[test]
fn network_requests_are_numbered_and_filtered() {
    let base = server();
    let mut m = open(&base, "/");
    m.eval("fetch('/missing').then(() => 1)");
    m.ok("evaluate", json!({"expression": "send()", "await_promise": true}));
    let find = |m: &mut Mcp, args: Value| -> Vec<String> {
        let (_, v) = m.ok("network_requests", args);
        v["requests"].as_array().unwrap().iter().map(|r| r["url"].as_str().unwrap().trim_start_matches(&base).to_string()).collect()
    };
    assert_eq!(find(&mut m, json!({"method": "POST"})), ["/api/save"]);
    m.ok("wait_for", json!({"response_url": "/missing"}));
    assert_eq!(find(&mut m, json!({"status": "4xx", "filter": "/missing"})), ["/missing"]);
    let (text, v) = m.ok("network_requests", json!({}));
    let last = v["requests"].as_array().unwrap().iter().map(|r| r["id"].as_u64().unwrap()).max().unwrap();
    assert!(last >= 5 && text.contains(&format!("\n#{last} ")), "{text}");
    m.ok("navigate", json!({"url": format!("{base}/other")}));
    assert_eq!(find(&mut m, json!({"filter": "/other"})), ["/other"]);
    assert_eq!(find(&mut m, json!({"since": v["next_since"], "filter": "/other"})), ["/other"]);
    let other = request_to(&mut m, "/other")["id"].as_u64().unwrap();
    assert!(other > last);
    // Журнал один на вкладки: номер растёт дальше, запросы прежней вкладки видны через `since`.
    m.ok("tabs", json!({"action": "new", "url": format!("{base}/other?tab")}));
    assert_eq!(find(&mut m, json!({"filter": "/other"})), ["/other?tab"]);
    assert!(request_to(&mut m, "/other?tab")["id"].as_u64().unwrap() > other);
    assert_eq!(find(&mut m, json!({"since": 0, "filter": "/other"})), ["/other", "/other?tab"]);
}

/// Тела запроса и ответа; большое и двоичное — файлом; тела не было — сказано; доступно и после ухода.
#[test]
fn network_request_returns_bodies() {
    let base = server();
    let mut m = open(&base, "/");
    m.ok("evaluate", json!({"expression": "Promise.all([send(), ...['/big', '/bin', '/empty'].map(u => fetch(u).then(r => r.blob()))]).then(() => 1)", "await_promise": true}));
    let ids: Vec<Value> = ["/api/save", "/big", "/bin", "/empty"].iter().map(|u| request_to(&mut m, u)["id"].clone()).collect();
    m.ok("navigate", json!({"url": format!("{base}/other")}));
    let (text, v) = m.ok("network_request", json!({"id": ids[0]}));
    assert_eq!((&v["request"]["postData"]["text"], &v["response"]["content"]["text"]), (&json!("{\"q\":1}"), &json!("{\"got\":{\"q\":1}}")), "{text}");
    for (id, want) in [(&ids[1], vec![b'x'; 50_000]), (&ids[2], vec![0, 0xFF, 0xFE, 7])] {
        let (text, v) = m.ok("network_request", json!({"id": id, "part": "response_body"}));
        let path = v["response"]["content"]["file"].as_str().unwrap_or_else(|| panic!("{text}"));
        assert!(std::fs::read(path).unwrap() == want && text.len() < 1000, "{text}");
    }
    let (text, v) = m.ok("network_request", json!({"id": ids[3]}));
    assert_eq!((v["request"].get("postData"), &v["response"]["content"]["state"], &v["response"]["content"]["size"]), (None, &json!("none"), &json!(0)), "{text}");
}

/// HTTP/2: заголовки — с псевдозаголовками, как на проводе; этап без замера — не ноль, пустой текст статуса не виден.
#[test]
fn network_request_over_http2() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let tls = crate::common::tls();
    let port = rt.block_on(crate::common::https_server(tls.acceptor)).port();
    let dir = tempfile::tempdir().unwrap();
    let ca = dir.path().join("ca.pem");
    std::fs::write(&ca, &tls.ca_pem).unwrap();
    let mut m = super::mcp_pages::Mcp::start_in("thread", super::mcp_pages::PROFILE, &["--allow-private", "--ca-file", ca.to_str().unwrap()]);
    let mut ok = |name: &str, args: Value| {
        let (failed, text, v) = m.call(name, args);
        assert!(!failed, "{name}: {text}");
        (text, v)
    };
    ok("navigate", json!({"url": format!("https://127.0.0.1:{port}/echo")}));
    ok("evaluate", json!({"expression": "document.cookie = 'a=1'; document.cookie = 'b=2'; fetch('/echo?h2', { method: 'POST', body: 'hi' }).then(r => r.text())", "await_promise": true}));
    let id = ok("network_requests", json!({"filter": "/echo?h2"})).1["requests"][0]["id"].clone();
    let (text, v) = ok("network_request", json!({"id": id}));
    let headers: Vec<(&str, &str)> = v["request"]["headers"].as_array().unwrap().iter().map(|h| (h["name"].as_str().unwrap(), h["value"].as_str().unwrap())).collect();
    let authority = format!("127.0.0.1:{port}");
    assert_eq!(headers[..4], [(":method", "POST"), (":authority", &*authority), (":scheme", "https"), (":path", "/echo?h2")], "{text}");
    assert_eq!(headers.iter().filter(|h| h.0 == "cookie").collect::<Vec<_>>(), [&("cookie", "a=1; b=2")], "{text}");
    assert!(text.contains("request headers:\n  :method: POST\n") && text.contains("\nstatus: 200\n") && text.contains("protocol: HTTP/2"), "{text}");
    assert!(v["timings"]["send"] == -1 && v["timings"]["wait"].as_f64().is_some_and(|t| t >= 0.0), "{text}");
    assert!(text.lines().any(|l| l.starts_with("time: ") && l.split("not measured: ").nth(1).is_some_and(|l| l.contains("send"))), "{text}");
    assert_eq!(v["request"]["postData"]["text"], "hi", "{text}");
    assert!(v["response"]["content"]["text"].as_str().unwrap().starts_with("version: HTTP/2.0\nmethod: POST\npath: /echo?h2\nbody: hi\n"), "{text}");
}

/// Ожидание ответа по шаблону адреса отдаёт номер, по которому читается запрос.
#[test]
fn wait_for_response_gives_the_number() {
    let base = server();
    let mut m = open(&base, "/");
    m.eval("setTimeout(send, 300); 1");
    let (text, v) = m.ok("wait_for", json!({"response_url": "*/api/*", "timeout_ms": 20000}));
    assert_eq!(v["found"], true, "{text}");
    let (text, _) = m.ok("network_request", json!({"id": v["id"]}));
    assert!(text.contains("POST") && text.contains("/api/save") && text.contains("got"), "{text}");
}

/// Исходный HTML — байты сервера, `rendered` — после скриптов, у стилей и скриптов — номера запросов.
#[test]
fn page_source_original_and_resources() {
    let base = server();
    let mut m = open(&base, "/");
    let (text, v) = m.ok("page_source", json!({}));
    assert_eq!(text, PAGE);
    assert_eq!(v["request"], request_to(&mut m, "/")["id"]);
    let (text, v) = m.ok("page_source", json!({"part": "resources"}));
    let list = v["document"].as_array().unwrap();
    assert_eq!(list.len(), 3, "{text}");
    for (r, end) in list.iter().zip(["/a.css", "/app.js"]) {
        assert_eq!(r["request"], request_to(&mut m, end)["id"], "{text}");
    }
    assert_eq!(list[2]["inline"], true, "{text}");
}

/// Скрипты воркера в дереве документа не стоят: и главный, и `importScripts` видны среди загруженного сверх него и в отборе по типу.
#[test]
fn worker_scripts_are_scripts() {
    let base = server();
    let mut m = open(&base, "/");
    m.ok("evaluate", json!({"expression": "new Promise(r => { globalThis.w = new Worker('/w.js'); w.onmessage = () => r(1) })", "await_promise": true}));
    let (text, v) = m.ok("page_source", json!({"part": "resources"}));
    let besides: Vec<_> = v["besides"].as_array().unwrap().iter().map(|r| (r["kind"].as_str().unwrap(), r["url"].as_str().unwrap().strip_prefix(&*base).unwrap())).collect();
    assert_eq!(besides, [("script", "/w.js"), ("script", "/dep.js")], "{text}");
    let (text, v) = m.ok("network_requests", json!({"resource_type": "script", "filter": "/dep.js"}));
    assert_eq!(v["requests"].as_array().map(Vec::len), Some(1), "{text}");
}

/// HTML после скриптов журнала запросов не требует.
#[test]
fn page_source_rendered_shows_what_scripts_did() {
    let base = server();
    let mut m = open(&base, "/");
    let (text, _) = m.ok("page_source", json!({"part": "rendered"}));
    assert!(text.starts_with("<!DOCTYPE html>\n<html>") && text.contains("<title>after scripts</title>"), "{text}");
}
