//! Выделенные воркеры (ADR 043 п. 1, 6, 8; задача 5): `untra_dom::WorkerHost` страницы.
//! Каждый `new Worker` — свой поток, свой изолят (`Runtime::new_worker`, как Blink
//! `WorkerBackingThread`) и свой цикл событий (`run_worker`) в группе активности окна;
//! между потоками ходят только `Send`-данные (`PostedMessage`, `FromWorker`).

use crate::loader::{
    CacheMode, CredentialsMode, Destination, LoadError, LoadResult, RedirectMode, ReferrerPolicy, Reply, Request, RequestMode, RequestSource, ResourceLoader, Response,
    referrer_by,
};
use crate::scripts::worker_modules::{self, Main, Outside};
use crate::scripts::{self, Classic};
use crate::fetcher::SyncLoads;
use crate::{encoding, fetcher};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;
use untra_bindings::{ContextInfo, GlobalKind, Platform};
use untra_dom::{FromWorker, PostedMessage, WorkerHost, WorkerInit, WorkerLink, WorkerScope, WorkerScripts, WorkerStart};
use untra_js::event_loop::{self, Activity, ActivityGroup, Sender, Stop, TerminateHandle};
use untra_js::{Error, Fallible, Runtime, Scope};

thread_local! {
    /// URL скрипта воркера этого потока (приглушение ошибок, [`crate::muted`]).
    pub(crate) static WORKER_URL: std::cell::RefCell<Option<Url>> = const { std::cell::RefCell::new(None) };
}
use untra_js_core::glue::module;
use untra_js_core::{glue, v8};
use url::Url;

/// Общее для воркеров потока (окна или воркера-создателя).
#[derive(Clone)]
pub(crate) struct Config {
    pub loader: Option<Arc<dyn ResourceLoader>>,
    pub platform: Platform,
    pub script_timeout: Option<Duration>,
    pub group: ActivityGroup,
    /// Часовой пояс страницы-владельца.
    pub time_zone: untra_js::TimeZoneGroup,
    /// Политика реферера воркера-создателя (окна — [`WorkerStart::referrer_policy`]).
    pub policy: Option<ReferrerPolicy>,
    /// Создатель — окно (Blink `MimeTypeCheckForClassicWorkerScript`: у окна — `kLaxForWorker`,
    /// у вложенного воркера — `kStrict`).
    pub from_window: bool,
    /// Журнал консоли воркеров страницы.
    pub console: crate::console::WorkerConsole,
    /// Замены прав страницы: те же и у вложенных воркеров.
    pub permission_overrides: untra_dom::PermissionOverrides,
    /// Ведётся ли журнал сессии ([`crate::NetJournal`]).
    pub journaled: bool,
}

/// Хозяин воркеров одного потока: запускает потоки, при уничтожении завершает их и ждёт выхода
/// (Blink `ContextDestroyed`, ADR 043 п. 8).
pub(crate) struct Workers {
    cfg: Config,
    threads: RefCell<Vec<(Link, JoinHandle<()>)>>,
}

impl Workers {
    pub(crate) fn new(cfg: Config) -> Self {
        Workers { cfg, threads: RefCell::new(Vec::new()) }
    }

    /// Есть ли живой воркер.
    pub(crate) fn alive(&self) -> bool {
        self.threads.borrow().iter().any(|(_, t)| !t.is_finished())
    }

    /// Завершает все воркеры потока и ждёт выхода их потоков.
    pub(crate) fn shutdown(&self) {
        let threads = std::mem::take(&mut *self.threads.borrow_mut());
        for (link, _) in &threads {
            link.terminate();
        }
        for (_, t) in threads {
            let _ = t.join();
        }
    }
}

