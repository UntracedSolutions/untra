//! Dedicated Worker (ADR 043 п. 4–7): объект `Worker` у создателя, глобальный объект
//! воркера (`DedicatedWorkerGlobalScope`), `WorkerLocation`, `WorkerNavigator`.
//! Поток, изолят и загрузку скрипта ведёт верхний крейт через [`WorkerHost`]; между
//! потоками ходят только `Send`-данные ([`PostedMessage`], [`WorkerError`]).

use crate::events::{self, ErrorReport, Listeners, Target};
use crate::navigator::Navigator;
use crate::messaging::{self, PostedMessage};
use crate::{Crypto, Dom, Performance, Window, address};
use std::time::Duration;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use untra_bindings::{
    AddEventListenerOptionsOrBoolean, DedicatedWorkerGlobalScopeMethods, BooleanOrEventListenerOptions,
    EventTargetMethods, FunctionOrString, PostMessageOptions, WorkerGlobalScopeMethods, WorkerLocationMethods, WorkerMethods,
    RequestInit, RequestOrString, WorkerOptions,
};
use crate::global::Global;
use untra_js::event_loop::{self, Sender, TaskSource, Timers};
use untra_js::{Error, Fallible, Gc, JsFunction, JsObject, JsPromise, JsValue, Member, MemberVec, Root, Scope, Trace, Wrappable, WrapperSlot};
use untra_profile::Profile;
use untra_url::{Url, url_utils};

/// Необработанное исключение воркера для создателя (Blink `DispatchErrorEvent`).
#[derive(Clone, Debug, Default)]
pub struct WorkerError {
    pub message: String,
    pub filename: String,
    pub lineno: u32,
    pub colno: u32,
}

/// Что воркер отдаёт создателю.
pub enum FromWorker {
    /// `postMessage` воркера.
    Message(PostedMessage),
    /// Исключение, не отменённое на глобальном объекте воркера.
    Error(WorkerError),
    /// Загрузка скрипта не удалась (сеть, статус, MIME): простое `error` (Blink
    /// `DispatchErrorEventForScriptFetchFailure`).
    FetchFailed,
    /// Воркер завершился (`close()` или конец потока): объект `Worker` больше не держится.
    Closed,
}

/// Запуск воркера ([`WorkerHost::start`]). `to_owner` — доставка в цикл создателя.
pub struct WorkerStart {
    /// Разрешённый URL скрипта (проверки HTML и Blink `AbstractWorker::ResolveURL` пройдены).
    pub url: Url,
    pub name: String,
    /// `type: "module"`.
    pub module: bool,
    /// `credentials` (у классического — `same-origin`).
    pub credentials: String,
    /// Профиль создателя: `WorkerNavigator` берёт значения из него же.
    pub profile: Option<Arc<Profile>>,
    /// Команда `setUserAgentOverride` создателя, какой её получает воркер (`AgentOverride::for_worker`).
    pub agent: Option<Arc<untra_profile::agent::AgentOverride>>,
    /// Создатель — безопасный контекст (HTML: безопасность воркера — от создателя).
    pub secure: bool,
    /// У создателя флаг песочницы «opaque origin»: воркер `data:` наследует его с политиками
    /// (Blink `ExecutionContext::SetPolicyContainer`).
    pub sandboxed: bool,
    pub to_owner: Sender<FromWorker>,
    /// Реестр `blob:` URL агента-кластера создателя (для [`WorkerInit::blob_registry`]).
    pub blob_registry: untra_web::BlobUrlRegistry,
    /// Брокер баз IndexedDB создателя (для [`WorkerInit::idb`]).
    pub idb: untra_web::idb::IdbHost,
    /// Политика реферера документа создателя ([`Window::referrer_policy`]); у воркера-создателя — `None`.
    pub referrer_policy: Option<&'static str>,
    /// Адрес создателя: реферер запроса скрипта. У окна — адрес документа, у `about:srcdoc` —
    /// адрес ближайшего родителя без `srcdoc` (как у навигации кадра); у воркера — его URL.
    pub creator_url: String,
    /// Источник создателя (сериализация, непрозрачный — `null`): инициатор запроса скрипта.
    pub creator_origin: String,
}

