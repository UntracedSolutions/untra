//! Кадр чужого сайта: `document.cookie` (`SameSite`, `Partitioned`, цепочка A→B→A, Storage Access) и его подресурсы под
//! верхним уровнем страницы (cookies, соединение, раздел кэша). Сайты — `a.localhost` и `b.localhost`: общего суффикса
//! `localhost` в реестре нет, `Secure` на петле действует и по `http`.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use crate::cdp::{Cdp, call, connect, open_page, recv, start_args};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");

/// Документ исполняет присланное и отвечает верхнему уровню.
const AGENT: &str = "<!DOCTYPE html><script>addEventListener('message', async e => {\
    if (e.data.run) top.postMessage({done: String(await eval(e.data.run))}, '*') })</script>";

/// Запрос на сервере.
#[derive(Clone, Debug)]
struct Seen {
    host: String,
    path: String,
    cookie: String,
    /// Порт клиента: одинаковый — одно соединение.
    peer: u16,
}

type Log = Arc<Mutex<Vec<Seen>>>;

/// Сервер с постоянными соединениями: `/f?<url>` — документ с кадром `url` (без него — без кадра), `/set?<v>` — документ,
/// который ставит `s`, `l`, `n`, `p` со значением `v`, `/hold` — ответ после запроса `/go`, `/c.js` — скрипт с долгим сроком в кэше, прочее — без хранения.
fn server() -> (u16, Log) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let log = Log::default();
    let seen = log.clone();
    std::thread::spawn(move || {
        for conn in l.incoming() {
            let Ok(s) = conn else { continue };
            let seen = seen.clone();
            std::thread::spawn(move || serve(s, &seen));
        }
    });
    (port, log)
}

fn serve(mut s: TcpStream, seen: &Log) {
    let peer = s.peer_addr().unwrap().port();
    let mut data = Vec::new();
    let mut b = [0u8; 1024];
    loop {
        let end = loop {
            if let Some(i) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                break i + 4;
            }
            match s.read(&mut b) {
                Ok(0) | Err(_) => return,
                Ok(n) => data.extend_from_slice(&b[..n]),
            }
        };
        let head = String::from_utf8_lossy(&data[..end]).into_owned();
        data.drain(..end);
        let get = |k: &str| {
            let v = head.lines().filter_map(|l| l.split_once(": ")).find(|(n, _)| n.eq_ignore_ascii_case(k));
            v.map(|(_, v)| v.to_string()).unwrap_or_default()
        };
        let target = head.split(' ').nth(1).unwrap().to_string();
        let host = get("host").split(':').next().unwrap().to_string();
        seen.lock().unwrap().push(Seen { host, path: target.clone(), cookie: get("cookie"), peer });
        let (path, query) = target.split_once('?').unwrap_or((&target, ""));
        while path == "/hold" && !seen.lock().unwrap().iter().any(|r| r.path == "/go") {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let (extra, body) = match path {
            "/f" | "/deep/f" if query.is_empty() => (String::new(), AGENT.to_string()),
            "/f" => (String::new(), format!("{AGENT}<iframe src=\"{query}\"></iframe>")),
            "/set" => {
                let set = |c: &str| format!("Set-Cookie: {c}\r\n");
                let all = [
                    set(&format!("s={query}; SameSite=Strict")),
                    set(&format!("l={query}; SameSite=Lax")),
                    set(&format!("n={query}; SameSite=None; Secure")),
                    set(&format!("p={query}; SameSite=None; Secure; Partitioned")),
                ];
                (all.concat(), AGENT.to_string())
            }
            "/hidden" => ("Set-Cookie: h=1; HttpOnly\r\n".into(), "1".to_string()),
            "/c.js" => ("Cache-Control: max-age=3600\r\n".into(), "1".to_string()),
            _ => (String::new(), "1".to_string()),
        };
        let kind = if path.ends_with(".js") { "text/javascript" } else { "text/html" };
        let store = if path == "/c.js" { "" } else { "Cache-Control: no-store\r\n" };
        let r = format!("HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\n{store}{extra}Content-Length: {}\r\n\r\n{body}", body.len());
        if s.write_all(r.as_bytes()).is_err() {
            return;
        }
    }
}

struct Page {
    _cdp: Cdp,
    s: TcpStream,
    tid: String,
    sid: String,
    id: i64,
}