impl Drop for Workers {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl WorkerHost for Workers {
    fn start(&self, start: WorkerStart) -> Option<Box<dyn WorkerLink>> {
        self.threads.borrow_mut().retain(|(_, t)| !t.is_finished());
        let link = Link(Arc::new(Mutex::new(LinkState::default())));
        let (cfg, l, activity) = (self.cfg.clone(), link.clone(), self.cfg.group.activity());
        let thread = std::thread::Builder::new()
            .name("untra-worker".into())
            .spawn(move || run(cfg, start, l, activity))
            .ok()?;
        self.threads.borrow_mut().push((link.clone(), thread));
        Some(Box::new(link))
    }
}

#[derive(Default)]
struct LinkState {
    /// Ящик цикла воркера; до него сообщения копятся в `queued`.
    inbox: Option<Sender<PostedMessage>>,
    queued: Vec<PostedMessage>,
    handle: Option<TerminateHandle>,
    terminated: bool,
    /// Синхронные загрузки потока ([`load_sync`], `XMLHttpRequest`).
    loads: SyncLoads,
}

/// Связь создателя с потоком воркера.
#[derive(Clone)]
struct Link(Arc<Mutex<LinkState>>);

impl Link {
    fn state(&self) -> std::sync::MutexGuard<'_, LinkState> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Воркер сообщений больше не примет: непринятые уничтожены (вне замка), пары портов в
    /// них узнают о разрыве.
    fn close(&self) {
        let dropped = {
            let mut s = self.state();
            s.terminated = true;
            s.inbox = None;
            std::mem::take(&mut s.queued)
        };
        drop(dropped);
    }
}

impl WorkerLink for Link {
    fn post(&self, data: PostedMessage) {
        let mut s = self.state();
        if s.terminated {
            return;
        }
        match &s.inbox {
            Some(inbox) => inbox.send(data),
            None => s.queued.push(data),
        }
    }

    fn terminate(&self) {
        self.close();
        let s = self.state();
        if let Some(h) = &s.handle {
            h.terminate();
        }
        s.loads.stop();
    }
}

/// Хуки глобального объекта воркера: `importScripts` и `close()`.
struct Scripts {
    handle: TerminateHandle,
    loader: Option<Arc<dyn ResourceLoader>>,
    url: Url,
    policy: Option<ReferrerPolicy>,
    module: bool,
    loads: SyncLoads,
}

impl WorkerScripts for Scripts {
    fn import_scripts<'s>(&self, cx: &mut Scope<'s, '_>, urls: &[untra_url::Url]) -> Fallible<()> {
        debug_assert!(!self.module, "модульный воркер отказывает в untra-dom");
        for kurl in urls {
            let Ok(url) = Url::parse(kurl.as_str()) else {
                return Err(Error::Dom { name: "NetworkError", message: format!("The script at '{}' failed to load.", kurl.as_str()) });
            };
            let url = &url;
            // HTML «import scripts»: `LoadSynchronously` — `script`, `no-cors`, `include`; тип — строго.
            let mut request = request(url, &self.url, self.url.origin().ascii_serialization(), self.policy, Destination::Script, RequestMode::NoCors, CredentialsMode::Include);
            request.synchronous = true;
            let text = load_sync(&self.loader, request, &self.loads)
                .and_then(|r| {
                    // Blink `WorkerGlobalScope::ImportScriptsInternal`: ошибки приглушаются, если
                    // содержимое нельзя читать (ответ `no-cors` другого происхождения в цепочке).
                    let worker = self.url.origin();
                    let shared = std::iter::once(url).chain(r.redirects.iter()).chain(std::iter::once(&r.url)).all(|u| u.origin() == worker);
                    script_text(&r, true).map(|t| (t, r.url, shared))
                })
                .ok_or_else(|| Error::Dom {
                    name: "NetworkError",
                    message: format!("The script at '{url}' failed to load."),
                })?;
            run_rethrow(glue::pin(cx), &text.0, text.1.as_str(), text.2)?;
        }
        Ok(())
    }

    fn close(&self) {
        self.handle.close();
    }
}

/// Исполняет скрипт `importScripts`: исключение остаётся брошенным (HTML «rethrow errors»). Базовый
/// URL приглушённого (`shared` — нет) — `about:blank` (Blink `ClassicScript`): `import()` из него отклоняется.
fn run_rethrow(scope: &mut v8::PinScope<'_, '_>, text: &str, name: &str, shared: bool) -> Fallible<()> {
    let (Some(src), Some(name)) = (v8::String::new(scope, text), v8::String::new(scope, name)) else {
        return Err(Error::Range("source is too large".into()));
    };
    let host = (!shared).then(|| module::host_options(scope, "about:blank", &module::FetchOptions::default()));
    let origin = v8::ScriptOrigin::new(scope, name.into(), 0, 0, shared, -1, None, false, false, false, host);
    match v8::Script::compile(scope, src, Some(&origin)).and_then(|s| s.run(scope)) {
        Some(_) => Ok(()),
        None => Err(Error::Thrown),
    }
}

