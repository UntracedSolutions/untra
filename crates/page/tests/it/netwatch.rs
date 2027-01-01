#![forbid(unsafe_code)]
//! Журнал запросов страницы с любого потока (`NetWatch`): получатель из `LoadOptions` видит журнал
//! до запроса документа, ответ с потока загрузчика виден без вызова `Page`, уведомление зовётся на
//! писавшем потоке, курсор по `revision` не теряет ответ запроса, начатого раньше.

use std::sync::{Arc, Mutex};
use std::thread::{self, ThreadId};
use std::time::Duration;
use untra_page::{Later, LoadOptions, NetEntry, NetWatch, Page, RemoteOptions, Reply, Request, ResourceLoader, Response, RunLimits, Url};

const DOC: &str = "https://a.test/";

/// Подресурсы, ответ которых держит загрузчик.
const HELD: [&str; 3] = ["/a", "/b", "/c"];

const HTML: &str = "<!doctype html><script>fetch('/a'); fetch('/b'); fetch('/c');</script>";

/// Загрузчик: документ отвечает сразу, подресурсы держит до ответа из теста.
#[derive(Default)]
struct Held {
    replies: Mutex<Vec<(String, Reply)>>,
}

impl ResourceLoader for Held {
    fn start(&self, request: Request, reply: Reply) {
        let path = request.url.path().to_string();
        if request.url.as_str() == DOC {
            reply.send(Ok(ok(&request.url, HTML)));
        } else if HELD.contains(&path.as_str()) {
            self.replies.lock().unwrap().push((path, reply));
        }
        // Прочее (иконка вкладки) — отказ сети: `reply` отброшен.
    }
}

fn ok(url: &Url, body: &str) -> Response {
    Response {
        nav: None,
        status: 200,
        status_text: String::new(),
        headers: vec![("content-type".into(), "text/html".into())],
        body: body.as_bytes().to_vec(),
        url: url.clone(),
        redirects: vec![],
        tainting: Default::default(),
    }
}

impl Held {
    fn take(&self, path: &str) -> Reply {
        let mut r = self.replies.lock().unwrap();
        let i = r.iter().position(|(p, _)| p == path).expect(path);
        r.remove(i).1
    }
}

/// Отвечает (`Some`) или отбрасывает (`None`) запрос с отдельного потока; номер потока.
fn answer_from_thread(reply: Reply, response: Option<Response>) -> ThreadId {
    let t = thread::spawn(move || {
        match response {
            Some(r) => reply.send(Ok(r)),
            None => drop(reply),
        }
        thread::current().id()
    });
    t.join().unwrap()
}

fn path(e: &NetEntry) -> String {
    Url::parse(&e.url).unwrap().path().to_string()
}

struct Setup {
    page: Page,
    held: Arc<Held>,
    watch: NetWatch,
    /// Потоки вызовов уведомления.
    calls: Arc<Mutex<Vec<ThreadId>>>,
    /// `revision` журнала в момент, когда его получил получатель.
    revision_at_create: u64,
}

fn setup() -> Setup {
    let held = Arc::new(Held::default());
    let calls = Arc::new(Mutex::new(Vec::new()));
    let got: Arc<Mutex<Vec<(NetWatch, u64)>>> = Arc::default();
    let opts = LoadOptions { virtual_time: true, loader: Some(held.clone()), ..LoadOptions::DEFAULT }.with_net_watch({
        let (got, calls) = (got.clone(), calls.clone());
        move |w: NetWatch| {
            let calls = calls.clone();
            w.set_notify(Some(Arc::new(move || calls.lock().unwrap().push(thread::current().id()))));
            got.lock().unwrap().push((w.clone(), w.revision()));
        }
    });
    let mut page = Page::load_url(Url::parse(DOC).unwrap(), opts).expect("загрузка");
    // Запросы скрипта начаты (ответы держит загрузчик).
    for _ in 0..100 {
        if held.replies.lock().unwrap().len() == 3 {
            break;
        }
        page.run_until_idle(RunLimits { max_tasks: 100, max_time: Duration::from_millis(20) });
    }
    assert_eq!(held.replies.lock().unwrap().len(), 3, "три запроса скрипта");
    let mut got = got.lock().unwrap();
    assert_eq!(got.len(), 1, "журнал страницы отдан получателю один раз");
    let (watch, revision_at_create) = got.pop().unwrap();
    Setup { page, held, watch, calls, revision_at_create }
}

#[test]
fn watch_from_creation_sees_document_request() {
    let s = setup();
    assert_eq!(s.revision_at_create, 0, "получатель — до запроса документа");
    let all = s.watch.entries_since(0);
    let paths: Vec<String> = all.iter().map(path).filter(|p| p == "/" || HELD.contains(&p.as_str())).collect();
    assert_eq!(paths, ["/", "/a", "/b", "/c"]);
    assert_eq!(all[0].seq, 0);
    assert_eq!(all[0].status, Some(200));
    assert_eq!(all, s.page.network_log(), "тот же журнал, что у страницы");
    assert_eq!(s.page.network_watch().revision(), s.watch.revision());
    // Начало запросов и ответ документа шли на потоке страницы.
    assert!(s.calls.lock().unwrap().iter().all(|t| *t == thread::current().id()));
    assert!(!s.calls.lock().unwrap().is_empty());
}

