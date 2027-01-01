//! Тело `fetch()` из сети кусками: брошенное непрочитанным собирается и рвёт загрузку (цикл
//! приходит в простой и при бесконечном ответе), непрочитанное приостанавливает загрузчик на
//! ёмкости канала (противодавление Blink `DataPipeBytesConsumer`).
//! Тесты идут под `serial()`.
#![forbid(unsafe_code)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};
use std::time::Duration;
use untra_page::{
    BODY_BUFFER, BodySink, LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, Url,
};

/// Любой URL — заголовки с куском `a`, тело не кончается (держится тестом, как SSE).
/// Запросы — по порядку прихода (путь и тело).
#[derive(Default)]
struct Endless {
    sinks: Mutex<Vec<(String, BodySink)>>,
}

impl Endless {
    fn paths(&self) -> Vec<String> {
        self.sinks.lock().unwrap().iter().map(|(p, _)| p.clone()).collect()
    }

    /// Тело запроса `path` (забирается из загрузчика).
    fn take(&self, path: &str) -> BodySink {
        let mut sinks = self.sinks.lock().unwrap();
        let i = sinks.iter().position(|(p, _)| p == path).expect("запрос есть");
        sinks.remove(i).1
    }
}

impl ResourceLoader for Endless {
    fn start(&self, request: Request, reply: Reply) {
        let path = request.url.path().to_owned();
        let sink = reply.stream(Response {
            nav: None,
            status: 200,
            status_text: "OK".into(),
            headers: vec![("Content-Type".into(), "text/event-stream".into())],
            body: b"a".to_vec(),
            url: request.url,
            redirects: vec![],
            tainting: Default::default(),
        });
        self.sinks.lock().unwrap().push((path, sink));
    }
}

fn page(loader: &Arc<Endless>) -> Page {
    let opts = LoadOptions {
        url: Some(Url::parse("http://a.test/").expect("URL теста")),
        loader: Some(loader.clone()),
        ..LoadOptions::DEFAULT
    };
    Page::load_with(b"<!DOCTYPE html>", opts).expect("загрузка")
}

fn run(p: &mut Page) -> RunOutcome {
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_millis(100) })
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

#[test]
fn abandoned_endless_body_is_collected_and_cancelled() {
    let _serial = crate::serial();
    let loader = Arc::new(Endless::default());
    let mut p = page(&loader);
    // Тело читается: сборка его не трогает, загрузка идёт.
    assert_eq!(ev(&mut p, "fetch('/kept').then(r => { globalThis.kept = r.body.getReader(); return r.status })"), "200");
    // Тело брошено непрочитанным.
    assert_eq!(ev(&mut p, "fetch('/lost').then(r => r.status)"), "200");
    // Значок вкладки — после `load`, задачей цикла позже первого `fetch()` (ADR 102).
    assert_eq!(loader.paths(), ["/favicon.ico", "/kept", "/lost"]);
    let (kept, mut lost, icon) = (loader.take("/kept"), loader.take("/lost"), loader.take("/favicon.ico"));
    lost.push(b"b".to_vec());
    // Ответы не кончились — цикл не простаивает.
    assert!(matches!(run(&mut p), RunOutcome::TimeLimit));
    for _ in 0..3 {
        p.collect_garbage_precise();
        run(&mut p);
    }
    assert!(lost.is_cancelled(), "загрузка брошенного тела отменена");
    assert!(!kept.is_cancelled(), "читаемое тело не тронуто");
    assert!(!icon.is_cancelled(), "значок — загрузка браузера, сборка кучи страницы её не трогает");
    // Читаемый ответ держит цикл, пока не кончится.
    assert!(matches!(run(&mut p), RunOutcome::TimeLimit));
    assert_eq!(ev(&mut p, "kept.read().then(x => String.fromCharCode(...x.value))"), "a");
    kept.finish(Ok(()));
    assert_eq!(ev(&mut p, "kept.read().then(x => String(x.done))"), "true");
    // Недочитанный значок тоже держит цикл (ответ ждёт `FaviconHandler`).
    assert!(matches!(run(&mut p), RunOutcome::TimeLimit));
    icon.finish(Ok(()));
    // Загрузчик ещё держит брошенное тело, а цикл свободен; поздние куски не читаются.
    lost.push(b"c".to_vec());
    assert!(matches!(run(&mut p), RunOutcome::Idle));
}

