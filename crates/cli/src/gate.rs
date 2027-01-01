//! Когда уходит прежний документ вкладки. Chrome заменяет его, только если ответ перехода даёт новый: ответ 204 или 205,
//! загрузка файла и отменённый запрос (`net::ERR_ABORTED`) оставляют страницу, её адрес и историю как были
//! (`NavigationRequest::OnResponseStarted`, съёмка 157). На потоке живёт одна страница (изолят V8 уходит раньше, чем
//! создаётся следующий), а новую `Page` создаёт сразу по ответу — поэтому прежнюю убирает загрузчик: он держит поток
//! страницы в запросе документа, пока исход запроса не известен.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering::SeqCst};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use untra_page::{
    Destination, LoadOptions, NetEntry, NetWatch, Page, Reply, Request, ResourceLoader, WebSocketCommands, WebSocketEvents, WebSocketRequest,
};

/// Начало текста ошибки навигации, после которой документ вкладки остался прежним. Адрес навигации стоит после него.
pub(crate) const STAYS: &str = "the page did not change: ";

/// Прежняя страница и её уход.
type Prior = (Page, Box<dyn FnOnce(Page)>);

thread_local! {
    /// Прежняя страница, пока грузится следующая: `Page` не `Send`, а загрузчик обязан им быть.
    static PRIOR: RefCell<Option<Prior>> = const { RefCell::new(None) };
}

/// Исход запроса документа не известен.
const WAITING: u8 = 0;
const REPLACED: u8 = 1;
const STAYED: u8 = 2;
const TIMED_OUT: u8 = 3;
/// Запрос кончился ошибкой сети, ответа не было.
const FAILED: u8 = 4;

/// Прежняя страница, если она ещё здесь, уходит.
fn leave() {
    if let Some((page, leave)) = PRIOR.take() {
        leave(page);
    }
}

/// Паника загрузки: прежняя страница выгружается здесь, а не при разрушении данных потока, где движка уже нет.
struct Unload;

impl Drop for Unload {
    fn drop(&mut self) {
        drop(PRIOR.take());
    }
}

/// Итог загрузки с прежней страницей.
pub(crate) struct Passed {
    pub result: Result<Page, String>,
    /// Переход документа не заменил; `prior` — прежняя страница, если она была. Иначе она ушла.
    pub stayed: bool,
    /// Ответ был (204, 205, загрузка) или запрос отменён; иначе ошибка сети или срок.
    pub answered: bool,
    pub prior: Option<Page>,
    /// Начало нового документа: ответ его заменяет, прежний ушёл (Blink `DocumentLoader::StartLoading`).
    pub started: Instant,
}

/// Грузит документ (`load`), сохраняя `prior`, пока не известно, что ответ его заменяет; тогда — `away` на потоке страницы,
/// до создания новой. `offline` — документ без запроса: прежний уходит сразу, загрузчик нужен только подресурсам нового.
/// `keep` — прежняя страница остаётся и без ответа (ошибка сети, срок). Chrome показал бы страницу ошибки, а «Назад»
/// вернула бы прежнюю; здесь она никуда не уходит, как если бы пользователь остановил загрузку.
pub(crate) fn pass(
    prior: Option<Page>,
    away: impl FnOnce(Page) + 'static,
    mut opts: LoadOptions,
    offline: bool,
    keep: bool,
    load: impl FnOnce(LoadOptions) -> Result<Page, String>,
) -> Passed {
    PRIOR.set(prior.map(|p| (p, Box::new(away) as Box<dyn FnOnce(Page)>)));
    let _unload = Unload;
    let verdict = Arc::new(AtomicU8::new(WAITING));
    let started = Arc::new(OnceLock::new());
    let limit = opts.navigation_timeout;
    match opts.loader.take() {
        Some(inner) if !offline => {
            // Весь срок ждёт запрос документа, странице остаётся забрать готовый ответ.
            let spare = limit.map(|d| (d / 10).min(Duration::from_secs(1)));
            let wait = limit.zip(spare).map(|(d, s)| d - s);
            opts.navigation_timeout = spare;
            opts.loader = Some(Arc::new(Gate { inner, armed: AtomicBool::new(true), watch: Mutex::default(), wait, keep, verdict: verdict.clone(), started: started.clone() }));
        }
        loader => {
            opts.loader = loader;
            leave();
        }
    }
    let asked = Instant::now();
    let result = load(opts);
    let stayed = result.is_err() && remains(verdict.load(SeqCst), keep);
    let prior = if stayed { PRIOR.take().map(|p| p.0) } else { None };
    leave();
    let result = match (result, limit) {
        (Err(e), Some(d)) if verdict.load(SeqCst) == TIMED_OUT => {
            // Срок у страницы и у сети один: чей отказ пришёл раньше, случайно, причина одна.
            let url = e.rsplit_once(": the page did not load within ").map(|(url, _)| url).or_else(|| e.strip_suffix(": timed out")).map(str::to_string);
            Err(url.map_or(e, |url| format!("{url}: the page did not load within {} ms", d.as_millis())))
        }
        (r, _) => r,
    };
    // Запроса документа не было — документ начат сразу.
    let started = started.get().copied().unwrap_or(asked);
    Passed { result, stayed, answered: verdict.load(SeqCst) == STAYED, prior, started }
}

/// Прежняя страница остаётся при исходе `verdict`.
fn remains(verdict: u8, keep: bool) -> bool {
    verdict == STAYED || keep && matches!(verdict, FAILED | TIMED_OUT)
}

