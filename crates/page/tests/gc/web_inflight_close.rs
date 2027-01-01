//! Закрытие страницы, воркера и кадра с загрузками в полёте: реестры ручек не держат корни
//! кучи, изолят освобождается, загрузки отменяются. Тесты идут под `serial()`:
//! счётчик оставленных изолятов общий на процесс.
#![forbid(unsafe_code)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};
use std::thread::Thread;
use std::time::{Duration, Instant};
use untra_js::testing::leaked_runtimes;
use untra_page::{BodySink, LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, Url};

/// Не отвечает: ответы (с путём запроса) ждут, пока тест их не отпустит.
#[derive(Default)]
struct Never {
    replies: Mutex<Vec<(String, Reply)>>,
}

impl ResourceLoader for Never {
    fn start(&self, request: Request, reply: Reply) {
        self.replies.lock().unwrap_or_else(|e| e.into_inner()).push((request.url.path().to_owned(), reply));
    }
}

/// Пути запросов в полёте к закрытию страницы; после закрытия все они отменены.
fn close_in_flight(script: &str) -> Vec<String> {
    let loader = Arc::new(Never::default());
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("URL теста")),
        loader: Some(loader.clone()),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(b"<!DOCTYPE html><body></body>", opts).expect("загрузка");
    p.evaluate(script).expect("сценарий");
    p.run_until_idle(RunLimits { max_tasks: 100, max_time: Duration::from_millis(50) });
    let waiting: Vec<String> = loader.replies.lock().unwrap_or_else(|e| e.into_inner()).iter().map(|(p, _)| p.clone()).collect();
    drop(p);
    let replies = loader.replies.lock().unwrap_or_else(|e| e.into_inner());
    assert!(replies.iter().all(|(_, r)| r.is_cancelled()), "закрытая страница отменяет загрузки: {waiting:?}");
    waiting
}

#[test]
fn page_closed_with_requests_in_flight_releases_isolate() {
    let _serial = crate::serial();
    let before = leaked_runtimes();
    let xhr = "const x = new XMLHttpRequest(); x.open('GET', '/slow'); x.onload = () => x; x.send(); 0";
    // Значок вкладки после `load` (ADR 102) тоже в полёте и не держит изолят.
    assert_eq!(close_in_flight(xhr), ["/favicon.ico", "/slow"]);
    assert_eq!(leaked_runtimes(), before, "XHR в полёте не оставляет изолят");
    let fetch = "globalThis.c = new AbortController(); fetch('/slow', {signal: c.signal}); fetch('/slow', {signal: AbortSignal.any([c.signal])}); 0";
    assert_eq!(close_in_flight(fetch), ["/favicon.ico", "/slow", "/slow"]);
    assert_eq!(leaked_runtimes(), before, "fetch с сигналом в полёте не оставляет изолят");
}

/// Точка GIF 1×1.
const GIF: &[u8] = b"GIF89a\x01\0\x01\0\x80\0\0\0\0\0\xff\xff\xff!\xf9\x04\x01\0\0\0\0,\0\0\0\0\x01\0\x01\0\0\x02\x02D\x01\0;";

/// Скрипты воркеров — сразу; `/body` — заголовки сразу, тело не кончается; `/slow` бросает ответ
/// по отмене, как сеть (`Reply::cancelled`); прочее ждёт [`Held::answer`].
#[derive(Default)]
struct Held {
    replies: Mutex<Vec<(String, Load)>>,
    bodies: Mutex<Vec<BodySink>>,
}

enum Load {
    /// Ответ ждёт теста.
    Held(Reply),
    /// Ответ у потока сети: бросается по отмене, которую отмечает флаг.
    Network(Arc<AtomicBool>),
    /// Отдан.
    Done,
}

impl Load {
    fn is_cancelled(&self) -> bool {
        match self {
            Load::Held(r) => r.is_cancelled(),
            Load::Network(flag) => {
                let start = Instant::now();
                while !flag.load(Ordering::SeqCst) && start.elapsed() < Duration::from_secs(1) {
                    std::thread::sleep(Duration::from_millis(1));
                }
                flag.load(Ordering::SeqCst)
            }
            Load::Done => false,
        }
    }
}