impl Page {
    fn open(engine: &str) -> Page {
        let cdp = start_args(PROFILE, engine, &[], &[]);
        let mut s = connect(&cdp);
        let (tid, sid) = open_page(&mut s, 1);
        Page { _cdp: cdp, s, tid, sid, id: 100 }
    }

    /// Навигация до конца загрузки главного кадра (с вложенными).
    #[track_caller]
    fn go(&mut self, url: &str) {
        self.id += 1;
        let (evs, r) = call(&mut self.s, self.id, Some(&self.sid), "Page.navigate", json!({"url": url}));
        assert!(r["result"]["errorText"].is_null(), "{r}");
        let done = |e: &Value| e["method"] == "Page.frameStoppedLoading" && e["params"]["frameId"] == self.tid.as_str();
        if !evs.iter().any(done) {
            while !done(&recv(&mut self.s)) {}
        }
    }

    /// `code` в окне `path` (`window`, `frames[0]`, …) страницы.
    #[track_caller]
    fn run(&mut self, path: &str, code: &str) -> String {
        self.id += 1;
        let expr = format!(
            "new Promise(r => {{ addEventListener('message', function f(e) {{ if ('done' in e.data) {{ removeEventListener('message', f); r(e.data.done) }} }});\
             {path}.postMessage({{run: {}}}, '*') }})",
            json!(code)
        );
        let (_, r) = call(&mut self.s, self.id, Some(&self.sid), "Runtime.evaluate", json!({"expression": expr, "awaitPromise": true, "returnByValue": true}));
        r["result"]["result"]["value"].as_str().unwrap_or_else(|| panic!("{code}: {r}")).to_string()
    }
}

/// Скрипт `src` элементом в документе.
fn script(src: &str) -> String {
    format!("new Promise(r => {{ let s = document.createElement('script'); s.src = '{src}'; s.onload = () => r('load'); s.onerror = () => r('error'); document.head.append(s) }})")
}

/// Кадр чужого сайта видит и ставит только `SameSite=None`, `Partitioned` — в разделе верхнего уровня; доступ к
/// хранилищу `SameSite` не снимает.
fn cross_site_frame_document_cookie(engine: &str) {
    let (port, _) = server();
    let (a, b) = (format!("http://a.localhost:{port}"), format!("http://b.localhost:{port}"));
    let mut p = Page::open(engine);
    p.go(&format!("{b}/set?1"));
    assert_eq!(p.run("window", "document.cookie"), "s=1; l=1; n=1; p=1");
    p.go(&format!("{a}/f?{b}/f"));
    assert_eq!(p.run("frames[0]", "document.cookie"), "n=1");
    let set = "for (const c of ['s2=2; SameSite=Strict', 'l2=2; SameSite=Lax', 'd2=2', 'n2=2; SameSite=None; Secure', \
               'p2=2; SameSite=None; Secure; Partitioned']) document.cookie = c; document.cookie";
    assert_eq!(p.run("frames[0]", set), "n=1; n2=2; p2=2");
    assert_eq!(p.run("frames[0]", "document.requestStorageAccess().then(() => document.cookie)"), "n=1; n2=2; p2=2");
    p.go(&format!("{b}/f"));
    assert_eq!(p.run("window", "document.cookie"), "s=1; l=1; n=1; p=1; n2=2");
}

/// Цепочка A→B→A: внутренний документ того же сайта, что верхний, но с чужим предком — межсайтовый, и раздел у него свой.
/// Без чужого предка — своя сторона.
fn cross_site_ancestor_document_cookie(engine: &str) {
    let (port, _) = server();
    let (a, b) = (format!("http://a.localhost:{port}"), format!("http://b.localhost:{port}"));
    let mut p = Page::open(engine);
    p.go(&format!("{a}/set?1"));
    p.go(&format!("{a}/f?{b}/f?{a}/f"));
    let inner = "frames[0].frames[0]";
    assert_eq!(p.run(inner, "document.cookie"), "n=1");
    let set = "document.cookie = 'l2=2; SameSite=Lax'; document.cookie = 'p2=2; SameSite=None; Secure; Partitioned'; document.cookie";
    assert_eq!(p.run(inner, set), "n=1; p2=2");
    assert_eq!(p.run("window", "document.cookie"), "s=1; l=1; n=1; p=1");
    p.go(&format!("{a}/f?{a}/f"));
    assert_eq!(p.run("frames[0]", "document.cookie"), "s=1; l=1; n=1; p=1");
}