struct Flag(AtomicBool);

impl Wake for Flag {
    fn wake(self: Arc<Self>) {
        self.0.store(true, Ordering::SeqCst);
    }
}

#[test]
fn unread_body_pauses_loader_at_buffer_capacity() {
    let _serial = crate::serial();
    const CHUNK: usize = 64 * 1024;
    let loader = Arc::new(Endless::default());
    let mut p = page(&loader);
    assert_eq!(ev(&mut p, "fetch('/big').then(r => { globalThis.r = r.body.getReader(); return r.status })"), "200");
    assert_eq!(loader.paths(), ["/favicon.ico", "/big"]);
    let mut sink = loader.take("/big");
    // Загрузчик читает сеть, пока есть место: непрочитанное не больше ёмкости канала.
    let mut chunks = 0;
    while sink.has_room() {
        sink.push(vec![7; CHUNK]);
        chunks += 1;
        assert!(chunks <= BODY_BUFFER / CHUNK, "загрузчик не остановлен");
    }
    assert_eq!(chunks, BODY_BUFFER / CHUNK);
    assert!(matches!(run(&mut p), RunOutcome::TimeLimit));
    assert!(!sink.has_room(), "без чтения места нет");
    let flag = Arc::new(Flag(AtomicBool::new(false)));
    let waker = Waker::from(flag.clone());
    let mut ready = std::pin::pin!(sink.ready());
    assert_eq!(ready.as_mut().poll(&mut Context::from_waker(&waker)), Poll::Pending);
    // Кусок с заголовками (1 байт) места не даёт, кусок канала — даёт и будит загрузчик.
    assert_eq!(ev(&mut p, "r.read().then(x => x.value.length)"), "1");
    assert!(!sink.has_room() && !flag.0.load(Ordering::SeqCst));
    assert_eq!(ev(&mut p, "r.read().then(x => x.value.length)"), CHUNK.to_string());
    assert!(sink.has_room() && flag.0.load(Ordering::SeqCst));
    assert_eq!(ready.as_mut().poll(&mut Context::from_waker(&waker)), Poll::Ready(()));
    sink.push(vec![7; CHUNK]);
    assert!(!sink.has_room());
    // Отмена тела страницей: ждать места незачем; цикл свободен, когда дочитан и значок.
    assert_eq!(ev(&mut p, "r.cancel().then(() => 'cancelled')"), "cancelled");
    assert!(sink.is_cancelled() && sink.has_room());
    loader.take("/favicon.ico").finish(Ok(()));
    assert!(matches!(run(&mut p), RunOutcome::Idle));
}

#[test]
fn closed_page_cancels_unfinished_loads() {
    let _serial = crate::serial();
    let loader = Arc::new(Endless::default());
    let mut p = page(&loader);
    // Потоковый `fetch` с недочитанным телом и `XMLHttpRequest` (ответ целиком) в полёте.
    assert_eq!(ev(&mut p, "fetch('/sse').then(r => { globalThis.r = r.body.getReader(); return r.status })"), "200");
    assert_eq!(ev(&mut p, "const x = new XMLHttpRequest(); x.open('GET', '/xhr'); x.send(); 0"), "0");
    // И значок вкладки (после `load`, ADR 102): закрытие страницы отменяет и его.
    assert_eq!(loader.paths(), ["/favicon.ico", "/sse", "/xhr"]);
    let sinks: Vec<_> = std::mem::take(&mut *loader.sinks.lock().unwrap()).into_iter().map(|(_, s)| s).collect();
    assert!(sinks.iter().all(|s| !s.is_cancelled()), "до закрытия загрузки идут");
    drop(p);
    let flag = Arc::new(Flag(AtomicBool::new(false)));
    let waker = Waker::from(flag);
    for s in &sinks {
        assert!(s.is_cancelled(), "закрытая страница отменяет загрузку");
        let mut cancelled = std::pin::pin!(s.cancelled());
        assert_eq!(cancelled.as_mut().poll(&mut Context::from_waker(&waker)), Poll::Ready(()));
        assert!(s.has_room(), "ждать места незачем");
    }
}
