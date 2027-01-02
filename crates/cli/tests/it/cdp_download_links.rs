//! Загрузки по ссылке с атрибутом `download`: `data:`, `blob:`, http. Ожидания сняты с Chrome 157.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::cdp::{call, eval, navigate_wait, recv};
use super::cdp_page_pw::{attach, download_dir, open};

/// Тело `/half`: первая часть уходит сразу, вторая — по [`Step::Rest`].
const HALVES: (&str, &str) = ("first", "-rest");

/// Тело `/gzip` до сжатия.
const PACKED: &str = "packed packed packed packed packed packed packed packed packed packed packed packed packed";

/// Что серверу делать с начатым `/half`.
enum Step {
    Rest,
    /// Оборвать соединение.
    Cut,
    /// Дождаться, пока соединение закроет клиент, и сообщить.
    Gone(Sender<()>),
}

/// Ссылки без запроса сети и с ним.
const LOCAL: &[&str] = &["'data:text/plain,x'", "window.URL.createObjectURL(new Blob(['x']))"];
const HTTP: &[&str] = &["'/plain'"];

/// Запросы сервера: первая строка и заголовки, строчными.
type Seen = Arc<Mutex<Vec<String>>>;

/// `/plain` и `/f/…` — текст без `Content-Disposition`, `/named` — вложение `server.txt`, `/as?имя` — вложение с таким
/// `filename*`, `/gzip` — сжатый [`PACKED`], `/none` — 404, `/to?адрес` — перенаправление,
/// остальное — страница с функцией `get`.
fn serve() -> (String, Seen) {
    let (base, seen, _) = serve_held();
    (base, seen)
}