/// Адрес cookies документа — адрес его создания: `pushState` не открывает и не закрывает cookies с путём и не меняет путь по
/// умолчанию, права на cookies у документа остаются; `about:blank` и `srcdoc` берут адрес создателя.
fn cookies_after_push_state_and_in_local_frames(engine: &str) {
    let (port, _) = server();
    let (a, b) = (format!("http://a.localhost:{port}"), format!("http://b.localhost:{port}"));
    let mut p = Page::open(engine);
    p.go(&format!("{a}/f"));
    let set = "history.pushState(0, '', '/deep/x'); for (const c of ['deep=1; Path=/deep', 'own=1']) document.cookie = c; \
               location.pathname + ' ' + document.cookie";
    assert_eq!(p.run("window", set), "/deep/x own=1");
    assert_eq!(p.run("window", &format!("cookieStore.set('cs', '1').then(() => {ALL})")), "own=1; cs=1");
    let local = |attr: &str| {
        format!(
            "new Promise(r => {{ const f = document.createElement('iframe'); {attr}; f.onload = async () => {{ const w = f.contentWindow; \
             const before = w.document.cookie; w.document.cookie = 'in=1; Max-Age=60'; const all = await w.cookieStore.getAll(); f.remove(); \
             r(before + ' | ' + all.map(c => c.name + '=' + c.value).join('; ')); document.cookie = 'in=; Max-Age=0' }}; document.documentElement.append(f) }})"
        )
    };
    for attr in ["f.src = 'about:blank'", "f.srcdoc = '<p>x'"] {
        assert_eq!(p.run("window", &local(attr)), "own=1; cs=1 | own=1; cs=1; in=1", "{attr}");
    }
    // Документ, загруженный по новому адресу, видит cookie его пути.
    p.go(&format!("{a}/deep/f"));
    assert_eq!(p.run("window", "document.cookie"), "deep=1; own=1; cs=1");
    // Чужое происхождение cookies `a` не видит, его локальный кадр — тоже.
    p.go(&format!("{a}/f?{b}/f"));
    assert_eq!(p.run("frames[0]", "document.cookie"), "");
    assert_eq!(p.run("frames[0]", ALL), "");
    assert_eq!(p.run("frames[0]", &local("f.src = 'about:blank'")), " | ");
}

/// Все cookies `cookieStore` окна строкой.
const ALL: &str = "cookieStore.getAll().then(l => l.map(c => c.name + '=' + c.value).join('; '))";

/// `cookieStore` у документа в кадре чужого сайта — те же cookies, что у `document.cookie`; `change` приходит и о записи
/// страницы, и об ответе сервера, без `HttpOnly`.
fn cookie_store_reads_and_change_events(engine: &str) {
    let (port, _) = server();
    let (a, b) = (format!("http://a.localhost:{port}"), format!("http://b.localhost:{port}"));
    let mut p = Page::open(engine);
    p.go(&format!("{b}/set?1"));
    assert_eq!(p.run("window", ALL), "s=1; l=1; n=1; p=1");
    // `log` — события по порядку; ждём `n` записей.
    let watch = "self.log = []; cookieStore.onchange = e => { for (const c of e.changed) log.push('+' + c.name + '=' + c.value); \
                 for (const c of e.deleted) log.push('-' + c.name) }; self.seen = n => new Promise(r => { const t = setInterval(() => { \
                 if (log.length >= n) { clearInterval(t); r(log.splice(0).join(' ')) } }, 5) }); 'on'";
    assert_eq!(p.run("window", watch), "on");
    assert_eq!(p.run("window", "cookieStore.set('k', '1').then(() => seen(1))"), "+k=1");
    assert_eq!(p.run("window", "cookieStore.delete('k').then(() => seen(1))"), "-k");
    assert_eq!(p.run("window", "document.cookie = 'd=1'; seen(1)"), "+d=1");
    assert_eq!(p.run("window", "fetch('/set?2').then(() => seen(4))"), "+s=2 +l=2 +n=2 +p=2");
    assert_eq!(p.run("window", "fetch('/hidden').then(() => { document.cookie = 'd=2'; return seen(1) })"), "+d=2");
    p.go(&format!("{a}/f?{b}/f"));
    assert_eq!(p.run("frames[0]", ALL), "n=2");
}