/// Связь создателя с запущенным воркером.
pub trait WorkerLink: Send {
    /// Сообщение воркеру (`Worker.postMessage`).
    fn post(&self, data: PostedMessage);
    /// `Worker.terminate()`: воркеру — флаг «закрывается», затем прерывание (ADR 043 п. 8).
    fn terminate(&self);
}

/// Хозяин воркеров (ставит `untra-page`, как [`crate::FrameHost`]): `dom` не создаёт
/// изоляты и потоки.
pub trait WorkerHost {
    /// Запускает поток воркера и загрузку скрипта; `None` — воркер не запущен.
    fn start(&self, start: WorkerStart) -> Option<Box<dyn WorkerLink>>;
}

/// Хуки глобального объекта воркера (ставит `untra-page` на потоке воркера).
pub trait WorkerScripts: Send + Sync {
    /// HTML «import scripts into worker global scope»: загрузка и исполнение по порядку.
    fn import_scripts<'s>(&self, cx: &mut Scope<'s, '_>, urls: &[Url]) -> Fallible<()>;
    /// `close()`: флаг «закрывается», текущая задача доигрывает.
    fn close(&self);
}

thread_local! {
    static HOST: RefCell<Option<Weak<dyn WorkerHost>>> = const { RefCell::new(None) };
}

/// Ставит (или снимает) хозяина воркеров потока; `dom` держит его слабо.
pub fn set_worker_host(host: Option<&Rc<dyn WorkerHost>>) {
    HOST.with(|h| *h.borrow_mut() = host.map(Rc::downgrade));
}

fn host() -> Option<Rc<dyn WorkerHost>> {
    HOST.with(|h| h.borrow().as_ref().and_then(Weak::upgrade))
}

/// Blink `KURL::ElidedString`: длиннее 1024 — первые и последние 511 символов через `...`.
fn elided(url: &Url) -> String {
    let s = url.as_str();
    let n = s.chars().count();
    if n <= 1024 {
        return s.to_string();
    }
    let head: String = s.chars().take(511).collect();
    let tail: String = s.chars().skip(n - 511).collect();
    format!("{head}...{tail}")
}

// ---------- `Worker` (сторона создателя) ----------

#[derive(Trace)]
pub struct Worker {
    wrapper: WrapperSlot,
    pub(crate) listeners: Listeners,
    #[no_trace]
    link: RefCell<Option<Box<dyn WorkerLink>>>,
}

impl Wrappable for Worker {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "Worker"
    }
}

impl Worker {
    /// Связь с воркером снята: сообщения больше не доставляются, окно его не держит.
    fn detach<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        this.link.borrow_mut().take();
        if let Some(g) = Global::current(cx) {
            g.forget_worker(cx, this);
        }
    }

    /// Доставка от воркера задачей цикла создателя (источник — `DomManipulation`, ADR 043 п. 5).
    /// После `terminate()` сообщения не доставляются; ошибки — всегда, пока жив объект
    /// `Worker` (Blink `DedicatedWorkerMessagingProxy::DispatchErrorEvent`: «error reports
    /// propagate … even if some of the workers along this chain have been terminated»).
    fn receive<'s>(cx: &mut Scope<'s, '_>, this: Gc<'s, Worker>, msg: FromWorker) {
        let live = this.link.borrow().is_some();
        match msg {
            FromWorker::Message(_) | FromWorker::FetchFailed if !live => {}
            FromWorker::Message(data) => {
                let decoded = messaging::decode(cx, data);
                let e = messaging::received_event(cx, decoded, String::new(), None);
                events::dispatch(cx, Target::Worker(this), e, None);
            }
            FromWorker::Error(err) => {
                // HTML «runtime script errors» у создателя: `ErrorEvent` (error = null) на
                // `Worker`; не отменено — «report the exception» глобального создателя.
                let null = JsValue::null(cx);
                let report = ErrorReport {
                    message: err.message,
                    filename: err.filename,
                    lineno: err.lineno,
                    colno: err.colno,
                    error: null,
                };
                let e = events::error_event(cx, &report);
                if events::dispatch(cx, Target::Worker(this), e, None) {
                    events::report_error(cx, &report);
                }
            }
            FromWorker::FetchFailed => {
                let e = events::simple_event(cx, "error", false, true);
                events::dispatch(cx, Target::Worker(this), e, None);
                Worker::detach(this, cx);
            }
            FromWorker::Closed => Worker::detach(this, cx),
        }
    }

    fn post<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, message: JsValue<'s>, transfer: &[JsObject<'s>]) -> Fallible<()> {
        let data = messaging::serialize(cx, message, transfer, None)?;
        if let Some(link) = this.link.borrow().as_ref() {
            link.post(data);
        }
        Ok(())
    }
}