struct Unpark(Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// Поток сети: держит ответ до отмены.
fn network(reply: Reply) -> Load {
    let flag = Arc::new(AtomicBool::new(false));
    let done = flag.clone();
    std::thread::spawn(move || {
        let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
        let mut cancelled = std::pin::pin!(reply.cancelled());
        while cancelled.as_mut().poll(&mut Context::from_waker(&waker)) == Poll::Pending {
            std::thread::park();
        }
        done.store(true, Ordering::SeqCst);
        drop(reply);
    });
    Load::Network(flag)
}

fn response(url: Url, content_type: &str, body: &[u8]) -> Response {
    Response {
        nav: None,
        status: 200,
        status_text: "OK".into(),
        headers: vec![("Content-Type".into(), content_type.into())],
        body: body.to_vec(),
        url,
        redirects: vec![],
        tainting: Default::default(),
    }
}

impl ResourceLoader for Held {
    fn start(&self, request: Request, reply: Reply) {
        let path = request.url.path().to_owned();
        let script = match path.as_str() {
            "/import.js" => "importScripts('/slow')",
            "/xhr.js" => "const x = new XMLHttpRequest(); x.open('GET', '/slow', false); x.send()",
            "/text.js" => "fetch('/body').then(r => r.text())",
            "/fetch.js" => "fetch('/slow')",
            "/body" => {
                self.bodies.lock().unwrap().push(reply.stream(response(request.url, "text/plain", b"a")));
                self.replies.lock().unwrap().push((path, Load::Done));
                return;
            }
            "/slow" => return self.replies.lock().unwrap().push((path, network(reply))),
            _ => return self.replies.lock().unwrap().push((path, Load::Held(reply))),
        };
        reply.send(Ok(response(request.url, "text/javascript", script.as_bytes())));
    }
}

impl Held {
    /// Запросы `path`: отменён ли каждый (отданный — `false`).
    fn cancelled(&self, path: &str) -> Vec<bool> {
        self.replies.lock().unwrap().iter().filter(|(p, _)| p == path).map(|(_, r)| r.is_cancelled()).collect()
    }

    /// Запросы `path`: переживает ли каждый страницу.
    fn keepalive(&self, path: &str) -> Vec<bool> {
        self.replies.lock().unwrap().iter().filter(|(p, _)| p == path).map(|(_, r)| matches!(r, Load::Held(r) if r.is_keepalive())).collect()
    }

    fn count(&self, path: &str) -> usize {
        self.replies.lock().unwrap().iter().filter(|(p, _)| p == path).count()
    }

    /// Отдаёт ответ запросу `path` номер `n`.
    fn answer(&self, path: &str, n: usize) {
        let mut replies = self.replies.lock().unwrap();
        let (_, reply) = replies.iter_mut().filter(|(p, _)| p == path).nth(n).expect("запрос есть");
        let url = Url::parse("https://a.test/").unwrap().join(path).unwrap();
        let (kind, body) = if path.ends_with(".css") { ("text/css", &b"p{}"[..]) } else { ("image/gif", GIF) };
        let Load::Held(reply) = std::mem::replace(reply, Load::Done) else { panic!("{path} уже отдан") };
        reply.send(Ok(response(url, kind, body)));
    }

    /// Пути неотменённых загрузок, которые должны были сорваться с закрытием страницы.
    fn alive(&self) -> Vec<String> {
        let replies = self.replies.lock().unwrap();
        let mut left: Vec<String> =
            replies.iter().filter(|(_, r)| !matches!(r, Load::Done) && !r.is_cancelled()).map(|(p, _)| p.clone()).collect();
        left.extend(self.bodies.lock().unwrap().iter().filter(|b| !b.is_cancelled()).map(|_| "тело".to_owned()));
        left
    }
}

fn open(html: &str) -> (Arc<Held>, Page) {
    let loader = Arc::new(Held::default());
    let profile = untra_profile::load(include_str!("../../../profile/examples/linux-x64-cft157-ref.json")).expect("пример профиля");
    let opts = LoadOptions {
        url: Some(Url::parse("https://a.test/").expect("URL теста")),
        loader: Some(loader.clone()),
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    let p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    (loader, p)
}

/// Цикл идёт, пока не придут `n` запросов `path`.
fn wait_for(p: &mut Page, loader: &Held, path: &str, n: usize) {
    let start = Instant::now();
    while loader.count(path) < n {
        assert!(start.elapsed() < Duration::from_secs(20), "нет {n} запросов {path}");
        turn(p);
    }
}

fn turn(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_millis(30) });
}