/// [`serve`] с `/half`: 10 байт с `Content-Length`, вторая половина ждёт [`Step`]; `/mute` ждёт его без ответа.
fn serve_held() -> (String, Seen, Sender<Step>) {
    let (step, steps) = channel::<Step>();
    let steps = Arc::new(Mutex::new(steps));
    let seen = Seen::default();
    let log = seen.clone();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut c in l.incoming().flatten() {
            let (log, steps) = (log.clone(), steps.clone());
            std::thread::spawn(move || {
                let mut r = BufReader::new(c.try_clone().unwrap());
                let (mut line, mut header) = (String::new(), String::new());
                if r.read_line(&mut line).unwrap_or(0) == 0 {
                    return;
                }
                let mut whole = line.clone();
                while r.read_line(&mut header).unwrap_or(0) > 2 {
                    whole.push_str(&header);
                    header.clear();
                }
                log.lock().unwrap().push(whole.to_lowercase());
                let path = line.split(' ').nth(1).unwrap_or("");
                if let Some(to) = path.strip_prefix("/to?") {
                    let _ = write!(c, "HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    return;
                }
                if path == "/gzip" {
                    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
                    gz.write_all(PACKED.as_bytes()).unwrap();
                    let body = gz.finish().unwrap();
                    assert!(body.len() < PACKED.len());
                    let _ = write!(c, "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    let _ = c.write_all(&body);
                    return;
                }
                if path == "/half" || path == "/mute" {
                    let (first, rest) = HALVES;
                    if path == "/half" {
                        let _ = write!(c, "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{first}", first.len() + rest.len());
                    }
                    let step = steps.lock().unwrap().recv();
                    match step {
                        Ok(Step::Rest) => _ = c.write_all(rest.as_bytes()),
                        Ok(Step::Gone(tell)) => {
                            let _ = r.read_to_end(&mut Vec::new());
                            let _ = tell.send(());
                        }
                        Ok(Step::Cut) | Err(_) => {}
                    }
                    return;
                }
                let status = if path == "/none" { "404 Not Found" } else { "200 OK" };
                let attachment = path.strip_prefix("/as?").map(|n| format!("text/plain\r\nContent-Disposition: attachment; filename*=UTF-8''{n}"));
                let (head, body) = match path {
                    _ if attachment.is_some() => (attachment.as_deref().unwrap(), "named-body"),
                    p if p == "/plain" || p.starts_with("/f/") => ("text/plain", "plain-body"),
                    "/none" => ("text/plain", "no"),
                    "/named" => ("text/plain\r\nContent-Disposition: attachment; filename=server.txt", "named-body"),
                    _ => ("text/html", "<title>t</title><script>function get(href, name) { const a = document.createElement('a'); a.href = href; a.download = name; a.click(); }</script>"),
                };
                let _ = write!(c, "HTTP/1.1 {status}\r\nContent-Type: {head}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            });
        }
    });
    (format!("http://127.0.0.1:{port}/"), seen, step)
}

/// Запрос `path` из журнала сервера; их ровно один.
fn asked(seen: &Seen, path: &str) -> String {
    let all = seen.lock().unwrap();
    let got: Vec<_> = all.iter().filter(|r| r.split(' ').nth(1) == Some(path)).collect();
    assert_eq!(got.len(), 1, "{path}: {all:?}");
    got[0].clone()
}

/// Разрешает загрузки сессии `sid` и открывает в ней страницу.
fn ready(s: &mut TcpStream, sid: &str, dir: &Path) -> (String, Seen) {
    let (base, seen, _) = ready_held(s, sid, dir);
    (base, seen)
}

fn ready_held(s: &mut TcpStream, sid: &str, dir: &Path) -> (String, Seen, Sender<Step>) {
    let (_, r) = call(s, 40, Some(sid), "Browser.setDownloadBehavior", json!({"behavior": "allow", "downloadPath": dir, "eventsEnabled": true}));
    assert_eq!(r["result"], json!({}), "{r}");
    let (base, seen, step) = serve_held();
    navigate_wait(s, 41, sid, &base);
    (base, seen, step)
}

/// Начинает загрузку `/half` и ждёт, пока `downloadProgress` сообщит её первую половину; все события с начала скрипта.
fn run_half(s: &mut TcpStream, sid: &str) -> Vec<Value> {
    let mut evs = run(s, sid, "get('/half', 'h.txt')", 0);
    while !evs.iter().any(|e| e["method"] == "Browser.downloadProgress" && e["params"]["receivedBytes"] == HALVES.0.len()) {
        evs.push(recv(s));
    }
    evs
}

/// `(state, receivedBytes, totalBytes)` событий `Browser.downloadProgress`.
fn progress(evs: &[Value]) -> Vec<(&str, u64, u64)> {
    evs.iter()
        .filter(|e| e["method"] == "Browser.downloadProgress")
        .map(|e| &e["params"])
        .map(|p| (p["state"].as_str().unwrap(), p["receivedBytes"].as_f64().unwrap() as u64, p["totalBytes"].as_f64().unwrap() as u64))
        .collect()
}

/// Имена файлов каталога; каталога нет — пусто.
fn files(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir).into_iter().flatten().map(|e| e.unwrap().file_name().into_string().unwrap()).collect()
}

/// Исполняет `script` и ждёт конца `n` загрузок; все события с начала скрипта.
fn run(s: &mut TcpStream, sid: &str, script: &str, n: usize) -> Vec<Value> {
    let (mut evs, r) = call(s, 42, Some(sid), "Runtime.evaluate", json!({"expression": script}));
    assert!(r["result"]["exceptionDetails"].is_null(), "{r}");
    let ended = |e: &Value| e["method"] == "Browser.downloadProgress" && e["params"]["state"] != "inProgress";
    while evs.iter().filter(|e| ended(e)).count() < n {
        evs.push(recv(s));
    }
    evs
}

/// Загрузки по порядку начала: предложенное имя, итог, путь файла.
fn downloads(evs: &[Value]) -> Vec<(String, String, Option<String>)> {
    evs.iter()
        .filter(|e| e["method"] == "Browser.downloadWillBegin")
        .map(|b| {
            let end = evs.iter().find(|e| e["method"] == "Browser.downloadProgress" && e["params"]["guid"] == b["params"]["guid"] && e["params"]["state"] != "inProgress");
            let end = &end.unwrap()["params"];
            let text = |v: &Value| v.as_str().map(str::to_string);
            (text(&b["params"]["suggestedFilename"]).unwrap(), text(&end["state"]).unwrap(), text(&end["filePath"]))
        })
        .collect()
}

/// `data:`, `blob:` и http: имя — из `Content-Disposition`, затем из `download`; документ остаётся. `Browser.download*` —
/// только включившей их сессии.
fn anchors_are_saved(engine: &str) {
    let blob = "window.URL.createObjectURL(new Blob(['привет']))";
    saved(engine, "local", &[("'data:text/plain,hello'", "x.txt", "x.txt", "hello"), (blob, "hello.txt", "hello.txt", "привет")]);
}

fn http_anchors_are_saved(engine: &str) {
    saved(engine, "http", &[("'/plain'", "mine.txt", "mine.txt", "plain-body"), ("'/named'", "mine2.txt", "server.txt", "named-body")]);
}

/// Ссылка, имя в `download`, имя файла, тело.
fn saved(engine: &str, tag: &str, cases: &[(&str, &str, &str, &str)]) {
    let dir = download_dir(&format!("links-{tag}-{engine}"));
    let (_cdp, mut s, sid) = open(engine);
    let (_, r) = call(&mut s, 30, Some(&sid), "Page.getFrameTree", json!({}));
    let target = r["result"]["frameTree"]["frame"]["id"].as_str().unwrap().to_string();
    let silent = attach(&mut s, 31, &target);
    ready(&mut s, &sid, &dir);
    for &(href, name, saved, body) in cases {
        let evs = run(&mut s, &sid, &format!("get({href}, '{name}')"), 1);
        let path = dir.join(saved);
        assert_eq!(downloads(&evs), [(saved.to_string(), "completed".to_string(), path.to_str().map(str::to_string))]);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), body);
        assert!(evs.iter().filter(|e| e["method"].as_str().is_some_and(|m| m.starts_with("Browser."))).all(|e| e["sessionId"] == sid), "{silent}: {evs:?}");
        let begin = evs.iter().find(|e| e["method"] == "Browser.downloadWillBegin").unwrap();
        assert_eq!(begin["params"]["frameId"], target);
        assert!(!evs.iter().any(|e| e["method"] == "Page.frameRequestedNavigation"), "{evs:?}");
    }
    assert_eq!(eval(&mut s, 50, &sid, "document.title"), "t");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Мышь по кнопке, обработчик которой скачивает двоичный `blob:` из двух частей ссылкой вне документа: имя — из `download`,
/// адрес — сам `blob:`, байты файла — байты `Blob`.
fn button_saves_a_binary_blob(engine: &str) {
    let dir = download_dir(&format!("links-button-{engine}"));
    let (_cdp, mut s, sid) = open(engine);
    let (base, _) = ready(&mut s, &sid, &dir);
    let script = "document.body.innerHTML = '<button style=\"position:fixed;left:0;top:0;width:100px;height:40px\">b</button>';
        document.querySelector('button').onclick = e => {
            const u = window.URL.createObjectURL(new Blob([Uint8Array.from({length: 256}, (_, i) => i), 'привет'], {type: 'application/octet-stream'}));
            document.title = e.isTrusted + ' ' + u;
            get(u, 'raw.bin');
        }";
    run(&mut s, &sid, script, 0);
    let mut evs = Vec::new();
    for (id, kind, buttons) in [(43, "mousePressed", 1), (44, "mouseReleased", 0)] {
        let p = json!({"type": kind, "x": 20, "y": 20, "button": "left", "buttons": buttons, "clickCount": 1});
        let (e, r) = call(&mut s, id, Some(&sid), "Input.dispatchMouseEvent", p);
        assert!(r["error"].is_null(), "{r}");
        evs.extend(e);
    }
    while progress(&evs).last().is_none_or(|p| p.0 == "inProgress") {
        evs.push(recv(&mut s));
    }
    let body: Vec<u8> = (0..=255).chain("привет".bytes()).collect();
    let path = dir.join("raw.bin");
    assert_eq!(downloads(&evs), [("raw.bin".to_string(), "completed".to_string(), path.to_str().map(str::to_string))]);
    assert_eq!(progress(&evs).last(), Some(&("completed", body.len() as u64, body.len() as u64)));
    assert_eq!(std::fs::read(&path).unwrap(), body);
    let begin = evs.iter().find(|e| e["method"] == "Browser.downloadWillBegin").unwrap();
    let url = begin["params"]["url"].as_str().unwrap();
    assert!(url.starts_with(&format!("blob:{base}")), "{url}");
    assert_eq!(eval(&mut s, 50, &sid, "document.title"), format!("true {url}"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Имя из атрибута не выводит запись из каталога загрузок.
fn hostile_names_stay_inside(engine: &str) {
    names_stay_inside(engine, "local", LOCAL);
}

fn http_hostile_names_stay_inside(engine: &str) {
    names_stay_inside(engine, "http", HTTP);
}

fn names_stay_inside(engine: &str, tag: &str, hrefs: &[&str]) {
    let root = download_dir(&format!("links-names-{tag}-{engine}"));
    let dir = root.join("in");
    let outside = root.join("abs.txt");
    let names = ["../up.txt", "..\\\\up2.txt", "a/../../up3.txt", "C:up4.txt", "CON.txt", outside.to_str().unwrap()];
    for (k, href) in hrefs.iter().enumerate() {
        // Каждому виду ссылок — своя страница: больше 10 загрузок кадра за секунду Chrome молча отбрасывает
        // (`LocalFrame::ShouldThrottleDownload`).
        let (_cdp, mut s, sid) = open(engine);
        ready(&mut s, &sid, &dir);
        for (i, name) in names.iter().enumerate() {
            let got = downloads(&run(&mut s, &sid, &format!("get({href}, '{name}')"), 1));
            let [(safe, state, Some(path))] = &got[..] else { panic!("{name}: {got:?}") };
            assert_eq!(state, "completed", "{name}");
            assert!(!safe.contains(['/', '\\', ':']) && safe != "CON.txt", "{name}: {safe}");
            assert_eq!(Path::new(path).parent(), Some(dir.as_path()), "{name}: {path}");
            assert!(Path::new(path).is_file());
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), k * names.len() + i + 1, "{name}");
        }
    }
    let left: Vec<_> = std::fs::read_dir(&root).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(left, ["in"]);
    let _ = std::fs::remove_dir_all(&root);
}

/// Имя из ответа сервера и из адреса не выводит запись из каталога загрузок и не несёт расширений, которые исполняет
/// оболочка Windows (`net/base/filename_util_internal.cc:79, 119, 155`).
fn hostile_responses_stay_inside(engine: &str) {
    let root = download_dir(&format!("links-response-{engine}"));
    let dir = root.join("in");
    let from_header = [
        ("..%2Fh1.txt", "_h1.txt"),
        ("..%5C..%5Ch2.txt", "_.._h2.txt"),
        ("%2Fetc%2Fh3", "_etc_h3"),
        ("C%3Ah4.txt", "C_h4.txt"),
        ("CON", "_CON"),
        ("h6.lnk", "h6.download"),
        ("h7.%7B0b%7D", "h7.download"),
        ("h8%00.txt", "h8_.txt"),
        ("..", "download"),
    ];
    let from_url = [
        ("%2e%2e%2fu1.txt", "_u1.txt"),
        ("%2E%2e%5c%2e%2e%5Cu2.txt", "_.._u2.txt"),
        ("%2fetc%2fu3", "_etc_u3.txt"),
        ("C%3Au4.txt", "C_u4.txt"),
        ("NUL.txt", "_NUL.txt"),
        ("u6.URL", "u6.download"),
        ("u7.php?", "u7.txt"),
        ("u8%00.txt;p", "u8_.txt"),
        ("%2e%2e%2f", "download.txt"),
    ];
    let mut count = 0;
    for (route, names) in [("/as?", from_header), ("/f/", from_url)] {
        // Страница на каждый список: больше 10 загрузок кадра за секунду Chrome молча отбрасывает.
        let (_cdp, mut s, sid) = open(engine);
        ready(&mut s, &sid, &dir);
        for (sent, safe) in names {
            count += 1;
            let got = downloads(&run(&mut s, &sid, &format!("get('{route}{sent}', '')"), 1));
            let path = dir.join(safe);
            assert_eq!(got, [(safe.to_string(), "completed".to_string(), path.to_str().map(str::to_string))], "{route}{sent}");
            assert!(std::fs::symlink_metadata(&path).unwrap().is_file(), "{route}{sent}");
            assert_eq!(files(&dir).len(), count, "{route}{sent}");
        }
    }
    assert_eq!(files(&root), ["in"]);
    let _ = std::fs::remove_dir_all(&root);
}

/// Ссылки файловой системы под именем загрузки и её временного файла не открываются: запись идёт под соседним именем.
fn symlinks_are_not_followed(engine: &str) {
    #[cfg(unix)]
    use std::os::unix::fs::symlink;
    #[cfg(windows)]
    use std::os::windows::fs::symlink_file as symlink;
    let root = download_dir(&format!("links-symlink-{engine}"));
    let dir = root.join("in");
    std::fs::create_dir_all(&dir).unwrap();
    let (kept, absent) = (root.join("kept.txt"), root.join("absent.txt"));
    std::fs::write(&kept, "old").unwrap();
    let planted = [("a.txt", &kept), ("a.txt.crdownload", &kept), ("b.txt", &absent), ("b.txt.crdownload", &absent)];
    for (name, to) in planted {
        symlink(to, dir.join(name)).unwrap();
    }
    let (_cdp, mut s, sid) = open(engine);
    ready(&mut s, &sid, &dir);
    for (n, (href, body)) in [(LOCAL[0], "x"), (LOCAL[1], "x"), (HTTP[0], "plain-body")].into_iter().enumerate() {
        for stem in ["a", "b"] {
            let got = downloads(&run(&mut s, &sid, &format!("get({href}, '{stem}.txt')"), 1));
            let path = dir.join(format!("{stem} ({}).txt", n + 1));
            assert_eq!(got, [(format!("{stem}.txt"), "completed".to_string(), path.to_str().map(str::to_string))], "{href}");
            assert!(std::fs::symlink_metadata(&path).unwrap().is_file(), "{href}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), body);
        }
    }
    for (name, to) in planted {
        assert_eq!(&std::fs::read_link(dir.join(name)).unwrap(), to);
    }
    assert_eq!(std::fs::read_to_string(&kept).unwrap(), "old");
    assert!(!absent.exists());
    let _ = std::fs::remove_dir_all(&root);
}

/// Сжатый ответ: `Content-Length` — длина сжатого тела, `totalBytes` до конца — 0 (`url_request_job.cc:512-527`).
fn packed_body_has_no_total(engine: &str) {
    let dir = download_dir(&format!("links-gzip-{engine}"));
    let (_cdp, mut s, sid) = open(engine);
    ready(&mut s, &sid, &dir);
    let evs = run(&mut s, &sid, "get('/gzip', 'g.txt')", 1);
    let all = progress(&evs);
    let (last, rest) = all.split_last().unwrap();
    let size = PACKED.len() as u64;
    assert_eq!(*last, ("completed", size, size));
    assert!(!rest.is_empty() && rest.iter().all(|p| p.0 == "inProgress" && p.2 == 0), "{all:?}");
    assert_eq!(std::fs::read_to_string(dir.join("g.txt")).unwrap(), PACKED);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Имя без расширения дополняется по типу тела (съёмка: случаи 41–47, 50).
fn extension_comes_from_the_type(engine: &str) {
    let dir = download_dir(&format!("links-ext-{engine}"));
    let (_cdp, mut s, sid) = open(engine);
    ready(&mut s, &sid, &dir);
    let blob = |t: &str| format!("window.URL.createObjectURL(new Blob(['x'], {{type: '{t}'}}))");
    for (href, name, saved) in [
        ("'data:text/plain,x'".to_string(), "plain", "plain.txt"),
        (blob("application/json"), "a", "a.json"),
        (blob("image/png"), "b", "b.png"),
        (blob("application/x-unknown-thing"), "c", "c"),
        (blob("application/json"), "d.txt", "d.txt"),
    ] {
        assert_eq!(downloads(&run(&mut s, &sid, &format!("get({href}, '{name}')"), 1))[0].0, saved);
        assert!(dir.join(saved).is_file());
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Отозванный до щелчка `blob:` — начало и сразу `canceled`, файла нет (съёмка: случай 29); отозванный после — сохраняется (30).
fn revoked_blob_is_canceled(engine: &str) {
    let dir = download_dir(&format!("links-revoked-{engine}"));
    let (_cdp, mut s, sid) = open(engine);
    ready(&mut s, &sid, &dir);
    let make = "var u = window.URL.createObjectURL(new Blob(['x']));";
    let evs = run(&mut s, &sid, &format!("{make} window.URL.revokeObjectURL(u); get(u, 'n.txt')"), 1);
    assert_eq!(downloads(&evs), [("n.txt".to_string(), "canceled".to_string(), None)]);
    assert!(!evs.iter().any(|e| e["params"]["state"] == "inProgress"), "{evs:?}");
    assert!(!dir.join("n.txt").exists());
    let evs = run(&mut s, &sid, &format!("{make} get(u, 'n.txt'); window.URL.revokeObjectURL(u)"), 1);
    assert_eq!(downloads(&evs)[0].1, "completed");
    assert_eq!(std::fs::read_to_string(dir.join("n.txt")).unwrap(), "x");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Две загрузки и переход одним скриптом: запросы забраны до смены документа, порядок щелчков сохранён.
fn downloads_survive_navigation(engine: &str) {
    let dir = download_dir(&format!("links-nav-{engine}"));
    let (_cdp, mut s, sid) = open(engine);
    let (base, _) = ready(&mut s, &sid, &dir);
    let script = "get('data:text/plain,1', 'one.txt'); get(window.URL.createObjectURL(new Blob(['2'])), 'two.txt'); location.href = '/next'";
    let mut evs = run(&mut s, &sid, script, 2);
    let names: Vec<_> = downloads(&evs).into_iter().map(|d| (d.0, d.1)).collect();
    assert_eq!(names, [("one.txt".to_string(), "completed".to_string()), ("two.txt".to_string(), "completed".to_string())]);
    let next = format!("{base}next");
    while !evs.iter().any(|e| e["method"] == "Page.frameNavigated" && e["params"]["frame"]["url"] == next) {
        evs.push(recv(&mut s));
    }
    assert_eq!(std::fs::read_to_string(dir.join("two.txt")).unwrap(), "2");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Запрос загрузки (съёмка: случай http): `empty` и `navigate`, реферер страницы, без `Accept` и `Upgrade-Insecure-Requests`;
/// событий `Network` у страницы нет.
fn request_looks_like_a_download(engine: &str) {
    let dir = download_dir(&format!("links-request-{engine}"));
    let (_cdp, mut s, sid) = open(engine);
    let (base, seen) = ready(&mut s, &sid, &dir);
    call(&mut s, 45, Some(&sid), "Network.enable", json!({}));
    let mut evs = run(&mut s, &sid, "get('/plain', 'p.txt')", 1);
    // Ответ команды идёт после всех событий, поставленных до неё.
    evs.extend(call(&mut s, 46, Some(&sid), "Runtime.evaluate", json!({"expression": "1"})).0);
    let r = asked(&seen, "/plain");
    for h in ["sec-fetch-dest: empty", "sec-fetch-mode: navigate", "sec-fetch-site: same-origin", &format!("referer: {base}")] {
        assert!(r.lines().any(|l| l == h), "{h}: {r}");
    }
    assert!(!r.lines().any(|l| l.starts_with("accept:") || l.starts_with("upgrade-insecure-requests:")), "{r}");
    let plain = format!("{base}plain");
    assert!(!evs.iter().any(|e| e["method"] == "Network.requestWillBeSent" && e["params"]["request"]["url"] == plain), "{evs:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Источник документа `about:blank` и `srcdoc` — унаследованный: загрузка из такого кадра — `same-origin`.
fn link_of_an_inherited_origin(engine: &str) {
    let dir = download_dir(&format!("links-inherited-{engine}"));
    let (_cdp, mut s, sid) = open(engine);
    let (base, seen) = ready(&mut s, &sid, &dir);
    let blank = format!(
        "{{ const f = document.createElement('iframe'); document.body.append(f); const a = f.contentDocument.createElement('a'); \
         a.href = '{base}plain'; a.download = 'b.txt'; f.contentDocument.body.append(a); a.click(); }}"
    );
    let srcdoc = format!(
        "{{ const f = document.createElement('iframe'); f.srcdoc = `<a href='{base}named' download></a><script>document.querySelector('a').click()<\\/script>`; \
         document.body.append(f); }}"
    );
    for (script, path) in [(blank, "/plain"), (srcdoc, "/named")] {
        assert_eq!(downloads(&run(&mut s, &sid, &script, 1))[0].1, "completed");
        let r = asked(&seen, path);
        assert!(r.lines().any(|l| l == "sec-fetch-site: same-origin"), "{path}: {r}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Перенаправление на свой источник — загрузка: имя из атрибута, `url` события — конечный адрес. На чужой — загрузки нет,
/// вкладка уходит на конечный адрес обычным переходом.
fn redirects(engine: &str) {
    let dir = download_dir(&format!("links-redirect-{engine}"));
    let (_cdp, mut s, sid) = open(engine);
    let (base, _) = ready(&mut s, &sid, &dir);
    let evs = run(&mut s, &sid, "get('/to?/plain', 'r.txt')", 1);
    let path = dir.join("r.txt");
    assert_eq!(downloads(&evs), [("r.txt".to_string(), "completed".to_string(), path.to_str().map(str::to_string))]);
    let begin = evs.iter().find(|e| e["method"] == "Browser.downloadWillBegin").unwrap();
    assert_eq!(begin["params"]["url"], format!("{base}plain"));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "plain-body");

    let (other, seen) = serve();
    let to = format!("{other}page");
    let mut evs = run(&mut s, &sid, &format!("get('/to?{to}', 'x.txt')"), 0);
    while !evs.iter().any(|e| e["method"] == "Page.frameNavigated" && e["params"]["frame"]["url"] == to) {
        evs.push(recv(&mut s));
    }
    assert!(!evs.iter().any(|e| e["method"] == "Browser.downloadWillBegin"), "{evs:?}");
    let r = asked(&seen, "/page");
    for h in ["sec-fetch-dest: document", &format!("referer: {base}")] {
        assert!(r.lines().any(|l| l == h), "{h}: {r}");
    }
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Ответ 404: начало и `canceled`, принято 0 из 2, файла нет (съёмка: http-404).
fn missing_file_is_canceled(engine: &str) {
    let dir = download_dir(&format!("links-404-{engine}"));
    let (_cdp, mut s, sid) = open(engine);
    ready(&mut s, &sid, &dir);
    let evs = run(&mut s, &sid, "get('/none', 'n.bin')", 1);
    assert_eq!(downloads(&evs), [("n.bin".to_string(), "canceled".to_string(), None)]);
    let end = evs.iter().find(|e| e["method"] == "Browser.downloadProgress" && e["params"]["state"] == "canceled").unwrap();
    assert_eq!((end["params"]["receivedBytes"].as_f64(), end["params"]["totalBytes"].as_f64()), (Some(0.0), Some(2.0)), "{end}");
    assert!(!dir.join("n.bin").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

/// Тело пишется по мере прихода: сервер держит вторую половину, пока первая не на диске и не в `downloadProgress`. Под своим
/// именем файл появляется только целым.
fn body_is_written_as_it_comes(engine: &str) {
    let dir = download_dir(&format!("links-stream-{engine}"));
    let (_cdp, mut s, sid) = open(engine);
    let (_, _, step) = ready_held(&mut s, &sid, &dir);
    let mut evs = run_half(&mut s, &sid);
    assert_eq!(progress(&evs), [("inProgress", 0, 10), ("inProgress", 5, 10)]);
    assert_eq!(files(&dir), ["h.txt.crdownload"]);
    assert_eq!(std::fs::read_to_string(dir.join("h.txt.crdownload")).unwrap(), HALVES.0);
    step.send(Step::Rest).unwrap();
    while progress(&evs).last().unwrap().0 == "inProgress" {
        evs.push(recv(&mut s));
    }
    assert_eq!(progress(&evs)[2..], [("inProgress", 10, 10), ("completed", 10, 10)]);
    assert_eq!(files(&dir), ["h.txt"]);
    assert_eq!(std::fs::read_to_string(dir.join("h.txt")).unwrap(), [HALVES.0, HALVES.1].concat());
    let _ = std::fs::remove_dir_all(&dir);
}

/// Обрыв посреди тела: `canceled` с принятым (`download_browsertest.cc:2100`), файла нет.
fn broken_body_is_canceled(engine: &str) {
    let dir = download_dir(&format!("links-broken-{engine}"));
    let (_cdp, mut s, sid) = open(engine);
    let (_, _, step) = ready_held(&mut s, &sid, &dir);
    let mut evs = run_half(&mut s, &sid);
    step.send(Step::Cut).unwrap();
    while progress(&evs).last().unwrap().0 == "inProgress" {
        evs.push(recv(&mut s));
    }
    assert_eq!(progress(&evs).last(), Some(&("canceled", 5, 10)));
    assert_eq!(files(&dir), [""; 0]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Контекст удалён посреди тела: к ответу команды файла нет, соединение закрыто.
fn disposed_context_stops_the_download(engine: &str) {
    disposed(engine, "body", |s, sid, dir, _| {
        run_half(s, sid);
        assert_eq!(files(dir), ["h.txt.crdownload"]);
    });
}

/// Контекст удалён, пока сервер молчит: соединение закрыто, ответа не ждут.
fn disposed_context_stops_the_request(engine: &str) {
    disposed(engine, "head", |s, sid, _, seen| {
        run(s, sid, "get('/mute', 'm.txt')", 0);
        let end = Instant::now() + Duration::from_secs(20);
        while !seen.lock().unwrap().iter().any(|r| r.starts_with("get /mute ")) {
            assert!(Instant::now() < end, "запрос не ушёл: {:?}", seen.lock().unwrap());
            std::thread::sleep(Duration::from_millis(10));
        }
    });
}

/// Удаляет контекст с загрузкой, которую начал `start`.
fn disposed(engine: &str, tag: &str, start: impl Fn(&mut TcpStream, &str, &Path, &Seen)) {
    let dir = download_dir(&format!("links-dispose-{tag}-{engine}"));
    let (_cdp, mut s, _) = open(engine);
    let (_, r) = call(&mut s, 30, None, "Target.createBrowserContext", json!({}));
    let ctx = r["result"]["browserContextId"].as_str().unwrap().to_string();
    let (_, r) = call(&mut s, 31, None, "Target.createTarget", json!({"url": "about:blank", "browserContextId": ctx}));
    let target = r["result"]["targetId"].as_str().unwrap().to_string();
    let sid = attach(&mut s, 32, &target);
    let (_, r) = call(&mut s, 34, None, "Browser.setDownloadBehavior", json!({"behavior": "allow", "browserContextId": ctx, "downloadPath": dir, "eventsEnabled": true}));
    assert_eq!(r["result"], json!({}), "{r}");
    let (base, seen, step) = serve_held();
    navigate_wait(&mut s, 35, &sid, &base);
    start(&mut s, &sid, &dir, &seen);
    let (_, r) = call(&mut s, 36, None, "Target.disposeBrowserContext", json!({"browserContextId": ctx}));
    assert!(r["error"].is_null(), "{r}");
    assert_eq!(files(&dir), [""; 0]);
    let (tell, gone) = channel();
    step.send(Step::Gone(tell)).unwrap();
    gone.recv_timeout(Duration::from_secs(20)).expect("соединение загрузки не закрыто");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Браузер закрыт сигналом посреди тела: недокачанного файла нет.
#[cfg(unix)]
fn closed_browser_leaves_no_partial_file(engine: &str) {
    let dir = download_dir(&format!("links-exit-{engine}"));
    let (mut cdp, mut s, sid) = open(engine);
    let (_, _, _step) = ready_held(&mut s, &sid, &dir);
    run_half(&mut s, &sid);
    assert_eq!(files(&dir), ["h.txt.crdownload"]);
    assert!(std::process::Command::new("kill").args(["-TERM", &cdp.child.id().to_string()]).status().unwrap().success());
    assert_eq!(cdp.child.wait().unwrap().code(), Some(143));
    assert_eq!(files(&dir), [""; 0]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn closed_browser_leaves_no_partial_file_thread() {
    closed_browser_leaves_no_partial_file("thread");
}

#[cfg(unix)]
#[test]
fn closed_browser_leaves_no_partial_file_process() {
    closed_browser_leaves_no_partial_file("process");
}

/// Точные имена съёмки: чистка атрибута, `data:` и `blob:` без имени.
fn exact_names(engine: &str) {
    let dir = download_dir(&format!("links-exact-{engine}"));
    let (_cdp, mut s, sid) = open(engine);
    ready(&mut s, &sid, &dir);
    let mut name = |script: &str| downloads(&run(&mut s, &sid, script, 1)).remove(0).0;
    assert_eq!(name("get('data:text/plain,x', '../a/b:c*?.txt')"), "_a_b_c__.txt");
    assert_eq!(name("get('data:text/csv,x', '')"), "download.csv");
    let uuid = name("get(window.URL.createObjectURL(new Blob(['x'], {type: 'text/plain'})), '')");
    let stem = uuid.strip_suffix(".txt").unwrap_or_else(|| panic!("{uuid}"));
    assert!(stem.len() == 36 && stem.chars().all(|c| c == '-' || c.is_ascii_hexdigit()), "{uuid}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Обычный переход песочницы без `allow-downloads` на файл: запрос уходит, загрузки нет, предупреждение после ответа.
fn sandboxed_navigation_does_not_download(engine: &str) {
    let dir = download_dir(&format!("links-sandbox-{engine}"));
    let (_cdp, mut s, sid) = open(engine);
    let (base, seen) = ready(&mut s, &sid, &dir);
    call(&mut s, 45, Some(&sid), "Log.enable", json!({}));
    let script = format!(
        "{{ const f = document.createElement('iframe'); f.sandbox = 'allow-scripts'; f.srcdoc = `<script>location.href = '{base}named'<\\/script>`; document.body.append(f); }}"
    );
    let mut evs = run(&mut s, &sid, &script, 0);
    let warned = |e: &Value| {
        let e = &e["params"]["entry"];
        e["level"] == "warning" && e["source"] == "other" && e["text"].as_str().is_some_and(|t| t.starts_with("Download is disallowed. The frame initiating or instantiating the download is sandboxed"))
    };
    while !evs.iter().any(warned) {
        evs.push(recv(&mut s));
    }
    asked(&seen, "/named");
    assert!(!evs.iter().any(|e| e["method"] == "Browser.downloadWillBegin"), "{evs:?}");
    assert!(!dir.join("server.txt").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

/// Поведение задаёт корневая сессия (`allowAndName`, так делает Playwright): события `Browser.*` приходят ей, файл —
/// `<каталог>/<guid>`.
fn root_session_gets_the_events(engine: &str) {
    root_session(engine, "local", &[("'data:text/plain,hello'", "hello"), ("window.URL.createObjectURL(new Blob(['b']))", "b")]);
}

fn http_root_session_gets_the_events(engine: &str) {
    root_session(engine, "http", &[("'/plain'", "plain-body")]);
}

fn root_session(engine: &str, tag: &str, cases: &[(&str, &str)]) {
    let dir = download_dir(&format!("links-root-{tag}-{engine}"));
    let (_cdp, mut s, sid) = open(engine);
    let (_, r) = call(&mut s, 30, None, "Browser.setDownloadBehavior", json!({"behavior": "allowAndName", "downloadPath": dir, "eventsEnabled": true}));
    assert_eq!(r["result"], json!({}), "{r}");
    navigate_wait(&mut s, 41, &sid, &serve().0);
    for &(href, body) in cases {
        let evs = run(&mut s, &sid, &format!("get({href}, 'x.txt')"), 1);
        let of: Vec<_> = evs.iter().filter(|e| e["method"].as_str().is_some_and(|m| m.starts_with("Browser.download"))).collect();
        assert!(of.iter().all(|e| e["sessionId"].is_null()), "{evs:?}");
        assert_eq!(of[0]["method"], "Browser.downloadWillBegin", "{evs:?}");
        let path = dir.join(of[0]["params"]["guid"].as_str().unwrap());
        assert_eq!(downloads(&evs), [("x.txt".to_string(), "completed".to_string(), path.to_str().map(str::to_string))]);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), body);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// `deny`: начало и `canceled`, каталог не создан.
fn denied_download_is_canceled(engine: &str) {
    denied(engine, "local", LOCAL);
}

fn http_denied_download_is_canceled(engine: &str) {
    denied(engine, "http", HTTP);
}

fn denied(engine: &str, tag: &str, hrefs: &[&str]) {
    let dir = download_dir(&format!("links-deny-{tag}-{engine}"));
    let (_cdp, mut s, sid) = open(engine);
    ready(&mut s, &sid, &dir);
    call(&mut s, 43, Some(&sid), "Browser.setDownloadBehavior", json!({"behavior": "deny", "eventsEnabled": true}));
    for href in hrefs {
        let evs = run(&mut s, &sid, &format!("get({href}, 'd.txt')"), 1);
        assert_eq!(downloads(&evs), [("d.txt".to_string(), "canceled".to_string(), None)]);
    }
    assert!(!dir.exists());
}

/// Ссылка в кадре: `frameId` — этого кадра.
fn frame_of_the_link_is_reported(engine: &str) {
    let dir = download_dir(&format!("links-frame-{engine}"));
    let (_cdp, mut s, sid) = open(engine);
    ready(&mut s, &sid, &dir);
    let script = "{ const f = document.createElement('iframe'); document.body.append(f); const a = f.contentDocument.createElement('a'); \
                  a.href = 'data:text/plain,f'; a.download = 'f.txt'; f.contentDocument.body.append(a); a.click(); }";
    let evs = run(&mut s, &sid, script, 1);
    assert_eq!(downloads(&evs)[0].1, "completed");
    let (_, r) = call(&mut s, 44, Some(&sid), "Page.getFrameTree", json!({}));
    let frame = &r["result"]["frameTree"]["childFrames"][0]["frame"]["id"];
    assert!(frame.is_string(), "{r}");
    let begin = evs.iter().find(|e| e["method"] == "Browser.downloadWillBegin").unwrap();
    assert_eq!(&begin["params"]["frameId"], frame);
    let _ = std::fs::remove_dir_all(&dir);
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
    anchors_are_saved,
    http_anchors_are_saved,
    button_saves_a_binary_blob,
    hostile_names_stay_inside,
    http_hostile_names_stay_inside,
    hostile_responses_stay_inside,
    symlinks_are_not_followed,
    packed_body_has_no_total,
    extension_comes_from_the_type,
    revoked_blob_is_canceled,
    downloads_survive_navigation,
    request_looks_like_a_download,
    link_of_an_inherited_origin,
    redirects,
    missing_file_is_canceled,
    body_is_written_as_it_comes,
    broken_body_is_canceled,
    disposed_context_stops_the_download,
    disposed_context_stops_the_request,
    exact_names,
    sandboxed_navigation_does_not_download,
    root_session_gets_the_events,
    http_root_session_gets_the_events,
    denied_download_is_canceled,
    http_denied_download_is_canceled,
    frame_of_the_link_is_reported,
);