/// Запрос воркера: `client` — источник реферера, `initiator` — происхождение инициатора.
pub(crate) fn request(
    url: &Url,
    client: &Url,
    initiator: String,
    policy: Option<ReferrerPolicy>,
    destination: Destination,
    mode: RequestMode,
    credentials: CredentialsMode,
) -> Request {
    let policy = policy.unwrap_or_default();
    Request {
        url: url.clone(),
        method: "GET".into(),
        headers: Vec::new(),
        body: None,
        destination,
        mode,
        referrer: referrer_by(policy, client, url),
        client_hints: Some(crate::resources::worker_hints(&initiator)),
        initiator: Some(initiator),
        credentials,
        redirect: RedirectMode::Follow,
        async_or_defer: false,
        synchronous: false,
        source: RequestSource::Fetch,
        use_cors_preflight: false,
        agent: None,
        exempt_headers: Vec::new(),
        referrer_policy: policy,
        ancestors: Vec::new(),
        user_activation: false,
        body_from_history: false,
        downloads_sandboxed: false,
        cache: CacheMode::Default,
    }
}

/// Синхронная загрузка с потока воркера (срок — как у навигации). [`Link::terminate`] рвёт её через
/// `loads`: загрузчик бросает ответ, поток просыпается.
fn load_sync(loader: &Option<Arc<dyn ResourceLoader>>, request: Request, loads: &SyncLoads) -> Option<Response> {
    let url = request.url.clone();
    crate::note_address(&url);
    let cancel = loads.begin();
    if cancel.is_cancelled() {
        return None;
    }
    let (reply, rx) = Reply::channel();
    loader.as_ref()?.start(request, reply.with_cancel(cancel.clone()).with_origin(crate::netlog_origin::NetOrigin { source: crate::netlog_origin::of_thread(), ..Default::default() }));
    match rx.recv_timeout(crate::NAVIGATION_TIMEOUT) {
        // Поток завершён: исход никому не нужен.
        _ if cancel.is_cancelled() => None,
        Ok(Ok(r)) => {
            crate::note_address(&r.url);
            Some(r)
        }
        Ok(Err(e)) => {
            crate::log_error(&format!("untra: worker script {}: {}", untra_url::without_userinfo(url.as_str()), e.0));
            None
        }
        Err(_) => {
            crate::log_error(&format!("untra: worker script {}: no response", untra_url::without_userinfo(url.as_str())));
            None
        }
    }
}

/// Ответ на запрос скрипта воркера (Blink `WorkerClassicScriptLoader::DidReceiveResponse`,
/// `AllowedByNosniff::MimeTypeAsScript`): статус «ok», тип не `image/*`, `audio/*`, `video/*`,
/// `text/csv`; при `nosniff` или строгой проверке — тип JavaScript. Проверок типа нет у
/// `data:`, `blob:`, `filesystem:` и у не-HTTP URL с путём на `.js`/`.mjs`. Текст — по
/// `charset` ответа, иначе UTF-8.
fn script_text(r: &Response, strict: bool) -> Option<String> {
    if !(200..=299).contains(&r.status) {
        return None;
    }
    let extracted = encoding::extract_mime(r);
    if !mime_checked(&r.url) {
        return Some(scripts::decode(&r.body, extracted.as_ref(), encoding_rs::UTF_8));
    }
    let mime = extracted.as_ref().map_or("", |m| m.essence.as_str());
    if mime.starts_with("image/") || mime.starts_with("audio/") || mime.starts_with("video/") || mime == "text/csv" {
        return None;
    }
    let nosniff = encoding::header_values(r, "x-content-type-options").is_some_and(|v| v[0].eq_ignore_ascii_case("nosniff"));
    if (strict || nosniff) && !untra_dom::is_javascript_mime(mime) {
        return None;
    }
    Some(scripts::decode(&r.body, extracted.as_ref(), encoding_rs::UTF_8))
}