#[test]
fn foreign_thread_reply_visible_without_page() {
    let s = setup();
    let cursor = s.watch.revision();
    assert!(s.watch.entries_since(cursor).is_empty());
    s.calls.lock().unwrap().clear();

    let url = Url::parse("https://a.test/b").unwrap();
    let loader_thread = answer_from_thread(s.held.take("/b"), Some(ok(&url, "b")));
    // Страница не вызывалась: ответ уже в журнале.
    let changed = s.watch.entries_since(cursor);
    assert_eq!(changed.iter().map(path).collect::<Vec<_>>(), ["/b"]);
    assert_eq!(changed[0].status, Some(200));
    assert_eq!(changed[0].response.as_ref().map(|r| r.status), Some(200));
    assert!(changed[0].duration_ms.is_some());
    assert!(s.watch.revision() > cursor);
    let calls = s.calls.lock().unwrap().clone();
    assert!(!calls.is_empty(), "уведомление о записи");
    assert!(calls.iter().all(|t| *t == loader_thread), "уведомление — на потоке загрузчика");

    // Отброшенный загрузчиком запрос — исход с ошибкой, тоже с чужого потока.
    let (cursor, _) = s.watch.changes_since(cursor);
    let dropper = answer_from_thread(s.held.take("/c"), None);
    let changed = s.watch.entries_since(cursor);
    assert_eq!(changed.iter().map(path).collect::<Vec<_>>(), ["/c"]);
    assert!(changed[0].failed.is_some());
    assert_eq!(s.calls.lock().unwrap().last(), Some(&dropper));
    drop(s.page);
}

#[test]
fn cursor_keeps_reply_of_earlier_request() {
    let s = setup();
    let start = s.watch.revision();
    let b = Url::parse("https://a.test/b").unwrap();
    answer_from_thread(s.held.take("/b"), Some(ok(&b, "b")));
    // Курсор после ответа /b; /a начат раньше /b и ещё без ответа.
    let (cursor, changed) = s.watch.changes_since(start);
    assert_eq!(changed.iter().map(path).collect::<Vec<_>>(), ["/b"]);
    assert_eq!(s.watch.revision(), cursor);
    assert!(s.watch.entries_since(cursor).is_empty());

    let a = Url::parse("https://a.test/a").unwrap();
    answer_from_thread(s.held.take("/a"), Some(ok(&a, "a")));
    let changed = s.watch.entries_since(cursor);
    assert_eq!(changed.iter().map(path).collect::<Vec<_>>(), ["/a"], "ответ раньше начатого запроса");
    assert_eq!(changed[0].status, Some(200));
    assert!(changed[0].seq < s.watch.entries_since(start).iter().find(|e| path(e) == "/b").unwrap().seq);
    // С начального курсора — оба, в порядке начала.
    assert_eq!(s.watch.entries_since(start).iter().map(path).collect::<Vec<_>>(), ["/a", "/b"]);
    drop(s.page);
}

#[test]
fn deferred_outcome_closes_a_turn() {
    let mut s = setup();
    let start = s.watch.revision();
    let source = "new Promise(done => setTimeout(() => {
        console.log('before'); fetch('/a'); done(1);
        setTimeout(() => { console.log('after'); fetch('/b'); }, 0);
    }, 0))";
    let opts = RemoteOptions { await_promise: true, ..Default::default() };
    let ctx = s.page.main_context();
    assert!(s.page.evaluate_later(ctx, source, &opts, false, Later { token: 7, session: "s" }).is_none(), "ответа пока нет");
    assert!(s.page.take_turn().is_none(), "обещание не завершено");
    s.page.run_until_idle(RunLimits { max_tasks: 100, max_time: Duration::from_millis(200) });

    let turn = s.page.take_turn().expect("исход закрыл отрезок");
    assert_eq!(turn.settled.token, 7);
    assert!(turn.settled.result.is_ok());
    assert!(s.page.take_turn().is_none(), "исход один");
    let (inside, outside): (Vec<_>, Vec<_>) = s.page.console_log_after(0).into_iter().partition(|m| m.seq <= turn.console);
    assert_eq!((inside.len(), outside.len()), (1, 1), "«before» — в отрезке, «after» — после него");

    let paths = |entries: Vec<NetEntry>| entries.iter().map(path).collect::<Vec<_>>();
    assert_eq!(paths(s.watch.changes_until(start, turn.net).1), ["/a"]);
    let (cursor, fenced) = s.watch.changes_fenced(start);
    assert_eq!((cursor, paths(fenced)), (turn.net, vec!["/a".to_string()]), "ответ не отправлен — сеть стоит на исходе");
    assert_eq!(paths(s.watch.entries_since(start)), ["/a", "/b"]);
    s.page.release_turn(7);
    assert_eq!(paths(s.watch.changes_fenced(cursor).1), ["/b"], "ответ отправлен — остаток без повтора");
}