impl WorkerMethods<Dom> for Worker {
    /// HTML `new Worker(scriptURL, options)`; разрешение URL — Blink `AbstractWorker::ResolveURL`.
    fn constructor<'s>(cx: &mut Scope<'s, '_>, script_url: String, options: WorkerOptions) -> Fallible<Gc<'s, Self>> {
        let Some(creator) = Global::current(cx) else {
            return Err(Error::Type("Worker is not supported in this context.".into()));
        };
        let base = creator.base_url(cx);
        let url = Url::join(&base, &script_url);
        if !url.is_valid() {
            return Err(Error::Dom { name: "SyntaxError", message: format!("'{script_url}' is not a valid URL.") });
        }
        // `SecurityOrigin::CanReadContent`: то же происхождение; `data:` — непрозрачное
        // происхождение воркера. Признак `NoSynchronousThrowForCrossOriginBlockedWorker`
        // (`experimental`) в стабильной сборке выключен — исключение синхронное.
        let origin = creator.origin_text(cx);
        let same = origin != "null" && address::url_origin(&url) == origin;
        if !same && !url.protocol_is("data") {
            return Err(Error::Dom {
                name: "SecurityError",
                message: format!("Script at '{}' cannot be accessed from origin '{origin}'.", elided(&url)),
            });
        }
        let this = Gc::new(
            cx,
            Worker { wrapper: WrapperSlot::new(), listeners: Listeners::new(), link: RefCell::new(None) },
        );
        // Канал держит объект `Worker`, пока его не закроют все отправители (поток воркера
        // завершился и связь снята): ошибки доходят и после `close()`/`terminate()`.
        let root = Root::new(this);
        let to_owner = event_loop::channel(cx, TaskSource::DomManipulation, move |cx, msg: FromWorker| {
            let this = root.get(cx);
            Worker::receive(cx, this, msg);
            Ok(())
        });
        let module = options.type_ == untra_bindings::WorkerType::Module;
        let credentials = if module { options.credentials.as_str().to_string() } else { "same-origin".to_string() };
        let start = WorkerStart {
            url,
            name: options.name,
            module,
            credentials,
            profile: creator.profile(),
            agent: crate::agent().and_then(|a| a.for_worker()).map(Arc::new),
            secure: creator.secure(cx),
            sandboxed: match creator {
                Global::Window(w) => crate::frames::sandbox_of(cx, w).origin,
                Global::Worker(s) => s.sandboxed,
            },
            to_owner: to_owner.clone(),
            blob_registry: crate::blob_registry(),
            idb: crate::idb::host(),
            referrer_policy: match creator {
                Global::Window(w) => w.referrer_policy(),
                Global::Worker(_) => None,
            },
            creator_url: creator.request_url(cx),
            creator_origin: origin,
        };
        // Blink `DedicatedWorker::Start` → `AbstractWorker::CheckAllowedByCSPForNoThrow`
        // (`abstract_worker.cc:98`, `kNoThrowForCSPBlockedWorker` включён): `worker-src` до
        // запуска потока, при запрете — без исключения, `error` задачей, как отказ загрузки.
        // CSP воркера-создателя — долг SPEC (ADR 106).
        let allowed = match (creator, address::to_boundary(&start.url)) {
            (Global::Window(w), Some(u)) => {
                crate::csp::allow_request(cx, w, &crate::csp::Check::url(crate::csp::Directive::WorkerSrc, &u), false)
            }
            _ => true,
        };
        match allowed.then(host).flatten().and_then(|h| h.start(start)) {
            Some(link) => {
                *this.link.borrow_mut() = Some(link);
                creator.keep_worker(cx, this);
            }
            // Запрет CSP или хозяина нет — скрипт не загрузить: `error` задачей, как отказ загрузки.
            None => {
                *this.link.borrow_mut() = Some(Box::new(Unstarted));
                creator.keep_worker(cx, this);
                to_owner.send(FromWorker::FetchFailed);
            }
        }
        Ok(this)
    }
    /// HTML `terminate()`: сообщения от воркера больше не доставляются.
    fn terminate<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        if let Some(link) = this.link.borrow().as_ref() {
            link.terminate();
        }
        Worker::detach(this, cx);
    }
    fn post_message<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        message: JsValue<'s>,
        transfer: Vec<JsObject<'s>>,
    ) -> Fallible<()> {
        Worker::post(this, cx, message, &transfer)
    }
    fn post_message_2<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        message: JsValue<'s>,
        options: PostMessageOptions<'s>,
    ) -> Fallible<()> {
        Worker::post(this, cx, message, &options.base.transfer)
    }
    fn event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<JsObject<'s>> {
        events::event_handler(cx, &this.listeners, name)
    }
    fn set_event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str, value: Option<JsObject<'s>>) {
        events::set_event_handler(cx, &this.listeners, name, value);
    }
}