/// Закрывает страницу, где `script` оставил в полёте загрузку `path`: изолят и поток воркера
/// освобождены, загрузки отменены, закрытие не ждёт сеть.
fn closes_clean(script: &str, path: &str) {
    let _serial = crate::serial();
    let before = leaked_runtimes();
    let (loader, mut p) = open("<!DOCTYPE html><body></body>");
    p.evaluate(script).expect("сценарий");
    wait_for(&mut p, &loader, path, 1);
    turn(&mut p);
    let start = Instant::now();
    drop(p);
    let waited = start.elapsed() > Duration::from_secs(5);
    assert_eq!((leaked_runtimes() - before, loader.alive(), waited), (0, vec![], false), "оставлено изолятов, не отменено, ждали сеть");
}

macro_rules! closes {
    ($($name:ident: $script:expr, $path:expr;)*) => {$(
        #[test]
        fn $name() {
            closes_clean($script, $path);
        }
    )*};
}

closes! {
    close_with_img: "new Image().src = '/a.gif'; 0", "/a.gif";
    close_with_css: "document.head.innerHTML = '<link rel=stylesheet href=/a.css>'; 0", "/a.css";
    close_with_import: "document.head.innerHTML = '<style>@import \"/a.css\"</style>'; 0", "/a.css";
    close_with_video: "document.body.innerHTML = '<video src=/a.mp4></video>'; 0", "/a.mp4";
    close_with_track: "document.body.innerHTML = '<video><track src=/a.vtt default></video>'; document.querySelector('track').track.mode = 'showing'; 0", "/a.vtt";
    close_with_preload: "document.head.innerHTML = '<link rel=preload as=script href=/a.js>'; 0", "/a.js";
    close_with_decode: "const i = new Image(); i.src = '/a.gif'; i.decode().then(() => i, () => i); 0", "/a.gif";
    close_with_body_read: "fetch('/body').then(r => r.text()).then(t => t); 0", "/body";
    close_with_media_source_url: "globalThis.u = URL.createObjectURL(new MediaSource()); 0", "/favicon.ico";
    close_with_media_source: "const v = document.createElement('video'); v.src = URL.createObjectURL(new MediaSource()); document.body.append(v); 0", "/favicon.ico";
    close_with_worker_script: "globalThis.w = new Worker('/slow'); 0", "/slow";
    close_with_worker_import_scripts: "globalThis.w = new Worker('/import.js'); 0", "/slow";
    close_with_worker_sync_xhr: "globalThis.w = new Worker('/xhr.js'); 0", "/slow";
    close_with_worker_body_read: "globalThis.w = new Worker('/text.js'); 0", "/body";
    close_with_worker_fetch: "globalThis.w = new Worker('/fetch.js'); 0", "/slow";
}

/// Страница ждёт свою `/own.gif`; `log` — события элементов кадра и `load` окна, `frame()` —
/// кадр с `about:blank`, `watch(el)` — журнал событий элемента.
const PARENT: &str = "<!DOCTYPE html><body><img src=/own.gif><script>
    var log = [];
    onload = () => log.push('LOAD');
    function frame() { const f = document.createElement('iframe'); document.body.append(f); return f }
    function watch(el) { for (const t of ['load', 'error', 'abort']) el.addEventListener(t, () => log.push(el.localName + ' ' + t)); return el }
    var f = frame(), d = f.contentDocument, el;
