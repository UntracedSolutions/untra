//! Модульные скрипты воркера (Blink `WorkerModuleScriptFetcher`, `WorkerModulatorImpl`): загрузчик
//! модулей изолята воркера ([`ModuleLoader`] ядра) — граф `new Worker(url, {type: 'module'})` и
//! `import()`. Разбор ответа и политики реферера модулей — общие с окном ([`super::modules`]).

use super::modules::{self, Fetched, Kind, Policies};
use crate::encoding;
use crate::fetcher::CancelOnDrop;
use crate::loader::{Cancel, CredentialsMode, Destination, LoadError, LoadResult, ReferrerPolicy, Reply, RequestMode, ResourceLoader, Response};
use crate::worker;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use untra_js::Scope;
use untra_js::event_loop::{self, TaskSource};
use untra_js_core::v8;
use untra_js_core::glue::module::{self, FetchOptions, GraphDone, ModuleFetch, ModuleLoader, ModuleType};
use url::Url;

/// Главный скрипт модульного воркера.
pub(crate) enum Main {
    /// Загружен до глобального объекта ([`main_script`]).
    Loaded(Fetched),
    /// `data:`/`blob:`: Fetch «scheme fetch» в контексте воркера.
    Local,
}

/// Создатель воркера (Blink `outside_settings_object`): от его имени идёт граф конструктора вместе с
/// зависимостями — происхождение и политика реферера без своей у модуля. Сверено в Chrome 157: статический
/// импорт `data:`-воркера — `Origin` страницы, `import()` из него — `null`.
pub(crate) struct Outside {
    pub(crate) origin: String,
    pub(crate) policy: Option<ReferrerPolicy>,
}

/// Сеть модулей воркера; одна на поток.
pub(crate) struct Net {
    loader: Option<Arc<dyn ResourceLoader>>,
    /// URL воркера: реферер и инициатор запросов без ссылающегося скрипта, база `import()`.
    url: Url,
    /// Политика реферера воркера.
    policy: Option<ReferrerPolicy>,
    /// `WorkerOptions.credentials` модульного воркера; у классического — `same-origin`.
    credentials: CredentialsMode,
    outside: Outside,
    /// Главный скрипт, пока граф его не запросил.
    main: RefCell<Option<Main>>,
    /// Граф конструктора загружается: назначение его запросов — `worker`, у `import()` — `script`
    /// (Blink `ModuleTreeLinker` с `custom_fetch_type`, `DynamicModuleResolver`).
    constructing: Cell<bool>,
    policies: Policies,
}

thread_local! {
    static NET: RefCell<Option<Rc<Net>>> = const { RefCell::new(None) };
}

struct Loader;

static LOADER: Loader = Loader;

impl Net {
    pub(crate) fn new(
        loader: Option<Arc<dyn ResourceLoader>>,
        url: Url,
        policy: Option<ReferrerPolicy>,
        credentials: CredentialsMode,
        outside: Outside,
    ) -> Net {
        Net {
            loader,
            url,
            policy,
            credentials,
            outside,
            main: RefCell::new(None),
            constructing: Cell::new(false),
            policies: Policies::default(),
        }
    }

    /// Ставит загрузчик модулей изолята воркера этого потока.
    pub(crate) fn install(self, scope: &mut v8::PinScope<'_, '_>) {
        NET.with(|n| *n.borrow_mut() = Some(Rc::new(self)));
        module::set_loader(scope, &LOADER);
    }
}

fn current() -> Option<Rc<Net>> {
    NET.with(|n| n.borrow().clone())
}

/// HTML «fetch a module worker script graph»: граф главного скрипта `url`. `done` получает `None` и при
/// ошибке разбора или связывания: Blink `WorkerModuleTreeClient::NotifyModuleTreeLoadFinished` не
/// отличает её от неудачи загрузки (событие `error` у `Worker`, скрипт не исполняется).
pub(crate) fn fetch_graph(cx: &mut Scope<'_, '_>, url: &Url, main: Main, done: GraphDone) {
    let Some(net) = current() else { return done(cx, None) };
    *net.main.borrow_mut() = Some(main);
    net.constructing.set(true);
    let options = FetchOptions { include_credentials: net.credentials == CredentialsMode::Include, referrer_policy: String::new() };
    let done: GraphDone = Box::new(move |cx, script| {
        net.constructing.set(false);
        let script = script.filter(|s| s.error(cx).is_none());
        done(cx, script);
    });
    module::fetch_graph(cx, url.as_str(), options, done);
}