/// Blink `AllowedByNosniff::MimeTypeAsScript`: тип важен только для HTTP; без проверки —
/// не-HTTP URL с последним сегментом на `.js`/`.mjs`, а также `data:`, `blob:`, `filesystem:`.
fn mime_checked(url: &Url) -> bool {
    if !matches!(url.scheme(), "http" | "https") {
        let last = url.path_segments().and_then(|mut p| p.next_back()).unwrap_or("");
        if last.ends_with(".js") || last.ends_with(".mjs") {
            return false;
        }
    }
    !matches!(url.scheme(), "data" | "blob" | "filesystem")
}

fn credentials(s: &str) -> CredentialsMode {
    match s {
        "omit" => CredentialsMode::Omit,
        "include" => CredentialsMode::Include,
        _ => CredentialsMode::SameOrigin,
    }
}

/// Скрипт воркера до исполнения.
enum Script {
    /// Текст классического скрипта из сети.
    Classic(String),
    /// Классический по `data:`/`blob:` ([`fetch_local`]).
    Local,
    Module(Main),
}

/// Поток воркера: изолят, глобальный объект, загрузка и исполнение скрипта, цикл до
/// `close()`/`terminate()`, затем снятие (вложенные воркеры, `blob:` URL потока, `Closed`).
fn run(cfg: Config, start: WorkerStart, link: Link, activity: Activity) {
    untra_dom::set_agent(start.agent.clone());
    let to_owner = start.to_owner.clone();
    let loads = link.state().loads.clone();
    let Ok(script_url) = Url::parse(start.url.as_str()) else {
        // Доставка — до выхода из группы: иначе создатель увидит группу простаивающей,
        // а сообщение ещё не в пути, и `run_until_idle` вернёт `Idle` без `error`.
        link.close();
        to_owner.send(FromWorker::FetchFailed);
        drop(activity);
        return;
    };
    // Сетевые URL грузятся до глобального объекта: `location` — URL ответа. `data:` и
    // `blob:` — Fetch «scheme fetch» без сети, в контексте воркера (реестр `blob:` URL
    // создателя ставит `WorkerScope::new`); ответ — на тот же URL.
    let local = matches!(script_url.scheme(), "data" | "blob");
    let credentials = credentials(&start.credentials);
    let outside = Outside {
        origin: start.creator_origin.clone(),
        policy: start.referrer_policy.and_then(ReferrerPolicy::parse).or(cfg.policy),
    };
    let fetched = if local {
        Some((script_url.clone(), if start.module { Script::Module(Main::Local) } else { Script::Local }, None))
    } else {
        let creator = Url::parse(&start.creator_url).unwrap_or_else(|_| script_url.clone());
        let req = request(&script_url, &creator, start.creator_origin.clone(), outside.policy, Destination::Worker, RequestMode::SameOrigin, credentials);
        load_sync(&cfg.loader, req, &loads)
            // Режим `same-origin`: редирект на другое происхождение — ошибка сети.
            .filter(|r| r.url.origin() == script_url.origin())
            .and_then(|r| {
                let policy = r.header_combined("referrer-policy").as_deref().and_then(crate::resources::header_referrer_policy);
                let policy = policy.as_deref().and_then(ReferrerPolicy::parse);
                let url = r.url.clone();
                let script = if start.module {
                    worker_modules::main_script(r).map(|m| Script::Module(Main::Loaded(m)))
                } else {
                    script_text(&r, !cfg.from_window).map(Script::Classic)
                };
                script.map(|s| (url, s, policy))
            })
    };
    // Завершён, пока грузился: ни `error` создателю, ни исполнения.
    if link.state().terminated {
        return;
    }
    // Политика воркера — заголовка ответа (Blink `WorkerGlobalScope::DidFetchClassicScript`); у
    // `blob:` и `data:` заголовка нет — умолчание, а не политика создателя (HTML — копия контейнера
    // политик для локальных схем; Blink `DedicatedWorkerGlobalScope::Initialize` ставит политику
    // ответа, сверено в Chrome 157: `fetch` из `blob:`-воркера с `referrer` при `same-origin` у
    // создателя шлёт происхождение на чужой сервер).
    let Some((url, script, policy)) = fetched else {
        // Доставка — до выхода из группы: иначе создатель увидит группу простаивающей,
        // а сообщение ещё не в пути, и `run_until_idle` вернёт `Idle` без `error`.
        link.close();
        to_owner.send(FromWorker::FetchFailed);
        drop(activity);
        return;
    };
    WORKER_URL.with(|w| *w.borrow_mut() = Some(url.clone()));
    let mut runtime = Runtime::new_worker();
    runtime.scope(|rs| {
        event_loop::join_group(rs, activity);
        event_loop::set_error_hook(rs, crate::on_error);
        event_loop::set_rejection_hook(rs, crate::on_rejection);
        event_loop::set_watchdog(rs, cfg.script_timeout);
        let handle = event_loop::terminate_handle(rs);
        let nested: Rc<Workers> = Rc::new(Workers::new(Config {
            policy,
            from_window: false,
            ..cfg.clone()
        }));
        let host: Rc<dyn WorkerHost> = nested.clone();
        untra_dom::set_worker_host(Some(&host));
        untra_dom::set_permission_overrides(cfg.permission_overrides.clone());
        untra_web::set_fetcher(Rc::new(fetcher::LoaderFetcher { loader: cfg.loader.clone(), document: url.clone(), policy, loads: loads.clone() }));
        let worker_number = cfg.console.next_worker();
        if cfg.journaled {
            crate::netlog_origin::enter_worker(worker_number);
        }
        untra_dom::set_websocket_connector(Some(Rc::new(crate::websocket::Connector {
            loader: cfg.loader.clone(),
            console: crate::websocket::Console::Worker(cfg.console.clone(), worker_number),
        })));
        {
            let hs = glue::runtime_pin(rs);
            untra_bindings::set_global_privacy_control(start.profile.as_deref().is_some_and(|p| p.navigator.gpc()));
            let template = untra_glue::install(hs, cfg.platform, GlobalKind::DedicatedWorkerGlobalScope)
                .expect("новый изолят");
            // Делегат консоли — как у страницы (методы `V8Console`), журнал — страницы.
            glue::set_console_sink(hs, Some(cfg.console.sink(worker_number)));
            crate::wasm::install(hs);
            let context = glue::new_context(hs, Some(template));
            let scope = &mut v8::ContextScope::new(hs, context);
            cfg.time_zone.join(glue::cx(scope));
            worker_modules::Net::new(cfg.loader.clone(), url.clone(), policy, credentials, outside).install(scope);
            let global = context.global(scope);
            crate::hide_shared_array_buffer(scope, global);
            untra_bindings::glue::expose(scope, global, ContextInfo { secure: start.secure });
            let scripts = Arc::new(Scripts {
                handle: handle.clone(),
                loader: cfg.loader.clone(),
                url: url.clone(),
                policy,
                module: start.module,
                loads: loads.clone(),
            });
            let init = WorkerInit {
                url: untra_url::Url::parse(url.as_str()),
                name: start.name,
                module: start.module,
                profile: start.profile,
                secure: start.secure,
                sandboxed: start.sandboxed,
                to_owner: to_owner.clone(),
                scripts: Some(scripts),
                blob_registry: start.blob_registry,
                idb: start.idb,
            };
            let ws = WorkerScope::new(glue::cx(scope), init);
            glue::bind_global(scope, context, ws);
            {
                let mut s = link.state();
                s.handle = Some(handle.clone());
                if s.terminated {
                    handle.terminate();
                }
            }
            // Ящик открывается после исполнения скрипта: ранние сообщения ждут `onmessage`.
            let timeout = cfg.script_timeout;
            match script {
                Script::Classic(text) => {
                    execute(scope, &text, url.as_str(), timeout);
                    open_inbox(glue::cx(scope), &link);
                }
                Script::Local => fetch_local(scope, url.clone(), to_owner.clone(), handle.clone(), link.clone(), timeout),
                Script::Module(main) => {
                    let (to_owner, handle, link) = (to_owner.clone(), handle.clone(), link.clone());
                    let done: module::GraphDone = Box::new(move |cx, script| match script {
                        Some(script) => {
                            let (_, fired) = glue::watched(glue::pin(cx), |scope| {
                                script.run(glue::cx(scope));
                            });
                            if fired {
                                crate::log_error(&crate::interrupted("worker script", timeout));
                            }
                            open_inbox(cx, &link);
                        }
                        None => {
                            to_owner.send(FromWorker::FetchFailed);
                            handle.close();
                        }
                    });
                    // Граф — по URL запроса: импорт URL ответа после редиректа — другая запись карты модулей.
                    worker_modules::fetch_graph(glue::cx(scope), &script_url, main, done);
                }
            }
        }
        event_loop::run_worker(rs, &Stop::new());
        untra_web::cancel_wasm_streams();
        untra_web::cancel_body_reads();
        nested.shutdown();
        untra_dom::set_worker_host(None);
        WorkerScope::context_destroyed();
    });
    drop(runtime);
    link.close();
    to_owner.send(FromWorker::Closed);
}