</script></body>";

fn log(p: &mut Page) -> String {
    turn(p);
    p.evaluate("log.join()").expect("журнал")
}

/// Журнал, когда дойдёт до `want` (или выйдет срок), и ещё через оборот цикла: повторное событие видно.
fn log_after(p: &mut Page, want: &str) -> String {
    let start = Instant::now();
    while log(p) != want && start.elapsed() < Duration::from_secs(20) {}
    log(p)
}

/// Отмены запросов `path`, когда дойдут до `want` (или выйдет срок).
fn cancelled_after(p: &mut Page, loader: &Held, path: &str, want: &[bool]) -> Vec<bool> {
    let start = Instant::now();
    while loader.cancelled(path) != want && start.elapsed() < Duration::from_secs(20) {
        turn(p);
    }
    loader.cancelled(path)
}

/// Кадр с загрузкой `path` снят (`leave`): загрузка отменена, элемент событий не получает,
/// `load` родителя — один раз.
fn frame_leaves(start: &str, path: &str, leave: &str) {
    let _serial = crate::serial();
    let before = leaked_runtimes();
    let (loader, mut p) = open(PARENT);
    p.evaluate(start).expect("сценарий");
    wait_for(&mut p, &loader, path, 1);
    p.evaluate(leave).expect("снятие");
    assert_eq!(log(&mut p), "", "load родителя ждёт свою картинку");
    assert_eq!(cancelled_after(&mut p, &loader, path, &[true]), [true], "загрузка снятого кадра отменена");
    loader.answer("/own.gif", 0);
    assert_eq!(log_after(&mut p, "LOAD"), "LOAD");
    loader.answer(path, 0);
    assert_eq!(log(&mut p), "LOAD", "поздний ответ не виден");
    drop(p);
    assert_eq!(leaked_runtimes() - before, 0, "оставлено изолятов");
}

macro_rules! leaves {
    ($($name:ident: $start:expr, $path:expr, $leave:expr;)*) => {$(
        #[test]
        fn $name() {
            frame_leaves($start, $path, $leave);
        }
    )*};
}

leaves! {
    frame_with_img: "el = watch(d.createElement('img')); el.src = '/a.gif'; d.body.append(el); 0", "/a.gif", "f.remove(); 0";
    frame_with_img_of_its_script: "f.contentWindow.eval(`const i = document.createElement('img'); parent.watch(i); i.src = '/a.gif'; document.body.append(i)`); 0", "/a.gif", "f.remove(); 0";
    frame_with_css: "el = watch(d.createElement('link')); el.rel = 'stylesheet'; el.href = '/a.css'; d.head.append(el); 0", "/a.css", "f.remove(); 0";
    frame_with_import: "el = watch(d.createElement('style')); el.textContent = '@import \"/a.css\"'; d.head.append(el); 0", "/a.css", "f.remove(); 0";
    frame_with_video: "el = watch(d.createElement('video')); el.src = '/a.mp4'; d.body.append(el); 0", "/a.mp4", "f.remove(); 0";
    frame_with_track: "d.body.innerHTML = '<video><track src=/a.vtt default></video>'; watch(d.querySelector('track')).track.mode = 'showing'; 0", "/a.vtt", "f.remove(); 0";
    frame_with_preload: "el = watch(d.createElement('link')); el.rel = 'preload'; el.as = 'script'; el.href = '/a.js'; d.head.append(el); 0", "/a.js", "f.remove(); 0";
    frame_navigated_with_img: "f.onload = () => { f.onload = null; d = f.contentDocument; el = watch(d.createElement('img')); el.src = '/a.gif'; d.body.append(el) }; f.srcdoc = '<p>'; 0", "/a.gif", "f.srcdoc = 'x'; 0";
}