/// Связь воркера, который не запущен (нет хозяина).
struct Unstarted;

impl WorkerLink for Unstarted {
    fn post(&self, _data: PostedMessage) {}
    fn terminate(&self) {}
}

impl EventTargetMethods<Dom> for Worker {
    fn add_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<AddEventListenerOptionsOrBoolean<'s>>,
    ) {
        events::add_event_listener(cx, Target::Worker(this), type_, listener, options);
    }
    fn remove_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<BooleanOrEventListenerOptions>,
    ) {
        events::remove_event_listener(cx, Target::Worker(this), &type_, listener, options);
    }
    fn dispatch_event<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, event: Gc<'s, crate::Event>) -> Fallible<bool> {
        events::dispatch_event(cx, Target::Worker(this), event)
    }
}

// ---------- глобальный объект воркера ----------

/// Данные глобального объекта воркера ([`WorkerScope::new`]).
pub struct WorkerInit {
    /// URL ответа на запрос скрипта (`location`).
    pub url: Url,
    pub name: String,
    /// Из [`WorkerStart::module`].
    pub module: bool,
    pub profile: Option<Arc<Profile>>,
    /// Из [`WorkerStart::secure`].
    pub secure: bool,
    /// [`WorkerStart::sandboxed`].
    pub sandboxed: bool,
    /// Доставка создателю (из [`WorkerStart::to_owner`]).
    pub to_owner: Sender<FromWorker>,
    pub scripts: Option<Arc<dyn WorkerScripts>>,
    /// Из [`WorkerStart::blob_registry`]: `blob:` URL окна видны воркеру и наоборот.
    pub blob_registry: untra_web::BlobUrlRegistry,
    /// Из [`WorkerStart::idb`]: базы IndexedDB общие с создателем.
    pub idb: untra_web::idb::IdbHost,
}

/// `DedicatedWorkerGlobalScope` (он же `WorkerGlobalScope`).
#[derive(Trace)]
pub struct WorkerScope {
    wrapper: WrapperSlot,
    pub(crate) listeners: Listeners,
    #[no_trace]
    url: Url,
    #[no_trace]
    name: String,
    #[no_trace]
    module: bool,
    #[no_trace]
    profile: Option<Arc<Profile>>,
    #[no_trace]
    to_owner: Sender<FromWorker>,
    #[no_trace]
    scripts: Option<Arc<dyn WorkerScripts>>,
    #[no_trace]
    closing: Cell<bool>,
    /// HTML «in error reporting mode».
    #[no_trace]
    reporting: Cell<bool>,
    #[no_trace]
    secure: bool,
    #[no_trace]
    pub(crate) sandboxed: bool,
    timers: Member<Timers>,
    /// HR Time «time origin» воркера: создание глобального объекта (часы цикла и системные).
    #[no_trace]
    origins: (Duration, f64),
    performance: Member<Performance>,
    crypto: Member<Crypto>,
    /// Живые вложенные воркеры (как у окна).
    workers: MemberVec<Worker>,
    location: Member<WorkerLocation>,
    navigator: Member<Navigator>,
    indexed_db: Member<crate::idb::IdbFactory>,
    trusted_types: Member<crate::trusted_types::Factory>,
    scheduler: Member<crate::scheduler::Scheduler>,
    /// `PermissionStatus` воркера ([`crate::permission_overrides`]): держатся до конца контекста.
    pub(crate) permission_statuses: MemberVec<crate::event_target::EventTargetImpl>,
    pub(crate) cache_storage: Member<crate::cache_storage::CacheStorage>,
}