/// Открывает ящик воркера: накопленные сообщения — по порядку, затем прямо.
fn open_inbox(cx: &mut Scope<'_, '_>, link: &Link) {
    let inbox = WorkerScope::inbox(cx);
    let mut s = link.state();
    for m in s.queued.drain(..) {
        inbox.send(m);
    }
    s.inbox = Some(inbox);
}

/// Исполняет скрипт воркера (классический, ошибки не приглушаются: происхождение — воркера).
fn execute(scope: &mut v8::PinScope<'_, '_>, text: &str, name: &str, timeout: Option<Duration>) {
    let script = Classic { text, name, line: 1, shared: true };
    let (_, fired) = glue::watched(scope, |scope| scripts::run_classic(scope, &script));
    if fired {
        crate::log_error(&crate::interrupted("worker script", timeout));
    }
}

/// `data:`/`blob:` URL воркера: Fetch «scheme fetch» в его контексте, затем исполнение.
fn fetch_local(
    scope: &mut v8::PinScope<'_, '_>,
    url: Url,
    to_owner: Sender<FromWorker>,
    handle: TerminateHandle,
    link: Link,
    timeout: Option<Duration>,
) {
    scheme_fetch(glue::cx(scope), url.clone(), move |cx, result| match result.ok().and_then(|r| script_text(&r, false)) {
        Some(text) => {
            execute(glue::pin(cx), &text, url.as_str(), timeout);
            open_inbox(cx, &link);
        }
        None => {
            to_owner.send(FromWorker::FetchFailed);
            handle.close();
        }
    });
}

