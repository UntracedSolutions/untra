//! Расхождения Page/Input/Browser с Chrome по набору Playwright: `errorText` отказа соединения, схема `data:`,
//! загрузки (`Browser.downloadWillBegin`/`downloadProgress` и файл в каталоге `Browser.setDownloadBehavior`).

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use super::cdp::{call, connect, eval, navigate_wait, open_page, recv, send, start_args};

const PROFILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");

/// Сервер: `/dl` — вложение `file.txt`, `/n?<имя %XX>` — вложение с таким `filename*`, `/404` — вложение со статусом 404,
/// `/form` — форма `POST /dl`, `/hang` — вложение без конца (закрытие соединения клиентом — запись `CLOSED` журнала),
/// остальное — страница.
fn serve() -> u16 {
    serve_logged().0
}

/// [`serve`] и строки запросов (`МЕТОД путь`), дошедшие до сервера.
fn serve_logged() -> (u16, Arc<Mutex<Vec<String>>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let log: Arc<Mutex<Vec<String>>> = Arc::default();
    let seen = log.clone();
    std::thread::spawn(move || {
        for c in l.incoming().flatten() {
            let seen = seen.clone();
            std::thread::spawn(move || {
                let mut r = BufReader::new(c.try_clone().unwrap());
                let (mut line, mut header, mut length) = (String::new(), String::new(), 0usize);
                if r.read_line(&mut line).unwrap_or(0) == 0 {
                    return;
                }
                while r.read_line(&mut header).unwrap_or(0) > 2 {
                    if let Some(n) = header.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = n.trim().parse().unwrap_or(0);
                    }
                    header.clear();
                }
                let _ = r.read_exact(&mut vec![0; length]);
                let request = line.rsplit_once(' ').map_or("", |(r, _)| r).to_string();
                let path = request.split_once(' ').map_or("", |(_, p)| p);
                seen.lock().unwrap().push(request.clone());
                if path == "/hang" {
                    let mut c = c;
                    let _ = write!(c, "HTTP/1.1 200 OK\r\nContent-Disposition: attachment; filename=big.bin\r\nContent-Length: 4000000000\r\n\r\nstart");
                    c.set_read_timeout(Some(std::time::Duration::from_secs(120))).unwrap();
                    // Конец потока или сброс — клиент закрыл; истёкший срок чтения — нет.
                    let end = c.read(&mut [0; 64]);
                    if matches!(end, Ok(0)) || end.is_err_and(|e| e.kind() == std::io::ErrorKind::ConnectionReset) {
                        seen.lock().unwrap().push("CLOSED".into());
                    }
                    return;
                }
                let mut status = "200 OK";
                let (head, body) = if path == "/dl" {
                    ("Content-Type: text/plain\r\nContent-Disposition: attachment; filename=\"file.txt\"".to_string(), "download-body-123")
                } else if let Some(name) = path.strip_prefix("/n?") {
                    (format!("Content-Type: text/plain\r\nContent-Disposition: attachment; filename*=UTF-8''{name}"), "named")
                } else if path == "/404" {
                    status = "404 Not Found";
                    ("Content-Type: text/plain\r\nContent-Disposition: attachment; filename=\"e.txt\"".to_string(), "none")
                } else if path == "/form" {
                    ("Content-Type: text/html".to_string(), "<form method=post action=/dl><input name=a value=1></form>")
                } else {
                    ("Content-Type: text/html".to_string(), "<title>t</title>")
                };
                let mut c = c;
                let _ = write!(c, "HTTP/1.1 {status}\r\n{head}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            });
        }
    });
    (port, log)
}

/// Пустой путь каталога загрузки теста.
pub(super) fn download_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("untra-pw-page-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn allow(s: &mut TcpStream, behavior: &str, dir: &Path) {
    let (_, r) = call(s, 90, None, "Browser.setDownloadBehavior", json!({"behavior": behavior, "downloadPath": dir, "eventsEnabled": true}));
    assert!(r["error"].is_null(), "{r}");
}

/// `Page.navigate` на вложение: события до конца загрузки и ответ.
fn navigate_download(s: &mut TcpStream, sid: &str, url: &str) -> (Vec<Value>, Value) {
    let (mut evs, r) = call(s, 91, Some(sid), "Page.navigate", json!({"url": url}));
    evs.extend(call(s, 92, Some(sid), "Runtime.evaluate", json!({"expression": "0"})).0);
    (evs, r)
}

/// `params` события `method`; у `downloadProgress` — итогового.
fn pick(evs: &[Value], method: &str) -> Value {
    let found = evs.iter().find(|e| e["method"] == method && e["params"]["state"] != "inProgress");
    found.unwrap_or_else(|| panic!("нет {method}: {evs:?}"))["params"].clone()
}

pub(super) fn open(engine: &str) -> (super::cdp::Cdp, TcpStream, String) {
    let cdp = start_args(PROFILE, engine, &[], &[]);
    let mut s = connect(&cdp);
    let (_, sid) = open_page(&mut s, 10);
    (cdp, s, sid)
}

fn refused_connection_names_the_error(engine: &str) {
    let (_cdp, mut s, sid) = open(engine);
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let (_, r) = call(&mut s, 20, Some(&sid), "Page.navigate", json!({"url": format!("http://127.0.0.1:{port}/")}));
    assert_eq!(r["result"]["errorText"], "net::ERR_CONNECTION_REFUSED", "{r}");
}

fn data_url_is_a_document(engine: &str) {
    let (_cdp, mut s, sid) = open(engine);
    let (_, r) = call(&mut s, 20, Some(&sid), "Page.navigate", json!({"url": "data:text/html,<title>d</title><b id=x>1</b>"}));
    assert!(r["result"]["errorText"].is_null(), "{r}");
    assert_eq!(eval(&mut s, 21, &sid, "document.title + document.getElementById('x').textContent"), "d1");
    let (_, r) = call(&mut s, 22, Some(&sid), "Page.navigate", json!({"url": "data:text/plain;base64,aGk="}));
    assert!(r["result"]["errorText"].is_null(), "{r}");
    assert_eq!(eval(&mut s, 23, &sid, "document.body.textContent"), "hi");
}

fn download_is_saved_and_reported(engine: &str) {
    let dir = download_dir(&format!("dl-{engine}"));
    let (_cdp, mut s, sid) = open(engine);
    allow(&mut s, "allowAndName", &dir);
    let (evs, r) = navigate_download(&mut s, &sid, &format!("http://127.0.0.1:{}/dl", serve()));
    assert_eq!(r["result"]["errorText"], "net::ERR_ABORTED", "{r}");
    let begin = pick(&evs, "Browser.downloadWillBegin");
    assert_eq!(begin["suggestedFilename"], "file.txt");
    assert!(evs.iter().any(|e| e["method"] == "Browser.downloadProgress" && e["params"]["state"] == "inProgress"), "{evs:?}");
    let done = pick(&evs, "Browser.downloadProgress");
    assert_eq!(done["state"], "completed");
    assert_eq!(done["guid"], begin["guid"]);
    let path = done["filePath"].as_str().unwrap();
    assert_eq!(std::fs::read_to_string(path).unwrap(), "download-body-123");
    assert_eq!(path, dir.join(begin["guid"].as_str().unwrap()).to_str().unwrap());
    let page = pick(&evs, "Page.downloadProgress");
    assert!(page["state"] == "completed" && page.get("filePath").is_none(), "{page}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Имя от сервера не выводит запись из каталога загрузки (`net::GenerateFileName`).
fn hostile_download_names_stay_inside(engine: &str) {
    let dir = download_dir(&format!("names-{engine}"));
    let (_cdp, mut s, sid) = open(engine);
    allow(&mut s, "allow", &dir);
    let port = serve();
    for (sent, safe) in [("..", "download"), ("..%2Fx", "_x"), ("..%5Cy", "_y"), ("C%3Ax.dll", "C_x.dll"), ("CON", "_CON")] {
        let (evs, _) = navigate_download(&mut s, &sid, &format!("http://127.0.0.1:{port}/n?{sent}"));
        assert_eq!(pick(&evs, "Browser.downloadWillBegin")["suggestedFilename"], safe, "{sent}");
        let done = pick(&evs, "Browser.downloadProgress");
        assert_eq!(done["state"], "completed", "{sent}");
        assert_eq!(done["filePath"].as_str(), dir.join(safe).to_str(), "{sent}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Занятое имя не затирается: `file (1).txt`, `file (2).txt`.
fn taken_download_name_gets_a_number(engine: &str) {
    let dir = download_dir(&format!("taken-{engine}"));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("file.txt"), "old").unwrap();
    let (_cdp, mut s, sid) = open(engine);
    allow(&mut s, "allow", &dir);
    let url = format!("http://127.0.0.1:{}/dl", serve());
    for n in 1..3 {
        let (evs, _) = navigate_download(&mut s, &sid, &url);
        let path = dir.join(format!("file ({n}).txt"));
        assert_eq!(pick(&evs, "Browser.downloadProgress")["filePath"].as_str(), path.to_str());
        assert_eq!(std::fs::read_to_string(path).unwrap(), "download-body-123");
    }
    assert_eq!(std::fs::read_to_string(dir.join("file.txt")).unwrap(), "old");
    let _ = std::fs::remove_dir_all(&dir);
}

/// guid загрузки — UUID v4, разный у всех вкладок.
fn download_guids_are_uuids(engine: &str) {
    let (_cdp, mut s, first) = open(engine);
    let (_, second) = open_page(&mut s, 30);
    let url = format!("http://127.0.0.1:{}/dl", serve());
    let guids: Vec<String> = [first, second]
        .iter()
        .map(|sid| pick(&navigate_download(&mut s, sid, &url).0, "Page.downloadWillBegin")["guid"].as_str().unwrap().to_string())
        .collect();
    for g in &guids {
        let parts: Vec<usize> = g.split('-').map(str::len).collect();
        assert!(parts == [8, 4, 4, 4, 12] && g.as_bytes()[14] == b'4' && g.chars().all(|c| c == '-' || c.is_ascii_hexdigit()), "{g}");
    }
    assert_ne!(guids[0], guids[1]);
}

/// Отправка формы с ответом-вложением: на сервере один `POST`, в файле — тело его ответа.
fn download_is_one_request(engine: &str) {
    let dir = download_dir(&format!("post-{engine}"));
    let (_cdp, mut s, sid) = open(engine);
    allow(&mut s, "allow", &dir);
    let (port, log) = serve_logged();
    navigate_wait(&mut s, 20, &sid, &format!("http://127.0.0.1:{port}/form"));
    let (mut evs, _) = call(&mut s, 21, Some(&sid), "Runtime.evaluate", json!({"expression": "document.forms[0].submit()"}));
    while !evs.iter().any(|e| e["method"] == "Browser.downloadProgress" && e["params"]["state"] == "completed") {
        evs.push(recv(&mut s));
    }
    let downloads: Vec<String> = log.lock().unwrap().iter().filter(|r| r.ends_with(" /dl")).cloned().collect();
    assert_eq!(downloads, ["POST /dl"]);
    assert_eq!(std::fs::read_to_string(dir.join("file.txt")).unwrap(), "download-body-123");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Вложение из `Fetch.fulfillRequest` сохраняется подменённым телом, сервер его не видит.
fn fulfilled_download_saves_its_body(engine: &str) {
    let dir = download_dir(&format!("fulfill-{engine}"));
    let (_cdp, mut s, sid) = open(engine);
    allow(&mut s, "allow", &dir);
    let (port, log) = serve_logged();
    call(&mut s, 20, Some(&sid), "Fetch.enable", json!({}));
    send(&mut s, json!({"id": 21, "sessionId": sid, "method": "Page.navigate", "params": {"url": format!("http://127.0.0.1:{port}/dl")}}));
    let paused = loop {
        let e = recv(&mut s);
        if e["method"] == "Fetch.requestPaused" {
            break e["params"]["requestId"].clone();
        }
    };
    let headers = json!([{"name": "Content-Disposition", "value": "attachment; filename=made.txt"}]);
    send(&mut s, json!({"id": 22, "sessionId": sid, "method": "Fetch.fulfillRequest", "params": {"requestId": paused, "responseCode": 200, "responseHeaders": headers, "body": "bWFkZQ=="}}));
    while recv(&mut s)["id"] != 21 {}
    assert_eq!(std::fs::read_to_string(dir.join("made.txt")).unwrap(), "made");
    assert!(log.lock().unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

/// Без разрешения и при `deny` на диске ничего; вложение с неуспешным статусом — не загрузка.
fn denied_download_writes_nothing(engine: &str) {
    let dir = download_dir(&format!("deny-{engine}"));
    let (_cdp, mut s, sid) = open(engine);
    let port = serve();
    let url = format!("http://127.0.0.1:{port}/dl");
    let (evs, _) = navigate_download(&mut s, &sid, &url);
    assert!(!evs.iter().any(|e| e["method"] == "Page.downloadProgress"), "{evs:?}");
    for behavior in ["deny", "default"] {
        allow(&mut s, behavior, &dir);
        let (evs, _) = navigate_download(&mut s, &sid, &url);
        assert!(!evs.iter().any(|e| e["params"]["state"] == "completed"), "{evs:?}");
    }
    allow(&mut s, "allow", &dir);
    let (evs, r) = navigate_download(&mut s, &sid, &format!("http://127.0.0.1:{port}/404"));
    assert_eq!(r["result"]["errorText"], "net::ERR_INVALID_RESPONSE", "{r}");
    assert!(!evs.iter().any(|e| e["method"] == "Page.downloadWillBegin"), "{evs:?}");
    assert!(!dir.exists());
}

/// Без разрешения тело вложения не ждут и соединение рвут: бесконечный ответ не держит переход.
fn refused_download_does_not_read_the_body(engine: &str) {
    let dir = download_dir(&format!("hang-{engine}"));
    let (_cdp, mut s, sid) = open(engine);
    let (port, log) = serve_logged();
    let url = format!("http://127.0.0.1:{port}/hang");
    let closed = |n: usize| {
        for _ in 0..600 {
            if log.lock().unwrap().iter().filter(|r| *r == "CLOSED").count() == n {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        false
    };
    for (n, behavior) in [None, Some("deny"), Some("default")].into_iter().enumerate() {
        if let Some(b) = behavior {
            allow(&mut s, b, &dir);
        }
        let (evs, r) = navigate_download(&mut s, &sid, &url);
        assert_eq!(r["result"]["errorText"], "net::ERR_ABORTED", "{r}");
        assert_eq!(pick(&evs, "Page.downloadWillBegin")["suggestedFilename"], "big.bin");
        assert!(closed(n + 1), "соединение не закрыто: {behavior:?}");
    }
    assert!(!dir.exists());
}

/// Разрешение кончается с подключением давшего его клиента.
fn download_permission_ends_with_client(engine: &str) {
    let dir = download_dir(&format!("gone-{engine}"));
    let (cdp, mut s, _) = open(engine);
    allow(&mut s, "allow", &dir);
    drop(s);
    // Закрытие подключения сервер обрабатывает своим потоком.
    std::thread::sleep(std::time::Duration::from_secs(1));
    let mut s = connect(&cdp);
    let (_, sid) = open_page(&mut s, 10);
    let (evs, _) = navigate_download(&mut s, &sid, &format!("http://127.0.0.1:{}/dl", serve()));
    assert!(!evs.iter().any(|e| e["method"] == "Page.downloadProgress"), "{evs:?}");
    assert!(!dir.exists());
}

/// Сообщения до ответа `id` и всё, что пришло за полсекунды страницы сессии `sid`.
fn settle(s: &mut TcpStream, id: i64, sid: &str) -> Vec<Value> {
    call(s, id, Some(sid), "Runtime.evaluate", json!({"expression": "new Promise(r => setTimeout(r, 500))", "awaitPromise": true})).0
}

/// Ещё одна сессия цели с включённым `Page`.
pub(super) fn attach(s: &mut TcpStream, id: i64, target: &str) -> String {
    let (_, r) = call(s, id, None, "Target.attachToTarget", json!({"targetId": target, "flatten": true}));
    let sid = r["result"]["sessionId"].as_str().unwrap().to_string();
    call(s, id + 1, Some(&sid), "Page.enable", json!({}));
    sid
}

/// `(sessionId, метод, state)` событий загрузки.
fn download_events(evs: &[Value]) -> Vec<(&str, &str, &str)> {
    evs.iter()
        .filter(|e| e["method"].as_str().is_some_and(|m| m.contains(".download")))
        .map(|e| (e["sessionId"].as_str().unwrap_or(""), e["method"].as_str().unwrap(), e["params"]["state"].as_str().unwrap_or("")))
        .collect()
}

/// `Browser.setDownloadBehavior` сессии страницы (`page.createCDPSession()` Puppeteer): файл на диске, события — только ей
/// (`DispatchToAgents(ftn, &BrowserHandler::DownloadWillBegin)`, `devtools_instrumentation.cc:1421`). Не включавшая их
/// сессия той же страницы и включившая сессия другой страницы `Browser.download*` не получают.
fn page_session_downloads(engine: &str) {
    let dir = download_dir(&format!("session-{engine}"));
    let cdp = start_args(PROFILE, engine, &[], &[]);
    let mut s = connect(&cdp);
    let (target, sid) = open_page(&mut s, 10);
    let silent = attach(&mut s, 14, &target);
    let (_, other) = open_page(&mut s, 20);
    let (_, r) = call(&mut s, 30, Some(&other), "Browser.setDownloadBehavior", json!({"behavior": "deny", "eventsEnabled": true}));
    assert_eq!(r["result"], json!({}), "{r}");
    let on = json!({"behavior": "allow", "downloadPath": dir, "eventsEnabled": true});
    let (_, r) = call(&mut s, 31, Some(&sid), "Browser.setDownloadBehavior", on);
    assert_eq!((&r["result"], &r["sessionId"]), (&json!({}), &json!(sid)), "{r}");

    let url = format!("http://127.0.0.1:{}/dl", serve());
    let (mut evs, r) = navigate_download(&mut s, &sid, &url);
    evs.extend(settle(&mut s, 32, &sid));
    assert_eq!(r["result"]["errorText"], "net::ERR_ABORTED", "{r}");
    let got = download_events(&evs);
    let of = |who: &str| got.iter().filter(|e| e.0 == who).map(|e| (e.1, e.2)).collect::<Vec<_>>();
    let page = [("Page.downloadWillBegin", ""), ("Page.downloadProgress", "inProgress"), ("Page.downloadProgress", "completed")];
    let browser = [("Browser.downloadWillBegin", ""), ("Browser.downloadProgress", "inProgress"), ("Browser.downloadProgress", "completed")];
    // Обработчик `Browser` сессии страницы получает загрузку раньше `Page`.
    let both: Vec<_> = browser.into_iter().zip(page).flat_map(|(b, p)| [b, p]).collect();
    assert_eq!(of(&sid), both);
    assert_eq!(of(&silent), page);
    assert_eq!(got.len(), both.len() + page.len(), "{got:?}");
    let begin = pick(&evs, "Browser.downloadWillBegin");
    assert_eq!((&begin["frameId"], &begin["url"], &begin["suggestedFilename"]), (&json!(target), &json!(url), &json!("file.txt")));
    let done = pick(&evs, "Browser.downloadProgress");
    assert_eq!((&done["guid"], done["filePath"].as_str()), (&begin["guid"], dir.join("file.txt").to_str()));
    assert_eq!(std::fs::read_to_string(dir.join("file.txt")).unwrap(), "download-body-123");

    // Без `eventsEnabled` событий `Browser.*` больше нет, файл сохраняется.
    call(&mut s, 33, Some(&sid), "Browser.setDownloadBehavior", json!({"behavior": "allowAndName", "downloadPath": dir}));
    let (mut evs, _) = navigate_download(&mut s, &sid, &url);
    evs.extend(settle(&mut s, 34, &sid));
    assert!(download_events(&evs).iter().all(|e| e.1.starts_with("Page.")), "{evs:?}");
    let guid = pick(&evs, "Page.downloadWillBegin")["guid"].as_str().unwrap().to_string();
    assert_eq!(std::fs::read_to_string(dir.join(guid)).unwrap(), "download-body-123");
    let _ = std::fs::remove_dir_all(&dir);
}

/// `Page.setDownloadBehavior` действует в контексте своей страницы и событий `Browser.*` не включает
/// (`page_handler.cc:1844-1862`); `Browser.setDownloadBehavior` без `browserContextId` — в умолчательном, чья бы ни была
/// сессия (`FindBrowserContext`, `browser_handler.cc:364-386`).
fn page_domain_sets_its_own_context(engine: &str) {
    let dir = download_dir(&format!("own-context-{engine}"));
    let (_cdp, mut s, plain) = open(engine);
    let (_, r) = call(&mut s, 20, None, "Target.createBrowserContext", json!({}));
    let (_, r) = call(&mut s, 21, None, "Target.createTarget", json!({"url": "about:blank", "browserContextId": r["result"]["browserContextId"]}));
    let own = attach(&mut s, 22, r["result"]["targetId"].as_str().unwrap());
    let url = format!("http://127.0.0.1:{}/dl", serve());
    let saved = |s: &mut TcpStream, sid: &str| {
        let evs = navigate_download(s, sid, &url).0;
        assert!(!evs.iter().any(|e| e["method"].as_str().is_some_and(|m| m.starts_with("Browser."))), "{evs:?}");
        evs.iter().any(|e| e["method"] == "Page.downloadProgress" && e["params"]["state"] == "completed")
    };
    let (_, r) = call(&mut s, 24, Some(&own), "Page.setDownloadBehavior", json!({"behavior": "allow", "downloadPath": dir}));
    assert_eq!(r["result"], json!({}), "{r}");
    assert_eq!((saved(&mut s, &own), saved(&mut s, &plain)), (true, false));
    assert_eq!(std::fs::read_to_string(dir.join("file.txt")).unwrap(), "download-body-123");
    call(&mut s, 25, Some(&own), "Page.setDownloadBehavior", json!({"behavior": "default"}));
    call(&mut s, 26, Some(&own), "Browser.setDownloadBehavior", json!({"behavior": "allow", "downloadPath": dir}));
    assert_eq!((saved(&mut s, &own), saved(&mut s, &plain)), (false, true));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Поведение живёт, пока жива задавшая его последней сессия (`DownloadBehaviorOverrideHandle`,
/// `devtools_download_manager_delegate.cc:56-79`): отсоединение прежней его не снимает.
fn page_session_behavior_ends_with_the_session(engine: &str) {
    let dir = download_dir(&format!("detach-{engine}"));
    let cdp = start_args(PROFILE, engine, &[], &[]);
    let mut s = connect(&cdp);
    let (target, sid) = open_page(&mut s, 10);
    let (first, last) = (attach(&mut s, 14, &target), attach(&mut s, 16, &target));
    for (id, who) in [(20, &first), (21, &last)] {
        let (_, r) = call(&mut s, id, Some(who), "Browser.setDownloadBehavior", json!({"behavior": "allow", "downloadPath": dir}));
        assert_eq!(r["result"], json!({}), "{r}");
    }
    let url = format!("http://127.0.0.1:{}/dl", serve());
    for (id, who, saved) in [(22, first, true), (23, last, false)] {
        call(&mut s, id, None, "Target.detachFromTarget", json!({"sessionId": who}));
        let evs = navigate_download(&mut s, &sid, &url).0;
        assert_eq!(evs.iter().any(|e| e["method"] == "Page.downloadProgress"), saved, "{evs:?}");
    }
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Кадр `about:blank` объявляется и на начальном пустом документе вкладки, и на загруженной по http странице.
fn blank_iframe_is_navigated_after_attach(engine: &str) {
    blank_iframe(engine, false);
    blank_iframe(engine, true);
}

fn blank_iframe(engine: &str, navigate: bool) {
    let (_cdp, mut s, sid) = open(engine);
    if navigate {
        navigate_wait(&mut s, 19, &sid, &format!("http://127.0.0.1:{}/", serve()));
    }
    let (mut evs, _) = call(&mut s, 20, Some(&sid), "Runtime.evaluate", json!({"expression": "var f = document.createElement('iframe'); f.src = 'about:blank'; document.body.append(f); 0"}));
    for i in 0..5 {
        evs.extend(call(&mut s, 21 + i, Some(&sid), "Runtime.evaluate", json!({"expression": "new Promise(r => setTimeout(r, 100))", "awaitPromise": true})).0);
    }
    let at = |m: &str| evs.iter().position(|e| e["method"] == m && (m != "Page.frameNavigated" || e["params"]["frame"]["parentId"].is_string()));
    let (attached, navigated) = (at("Page.frameAttached"), at("Page.frameNavigated"));
    assert!(attached.is_some() && navigated > attached, "navigate={navigate}: {:?}", evs.iter().map(|e| &e["method"]).collect::<Vec<_>>());
    assert_eq!(evs.iter().filter(|e| e["method"] == "Page.frameNavigated").count(), 1);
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
    refused_connection_names_the_error,
    data_url_is_a_document,
    blank_iframe_is_navigated_after_attach,
    download_is_saved_and_reported,
    hostile_download_names_stay_inside,
    taken_download_name_gets_a_number,
    download_guids_are_uuids,
    download_is_one_request,
    denied_download_writes_nothing,
    download_permission_ends_with_client,
    refused_download_does_not_read_the_body,
    page_session_downloads,
    page_domain_sets_its_own_context,
    page_session_behavior_ends_with_the_session,
);

/// У цели с движком в процессе `Fetch.*` не поддержан (долг `SPEC.md`) — только поток.
#[test]
fn fulfilled_download_saves_its_body_thread() {
    fulfilled_download_saves_its_body("thread");
}