impl Wrappable for WorkerScope {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "DedicatedWorkerGlobalScope"
    }
}

impl WorkerScope {
    /// Глобальный объект воркера (привязывает `untra-page` на потоке воркера).
    pub fn new<'s>(cx: &mut Scope<'s, '_>, init: WorkerInit) -> Gc<'s, WorkerScope> {
        crate::adopt_blob_registry(init.blob_registry);
        crate::idb::set_host(Some(init.idb));
        crate::install_thread(cx);
        crate::permission_overrides::watch(cx);
        let origins = crate::window::origins(cx);
        Gc::new(
            cx,
            WorkerScope {
                wrapper: WrapperSlot::new(),
                listeners: Listeners::new(),
                url: init.url,
                name: init.name,
                module: init.module,
                profile: init.profile,
                to_owner: init.to_owner,
                scripts: init.scripts,
                closing: Cell::new(false),
                reporting: Cell::new(false),
                secure: init.secure,
                sandboxed: init.sandboxed,
                timers: Member::empty(),
                origins,
                performance: Member::empty(),
                crypto: Member::empty(),
                workers: MemberVec::new(),
                location: Member::empty(),
                navigator: Member::empty(),
                indexed_db: Member::empty(),
                trusted_types: Member::empty(),
                scheduler: Member::empty(),
                permission_statuses: MemberVec::new(),
                cache_storage: Member::empty(),
            },
        )
    }

    /// Доставка сообщений создателя в цикл воркера (вызывается в контексте воркера).
    pub fn inbox(cx: &mut Scope<'_, '_>) -> Sender<PostedMessage> {
        event_loop::channel(cx, TaskSource::DomManipulation, |cx, data: PostedMessage| {
            let Some(scope) = current_scope(cx) else { return Ok(()) };
            if scope.closing.get() {
                return Ok(());
            }
            let decoded = messaging::decode(cx, data);
            let e = messaging::received_event(cx, decoded, String::new(), None);
            events::dispatch(cx, Target::Scope(scope), e, None);
            Ok(())
        })
    }

    /// `close()` вызван (или `terminate()` создателя дошёл): новые задачи не исполняются.
    pub fn is_closing(&self) -> bool {
        self.closing.get()
    }

    /// Контекст воркера безопасен ([`WorkerInit::secure`]).
    pub(crate) fn secure(&self) -> bool {
        self.secure
    }

    /// URL скрипта воркера (базовый URL его контекста).
    pub(crate) fn url(&self) -> &Url {
        &self.url
    }

    /// Происхождение глобального объекта (по URL скрипта; `blob:` — происхождение в пути).
    pub(crate) fn origin(&self) -> String {
        address::document_origin(&self.url)
    }

    /// Blink `PublicURLManager::ContextDestroyed` воркера: `blob:` URL, созданные на его потоке,
    /// отзываются. Вызывает встраиватель при уничтожении глобального объекта (конец потока).
    pub fn context_destroyed() {
        untra_web::clear_blob_urls();
        crate::event_source::context_destroyed_worker();
        crate::websocket::context_destroyed_worker();
        crate::permission_overrides::context_destroyed_worker();
    }

    pub fn set_closing(&self) {
        self.closing.set(true);
    }

    pub(crate) fn timers<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Timers> {
        if let Some(t) = this.timers.get(cx) {
            return t;
        }
        let t = Gc::new(cx, Timers::new());
        this.timers.set(cx, Some(t));
        t
    }

    pub(crate) fn timers_opt<'s>(&self, cx: &Scope<'s, '_>) -> Option<Gc<'s, Timers>> {
        self.timers.get(cx)
    }

    pub(crate) fn time_origin(&self) -> Duration {
        self.origins.0
    }
}