/// Подресурс кадра чужого сайта идёт с cookies раздела верхнего уровня, по соединению документа кадра и мимо записи кэша,
/// сделанной тем же сайтом на верхнем уровне.
fn cross_site_frame_subresource_key(engine: &str) {
    let (port, log) = server();
    let (a, b) = (format!("http://a.localhost:{port}"), format!("http://b.localhost:{port}"));
    let mut p = Page::open(engine);
    p.go(&format!("{b}/set?1"));
    assert_eq!(p.run("window", &script("/c.js")), "load");
    p.go(&format!("{a}/f?{b}/set?2"));
    for src in ["/x.js", "/c.js", "/c.js"] {
        assert_eq!(p.run("frames[0]", &script(src)), "load");
    }
    let log = log.lock().unwrap().clone();
    let of = |path: &str| log.iter().filter(|r| r.host == "b.localhost" && r.path == path).cloned().collect::<Vec<_>>();
    let (doc, x) = (of("/set?2"), of("/x.js"));
    assert_eq!((doc.len(), x.len()), (1, 1), "{log:?}");
    assert_eq!(x[0].cookie, "n=2; p=2");
    assert_eq!(x[0].peer, doc[0].peer, "{log:?}");
    assert_eq!(of("/c.js").len(), 2, "{log:?}");
}

/// `Network.getCookies`: `домен имя=значение` по порядку.
#[track_caller]
fn get_cookies(s: &mut TcpStream, id: i64, sid: &str, params: Value) -> Vec<String> {
    let (_, r) = call(s, id, Some(sid), "Network.getCookies", params);
    let list = r["result"]["cookies"].as_array().unwrap_or_else(|| panic!("{r}")).clone();
    let of = |c: &Value, k: &str| c[k].as_str().unwrap().to_string();
    let mut v: Vec<String> = list.iter().map(|c| format!("{} {}={}", of(c, "domain"), of(c, "name"), of(c, "value"))).collect();
    v.sort();
    v
}