/// Загрузчик новой страницы: её первый запрос документа решает судьбу прежней, прочее передаётся как есть.
struct Gate {
    inner: Arc<dyn ResourceLoader>,
    armed: AtomicBool,
    /// Журнал новой страницы — до запроса документа (дольше держать нельзя: журнал владеет загрузчиком).
    watch: Mutex<Option<NetWatch>>,
    wait: Option<Duration>,
    keep: bool,
    verdict: Arc<AtomicU8>,
    /// Когда ушла прежняя страница ([`Passed::started`]).
    started: Arc<OnceLock<Instant>>,
}

impl Gate {
    /// Исход запроса документа (первая запись журнала); `None` — срок вышел.
    fn outcome(&self, watch: &NetWatch) -> Option<NetEntry> {
        let until = self.wait.map(|d| Instant::now() + d);
        loop {
            if let Some(e) = watch.entries_since(0).into_iter().find(|e| e.seq == 0 && e.duration_ms.is_some()) {
                return Some(e);
            }
            // Будит уведомление журнала: своё или подписчика вкладки (он будит поток страницы тоже).
            match until.map(|t| t.saturating_duration_since(Instant::now())) {
                None => std::thread::park(),
                Some(Duration::ZERO) => return None,
                Some(left) => std::thread::park_timeout(left),
            }
        }
    }
}

/// Запрос документа кончился без нового документа.
fn stays(e: &NetEntry) -> bool {
    match (&e.failed, &e.response) {
        (Some(failed), _) => failed.starts_with("net::ERR_ABORTED"),
        (None, Some(r)) => (200..300).contains(&r.status) && crate::netloader::attachment(&r.headers).is_some(),
        (None, None) => false,
    }
}

impl ResourceLoader for Gate {
    fn start(&self, request: Request, reply: Reply) {
        let document = request.destination == Destination::Document && self.armed.swap(false, SeqCst);
        self.inner.start(request, reply);
        if !document {
            return;
        }
        let watch = self.watch.lock().unwrap_or_else(|e| e.into_inner()).take();
        let verdict = match watch.and_then(|w| self.outcome(&w)) {
            Some(e) if stays(&e) => STAYED,
            Some(e) if e.failed.is_some() && e.response.is_none() => FAILED,
            Some(_) => REPLACED,
            None => TIMED_OUT,
        };
        self.verdict.store(verdict, SeqCst);
        if !remains(verdict, self.keep) {
            leave();
            let _ = self.started.set(Instant::now());
        }
    }

    /// Прежняя страница осталась по сроку: опоздавший ответ не должен создать новую рядом с ней.
    fn gave_up(&self) -> bool {
        self.keep && self.verdict.load(SeqCst) == TIMED_OUT
    }

    fn websocket(&self, request: WebSocketRequest, events: WebSocketEvents) -> WebSocketCommands {
        self.inner.websocket(request, events)
    }

    fn net_watch(&self, watch: &NetWatch) {
        if self.armed.load(SeqCst) {
            let page = std::thread::current();
            watch.set_notify(Some(Arc::new(move || page.unpark())));
            *self.watch.lock().unwrap_or_else(|e| e.into_inner()) = Some(watch.clone());
        }
        self.inner.net_watch(watch);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use untra_page::{Automation, Url};

    /// Ответ на `/late` приходит через `0`, на прочее — сразу.
    struct Late(Duration);

    impl ResourceLoader for Late {
        fn start(&self, request: Request, reply: Reply) {
            let wait = if request.url.path() == "/late" { self.0 } else { Duration::ZERO };
            let answer = untra_page::Response {
                status: 200,
                status_text: String::new(),
                headers: vec![("content-type".into(), "text/html".into())],
                body: format!("<!DOCTYPE html><title>{}</title>", request.url.path()).into_bytes(),
                url: request.url,
                redirects: Vec::new(),
                tainting: untra_page::Tainting::Basic,
                nav: None,
            };
            std::thread::spawn(move || {
                std::thread::sleep(wait);
                reply.send(Ok(answer));
            });
        }

        fn websocket(&self, _: WebSocketRequest, _: WebSocketEvents) -> WebSocketCommands {
            unreachable!("страницы теста сокетов не открывают")
        }
    }

    fn go(prior: Option<Page>, path: &str, late: Duration, keep: bool) -> Passed {
        let url = Url::parse(&format!("http://a.test{path}")).unwrap();
        let opts = LoadOptions { loader: Some(Arc::new(Late(late))), navigation_timeout: Some(Duration::from_secs(1)), ..LoadOptions::DEFAULT };
        pass(prior, drop, opts, false, keep, |o| Page::load_navigation(Request::navigation(url), o, Automation::default()))
    }

    /// Паника загрузки прежнюю страницу в потоке не оставляет: её выгрузка при конце потока обрывает весь процесс.
    #[test]
    fn a_crash_while_loading_drops_the_kept_page() {
        let first = go(None, "/first", Duration::ZERO, true).result.unwrap();
        let opts = LoadOptions { loader: Some(Arc::new(Late(Duration::ZERO))), ..LoadOptions::DEFAULT };
        let crash = std::panic::AssertUnwindSafe(|| pass(Some(first), drop, opts, false, true, |_| panic!("crash")));
        assert!(std::panic::catch_unwind(crash).is_err());
        assert!(PRIOR.take().is_none());
    }

    /// Срок вышел: прежняя страница цела, причина — срок, даже если ответ пришёл, пока страница его забирала.
    #[test]
    fn a_late_answer_does_not_replace_the_kept_page() {
        for late in [Duration::from_millis(950), Duration::from_secs(3)] {
            let first = go(None, "/first", Duration::ZERO, true).result.unwrap();
            let p = go(Some(first), "/late", late, true);
            let e = p.result.err().unwrap();
            assert!(e.ends_with(": the page did not load within 1000 ms"), "{e}");
            assert!(p.stayed && !p.answered);
            assert_eq!(p.prior.unwrap().evaluate("document.title").unwrap(), "/first");
        }
    }
}