/// Глобальный объект воркера текущего контекста.
pub(crate) fn current_scope<'s>(cx: &mut Scope<'s, '_>) -> Option<Gc<'s, WorkerScope>> {
    untra_js::current_global(cx).and_then(|g| g.downcast::<WorkerScope>())
}

/// HTML «report an exception» в воркере: `ErrorEvent` на `self`; не отменено — создателю
/// ([`FromWorker::Error`]). Возврат `true` — не отменено.
pub(crate) fn report_in_worker<'s>(cx: &mut Scope<'s, '_>, scope: Gc<'s, WorkerScope>, r: &ErrorReport<'s>) -> bool {
    if scope.reporting.get() {
        return true;
    }
    let e = events::error_event(cx, r);
    scope.reporting.set(true);
    let not_canceled = events::dispatch(cx, Target::Scope(scope), e, None);
    scope.reporting.set(false);
    if not_canceled {
        scope.to_owner.send(FromWorker::Error(WorkerError {
            message: r.message.clone(),
            filename: r.filename.clone(),
            lineno: r.lineno,
            colno: r.colno,
        }));
    }
    not_canceled
}

impl WorkerGlobalScopeMethods<Dom> for WorkerScope {
    fn create_image_bitmap<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, image_bitmap: crate::bitmap::BitmapSource<'s>, options: untra_bindings::ImageBitmapOptions) -> Fallible<JsPromise<'s>> {
        let _ = this;
        crate::bitmap::create_image_bitmap(cx, image_bitmap, None, &options)
    }
    fn create_image_bitmap_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, image_bitmap: crate::bitmap::BitmapSource<'s>, sx: i32, sy: i32, sw: i32, sh: i32, options: untra_bindings::ImageBitmapOptions) -> Fallible<JsPromise<'s>> {
        let _ = this;
        crate::bitmap::create_image_bitmap(cx, image_bitmap, Some((sx, sy, sw, sh)), &options)
    }
    fn self_<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Gc<'s, WorkerScope> {
        this
    }
    fn location<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, WorkerLocation> {
        if let Some(l) = this.location.get(cx) {
            return l;
        }
        let l = Gc::new(cx, WorkerLocation { wrapper: WrapperSlot::new(), url: this.url.clone() });
        this.location.set(cx, Some(l));
        l
    }
    /// Тот же профиль, что у окна-создателя: значения совпадают по построению (ADR 043 п. 4).
    fn navigator<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Navigator>> {
        if let Some(n) = this.navigator.get(cx) {
            return Some(n);
        }
        let profile = this.profile.clone()?;
        let n = Navigator::new_worker(cx, profile, this.url.host().to_owned(), this.origin() == "null");
        this.navigator.set(cx, Some(n));
        Some(n)
    }
    /// Blink `WorkerGlobalScope::importScripts`: у модульного — `TypeError`; пустой список —
    /// ничего; URL разрешаются все до загрузки.
    fn import_scripts<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, urls: Vec<String>) -> Fallible<()> {
        if this.module {
            return Err(Error::Type("Module scripts don't support importScripts().".into()));
        }
        if urls.is_empty() {
            return Ok(());
        }
        let mut resolved = Vec::with_capacity(urls.len());
        for u in &urls {
            let url = Url::join(&this.url, u);
            if !url.is_valid() {
                return Err(Error::Dom { name: "SyntaxError", message: format!("The URL '{u}' is invalid.") });
            }
            resolved.push(url);
        }
        match &this.scripts {
            Some(s) => s.import_scripts(cx, &resolved),
            None => Ok(()),
        }
    }
    fn origin<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.origin()
    }
    fn is_secure_context<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        this.secure
    }
    /// Изоляции нет, как у окна создателя.
    fn cross_origin_isolated<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        false
    }
    fn fetch<'s>(
        _this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        input: RequestOrString<'s, Dom>,
        init: RequestInit<'s>,
    ) -> Fallible<JsPromise<'s>> {
        crate::global::fetch(cx, input, init)
    }
    fn set_timeout<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        handler: FunctionOrString<'s>,
        timeout: i32,
        arguments: Vec<JsValue<'s>>,
    ) -> Fallible<i32> {
        Ok(Global::Worker(this).set_timer(cx, handler, timeout, &arguments, false))
    }
    fn set_interval<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        handler: FunctionOrString<'s>,
        timeout: i32,
        arguments: Vec<JsValue<'s>>,
    ) -> Fallible<i32> {
        Ok(Global::Worker(this).set_timer(cx, handler, timeout, &arguments, true))
    }
    fn clear_timeout<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, handle: i32) {
        Global::Worker(this).clear_timer(cx, handle);
    }
    fn clear_interval<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, handle: i32) {
        Global::Worker(this).clear_timer(cx, handle);
    }
    fn btoa<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>, data: String) -> Fallible<String> {
        crate::global::btoa(&data)
    }
    fn atob<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>, data: String) -> Fallible<String> {
        crate::global::atob(&data)
    }
    fn structured_clone<'s>(
        _this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        value: JsValue<'s>,
        options: untra_bindings::StructuredSerializeOptions<'s>,
    ) -> Fallible<JsValue<'s>> {
        messaging::structured_clone(cx, value, &options.transfer)
    }
    fn report_error<'s>(_this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, e: JsValue<'s>) {
        event_loop::report_exception(cx, e);
    }
    fn performance<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Performance> {
        if let Some(p) = this.performance.get(cx) {
            return p;
        }
        let (origin, wall) = this.origins;
        let p = Performance::with_origins(cx, origin, wall);
        this.performance.set(cx, Some(p));
        p
    }
    fn indexed_db<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::idb::IdbFactory> {
        crate::idb::factory_for(cx, &this.indexed_db, this.origin())
    }
    fn caches<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, crate::cache_storage::CacheStorage>> {
        crate::cache_storage::of_worker(cx, this)
    }
    fn scheduler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::scheduler::Scheduler> {
        if let Some(s) = this.scheduler.get(cx) {
            return s;
        }
        let s = crate::scheduler::Scheduler::new(cx, None);
        this.scheduler.set(cx, Some(s));
        s
    }
    fn trusted_types<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::trusted_types::Factory> {
        if let Some(f) = this.trusted_types.get(cx) {
            return f;
        }
        let f = crate::trusted_types::Factory::for_worker(cx);
        this.trusted_types.set(cx, Some(f));
        f
    }
    fn crypto<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Crypto> {
        if let Some(c) = this.crypto.get(cx) {
            return c;
        }
        let c = Crypto::new(cx);
        this.crypto.set(cx, Some(c));
        c
    }
    fn queue_microtask<'s>(_this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, callback: JsFunction<'s>) {
        event_loop::queue_microtask(cx, callback);
    }
    fn event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<JsObject<'s>> {
        events::event_handler(cx, &this.listeners, name)
    }
    fn set_event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str, value: Option<JsObject<'s>>) {
        events::set_event_handler(cx, &this.listeners, name, value);
    }
}