/// Ответ `Network.getCookies` страницы не ждёт (`NetworkHandler` — в процессе браузера): скрипт стоит в синхронном
/// запросе, который сервер отпустит после ответа. Кадры — по последним фиксациям: снятый и перешедший учтены.
fn get_cookies_does_not_wait_for_the_page(engine: &str) {
    let (port, log) = server();
    let (a, b) = (format!("http://a.localhost:{port}"), format!("http://b.localhost:{port}"));
    let mut p = Page::open(engine);
    p.go(&format!("{b}/set?1"));
    p.go(&format!("{a}/f?{b}/f?{b}/f"));
    let mut other = connect(&p._cdp);
    let (_, r) = call(&mut other, 1, None, "Target.attachToTarget", json!({"targetId": p.tid, "flatten": true}));
    let sid = r["result"]["sessionId"].as_str().unwrap().to_string();
    let frame = ["b.localhost l=1", "b.localhost n=1", "b.localhost s=1"];
    let own = "a.localhost own=1";
    p.run("window", "document.cookie = 'own=1'");
    let steps = [
        ("0", [&[own][..], &frame].concat()),
        // Кадр ушёл на свой сайт страницы: вложенный в него снят вместе с прежним документом.
        ("new Promise(r => { let f = document.querySelector('iframe'); f.onload = () => r(0); f.src = '/f' })", vec![own]),
        ("new Promise(r => { let f = document.querySelector('iframe'); f.onload = () => r(0); f.src = 'FRAME' })", [&[own][..], &frame].concat()),
        ("document.querySelector('iframe').remove()", vec![own]),
    ];
    for (i, (step, want)) in steps.into_iter().enumerate() {
        p.run("window", &step.replace("FRAME", &format!("{b}/f")));
        log.lock().unwrap().retain(|r| r.path != "/go");
        let (mut s, page, id) = (p.s.try_clone().unwrap(), p.sid.clone(), 1000 + i as i64);
        let script = std::thread::spawn(move || {
            let code = "{ let x = new XMLHttpRequest; x.open('GET', '/hold', false); x.send(); x.responseText }";
            call(&mut s, id, Some(&page), "Runtime.evaluate", json!({"expression": code, "returnByValue": true})).1
        });
        let held = || log.lock().unwrap().iter().filter(|r| r.path == "/hold").count();
        while held() <= i {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let got = get_cookies(&mut other, 10 + i as i64, &sid, json!({}));
        assert!(!script.is_finished(), "{step}");
        let mut go = TcpStream::connect(("127.0.0.1", port)).unwrap();
        go.write_all(b"GET /go HTTP/1.1\r\nHost: a.localhost\r\n\r\n").unwrap();
        assert_eq!(script.join().unwrap()["result"]["result"]["value"], "1", "{step}");
        assert_eq!(got, want, "{step}");
    }
}

#[test]
fn get_cookies_does_not_wait_for_the_page_thread() {
    get_cookies_does_not_wait_for_the_page("thread");
}

#[test]
fn get_cookies_does_not_wait_for_the_page_process() {
    get_cookies_does_not_wait_for_the_page("process");
}

/// `Network.getCookies` без `urls` — cookies всех кадров страницы в разделе страницы (`ComputeCookieURLs`,
/// network_handler.cc:596-620).
fn get_cookies_covers_frames(engine: &str) {
    let (port, _) = server();
    let (a, b) = (format!("http://a.localhost:{port}"), format!("http://b.localhost:{port}"));
    let mut p = Page::open(engine);
    p.go(&format!("{b}/set?1"));
    p.go(&format!("{a}/set?2"));
    p.go(&format!("{a}/f?{b}/set?3"));
    let mut cookies = |params: Value| {
        p.id += 1;
        get_cookies(&mut p.s, p.id, &p.sid, params)
    };
    let own = ["a.localhost l=2", "a.localhost n=2", "a.localhost p=2", "a.localhost s=2"];
    let frame = ["b.localhost l=1", "b.localhost n=3", "b.localhost p=3", "b.localhost s=1"];
    assert_eq!(cookies(json!({})), [own, frame].concat());
    assert_eq!(cookies(json!({"urls": [format!("{a}/")]})), own);
    assert_eq!(cookies(json!({"urls": []})), [""; 0]);
}

/// Переход снимает кадры прежнего документа: cookies чужого сайта, чей кадр был на прошлой странице, в ответ не попадают.
fn get_cookies_forgets_frames_of_the_previous_document(engine: &str) {
    let (port, _) = server();
    let (a, b) = (format!("http://a.localhost:{port}"), format!("http://b.localhost:{port}"));
    let mut p = Page::open(engine);
    p.go(&format!("{b}/set?1"));
    p.go(&format!("{a}/f?{b}/f"));
    p.run("window", "document.cookie = 'own=1'");
    assert_eq!(get_cookies(&mut p.s, 1000, &p.sid, json!({})), ["a.localhost own=1", "b.localhost l=1", "b.localhost n=1", "b.localhost s=1"]);
    p.go(&format!("{a}/f"));
    assert_eq!(get_cookies(&mut p.s, 1001, &p.sid, json!({})), ["a.localhost own=1"]);
}

#[test]
fn get_cookies_forgets_frames_of_the_previous_document_thread() {
    get_cookies_forgets_frames_of_the_previous_document("thread");
}

#[test]
fn get_cookies_forgets_frames_of_the_previous_document_process() {
    get_cookies_forgets_frames_of_the_previous_document("process");
}

#[test]
fn get_cookies_covers_frames_thread() {
    get_cookies_covers_frames("thread");
}

#[test]
fn get_cookies_covers_frames_process() {
    get_cookies_covers_frames("process");
}

#[test]
fn cross_site_frame_document_cookie_thread() {
    cross_site_frame_document_cookie("thread");
}

#[test]
fn cross_site_frame_document_cookie_process() {
    cross_site_frame_document_cookie("process");
}

#[test]
fn cross_site_ancestor_document_cookie_thread() {
    cross_site_ancestor_document_cookie("thread");
}

#[test]
fn cross_site_ancestor_document_cookie_process() {
    cross_site_ancestor_document_cookie("process");
}

#[test]
fn cross_site_frame_subresource_key_thread() {
    cross_site_frame_subresource_key("thread");
}

#[test]
fn cross_site_frame_subresource_key_process() {
    cross_site_frame_subresource_key("process");
}

#[test]
fn cookies_after_push_state_and_in_local_frames_thread() {
    cookies_after_push_state_and_in_local_frames("thread");
}

#[test]
fn cookies_after_push_state_and_in_local_frames_process() {
    cookies_after_push_state_and_in_local_frames("process");
}

#[test]
fn cookie_store_reads_and_change_events_thread() {
    cookie_store_reads_and_change_events("thread");
}

#[test]
fn cookie_store_reads_and_change_events_process() {
    cookie_store_reads_and_change_events("process");
}