/// `img`, перенесённый из кадра в живой документ, грузится заново там: `load` элемента и окна
/// ждут новый запрос, снятие кадра рвёт только старый (Chrome 157: перенос до и вместе со снятием).
#[test]
fn img_moved_out_of_a_removed_frame_loads_in_the_live_document() {
    let _serial = crate::serial();
    for (moved, removed) in [("document.body.append(el); f.remove(); 0", "0"), ("document.body.append(el); 0", "f.remove(); 0")] {
        let before = leaked_runtimes();
        let (loader, mut p) = open(PARENT);
        p.evaluate("el = watch(d.createElement('img')); el.src = '/a.gif'; d.body.append(el); 0").expect("сценарий");
        wait_for(&mut p, &loader, "/a.gif", 1);
        p.evaluate(moved).expect("перенос");
        wait_for(&mut p, &loader, "/a.gif", 2);
        p.evaluate(removed).expect("снятие");
        loader.answer("/own.gif", 0);
        assert_eq!(log(&mut p), "", "живой документ ждёт свой запрос");
        assert_eq!(loader.cancelled("/a.gif"), [true, false]);
        loader.answer("/a.gif", 1);
        assert_eq!(log_after(&mut p, "img load,LOAD"), "img load,LOAD");
        drop(p);
        assert_eq!(leaked_runtimes() - before, 0, "оставлено изолятов");
    }
}

/// Загрузка принадлежит документу, а не скрипту: `img` документа родителя, вставленный скриптом
/// кадра, догружается после его снятия; тот же URL у родителя и кадра — рвётся только запрос кадра.
#[test]
fn removed_frame_keeps_requests_of_the_live_document() {
    let _serial = crate::serial();
    let (loader, mut p) = open(PARENT);
    p.evaluate("f.contentWindow.eval(`const i = parent.document.createElement('img'); parent.watch(i); i.src = '/a.gif'; parent.document.body.append(i)`); 0").expect("сценарий");
    wait_for(&mut p, &loader, "/a.gif", 1);
    p.evaluate("el = d.createElement('img'); el.src = '/a.gif'; d.body.append(el); 0").expect("сценарий");
    wait_for(&mut p, &loader, "/a.gif", 2);
    p.evaluate("f.remove(); 0").expect("снятие");
    loader.answer("/own.gif", 0);
    assert_eq!(log(&mut p), "");
    assert_eq!(loader.cancelled("/a.gif"), [false, true]);
    loader.answer("/a.gif", 0);
    assert_eq!(log_after(&mut p, "img load,LOAD"), "img load,LOAD");
}

/// `fetch()` с `keepalive` и `sendBeacon` переживают кадр и страницу, обычный `fetch()` — нет.
#[test]
fn keepalive_requests_survive_the_frame_and_the_page() {
    let _serial = crate::serial();
    let (loader, mut p) = open(PARENT);
    let start = "fetch('/plain').catch(() => {}); fetch('/keep', {keepalive: true}).catch(() => {}); navigator.sendBeacon('/beacon', 'x'); 0";
    p.evaluate(&format!("f.contentWindow.eval(`{start}`)")).expect("сценарий");
    wait_for(&mut p, &loader, "/beacon", 1);
    p.evaluate("f.remove(); 0").expect("снятие");
    turn(&mut p);
    p.evaluate(start).expect("сценарий");
    wait_for(&mut p, &loader, "/beacon", 2);
    assert_eq!(loader.cancelled("/plain"), [true, false]);
    drop(p);
    assert_eq!(loader.cancelled("/plain"), [true, true]);
    assert_eq!([loader.cancelled("/keep"), loader.cancelled("/beacon")], [[false, false], [false, false]]);
}