impl DedicatedWorkerGlobalScopeMethods<Dom> for WorkerScope {
    fn name<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.name.clone()
    }
    fn post_message<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        message: JsValue<'s>,
        transfer: Vec<JsObject<'s>>,
    ) -> Fallible<()> {
        let data = messaging::serialize(cx, message, &transfer, None)?;
        this.to_owner.send(FromWorker::Message(data));
        Ok(())
    }
    fn post_message_2<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        message: JsValue<'s>,
        options: PostMessageOptions<'s>,
    ) -> Fallible<()> {
        let data = messaging::serialize(cx, message, &options.base.transfer, None)?;
        this.to_owner.send(FromWorker::Message(data));
        Ok(())
    }
    fn close<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) {
        this.closing.set(true);
        if let Some(s) = &this.scripts {
            s.close();
        }
    }
    fn event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<JsObject<'s>> {
        events::event_handler(cx, &this.listeners, name)
    }
    fn set_event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str, value: Option<JsObject<'s>>) {
        events::set_event_handler(cx, &this.listeners, name, value);
    }
}

impl EventTargetMethods<Dom> for WorkerScope {
    fn add_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<AddEventListenerOptionsOrBoolean<'s>>,
    ) {
        events::add_event_listener(cx, Target::Scope(this), type_, listener, options);
    }
    fn remove_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<BooleanOrEventListenerOptions>,
    ) {
        events::remove_event_listener(cx, Target::Scope(this), &type_, listener, options);
    }
    fn dispatch_event<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, event: Gc<'s, crate::Event>) -> Fallible<bool> {
        events::dispatch_event(cx, Target::Scope(this), event)
    }
}