/// Ответ на запрос главного скрипта модульного воркера (Blink
/// `WorkerModuleScriptFetcher::OnStartLoadingBodyWorkerMainScript`): статус «ok», тип — JavaScript при
/// любой схеме; текст — по `charset` ответа, иначе UTF-8 (`WorkerMainScriptLoader::GetScriptEncoding`).
pub(crate) fn main_script(r: Response) -> Option<Fetched> {
    if !(200..=299).contains(&r.status) {
        crate::log_error(&format!("untra: worker script {}: status {}", untra_url::without_userinfo(r.url.as_str()), r.status));
        return None;
    }
    let extracted = encoding::extract_mime(&r);
    let mime = extracted.as_ref().map_or("", |m| m.essence.as_str());
    if !untra_dom::is_javascript_mime(mime) {
        crate::log_error(&format!(
            "Failed to load module script: The server responded with a non-JavaScript MIME type of \"{mime}\". \
             Strict MIME type checking is enforced for module scripts per HTML spec."
        ));
        return None;
    }
    let text = super::decode(&r.body, extracted.as_ref(), encoding_rs::UTF_8);
    Some(Fetched::new(r, text))
}

impl ModuleLoader for Loader {
    fn parse_url(&self, input: &str, base: Option<&str>) -> Option<String> {
        modules::parse_url(input, base)
    }

    fn base_url(&self, _cx: &mut Scope<'_, '_>) -> Option<String> {
        current().map(|n| n.url.clone().into())
    }

    fn fetch(&self, cx: &mut Scope<'_, '_>, url: &str, ty: ModuleType, done: ModuleFetch) {
        let (Some(net), Ok(url)) = (current(), Url::parse(url)) else { return };
        let main = net.main.borrow_mut().take();
        match main {
            Some(Main::Loaded(f)) => event_loop::post_task(cx, TaskSource::Networking, move |cx| {
                net.finish(cx, done, Some(f));
                Ok(())
            }),
            Some(Main::Local) => worker::scheme_fetch(cx, url, move |cx, result| {
                net.finish(cx, done, result.ok().and_then(main_script));
            }),
            None => net.fetch_module(cx, url, ty, done),
        }
    }
}

impl Net {
    /// Загрузка зависимости или `import()` (Blink `ModuleScriptLoader::Fetch`): режим `cors`; учётные
    /// данные и политика — ссылающегося скрипта, реферер — он же, иначе воркер. Клиент — [`Outside`] у графа
    /// конструктора, воркер — у `import()`.
    fn fetch_module(self: Rc<Self>, cx: &mut Scope<'_, '_>, url: Url, ty: ModuleType, done: ModuleFetch) {
        let kind = Kind::Core(ty);
        if matches!(url.scheme(), "data" | "blob") {
            let request_url = url.clone();
            return worker::scheme_fetch(cx, url, move |cx, result| {
                self.finish(cx, done, modules::process(Some(result), &request_url, kind));
            });
        }
        let referrer = done.referrer().and_then(|r| Url::parse(r).ok());
        let policy = done.referrer().and_then(|r| self.policies.of(r)).unwrap_or_else(|| done.options().referrer_policy.clone());
        let constructing = self.constructing.get();
        let policy = ReferrerPolicy::parse(&policy).or(if constructing { self.outside.policy } else { self.policy });
        // `FetchOptions` ядра `omit` не выражает: все скрипты с базовым URL — модули графа с этим режимом.
        let credentials = match self.credentials {
            CredentialsMode::Omit if done.referrer().is_some() => CredentialsMode::Omit,
            _ if done.options().include_credentials => CredentialsMode::Include,
            _ => CredentialsMode::SameOrigin,
        };
        // Модули JSON и текста — как у окна (долг SPEC: `Destination` их назначений не знает).
        let destination =
            if constructing && ty == ModuleType::JavaScript { Destination::Worker } else { Destination::Script };
        crate::note_address(&url);
        let source = referrer.as_ref().unwrap_or(&self.url);
        let initiator = if constructing { self.outside.origin.clone() } else { self.url.origin().ascii_serialization() };
        let request = worker::request(&url, source, initiator, policy, destination, RequestMode::Cors, credentials);
        let loader = self.loader.clone();
        let from = source.clone();
        // Воркер завершён, цикл бросил ожидание — загрузка отменяется, как у `fetch()`.
        let cancel = Cancel::default();
        let abandon = CancelOnDrop(cancel.clone());
        let remote = event_loop::remote(cx, TaskSource::Networking, move |cx, result: Option<LoadResult>| {
            let _abandon = abandon;
            self.finish(cx, done, modules::process(result, &url, kind));
            Ok(())
        });
        let reply = crate::netlog_origin::mark(cx, None, "script", Some(&from), Reply::to_loop(remote).with_cancel(cancel));
        match loader {
            Some(l) => l.start(request, reply),
            None => reply.send(Err(LoadError("no loader (network is not allowed)".into()))),
        }
    }

    fn finish(&self, cx: &mut Scope<'_, '_>, done: ModuleFetch, fetched: Option<Fetched>) {
        if let Some(f) = &fetched {
            self.policies.note(f);
        }
        done.finish(cx, fetched.as_ref().map(Fetched::source));
    }
}