/// Fetch «scheme fetch» скрипта по `data:`/`blob:` в контексте воркера; `then` — задачей цикла.
pub(crate) fn scheme_fetch(cx: &mut Scope<'_, '_>, url: Url, then: impl FnOnce(&mut Scope<'_, '_>, LoadResult) + 'static) {
    let request = untra_web::NetRequest {
        url,
        method: "GET".into(),
        headers: Vec::new(),
        body: None,
        mode: untra_bindings::RequestMode::SameOrigin,
        credentials: untra_bindings::RequestCredentials::SameOrigin,
        redirect: untra_bindings::RequestRedirect::Follow,
        referrer: untra_web::Referrer::None,
        referrer_policy: untra_bindings::ReferrerPolicy::Empty,
        source: untra_web::RequestSource::Fetch,
        use_cors_preflight: false,
        cache: untra_bindings::RequestCache::Default,
        exempt_headers: Vec::new(),
    };
    let done: untra_web::Done = Box::new(move |cx, result| {
        let result = match result {
            Ok(r) => Ok(Response {
                nav: None,
                status: r.status,
                status_text: r.status_text,
                headers: r.headers,
                body: r.body,
                url: r.url,
                redirects: Vec::new(),
                tainting: Default::default(),
            }),
            Err(untra_web::Failure::Network(e) | untra_web::Failure::Access(e)) => Err(LoadError(e)),
            Err(untra_web::Failure::Timeout) => Err(LoadError("timeout".into())),
        };
        then(cx, result);
        Ok(())
    });
    untra_web::start(cx, request, None, None, done);
}