// ---------- `WorkerLocation` ----------

/// HTML `WorkerLocation`: компоненты URL скрипта воркера, только чтение.
#[derive(Trace)]
pub struct WorkerLocation {
    wrapper: WrapperSlot,
    #[no_trace]
    url: Url,
}

impl Wrappable for WorkerLocation {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "WorkerLocation"
    }
}

impl WorkerLocationMethods<Dom> for WorkerLocation {
    fn href<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.url.as_str().to_owned()
    }
    fn origin<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        address::url_origin(&this.url)
    }
    fn protocol<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        url_utils::protocol(&this.url)
    }
    fn host<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        address::host(&this.url)
    }
    fn hostname<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        url_utils::hostname(&this.url)
    }
    fn port<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        url_utils::port(&this.url)
    }
    fn pathname<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        url_utils::pathname(&this.url)
    }
    fn search<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        url_utils::search(&this.url)
    }
    fn hash<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        url_utils::hash(&this.url)
    }
}

/// Создатель воркера: окно или глобальный объект воркера (вложенный воркер).
impl<'s> Global<'s> {
    /// Глобальный объект текущего контекста.
    pub(crate) fn current(cx: &mut Scope<'s, '_>) -> Option<Global<'s>> {
        if let Some(s) = current_scope(cx) {
            return Some(Global::Worker(s));
        }
        crate::node::current_window(cx).map(Global::Window)
    }

    /// Базовый URL разрешения (`CompleteURL`): у окна — базовый URL документа, у воркера — его URL.
    pub(crate) fn base_url(self, cx: &mut Scope<'s, '_>) -> Url {
        match self {
            Global::Window(w) => Window::base_url(w, cx),
            Global::Worker(s) => s.url.clone(),
        }
    }

    /// Адрес клиента запроса скрипта воркера: у окна — источник реферера его документа
    /// ([`Window::outgoing_referrer`]), у воркера — его URL.
    fn request_url(self, cx: &mut Scope<'s, '_>) -> String {
        match self {
            Global::Window(w) => {
                Window::outgoing_referrer(w, cx).map_or_else(|| crate::node::ABOUT_BLANK.to_string(), String::from)
            }
            Global::Worker(s) => s.url.as_str().to_string(),
        }
    }

    /// Сериализация происхождения; непрозрачное — `null`. У воркера — [`WorkerScope::origin`]
    /// (один источник с `self.origin`).
    fn origin_text(self, cx: &mut Scope<'s, '_>) -> String {
        match self {
            Global::Window(w) => w.origin_text(cx),
            Global::Worker(s) => s.origin(),
        }
    }

    fn secure(self, cx: &mut Scope<'s, '_>) -> bool {
        match self {
            Global::Window(w) => w.secure_context(cx),
            Global::Worker(s) => s.secure,
        }
    }

    pub(crate) fn profile(self) -> Option<Arc<Profile>> {
        match self {
            Global::Window(w) => w.profile().cloned(),
            Global::Worker(s) => s.profile.clone(),
        }
    }

    fn keep_worker(self, cx: &mut Scope<'s, '_>, w: Gc<'s, Worker>) {
        match self {
            Global::Window(owner) => Window::ensure_activity(owner, cx).workers.push(cx, w),
            Global::Worker(s) => s.workers.push(cx, w),
        }
    }

    fn forget_worker(self, cx: &mut Scope<'s, '_>, w: Gc<'s, Worker>) {
        let drop_from = |list: &MemberVec<Worker>, cx: &mut Scope<'s, '_>| {
            if let Some(i) = (0..list.len(cx)).find(|&i| list.get(cx, i).is_some_and(|x| Gc::ptr_eq(x, w))) {
                list.remove(cx, i);
            }
        };
        match self {
            Global::Window(owner) => {
                if let Some(held) = owner.activity(cx) {
                    drop_from(&held.workers, cx);
                }
            }
            Global::Worker(s) => drop_from(&s.workers, cx),
        }
    }

}