/// `img`, начатый в `pagehide`, — keepalive: переживает навигацию кадра и закрытие страницы, начатый
/// раньше — нет (Chrome 157).
#[test]
fn img_started_in_pagehide_survives_the_document() {
    let _serial = crate::serial();
    let (loader, mut p) = open(PARENT);
    p.evaluate("f.onload = () => { f.onload = null; f.contentWindow.eval(`new Image().src = '/a.gif'; onpagehide = () => { new Image().src = '/bye.gif' }`) }; f.srcdoc = '<p>'; 0").expect("сценарий");
    wait_for(&mut p, &loader, "/a.gif", 1);
    p.evaluate("f.srcdoc = 'x'; 0").expect("навигация");
    wait_for(&mut p, &loader, "/bye.gif", 1);
    assert_eq!(cancelled_after(&mut p, &loader, "/a.gif", &[true]), [true]);
    assert_eq!(loader.cancelled("/bye.gif"), [false]);
    drop(p);
    assert_eq!((loader.keepalive("/a.gif"), loader.keepalive("/bye.gif"), loader.cancelled("/bye.gif")), (vec![false], vec![true], vec![false]));
}

/// `decode()` в снятом кадре отклоняется `EncodingError` (Chrome 157).
#[test]
fn decode_in_a_removed_frame_rejects() {
    let _serial = crate::serial();
    let (loader, mut p) = open(PARENT);
    p.evaluate("el = d.createElement('img'); el.src = '/a.gif'; d.body.append(el); el.decode().then(() => log.push('ok'), e => log.push(e.name)); 0").expect("сценарий");
    wait_for(&mut p, &loader, "/a.gif", 1);
    p.evaluate("f.remove(); 0").expect("снятие");
    assert_eq!(log_after(&mut p, "EncodingError"), "EncodingError");
}

/// `load` кадра не ждёт `img` прежнего начального документа, чьё окно досталось новому (Chrome 157).
#[test]
fn navigated_initial_document_does_not_delay_the_frame_load() {
    let _serial = crate::serial();
    let (loader, mut p) = open(PARENT);
    p.evaluate("el = watch(d.createElement('img')); el.src = '/a.gif'; d.body.append(el); 0").expect("сценарий");
    wait_for(&mut p, &loader, "/a.gif", 1);
    p.evaluate("f.onload = () => log.push('кадр'); f.srcdoc = 'x'; 0").expect("навигация");
    assert_eq!(log_after(&mut p, "кадр"), "кадр");
}

/// Прерванный сторожем сценарий оставляет обновление `img` без микрозадачи: страницу можно закрыть.
#[test]
fn close_after_an_interrupted_script_releases_isolate() {
    let _serial = crate::serial();
    let before = leaked_runtimes();
    let opts = LoadOptions { script_timeout: Some(Duration::from_millis(200)), ..LoadOptions::DEFAULT };
    let mut p = Page::load_with(b"<!DOCTYPE html><body></body>", opts).expect("загрузка");
    p.evaluate("new Image().src = 'https://a.test/a.gif'; for (;;) {}").expect_err("сторож");
    drop(p);
    assert_eq!(leaked_runtimes() - before, 0, "оставлено изолятов");
}

/// `terminate()` раньше начала загрузки: поток её не ведёт.
#[test]
fn worker_terminated_at_once_does_not_load() {
    let _serial = crate::serial();
    let (loader, mut p) = open("<!DOCTYPE html><body></body>");
    p.evaluate("globalThis.w = new Worker('/slow'); w.terminate(); 0").expect("сценарий");
    std::thread::sleep(Duration::from_millis(300));
    turn(&mut p);
    assert!(loader.cancelled("/slow").iter().all(|c| *c), "загрузка завершённого воркера идёт");
}

/// `terminate()` рвёт загрузку скрипта воркера сразу, не дожидаясь закрытия страницы.
#[test]
fn terminated_worker_cancels_its_script() {
    let _serial = crate::serial();
    let (loader, mut p) = open("<!DOCTYPE html><body></body>");
    p.evaluate("globalThis.w = new Worker('/slow'); globalThis.failed = false; w.onerror = () => failed = true; 0").expect("сценарий");
    wait_for(&mut p, &loader, "/slow", 1);
    p.evaluate("w.terminate(); 0").expect("завершение");
    assert_eq!(loader.cancelled("/slow"), [true]);
    turn(&mut p);
    assert_eq!(p.evaluate("failed").as_deref(), Ok("false"), "завершённый воркер об ошибке не сообщает");
}
