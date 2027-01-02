//! Окно: глобальный объект контекста страницы или вложенного кадра (ADR 036).

use crate::events::{self, Event, Listeners, Target};
use crate::screen::ScreenKind;
use crate::{
    BarProp, Crypto, Dom, History, Location, Navigator, Node, Performance, Screen, VisualViewport,
    address,
};
use std::sync::Arc;
use std::time::Duration;
use untra_bindings::{
    AddEventListenerOptionsOrBoolean, BooleanOrEventListenerOptions, EventTargetMethods,
    FunctionOrString, RequestInit, RequestOrString, WindowMethods, WindowPropertiesMethods,
};
use crate::global::Global;
use untra_js::event_loop::{self, Timers};
use untra_js::{
    Fallible, Gc, GcCell, JsFunction, JsObject, JsPromise, JsValue, Member, MemberVec, Scope, Trace,
    Wrappable, WrapperSlot,
};
use untra_profile::Profile;
use untra_url::Url;

/// Ход рассылки `load` документа окна (Blink `LoadEventProgress`: `kLoadEventNotRun`,
/// `kLoadEventInProgress`, `kLoadEventCompleted`).
pub(crate) const LOAD_NOT_RUN: u8 = 0;
pub(crate) const LOAD_IN_PROGRESS: u8 = 1;
pub(crate) const LOAD_COMPLETED: u8 = 2;

/// Окно: глобальный объект контекста страницы — верхнего уровня или кадра.
#[derive(Trace)]
pub struct Window {
    wrapper: WrapperSlot,
    document: Member<Node>,
    pub(crate) listeners: Listeners,
    /// Имя навигируемого (`window.name`).
    name: GcCell<String>,
    /// Таймеры окна (HTML «map of active timers»); создаются первым
    /// `setTimeout`/`setInterval`. Цикл событий держит их слабо.
    timers: Member<Timers>,
    /// Колбэки `requestAnimationFrame` и события кадра документа окна
    /// ([`crate::rendering`]); создаются первым обращением, новый документ — заново.
    animation_frames: Member<crate::rendering::AnimationFrames>,
    /// Элементы `:hover` и `:active` ([`crate::user_state`]); создаются первым событием мыши.
    pub(crate) user_targets: Member<crate::user_state::UserTargets>,
    /// Колбэки `requestIdleCallback` ([`crate::idle`]); создаются первой постановкой.
    idle_tasks: Member<crate::idle::IdleTasks>,
    /// Сопоставитель медиа-запросов документа окна ([`crate::match_media`]): создаётся первым
    /// `matchMedia`, снимается с контекстом.
    media_matcher: Member<crate::match_media::MediaQueryMatcher>,
    /// Объекты, которые окно держит живыми ([`WindowActivity`]); создаётся первым из них.
    activity: Member<WindowActivity>,
    /// `document.fonts` документа окна ([`crate::font_face_set`]): создаётся первым обращением.
    font_face_set: Member<crate::font_face_set::FontFaceSet>,
    /// HTML «current event» (`window.event`).
    current_event: Member<Event>,
    /// Начало навигации по часам цикла событий (`Event.timeStamp`); новый документ в
    /// переиспользованном окне кадра — новое начало.
    #[no_trace]
    time_origin: GcCell<Duration>,
    /// HTML «in error reporting mode».
    error_reporting: GcCell<bool>,
    /// Очередь наблюдателей мутаций и слотов ([`crate::mutation::MutationQueue`]); создаётся
    /// первой постановкой.
    pub(crate) mutation_queue: Member<crate::mutation::MutationQueue>,
    /// Ход кадра дерева окна (только у корня дерева кадров; [`crate::rendering::order`]).
    #[no_trace]
    pub(crate) serving: GcCell<crate::rendering::Serving>,
    /// Ход рассылки `load` документа окна (Blink `Document::load_event_progress_`): [`LOAD_NOT_RUN`],
    /// [`LOAD_IN_PROGRESS`], [`LOAD_COMPLETED`].
    load_progress: GcCell<u8>,
    /// HTML «document's URL» документа окна, разобранный (заменяется целиком): чтения его не
    /// разбирают — адрес `data:` бывает в мегабайты; меняет только навигация к фрагменту — схема, хост, порт и
    /// путь те же, поэтому происхождение и безопасность контекста (по URL создания)
    /// выводятся из нынешнего URL.
    #[no_trace]
    url: GcCell<Arc<Url>>,
    /// Объект `Location` окна (один; создаётся первым обращением).
    location: Member<Location>,
    /// Профиль устройства: `navigator`, `screen`, размеры и положение окна. Нет —
    /// эти члены ведут себя как заглушки.
    #[no_trace]
    profile: Option<Arc<Profile>>,
    /// Касание обнаружимо ([`crate::emulation::touch_detection`] при создании окна).
    touch_detection: bool,
    /// `navigator` (он же `clientInformation`): один на окно, создаётся первым обращением.
    navigator: Member<Navigator>,
    /// `screen`: один на окно, создаётся первым обращением.
    screen: Member<Screen>,
    /// Начало навигации по системным часам хоста (`performance.timeOrigin`), мс от
    /// эпохи Unix, огрублено до 100 мкс.
    #[no_trace]
    wall_origin: GcCell<f64>,
    /// Панели и `window.status` ([`WindowBars`]); создаётся первым обращением к панели или
    /// записью `status`.
    bars: Member<WindowBars>,
    /// `history`, `performance`, `crypto`, `visualViewport` — по одному на окно,
    /// создаются первым обращением (`history` — и первой навигацией к фрагменту).
    history: Member<History>,
    /// `cookieStore`: первым обращением.
    script_cookies: Member<crate::cookie_store::CookieStore>,
    pub(crate) performance: Member<Performance>,
    crypto: Member<Crypto>,
    pub(crate) idb: Member<crate::idb::IdbFactory>,
    /// Web Storage окна ([`WindowStorage`]): создаётся загрузкой с пространствами имён
    /// страницы ([`crate::set_storage`]) или первым обращением к `localStorage`/`sessionStorage`.
    storage: Member<WindowStorage>,
    visual_viewport: Member<VisualViewport>,
    style_media: Member<crate::StyleMedia>,
    /// Редкие объекты окна ([`WindowExtras`]); создаётся первым обращением к одному из них.
    extras: Member<WindowExtras>,
    /// `customElements` (создаётся первым обращением).
    pub(crate) custom_elements: Member<crate::custom_elements::CustomElementRegistry>,
    /// Данные загрузки ([`LoadData`]): одним объектом вне кучи cppgc, чтобы окно пустой
    /// страницы не росло.
    #[no_trace]
    load: std::sync::OnceLock<Box<LoadData>>,
    /// Кадровое состояние ([`WindowFrames`]): у окна кадра — с создания, у верхнего уровня —
    /// с первого дочернего кадра.
    frame: Member<WindowFrames>,
    /// `trustedTypes` (Blink `GetTrustedTypesForWorld`): создаётся первым обращением.
    trusted_types: Member<crate::trusted_types::Factory>,
    /// `scheduler` (создаётся первым обращением).
    scheduler: Member<crate::scheduler::Scheduler>,
}

/// Хранилище cookies документа (ADR 029; не задано — у документа нет cookies) и кодировка с
/// типом документа из данных загрузки (`characterSet`, `contentType`).
#[derive(Default)]
struct LoadData {
    cookies: std::sync::OnceLock<Arc<dyn crate::CookieStore>>,
    load_info: std::cell::RefCell<Option<(String, String)>>,
    /// Запрошенные подресурсы окна (ключи `subresources::claim_subresource`).
    /// Их состояние (`subresources::Entry`).
    requested: std::cell::RefCell<std::collections::HashMap<String, crate::subresources::Entry>>,
    /// Задачи событий `load`/`error` подресурсов в очереди: задерживают `load` окна.
    posted: std::cell::Cell<u32>,
    /// Тела и декодированные изображения ресурсов окна ([`crate::paint_images`]).
    images: std::cell::RefCell<std::collections::HashMap<String, crate::paint_images::Stored>>,
    /// Разобранные таблицы стилей ресурсов окна ([`crate::sheets::Store`]).
    sheets: std::cell::RefCell<crate::sheets::Store>,
    /// Грани `@font-face` документа и шрифты окна ([`crate::fonts::Registry`]).
    fonts: std::cell::RefCell<crate::fonts::Registry>,
    /// Какие элементы документа внутри контейнеров размера ([`crate::size_container`]).
    size_containers: std::cell::Cell<crate::size_container::Memo>,
    /// Число правок документа, меняющих картинку ([`crate::rendering::decided`]).
    visible_edits: std::cell::Cell<u64>,
    /// Blink `WebFrameWidgetImpl::suppress_next_keypress_event_`: `rawKeyDown` отменён или
    /// обработан — следующий `char` без `keypress` ([`crate::keyboard`]).
    suppress_keypress: std::cell::Cell<bool>,
    /// Конец активации пользователя по часам цикла событий ([`crate::user_activation`]).
    activation: std::cell::Cell<Option<Duration>>,
    /// HTML «sticky activation» (Blink `UserActivationState::HasBeenActive`): окно было
    /// активировано; гашение её не снимает.
    sticky_activation: std::cell::Cell<bool>,
    /// Состояние ввода для `:active` и `:focus-visible` ([`crate::user_state`]).
    user_input: std::cell::Cell<crate::user_state::UserInput>,
    /// Отметки навигации документа (Blink `DocumentTiming`, `DocumentLoadTiming`): данные
    /// `performance.timing` и записи навигации.
    nav_timing: crate::navigation_timing::Record,
    /// Обновление документа по `refresh` ([`crate::refresh`], Blink `HttpRefreshScheduler`).
    refresh: std::cell::RefCell<crate::refresh::Scheduler>,
}

/// Объекты, которые окно держит живыми, пока у них есть работа (Blink — наблюдатели контекста и
/// `HasPendingActivity`): отдельный объект, чтобы окно страницы без них не росло. Чтение и обход
/// его не создают ([`Window::activity`]).
#[derive(Trace)]
pub(crate) struct WindowActivity {
    /// `PermissionStatus` окна ([`crate::permission_overrides`]): держатся до конца контекста.
    pub(crate) permission_statuses: MemberVec<crate::event_target::EventTargetImpl>,
    /// Открытые `EventSource` окна (Blink: держатся, пока есть соединение; снимаются при `close()`
    /// и с контекстом, [`crate::event_source::context_destroyed`]).
    pub(crate) event_sources: MemberVec<crate::event_source::EventSource>,
    /// `WebSocket` окна с живым каналом ([`crate::websocket::context_destroyed`]).
    pub(crate) websockets: MemberVec<crate::websocket::WebSocket>,
    /// Живые воркеры окна (Blink `HasPendingActivity`): объект `Worker` не собирается, пока
    /// воркер работает.
    pub(crate) workers: MemberVec<crate::worker::Worker>,
}

/// Панели окна (`locationbar`, `menubar`, `personalbar`, `scrollbars`, `statusbar`, `toolbar`) —
/// по объекту на панель, создаются первым обращением — и текст строки состояния.
#[derive(Trace)]
struct WindowBars {
    bars: [Member<BarProp>; 6],
    /// `window.status`.
    status: GcCell<String>,
}

/// `crashReport`, `caches` и состояние `navigator.serviceWorker`: отдельный объект, чтобы окно
/// страницы без них не росло.
#[derive(Trace)]
pub(crate) struct WindowExtras {
    crash_report: Member<crate::CrashReportContext>,
    pub(crate) service_worker: Member<crate::service_worker::State>,
    pub(crate) cache_storage: Member<crate::cache_storage::CacheStorage>,
    /// Соль документа для `groupId` ([`crate::media_devices`]).
    #[no_trace]
    pub(crate) media_salt: std::cell::RefCell<Option<String>>,
}

/// Вложенные кадры окна (ADR 036): отдельный объект, чтобы окно страницы без кадров не росло.
#[derive(Trace)]
pub(crate) struct WindowFrames {
    /// Окно-родитель, элемент-владелец (`frameElement`) и дочерние кадры в порядке создания
    /// (как дерево кадров Blink). У верхнего уровня родителя и владельца нет.
    pub(crate) parent: Member<Window>,
    pub(crate) frame_element: Member<Node>,
    pub(crate) children: MemberVec<Window>,
    /// Ввод ([`crate::pointer`]): владельцы дочерних кадров — захватившего мышь нажатием (Blink
    /// `EventHandler::capturing_subframe_element_`) и получившего последнее движение
    /// (`last_mouse_move_event_subframe_`).
    pub(crate) capturing: Member<Node>,
    pub(crate) mouse_frame: Member<Node>,
    /// У окна верхнего уровня — владелец кадра в фокусе страницы ([`crate::focus`], Blink
    /// `FocusController::focused_frame_`); нет — в фокусе главный кадр или (`focus_lost`) никакой.
    pub(crate) focused_frame: Member<Node>,
    pub(crate) focus_lost: GcCell<bool>,
    /// Идёт смена кадра в фокусе (Blink `is_changing_focused_frame_`).
    pub(crate) focus_changing: GcCell<bool>,
    /// Кадр снят с документа родителя (`closed`).
    pub(crate) closed: GcCell<bool>,
    /// Ход выгрузки документа кадра при снятии ([`crate::frames`]): 0 — нет, 1 — `pagehide`,
    /// 2 — дальше (документ скрыт).
    pub(crate) unload: GcCell<u8>,
    /// Унаследованное у создателя `about:blank`-кадра (ADR 036 п. 5).
    #[no_trace]
    creator: Option<Creator>,
    /// Документ владельца был защищён, когда кадр получил этот документ ([`Window::secure_context`]).
    secure_ancestors: bool,
    /// Политика возможности `unload` документа окна ([`crate::permissions_policy`]): у кадра —
    /// с создания, у верхнего уровня — при объявлении заголовком; нет — включена по
    /// наследованию, без объявления.
    #[no_trace]
    pub(crate) policy: std::cell::OnceCell<crate::permissions_policy::Policy>,
    /// Документ окна — начальный пустой (Blink `Document::IsInitialEmptyDocument`): кадр
    /// `about:blank` с создания, до фиксации навигации или `document.open()`.
    pub(crate) initial: GcCell<bool>,
    /// Кадр грузится (Blink `Frame::IsLoading`): с начала навигации ([`crate::FrameHost::navigate`])
    /// или фиксации документа до `load` его окна или отмены.
    pub(crate) loading: GcCell<bool>,
    /// Кадр `about:blank`: документ зафиксирован синхронно при вставке и `load` разослан (Blink:
    /// уже не `Document::IsInitialEmptyDocument`) — `javascript:` URL `load` не повторяет.
    pub(crate) blank: GcCell<bool>,
    /// Загрузка документа объявлена законченной (Blink `DocumentLoader::SentDidFinishLoad`);
    /// `document.open` не сбрасывает.
    pub(crate) finished: GcCell<bool>,
    /// `load` окна отложен до конца загрузки кадров-потомков (Blink `AllDescendantsAreComplete`).
    pub(crate) load_pending: GcCell<bool>,
    /// Номер последней отправки формы в это окно (Blink `form_submit_navigation_task_version_`):
    /// задача навигации более ранней отправки не исполняется.
    pub(crate) form_task: GcCell<u64>,
    /// Флаги песочницы документа окна ([`crate::frames`]): с создания кадра или фиксации
    /// навигации; у верхнего уровня — нет.
    #[no_trace]
    pub(crate) sandbox: std::cell::Cell<Sandbox>,
    /// Размер вида кадра ([`crate::frame_view`]).
    #[no_trace]
    pub(crate) view: std::cell::Cell<crate::frame_view::View>,
    /// Раскладка документа окна, по которой обновлены виды его кадров: счётчик и печать.
    #[no_trace]
    pub(crate) laid_out: std::cell::Cell<(u64, bool)>,
    /// Зависят ли таблицы документа от размера окна — для номера их набора (`DocStyles::sheet_set`).
    #[no_trace]
    pub(crate) viewport_media: std::cell::RefCell<Option<(u64, crate::frame_view::SheetsUse)>>,
    /// Политики CSP документа окна ([`crate::csp`], ADR 106).
    #[no_trace]
    pub(crate) csp: std::cell::RefCell<Vec<std::sync::Arc<crate::csp::Policy>>>,
}

/// Флаги песочницы документа кадра (HTML «sandboxing flag set», Blink `WebSandboxFlags`), что
/// нужны отправке формы и проверке навигации: `true` — действие запрещено.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(crate) struct Sandbox {
    /// `kNavigation`: атрибут `sandbox` есть.
    pub(crate) navigation: bool,
    /// `kForms`: нет `allow-forms`.
    pub(crate) forms: bool,
    /// `kTopNavigation`: нет `allow-top-navigation`.
    pub(crate) top_navigation: bool,
    /// `kTopNavigationByUserActivation`: нет `allow-top-navigation-by-user-activation`.
    pub(crate) top_navigation_by_user_activation: bool,
    /// `kPopups`: нет `allow-popups`.
    pub(crate) popups: bool,
    /// `kDocumentDomain`: атрибут `sandbox` есть (снимающей лексемы нет).
    pub(crate) document_domain: bool,
    /// `kAutomaticFeatures`: нет `allow-scripts` (`meta` `refresh` не исполняется).
    pub(crate) automatic_features: bool,
    /// `kStorageAccessByUserActivation`: нет `allow-storage-access-by-user-activation`.
    pub(crate) storage_access: bool,
    /// `kOrigin`: нет `allow-same-origin`.
    pub(crate) origin: bool,
    /// `kDownloads`: нет `allow-downloads`.
    pub(crate) downloads: bool,
}

impl Sandbox {
    /// Флаги по значению атрибута `sandbox` (Blink `ParseWebSandboxPolicy`: лексемы через
    /// пробелы HTML, ASCII без учёта регистра); атрибута нет — без запретов.
    pub(crate) fn parse(attr: Option<&str>) -> Sandbox {
        let Some(v) = attr else { return Sandbox::default() };
        let has = |name: &str| v.split(|c: char| c.is_ascii_whitespace()).any(|t| t.eq_ignore_ascii_case(name));
        Sandbox {
            navigation: true,
            forms: !has("allow-forms"),
            top_navigation: !has("allow-top-navigation"),
            top_navigation_by_user_activation: !has("allow-top-navigation-by-user-activation"),
            popups: !has("allow-popups"),
            document_domain: true,
            automatic_features: !has("allow-scripts"),
            storage_access: !has("allow-storage-access-by-user-activation"),
            origin: !has("allow-same-origin"),
            downloads: !has("allow-downloads"),
        }
    }

    /// Объединение запретов (HTML «determine the creation sandboxing flags»: флаги владельца и
    /// документа родителя).
    pub(crate) fn union(self, o: Sandbox) -> Sandbox {
        Sandbox {
            navigation: self.navigation || o.navigation,
            forms: self.forms || o.forms,
            top_navigation: self.top_navigation || o.top_navigation,
            top_navigation_by_user_activation: self.top_navigation_by_user_activation || o.top_navigation_by_user_activation,
            popups: self.popups || o.popups,
            document_domain: self.document_domain || o.document_domain,
            automatic_features: self.automatic_features || o.automatic_features,
            storage_access: self.storage_access || o.storage_access,
            origin: self.origin || o.origin,
            downloads: self.downloads || o.downloads,
        }
    }
}

/// HTML «creator»: что `about:blank`-кадр берёт у документа-создателя при создании —
/// URL происхождения (`origin`, безопасность, cookies, хранилища), «fallback base URL» и
/// `referrer` (URL документа создателя). У документа кадра по навигации — его URL и
/// `referrer` загрузки ([`Window::frame_creator`]).
pub(crate) struct Creator {
    pub(crate) origin: Arc<Url>,
    /// [`Window::cookie_url`]: в отличие от `origin`, не следует за `pushState` создателя.
    cookie: Arc<Url>,
    /// Непрозрачное происхождение (`sandbox` без `allow-same-origin`, ADR 036 п. 7): номер —
    /// его тождество; `origin` тогда — URL-предшественник (безопасность контекста).
    pub(crate) opaque: Option<u64>,
    /// «About base URL»: у документа по навигации его нет — база по текущему URL.
    pub(crate) base: Option<Arc<Url>>,
    pub(crate) referrer: Box<str>,
}

thread_local! {
    /// Число созданных на потоке [`WindowFrames`] ([`window_frames_for_testing`]).
    static FRAMES_CREATED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Число кадровых состояний окон ([`WindowFrames`]), созданных на потоке: у окна страницы без
/// кадров и без политик CSP его нет.
pub fn window_frames_for_testing() -> u64 {
    FRAMES_CREATED.get()
}

impl WindowFrames {
    fn alloc<'s>(
        cx: &mut Scope<'s, '_>,
        creator: Option<Creator>,
        policy: std::cell::OnceCell<crate::permissions_policy::Policy>,
        secure_ancestors: bool,
    ) -> Gc<'s, WindowFrames> {
        FRAMES_CREATED.set(FRAMES_CREATED.get() + 1);
        Gc::new(
            cx,
            WindowFrames {
                parent: Member::empty(),
                frame_element: Member::empty(),
                children: MemberVec::new(),
                capturing: Member::empty(),
                mouse_frame: Member::empty(),
                focused_frame: Member::empty(),
                focus_lost: GcCell::new(false),
                focus_changing: GcCell::new(false),
                closed: GcCell::new(false),
                unload: GcCell::new(0),
                creator,
                secure_ancestors,
                policy,
                initial: GcCell::new(false),
                loading: GcCell::new(false),
                blank: GcCell::new(false),
                finished: GcCell::new(false),
                load_pending: GcCell::new(false),
                form_task: GcCell::new(0),
                sandbox: std::cell::Cell::new(Sandbox::default()),
                view: Default::default(),
                laid_out: Default::default(),
                viewport_media: Default::default(),
                csp: Default::default(),
            },
        )
    }

    /// Состояние окна кадра `owner` в окне `parent` с происхождением `creator`: политика
    /// `unload` — по атрибуту `allow` владельца сейчас.
    fn of_frame<'s>(
        cx: &mut Scope<'s, '_>,
        parent: Gc<'s, Window>,
        owner: Gc<'s, Node>,
        creator: Creator,
        sandboxed: bool,
    ) -> Gc<'s, WindowFrames> {
        let origin = creator.origin.clone();
        let policy = crate::permissions_policy::frame_policy(cx, parent, owner, &origin, creator.opaque, sandboxed);
        let secure = parent.secure_context(cx);
        let f = WindowFrames::alloc(cx, Some(creator), std::cell::OnceCell::from(policy), secure);
        f.parent.set(cx, Some(parent));
        f.frame_element.set(cx, Some(owner));
        f
    }
}

impl Creator {
    /// Унаследованное у документа окна `parent` (`about:blank`, `about:srcdoc`).
    fn inherit<'s>(cx: &mut Scope<'s, '_>, parent: Gc<'s, Window>, sandboxed: bool) -> Creator {
        Creator {
            opaque: if sandboxed { Some(next_opaque()) } else { parent.opaque(cx) },
            origin: parent.origin_shared(cx),
            cookie: Arc::new(parent.cookie_url(cx)),
            base: Some(Window::base_shared(parent, cx)),
            referrer: parent.url.with(cx, |u| u.as_str().into()),
        }
    }
}

/// Новое непрозрачное происхождение (номер — его тождество).
pub(crate) fn next_opaque() -> u64 {
    static NEXT_OPAQUE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT_OPAQUE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Начало навигации: по часам цикла событий и по системным часам хоста (мс от эпохи Unix,
/// огрублено). Системные часы — текущее время, а не свойство устройства: не из профиля
/// (HR Time «time origin» — момент начала навигации).
pub(crate) fn origins(cx: &mut Scope<'_, '_>) -> (Duration, f64) {
    let since_epoch = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    (event_loop::now(cx), crate::performance::coarsen(since_epoch))
}

/// Web Storage окна (дополнение `DOMWindowStorage` Blink): объекты `localStorage` и
/// `sessionStorage` и пространства имён, из которых берутся их области, — `localStorage`
/// сессии (профиля) и `sessionStorage` вкладки. Отдельный объект, чтобы окно без обращений
/// к хранилищу не росло.
#[derive(Trace)]
pub(crate) struct WindowStorage {
    local: Member<untra_web::Storage>,
    session: Member<untra_web::Storage>,
    #[no_trace]
    spaces: (untra_web::StorageNamespace, untra_web::StorageNamespace),
}

impl Window {
    /// Окно документа с URL `url` (без навигации — `about:blank`).
    pub fn new<'s>(
        cx: &mut Scope<'s, '_>,
        document: Gc<'s, Node>,
        url: url::Url,
        profile: Option<Arc<Profile>>,
    ) -> Gc<'s, Window> {
        Self::with_url(cx, document, address::from_boundary(&url), profile)
    }

    pub(crate) fn with_url<'s>(
        cx: &mut Scope<'s, '_>,
        document: Gc<'s, Node>,
        url: Url,
        profile: Option<Arc<Profile>>,
    ) -> Gc<'s, Window> {
        let url = Arc::new(url);
        let (time_origin, wall_origin) = origins(cx);
        let touch_detection = crate::emulation::touch_detection_now(profile.as_deref());
        let w = Gc::new(
            cx,
            Window {
                wrapper: WrapperSlot::new(),
                document: Member::empty(),
                listeners: MemberVec::new(),
                name: GcCell::new(String::new()),
                timers: Member::empty(),
                animation_frames: Member::empty(),
                user_targets: Member::empty(),
                idle_tasks: Member::empty(),
                media_matcher: Member::empty(),
                activity: Member::empty(),
                font_face_set: Member::empty(),
                trusted_types: Member::empty(),
                scheduler: Member::empty(),
                current_event: Member::empty(),
                time_origin: GcCell::new(time_origin),
                error_reporting: GcCell::new(false),
                load_progress: GcCell::new(LOAD_NOT_RUN),
                mutation_queue: Member::empty(),
                serving: GcCell::new(crate::rendering::Serving::No),
                url: GcCell::new(url.clone()),
                location: Member::empty(),
                profile,
                touch_detection,
                navigator: Member::empty(),
                screen: Member::empty(),
                wall_origin: GcCell::new(wall_origin),
                bars: Member::empty(),
                history: Member::empty(),
                script_cookies: Member::empty(),
                performance: Member::empty(),
                crypto: Member::empty(),
                idb: Member::empty(),
                storage: Member::empty(),
                visual_viewport: Member::empty(),
                style_media: Member::empty(),
                extras: Member::empty(),
                custom_elements: Member::empty(),
                load: std::sync::OnceLock::new(),
                frame: Member::empty(),
            },
        );
        w.document.set(cx, Some(document));
        document.window.set(cx, Some(w));
        w.nav_timing().reset(url.as_str(), time_origin);
        w
    }

    /// Окно `about:blank`-кадра элемента `owner` в документе окна `parent` (ADR 036): профиль,
    /// cookies, хранилища и данные загрузки — родителя; происхождение, базовый URL и
    /// `referrer` — создателя; `sandboxed` — своё непрозрачное происхождение (иначе — создателя,
    /// в том числе непрозрачное); имя окна — атрибут `name` владельца.
    pub(crate) fn new_frame<'s>(
        cx: &mut Scope<'s, '_>,
        document: Gc<'s, Node>,
        parent: Gc<'s, Window>,
        owner: Gc<'s, Node>,
        sandboxed: bool,
    ) -> Gc<'s, Window> {
        let url = Url::parse(crate::node::ABOUT_BLANK);
        let creator = Creator::inherit(cx, parent, sandboxed);
        let w = Window::frame_window(cx, document, parent, owner, url, creator, sandboxed);
        // `about:blank`: тип всегда `text/html`, кодировка — создателя.
        if let Some((charset, _)) = parent.load_info() {
            w.load_info_set((charset, "text/html".to_string()));
        }
        if let Some(name) = owner.attribute(cx, "name") {
            w.name.set(cx, name);
        }
        // Blink `FrameLoader::Init`: `load` начального документа не ждут (`CancelParsing`), загрузка
        // объявлена законченной (`SetSentDidFinishLoad`).
        let f = w.frames_state(cx).expect("окно кадра");
        f.initial.set(cx, true);
        f.finished.set(cx, true);
        w.load_progress.set(cx, LOAD_COMPLETED);
        w
    }

    /// Окно кадра элемента `owner` в окне `parent` для документа `document` с URL `url`:
    /// профиль, cookies и хранилища — родителя; происхождение — `creator`.
    fn frame_window<'s>(
        cx: &mut Scope<'s, '_>,
        document: Gc<'s, Node>,
        parent: Gc<'s, Window>,
        owner: Gc<'s, Node>,
        url: Url,
        creator: Creator,
        sandboxed: bool,
    ) -> Gc<'s, Window> {
        let w = Window::with_url(cx, document, url, parent.profile.clone());
        if let Some(c) = parent.cookie_store() {
            let c = c.in_frame(parent.origins_to_top(cx)).unwrap_or_else(|| c.clone());
            let _ = w.cookies_set(c);
        }
        if let Some(ws) = parent.storage.get(cx) {
            let spaces = ws.spaces.clone();
            Window::storage_set(w, cx, spaces.0, spaces.1);
        }
        let frames = WindowFrames::of_frame(cx, parent, owner, creator, sandboxed);
        w.frame.set(cx, Some(frames));
        w
    }

    /// Происхождение, базовый URL и `referrer` документа кадра `owner` окна `parent` с URL
    /// `url` (HTML «determining the origin»): `about:blank` и `about:srcdoc` — создателя
    /// (родителя), иначе — URL (непрозрачное у схем без кортежа); `sandboxed` — своё
    /// непрозрачное. `referrer` — `document.referrer` документа.
    pub(crate) fn frame_creator<'s>(
        cx: &mut Scope<'s, '_>,
        parent: Gc<'s, Window>,
        url: &Url,
        referrer: &str,
        sandboxed: bool,
    ) -> Creator {
        if url.protocol() == "about" && matches!(url.path(), "blank" | "srcdoc") && url.host().is_empty() {
            return Creator { referrer: referrer.into(), ..Creator::inherit(cx, parent, sandboxed) };
        }
        let opaque_scheme = untra_url::Origin::from_url(url).is_opaque() && url.protocol() != "file";
        let url = Arc::new(url.clone());
        Creator {
            origin: url.clone(),
            cookie: url,
            opaque: (sandboxed || opaque_scheme).then(next_opaque),
            base: None,
            referrer: referrer.into(),
        }
    }

    /// Blink `ShouldReuseDOMWindow`: документ окна — начальный пустой, и его происхождение
    /// то же, что у нового (`creator`).
    pub(crate) fn reusable_for(&self, cx: &mut Scope<'_, '_>, creator: &Creator) -> bool {
        if !self.frame.get(cx).is_some_and(|f| f.initial.get(cx)) {
            return false;
        }
        match (self.opaque(cx), creator.opaque) {
            (None, None) => {
                address::document_origin(&self.origin_shared(cx)) == address::document_origin(&creator.origin)
            }
            (a, b) => a == b,
        }
    }

    /// Новый документ в этом окне кадра (Blink `LocalDOMWindow::ClearForReuse` +
    /// `InstallNewDocument`): слушатели, таймеры, имя и объекты окна остаются; прежний
    /// документ без окна; URL — заменой записи истории; `performance` — прежний объект с
    /// прежним началом (Blink `WindowPerformance::ClearForWindowReuse`), без него — новое
    /// начало навигации.
    pub(crate) fn reuse<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        document: Gc<'s, Node>,
        url: Url,
        creator: Creator,
        sandboxed: bool,
        info: (String, String),
    ) {
        let old = this.document(cx);
        crate::refresh::document_replaced(cx, this);
        crate::match_media::document_replaced(cx, this);
        // Blink: кодировка — своя у документа; ушедший документ сохраняет её без окна.
        let enc = this.encoding();
        old.ensure_rare(cx).encoding.set(cx, Some(enc));
        old.window.set(cx, None);
        crate::cssom_sheets::context_lost();
        this.document.set(cx, Some(document));
        crate::user_state::document_replaced(cx, this);
        document.window.set(cx, Some(this));
        // `media_device_id_salt_base_` Chrome меняет при каждой смене документа кадра.
        if let Some(e) = this.extras.get(cx) {
            e.media_salt.take();
        }
        let old_frames = this.frame.get(cx).expect("окно кадра");
        let parent = old_frames.parent.get(cx).expect("родитель кадра");
        let owner = old_frames.frame_element.get(cx).expect("владелец кадра");
        let frames = WindowFrames::of_frame(cx, parent, owner, creator, sandboxed);
        let loading = old_frames.loading.get(cx);
        frames.loading.set(cx, loading);
        this.frame.set(cx, Some(frames));
        match this.history.get(cx) {
            Some(h) => {
                History::update(h, cx, url, None, crate::history::Handling::Replace);
                crate::navigation::document_replaced(cx, h);
            }
            None => this.set_url(cx, url),
        }
        this.load_progress.set(cx, LOAD_NOT_RUN);
        // Список колбэков и события кадра — у документа (Blink `Document::GetScriptedAnimationController`).
        this.animation_frames.set(cx, None);
        if this.performance.get(cx).is_none() {
            let (t, wall) = origins(cx);
            this.time_origin.set(cx, t);
            this.wall_origin.set(cx, wall);
        }
        let now = untra_js::event_loop::now(cx);
        this.nav_timing().reset(this.url(cx).as_str(), now);
        if let Some(p) = this.performance.get(cx) {
            Performance::reset_navigation(p, cx);
        }
        this.load_info_set(info);
    }

    /// Новое окно кадра `old` для документа `document` (Blink `DocumentLoader::InitializeWindow`
    /// без переиспользования): имя навигируемого — прежнее.
    pub(crate) fn successor<'s>(
        old: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        document: Gc<'s, Node>,
        url: Url,
        creator: Creator,
        sandboxed: bool,
        info: (String, String),
    ) -> Option<Gc<'s, Window>> {
        let f = old.frame.get(cx)?;
        let parent = f.parent.get(cx)?;
        let owner = f.frame_element.get(cx)?;
        let w = Window::frame_window(cx, document, parent, owner, url, creator, sandboxed);
        let name = old.name.with(cx, |n| n.clone());
        w.name.set(cx, name);
        let loading = f.loading.get(cx);
        w.frames_state(cx).expect("окно кадра").loading.set(cx, loading);
        w.load_info_set(info);
        Some(w)
    }

    /// Номер непрозрачного происхождения документа окна (`sandbox`), иначе `None`.
    pub(crate) fn opaque(&self, cx: &Scope<'_, '_>) -> Option<u64> {
        self.with_creator(cx, |c| c.opaque).flatten()
    }

    /// Кадровое состояние окна, если оно есть.
    pub(crate) fn frames_state<'s>(&self, cx: &Scope<'s, '_>) -> Option<Gc<'s, WindowFrames>> {
        self.frame.get(cx)
    }

    /// Кадровое состояние окна; у верхнего уровня создаётся первым дочерним кадром.
    pub(crate) fn ensure_frames<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, WindowFrames> {
        if let Some(f) = this.frame.get(cx) {
            return f;
        }
        let f = WindowFrames::alloc(cx, None, std::cell::OnceCell::new(), true);
        this.frame.set(cx, Some(f));
        f
    }

    /// Окно-родитель кадра (у верхнего уровня и снятого кадра — нет).
    pub(crate) fn parent_window<'s>(&self, cx: &Scope<'s, '_>) -> Option<Gc<'s, Window>> {
        self.frame.get(cx)?.parent.get(cx)
    }

    /// Дочерний кадр номер `i` в порядке создания.
    pub(crate) fn child_frame<'s>(&self, cx: &Scope<'s, '_>, i: usize) -> Option<Gc<'s, Window>> {
        self.frame.get(cx)?.children.get(cx, i)
    }

    /// Blink `FrameTree::ScopedChild(index)`: дочерний кадр номер `i` в порядке создания среди
    /// кадров, чей владелец не в теневом дереве (HTML «document-tree child navigables»).
    pub(crate) fn scoped_child<'s>(&self, cx: &mut Scope<'s, '_>, i: usize) -> Option<Gc<'s, Window>> {
        let mut seen = 0;
        for k in 0.. {
            let c = self.child_frame(cx, k)?;
            if in_shadow_tree(cx, c) {
                continue;
            }
            if seen == i {
                return Some(c);
            }
            seen += 1;
        }
        None
    }

    /// Blink `FrameTree::ScopedChildCount`: число дочерних кадров вне теневых деревьев.
    pub(crate) fn scoped_child_count(&self, cx: &mut Scope<'_, '_>) -> usize {
        let mut n = 0;
        while self.scoped_child(cx, n).is_some() {
            n += 1;
        }
        n
    }

    /// Кадр снят с документа родителя.
    pub(crate) fn is_closed(&self, cx: &mut Scope<'_, '_>) -> bool {
        self.frame.get(cx).is_some_and(|f| f.closed.get(cx))
    }

    /// Ход выгрузки документа ([`WindowFrames::unload`]).
    pub(crate) fn unload_stage(&self, cx: &mut Scope<'_, '_>) -> u8 {
        self.frame.get(cx).map_or(0, |f| f.unload.get(cx))
    }

    /// Blink `PageDismissalEventBeingDispatched` (без `beforeunload`): идёт выгрузка с событиями.
    pub fn page_dismissal(&self, cx: &mut Scope<'_, '_>) -> bool {
        matches!(self.unload_stage(cx), crate::frames::UNLOAD_PAGEHIDE | crate::frames::UNLOAD_HIDDEN)
    }

    fn with_creator<R>(&self, cx: &Scope<'_, '_>, f: impl FnOnce(&Creator) -> R) -> Option<R> {
        self.frame.get(cx).and_then(|w| w.creator.as_ref().map(f))
    }

    /// HTML «same origin» документов окон: непрозрачные — по тождеству, остальные — по
    /// сериализации.
    pub(crate) fn same_origin(&self, cx: &mut Scope<'_, '_>, other: &Window) -> bool {
        match (self.opaque(cx), other.opaque(cx)) {
            (None, None) => {
                address::document_origin(&self.origin_shared(cx)) == address::document_origin(&other.origin_shared(cx))
            }
            (a, b) => a == b,
        }
    }

    /// `referrer` документа окна: у `about:blank`-кадра — URL документа создателя.
    pub(crate) fn referrer(&self, cx: &Scope<'_, '_>) -> Option<String> {
        self.with_creator(cx, |c| c.referrer.to_string())
    }

    pub(crate) fn cookies_set(&self, s: Arc<dyn crate::CookieStore>) -> Result<(), Arc<dyn crate::CookieStore>> {
        self.load.get_or_init(Default::default).cookies.set(s)
    }

    /// Отсечка повторов подресурса: `true` — ключ `key` встречен впервые.
    pub(crate) fn claim_subresource(&self, key: String) -> bool {
        let mut m = self.load.get_or_init(Default::default).requested.borrow_mut();
        if m.contains_key(&key) {
            return false;
        }
        m.insert(key, crate::subresources::Entry::Pending);
        true
    }

    /// Таблица подресурсов окна (ключи [`Self::claim_subresource`]).
    pub(crate) fn with_subresources<R>(
        &self,
        f: impl FnOnce(&mut std::collections::HashMap<String, crate::subresources::Entry>) -> R,
    ) -> R {
        f(&mut self.load.get_or_init(Default::default).requested.borrow_mut())
    }

    /// Изображения ресурсов окна для отрисовки ([`crate::paint_images`]).
    pub(crate) fn with_images<R>(
        &self,
        f: impl FnOnce(&mut std::collections::HashMap<String, crate::paint_images::Stored>) -> R,
    ) -> R {
        f(&mut self.load.get_or_init(Default::default).images.borrow_mut())
    }

    /// Таблицы стилей ресурсов окна ([`crate::sheets`]).
    pub(crate) fn with_sheets<R>(&self, f: impl FnOnce(&mut crate::sheets::Store) -> R) -> R {
        f(&mut self.load.get_or_init(Default::default).sheets.borrow_mut())
    }

    /// Память поиска контейнеров размера ([`crate::size_container`]): на время поиска — у него.
    pub(crate) fn size_containers(&self) -> &std::cell::Cell<crate::size_container::Memo> {
        &self.load.get_or_init(Default::default).size_containers
    }

    /// Число правок документа окна, меняющих картинку ([`crate::rendering::decided`]).
    pub(crate) fn visible_edits(&self) -> &std::cell::Cell<u64> {
        &self.load.get_or_init(Default::default).visible_edits
    }

    /// Грани шрифтов документа окна ([`crate::fonts`]).
    pub(crate) fn with_fonts<R>(&self, f: impl FnOnce(&mut crate::fonts::Registry) -> R) -> R {
        f(&mut self.load.get_or_init(Default::default).fonts.borrow_mut())
    }

    /// Счётчик задач событий подресурсов в очереди.
    pub(crate) fn posted_subresource_events(&self) -> &std::cell::Cell<u32> {
        &self.load.get_or_init(Default::default).posted
    }

    /// Флаг подавления `keypress` после обработанного `rawKeyDown` ([`LoadData`]).
    pub(crate) fn suppress_keypress(&self) -> &std::cell::Cell<bool> {
        &self.load.get_or_init(Default::default).suppress_keypress
    }

    /// Состояние ввода документа окна ([`crate::user_state`]).
    pub(crate) fn user_input(&self) -> &std::cell::Cell<crate::user_state::UserInput> {
        &self.load.get_or_init(Default::default).user_input
    }

    /// Конец активации пользователя окна ([`crate::user_activation`]).
    pub(crate) fn activation_expiry(&self) -> &std::cell::Cell<Option<Duration>> {
        &self.load.get_or_init(Default::default).activation
    }

    /// Липкая активация пользователя окна ([`crate::user_activation`]).
    pub(crate) fn activation_sticky(&self) -> &std::cell::Cell<bool> {
        &self.load.get_or_init(Default::default).sticky_activation
    }

    /// Обновление документа окна по `refresh` ([`LoadData`]).
    pub(crate) fn refresh(&self) -> &std::cell::RefCell<crate::refresh::Scheduler> {
        &self.load.get_or_init(Default::default).refresh
    }

    /// Отметки навигации документа окна ([`LoadData`]).
    pub(crate) fn nav_timing(&self) -> &crate::navigation_timing::Record {
        &self.load.get_or_init(Default::default).nav_timing
    }

    pub(crate) fn load_info_set(&self, v: (String, String)) {
        *self.load.get_or_init(Default::default).load_info.borrow_mut() = Some(v);
    }

    /// Blink `Document::CookieURL`: URL документа при создании (`pushState` его не меняет), у
    /// `about:blank`-кадра — создателя.
    pub(crate) fn cookie_url(&self, cx: &Scope<'_, '_>) -> Url {
        self.with_creator(cx, |c| c.cookie.as_ref().clone()).unwrap_or_else(|| Url::parse(&self.nav_timing().url()))
    }

    pub(crate) fn cookie_store(&self) -> Option<&Arc<dyn crate::CookieStore>> {
        self.load.get()?.cookies.get()
    }

    /// Кодировка документа окна (Encoding «get an encoding» по имени из загрузки); без данных
    /// загрузки — UTF-8.
    pub(crate) fn encoding(&self) -> &'static encoding_rs::Encoding {
        self.load
            .get()
            .and_then(|l| l.load_info.borrow().as_ref().and_then(|(c, _)| encoding_rs::Encoding::for_label(c.as_bytes())))
            .unwrap_or(encoding_rs::UTF_8)
    }

    /// HTML «encoding-parsing a URL» относительно документа окна: его базовый URL и кодировка.
    pub(crate) fn encoding_parse<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, input: &str) -> Result<Url, crate::address::InvalidUrl> {
        let base = Self::base_shared(this, cx);
        crate::address::encoding_parse(Some(&base), input, this.encoding())
    }

    /// Кодировка и тип документа, как их дала загрузка.
    pub(crate) fn load_info(&self) -> Option<(String, String)> {
        self.load.get()?.load_info.borrow().clone()
    }

    pub(crate) fn storage_set<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        local: untra_web::StorageNamespace,
        session: untra_web::StorageNamespace,
    ) {
        if this.storage.get(cx).is_none() {
            let s = Gc::new(cx, WindowStorage { local: Member::empty(), session: Member::empty(), spaces: (local, session) });
            this.storage.set(cx, Some(s));
        }
    }

    /// `localStorage` (`local`) или `sessionStorage` окна: объект — один на окно, создаётся
    /// первым обращением вместе с областью источника документа.
    fn storage_object<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        kind: &str,
        local: bool,
    ) -> Fallible<Gc<'s, untra_web::Storage>> {
        let ws = match this.storage.get(cx) {
            Some(ws) => ws,
            None => {
                let ws = Gc::new(cx, WindowStorage { local: Member::empty(), session: Member::empty(), spaces: Default::default() });
                this.storage.set(cx, Some(ws));
                ws
            }
        };
        let slot = if local { &ws.local } else { &ws.session };
        if let Some(s) = slot.get(cx) {
            return Ok(s);
        }
        let area = this.storage_area(cx, &ws.spaces, kind, local)?;
        let s = untra_web::Storage::new(cx, area);
        slot.set(cx, Some(s));
        Ok(s)
    }

    /// Область `localStorage` (пространство имён сессии) или `sessionStorage` (вкладки)
    /// источника документа; непрозрачный источник — `SecurityError` (`data:` — свой текст,
    /// Blink `LocalDOMWindow::localStorage`).
    fn storage_area(
        &self,
        cx: &mut Scope<'_, '_>,
        spaces: &(untra_web::StorageNamespace, untra_web::StorageNamespace),
        kind: &str,
        local: bool,
    ) -> Fallible<untra_web::StorageArea> {
        if self.opaque(cx).is_some() {
            return Err(untra_web::access_denied(kind, untra_web::Denial::Sandboxed));
        }
        let url = self.origin_url(cx);
        // Источник `file:` у Blink не непрозрачный (`CanAccessLocalStorage`): одна область на все.
        let origin = if url.protocol() == "file" { "file://".to_string() } else { address::document_origin(&url) };
        let area = if local { spaces.0.area_for(&origin) } else { spaces.1.area_for(&origin) };
        area.ok_or_else(|| {
            let why = if url.protocol() == "data" { untra_web::Denial::DataUrl } else { untra_web::Denial::Opaque };
            untra_web::access_denied(kind, why)
        })
    }

    pub fn document<'s>(&self, cx: &Scope<'s, '_>) -> Gc<'s, Node> {
        self.document.get(cx).expect("у окна есть документ")
    }

    /// URL, по которому выводится происхождение документа: у `about:blank`-кадра — URL
    /// происхождения создателя, иначе URL документа.
    pub(crate) fn origin_url(&self, cx: &mut Scope<'_, '_>) -> Url {
        self.origin_shared(cx).as_ref().clone()
    }

    /// [`Self::origin_url`] без копии.
    fn origin_shared(&self, cx: &mut Scope<'_, '_>) -> Arc<Url> {
        self.with_creator(cx, |c| c.origin.clone()).unwrap_or_else(|| self.url.with(cx, |u| u.clone()))
    }

    /// Безопасность контекста документа (Blink `SecurityContext::SetSecurityOrigin`): надёжны его
    /// происхождение и происхождения всех предков. Надёжность — по URL создания, у `about:`-кадра —
    /// создателя; происхождение `data:` непрозрачное и ненадёжное, хотя сам URL надёжен. Предки —
    /// на момент создания: у снятого кадра ответ прежний.
    pub(crate) fn secure_context(&self, cx: &mut Scope<'_, '_>) -> bool {
        let url = self.origin_shared(cx);
        url.protocol() != "data"
            && address::trustworthy(&url)
            && self.frame.get(cx).is_none_or(|f| f.secure_ancestors)
    }

    /// Сериализация происхождения документа (`window.origin`, `MessageEvent.origin`):
    /// непрозрачное — `null`.
    pub fn origin_text(&self, cx: &mut Scope<'_, '_>) -> String {
        if self.opaque(cx).is_some() {
            return "null".to_string();
        }
        address::document_origin(&self.origin_shared(cx))
    }

    /// [`Self::origin_text`] этого окна и его предков до верхнего уровня.
    fn origins_to_top(&self, cx: &mut Scope<'_, '_>) -> Vec<String> {
        let mut all = vec![self.origin_text(cx)];
        let mut next = self.parent_window(cx);
        while let Some(w) = next {
            all.push(w.origin_text(cx));
            next = w.parent_window(cx);
        }
        all
    }

    /// Blink `SecurityOrigin::Domain()` документа окна (`document.domain`): у непрозрачного
    /// происхождения — пусто, иначе хост происхождения (сеттер `document.domain` принимает только
    /// то же значение — домен не расширяется).
    pub(crate) fn domain(&self, cx: &mut Scope<'_, '_>) -> String {
        if self.opaque(cx).is_some() {
            return String::new();
        }
        self.origin_shared(cx).host().to_owned()
    }

    /// Редкие объекты окна, если к ним обращались.
    pub(crate) fn extras<'s>(&self, cx: &Scope<'s, '_>) -> Option<Gc<'s, WindowExtras>> {
        self.extras.get(cx)
    }

    /// То же для записи: создаётся первым обращением.
    pub(crate) fn ensure_extras<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, WindowExtras> {
        if let Some(e) = this.extras.get(cx) {
            return e;
        }
        let e = Gc::new(
            cx,
            WindowExtras {
                crash_report: Member::empty(),
                service_worker: Member::empty(),
                cache_storage: Member::empty(),
                media_salt: std::cell::RefCell::default(),
            },
        );
        this.extras.set(cx, Some(e));
        e
    }

    /// Объекты, которые держит окно, если такие были.
    pub(crate) fn activity<'s>(&self, cx: &Scope<'s, '_>) -> Option<Gc<'s, WindowActivity>> {
        self.activity.get(cx)
    }

    /// То же для постановки нового объекта: создаётся первым.
    pub(crate) fn ensure_activity<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, WindowActivity> {
        if let Some(a) = this.activity.get(cx) {
            return a;
        }
        let a = Gc::new(
            cx,
            WindowActivity {
                permission_statuses: MemberVec::new(),
                event_sources: MemberVec::new(),
                websockets: MemberVec::new(),
                workers: MemberVec::new(),
            },
        );
        this.activity.set(cx, Some(a));
        a
    }

    /// URL документа окна.
    pub(crate) fn kurl(&self, cx: &mut Scope<'_, '_>) -> Url {
        self.url.with(cx, |u| u.as_ref().clone())
    }

    /// URL документа окна на границе с `page` (тип крейта `url`); не разобралась в `url` —
    /// `about:blank`.
    pub fn url(&self, cx: &mut Scope<'_, '_>) -> url::Url {
        let k = self.url.with(cx, |u| u.clone());
        address::to_boundary(&k).unwrap_or_else(|| url::Url::parse(crate::node::ABOUT_BLANK).expect("about:blank — URL"))
    }

    /// Источник реферера запросов документа (Blink `LocalDOMWindow::OutgoingReferrerUrl`): у
    /// непрозрачного происхождения — нет, у `about:srcdoc` — URL ближайшего предка без `srcdoc`.
    pub fn outgoing_referrer<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<url::Url> {
        if this.opaque(cx).is_some() {
            return None;
        }
        let mut w = this;
        loop {
            let url = w.url(cx);
            match w.parent_window(cx) {
                Some(p) if url.scheme() == "about" && url.path() == "srcdoc" => w = p,
                _ => return Some(url),
            }
        }
    }

    pub(crate) fn set_url(&self, cx: &mut Scope<'_, '_>, url: Url) {
        self.url.set(cx, Arc::new(url));
    }

    /// HTML «document base URL»: запомненный адрес первого `base` с `href`
    /// ([`crate::base_element::frozen_url`]), иначе «fallback base URL» — URL документа
    /// (верхний уровень) или базовый URL создателя (`about:blank`-кадр).
    pub(crate) fn base_url<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Url {
        Self::base_shared(this, cx).as_ref().clone()
    }

    /// [`Self::base_url`] без копии.
    fn base_shared<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Arc<Url> {
        let doc = this.document(cx);
        crate::base_element::frozen_url(cx, doc).map_or_else(|| this.fallback_shared(cx), Arc::new)
    }

    /// HTML «fallback base URL»: у `about:`-кадра — базовый URL создателя на момент создания, иначе
    /// текущий URL документа (`pushState`, фрагмент).
    pub(crate) fn fallback_base(&self, cx: &mut Scope<'_, '_>) -> Url {
        self.fallback_shared(cx).as_ref().clone()
    }

    /// [`Self::fallback_base`] без копии.
    fn fallback_shared(&self, cx: &mut Scope<'_, '_>) -> Arc<Url> {
        self.with_creator(cx, |c| c.base.clone()).flatten().unwrap_or_else(|| self.url.with(cx, |u| u.clone()))
    }

    /// Объект `Location` окна: один на окно (`window.location`, `document.location`).
    pub(crate) fn location<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Location> {
        if let Some(l) = this.location.get(cx) {
            return l;
        }
        let l = Location::new(cx, this);
        this.location.set(cx, Some(l));
        l
    }

    /// `Navigator` окна (при профиле): один на окно (`navigator`, `clientInformation`).
    fn navigator<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Navigator>> {
        if let Some(n) = this.navigator.get(cx) {
            return Some(n);
        }
        let n = Navigator::new(cx, this.profile.clone()?, this);
        this.navigator.set(cx, Some(n));
        Some(n)
    }

    /// `navigator.geolocation`, если страница к нему обращалась.
    pub(crate) fn geolocation<'s>(&self, cx: &Scope<'s, '_>) -> Option<Gc<'s, crate::geolocation::Geolocation>> {
        self.navigator.get(cx)?.modules.created_geolocation(cx)
    }

    /// Основной язык профиля — русский (язык сообщений проверки ограничений).
    pub(crate) fn lang_is_ru(&self) -> bool {
        self.profile.as_deref().and_then(|p| p.locale.languages.first()).is_some_and(|l| l.starts_with("ru"))
    }

    /// Профиль окна.
    pub(crate) fn profile(&self) -> Option<&Arc<Profile>> {
        self.profile.as_ref()
    }

    /// Касание обнаружимо: у контекста окна есть `ontouch*`, `createEvent` создаёт `TouchEvent`
    /// (Blink `DocumentLoader::CommitNavigation`: признак ставится на окно при загрузке документа).
    pub fn touch_detection(&self) -> bool {
        self.touch_detection
    }

    /// Начало окна просмотра на экране (`screenX` события = начало + `clientX`, как Blink
    /// `WebMouseEvent::PositionInScreen`): окно браузера из профиля; рамки слева, справа и
    /// снизу равны (`(outerWidth - innerWidth) / 2`), остальная разница высот — панели сверху.
    pub(crate) fn viewport_screen_origin(&self) -> Option<(f64, f64)> {
        let w = self.frame()?;
        let side = (f64::from(w.outer_width) - f64::from(w.inner_width)).max(0.0) / 2.0;
        let top = (f64::from(w.outer_height) - f64::from(w.inner_height)).max(0.0) - side;
        Some((f64::from(w.screen_x) + side, f64::from(w.screen_y) + top.max(0.0)))
    }

    /// `devicePixelRatio` профиля (с переопределением DevTools); без профиля — 1.
    pub(crate) fn device_scale(&self) -> f64 {
        self.profile.as_deref().map_or(1.0, |p| crate::emulation::screen(p).device_pixel_ratio)
    }

    /// Окно браузера из профиля (`screen.window`) с переопределением DevTools (ADR 059).
    fn frame(&self) -> Option<untra_profile::types::Window> {
        self.profile.as_deref().map(|p| crate::emulation::screen(p).window.clone())
    }

    /// Размер окна просмотра (`innerWidth`/`innerHeight`, `visualViewport`, медиа-среда и
    /// раскладка документа): у верхнего уровня — внутренний размер окна из профиля (с
    /// переопределением DevTools, ADR 059), у кадра — размер вида ([`crate::frame_view::size`]), у снятого кадра — 0×0 (Blink `LocalDOMWindow::
    /// innerWidth` без кадра). Нет профиля — `None`.
    pub(crate) fn viewport_size<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<(u32, u32)> {
        let top = this.frame()?;
        let Some(f) = this.frame.get(cx) else {
            return Some((top.inner_width, top.inner_height));
        };
        if f.closed.get(cx) {
            return Some((0, 0));
        }
        match f.frame_element.get(cx) {
            Some(_) => Some(crate::frame_view::size(cx, this, f)),
            None => Some((top.inner_width, top.inner_height)),
        }
    }

    /// [`Self::viewport_size`] без раскладки родителя: стили и выбор ресурсов кадра (Blink
    /// `MediaValues` по готовому `LocalFrameView::Size`).
    pub(crate) fn style_viewport<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<(u32, u32)> {
        let _p = crate::frame_view::passive();
        Window::viewport_size(this, cx)
    }

    /// `innerWidth`/`innerHeight`: [`Self::viewport_size`], но у верхнего уровня во время печати —
    /// окно, а не лист (Blink `LocalDOMWindow::innerWidth` берёт размер окна кадра, печать
    /// меняет только раскладку).
    fn script_viewport<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<(u32, u32)> {
        match crate::emulation::print_window() {
            Some(size) if Window::top_with_profile(this, cx) => Some(size),
            _ => Window::viewport_size(this, cx),
        }
    }

    /// Окно просмотра медиа-запросов и `vw`/`vh`: [`Self::viewport_size`], но у верхнего уровня
    /// при печати — область листа вниз до целых px ([`crate::emulation::print_media`]).
    pub(crate) fn media_viewport<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<(u32, u32)> {
        match crate::emulation::print_media() {
            Some(size) if Window::top_with_profile(this, cx) => Some(size),
            _ => Window::viewport_size(this, cx),
        }
    }

    /// Окно верхнего уровня (не кадр элемента-владельца) с профилем.
    pub(crate) fn top_with_profile<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.profile.is_some() && this.frame.get(cx).is_none_or(|f| f.frame_element.get(cx).is_none())
    }

    /// Изменился размер окна просмотра (Blink `Document::LayoutViewportWasResized`): `resize`
    /// окна, затем `visualViewport` (если объект уже создан — иначе слушать некому), затем
    /// пересчёт медиа-запросов (`MediaQueryAffectingValueChanged(kSize)`).
    pub(crate) fn viewport_resized<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        crate::rendering::enqueue_resize_event(cx, this);
        if let Some(v) = this.visual_viewport.get(cx) {
            crate::rendering::enqueue_viewport_resize_event(cx, this, v);
        }
        crate::match_media::media_features_changed(cx, this);
    }

    /// Начало навигации раньше создания окна на `elapsed` (сведения хоста), пока `performance`
    /// не создан: его начало отсчёта уже видно странице.
    pub(crate) fn shift_origin_back<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, elapsed: Duration) {
        if this.performance.get(cx).is_some() {
            return;
        }
        let t = this.time_origin.get(cx);
        let shifted = t.saturating_sub(elapsed);
        this.time_origin.set(cx, shifted);
        let wall = this.wall_origin.get(cx) - crate::performance::coarsen(t - shifted);
        this.wall_origin.set(cx, wall);
    }

    pub(crate) fn time_origin(&self, cx: &mut Scope<'_, '_>) -> Duration {
        self.time_origin.get(cx)
    }

    /// `performance.timeOrigin`: начало навигации по системным часам хоста, мс.
    pub(crate) fn wall_origin(&self, cx: &mut Scope<'_, '_>) -> f64 {
        self.wall_origin.get(cx)
    }

    /// История сеанса окна: одна на окно (`window.history`, навигация к фрагменту).
    pub(crate) fn history<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, History> {
        if let Some(h) = this.history.get(cx) {
            return h;
        }
        let h = History::new(cx, this);
        this.history.set(cx, Some(h));
        h
    }

    fn ensure_bars<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, WindowBars> {
        if let Some(b) = this.bars.get(cx) {
            return b;
        }
        let b = Gc::new(
            cx,
            WindowBars {
                bars: std::array::from_fn(|_| Member::empty()),
                status: GcCell::new(String::new()),
            },
        );
        this.bars.set(cx, Some(b));
        b
    }

    /// Панель окна `i` (порядок поля [`WindowBars::bars`]).
    fn bar<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, i: usize) -> Gc<'s, BarProp> {
        let all = Window::ensure_bars(this, cx);
        if let Some(b) = all.bars[i].get(cx) {
            return b;
        }
        let b = BarProp::new(cx);
        all.bars[i].set(cx, Some(b));
        b
    }

    /// Новое «current event»; возврат — прежнее.
    pub(crate) fn swap_current_event<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        event: Option<Gc<'s, Event>>,
    ) -> Option<Gc<'s, Event>> {
        let prev = self.current_event.get(cx);
        self.current_event.set(cx, event);
        prev
    }

    /// HTML «completely loaded»: документ окна загружен полностью (после `load`); у начального
    /// пустого — нет.
    pub(crate) fn completely_loaded(&self, cx: &mut Scope<'_, '_>) -> bool {
        self.load_progress.get(cx) == LOAD_COMPLETED && !self.frame.get(cx).is_some_and(|f| f.initial.get(cx))
    }

    /// Ход рассылки `load` документа окна.
    pub(crate) fn load_progress(&self, cx: &mut Scope<'_, '_>) -> u8 {
        self.load_progress.get(cx)
    }

    pub(crate) fn set_load_progress(&self, cx: &mut Scope<'_, '_>, progress: u8) {
        self.load_progress.set(cx, progress);
    }

    pub(crate) fn error_reporting(&self, cx: &mut Scope<'_, '_>) -> bool {
        self.error_reporting.get(cx)
    }

    pub(crate) fn set_error_reporting(&self, cx: &mut Scope<'_, '_>, on: bool) {
        self.error_reporting.set(cx, on);
    }

    pub(crate) fn animation_frames<'s>(&self, cx: &Scope<'s, '_>) -> Option<Gc<'s, crate::rendering::AnimationFrames>> {
        self.animation_frames.get(cx)
    }

    pub(crate) fn set_animation_frames(
        &self,
        cx: &mut Scope<'_, '_>,
        a: Option<Gc<'_, crate::rendering::AnimationFrames>>,
    ) {
        self.animation_frames.set(cx, a);
    }

    pub(crate) fn idle_tasks<'s>(&self, cx: &Scope<'s, '_>) -> Option<Gc<'s, crate::idle::IdleTasks>> {
        self.idle_tasks.get(cx)
    }

    pub(crate) fn set_idle_tasks(&self, cx: &mut Scope<'_, '_>, t: Option<Gc<'_, crate::idle::IdleTasks>>) {
        self.idle_tasks.set(cx, t);
    }

    pub(crate) fn media_matcher<'s>(&self, cx: &Scope<'s, '_>) -> Option<Gc<'s, crate::match_media::MediaQueryMatcher>> {
        self.media_matcher.get(cx)
    }

    pub(crate) fn set_media_matcher(
        &self,
        cx: &mut Scope<'_, '_>,
        m: Option<Gc<'_, crate::match_media::MediaQueryMatcher>>,
    ) {
        self.media_matcher.set(cx, m);
    }

    pub(crate) fn font_face_set<'s>(&self, cx: &Scope<'s, '_>) -> Option<Gc<'s, crate::font_face_set::FontFaceSet>> {
        self.font_face_set.get(cx)
    }

    pub(crate) fn set_font_face_set(&self, cx: &mut Scope<'_, '_>, s: Option<Gc<'_, crate::font_face_set::FontFaceSet>>) {
        self.font_face_set.set(cx, s);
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
}

impl Wrappable for Window {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "Window"
    }
}

impl EventTargetMethods<Dom> for Window {
    fn add_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<AddEventListenerOptionsOrBoolean<'s>>,
    ) {
        events::add_event_listener(cx, Target::Window(this), type_, listener, options);
    }

    fn remove_event_listener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        type_: String,
        listener: Option<JsObject<'s>>,
        options: Option<BooleanOrEventListenerOptions>,
    ) {
        events::remove_event_listener(cx, Target::Window(this), &type_, listener, options);
    }

    fn dispatch_event<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        event: Gc<'s, Event>,
    ) -> Fallible<bool> {
        events::dispatch_event(cx, Target::Window(this), event)
    }
}

impl WindowPropertiesMethods<Dom> for Window {
    fn named_get<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) -> Option<JsObject<'s>> {
        crate::named_access::named(cx, this, &name)
    }
    fn supported_names<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<String> {
        crate::named_access::names(cx, this)
    }
}

impl WindowMethods<Dom> for Window {
    fn create_image_bitmap<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, image_bitmap: crate::bitmap::BitmapSource<'s>, options: untra_bindings::ImageBitmapOptions) -> Fallible<JsPromise<'s>> {
        let _ = this;
        crate::bitmap::create_image_bitmap(cx, image_bitmap, None, &options)
    }
    fn create_image_bitmap_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, image_bitmap: crate::bitmap::BitmapSource<'s>, sx: i32, sy: i32, sw: i32, sh: i32, options: untra_bindings::ImageBitmapOptions) -> Fallible<JsPromise<'s>> {
        let _ = this;
        crate::bitmap::create_image_bitmap(cx, image_bitmap, Some((sx, sy, sw, sh)), &options)
    }
    fn fetch<'s>(
        _this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        input: RequestOrString<'s, Dom>,
        init: RequestInit<'s>,
    ) -> Fallible<JsPromise<'s>> {
        crate::global::fetch(cx, input, init)
    }
    fn document<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Node> {
        this.document.get(cx).expect("у окна есть документ")
    }
    /// CSSOM «getComputedStyle(elt, pseudoElt)»: новый живой объект (`[NewObject]`).
    fn get_computed_style<'s>(
        _this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        elt: Gc<'s, Node>,
        pseudo_elt: Option<Option<String>>,
    ) -> Gc<'s, crate::cssom::CssStyleDeclaration> {
        crate::cssom::CssStyleDeclaration::computed(cx, elt, pseudo_elt.flatten().as_deref())
    }
    /// CSSOM View `matchMedia` (Blink `MediaQueryMatcher::MatchMedia`): новый список на каждый
    /// вызов; снятый кадр — `null`.
    fn match_media<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        query: String,
    ) -> Option<Gc<'s, crate::MediaQueryList>> {
        crate::match_media::match_media(cx, this, &query)
    }
    /// Blink `LocalDOMWindow::getSelection`: выделение документа окна; снятый кадр — `null`.
    fn get_selection<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, crate::Selection>> {
        let doc = this.document(cx);
        crate::selection::of_document(cx, doc)
    }
    fn window<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Gc<'s, Window> {
        this
    }
    fn self_<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Gc<'s, Window> {
        this
    }
    fn frames<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Gc<'s, Window> {
        this
    }
    /// HTML «parent»: окно-родитель кадра, у верхнего уровня — само окно; у снятого — `null`.
    fn parent<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Window>> {
        if this.is_closed(cx) {
            return None;
        }
        Some(this.parent_window(cx).unwrap_or(this))
    }
    /// HTML «top»: вершина цепочки родителей; у снятого кадра — `null`.
    fn top<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Window>> {
        if this.is_closed(cx) {
            return None;
        }
        let mut w = this;
        while let Some(p) = w.parent_window(cx) {
            w = p;
        }
        Some(w)
    }
    /// Число дочерних кадров документа.
    fn length<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        this.scoped_child_count(cx) as u32
    }
    fn indexed_get<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Option<Gc<'s, Window>> {
        crate::named_access::indexed(cx, this, index)
    }
    /// Blink `LocalDOMWindow::open`: снятое окно — `null`; URL разбирается относительно окна
    /// скрипта (incumbent; Blink — entered), неразборный — `SyntaxError` до поиска цели;
    /// цель (`_self`, `_parent`, `_top`, имя кадра; пусто — `_blank`) ищет
    /// `FrameTree::FindOrCreateFrameForNavigation`, `CanNavigate` не пускает — `null`; найденный
    /// кадр с непустым URL навигируется, исход — он, при `noopener` — `null` (кроме `_self`,
    /// `_parent`, `_top`). Новое окно (`_blank`, имя не найдено): при `noopener`/`noreferrer` —
    /// запрос хозяину ([`crate::top_navigation::open_without_opener`]; без активации блокирует он) и
    /// `null`; без них Chrome возвращает окно, здесь — `null` без запроса (долг — `SPEC.md`).
    fn open<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        url: String,
        target: String,
        features: String,
    ) -> Fallible<Option<Gc<'s, Window>>> {
        if this.is_closed(cx) {
            return Ok(None);
        }
        let entered = untra_js::incumbent_global(cx).and_then(|g| g.downcast::<Window>()).unwrap_or(this);
        let completed = if url.is_empty() {
            None
        } else {
            match Window::encoding_parse(entered, cx, &url) {
                Ok(u) => Some(u),
                Err(_) => {
                    return Err(crate::node::dom_err(
                        "SyntaxError",
                        format!("Unable to open a window with invalid URL '{url}'.\n"),
                    ));
                }
            }
        };
        let features = crate::window_features::WindowFeatures::parse(&features);
        let name = if target.is_empty() { "_blank" } else { target.as_str() };
        let Some(frame) = crate::submission::find_target(cx, this, name) else {
            if features.noopener {
                let url = completed.unwrap_or_else(|| Url::parse(crate::node::ABOUT_BLANK));
                crate::top_navigation::open_without_opener(cx, this, entered, url, name, features);
            }
            return Ok(None);
        };
        // Blink `FindOrCreateFrameForNavigation` → `CanNavigate` (с сообщением консоли).
        if let Err(reason) = crate::submission::can_navigate(cx, this, frame, completed.as_ref()) {
            crate::top_navigation::navigation_error(cx, this, frame, reason);
            return Ok(None);
        }
        if let Some(u) = completed {
            let nav = crate::location::Nav {
                source: entered,
                kind: crate::top_navigation::InitiatorKind::Script,
                post: None,
                referrer_policy: if features.noreferrer { Some("no-referrer") } else { None },
                decided: false,
                element: None,
                trusted: false,
            };
            crate::location::navigate_with(cx, frame, u, crate::history::Handling::Push, nav);
        }
        let special = ["_top", "_parent", "_self"].iter().any(|s| target.eq_ignore_ascii_case(s));
        Ok(if features.noopener && !special { None } else { Some(frame) })
    }
    /// Кадр снят с документа родителя; верхний уровень жив, пока жива страница (`close()` нет).
    fn closed<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.is_closed(cx)
    }
    /// Элемент-владелец кадра; у верхнего уровня и снятого кадра — `null`.
    fn frame_element<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        let owner = this.frame.get(cx)?.frame_element.get(cx)?;
        // Blink `[CheckSecurity=ReturnValue]`: элемент оборачивается в realm родительского окна,
        // а не окна-получателя (кадра); генерируемое преобразование берёт готовую обёртку.
        if let Some(parent) = this.parent_window(cx) {
            let realm = untra_js::to_js(cx, parent);
            untra_js::to_js_in(cx, owner, realm);
        }
        Some(owner)
    }
    fn name<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.name.get(cx)
    }
    fn set_name<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        this.name.set(cx, value);
    }
    fn status<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.bars.get(cx).map_or_else(String::new, |b| b.status.get(cx))
    }
    fn set_status<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        Window::ensure_bars(this, cx).status.set(cx, value);
    }
    /// Рассылаемое сейчас событие или `undefined`; событие чужого мира — `undefined` (Blink
    /// `LocalDOMWindow::event`, `CanBeDispatchedInWorld`).
    fn event<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsValue<'s> {
        let world = untra_js::current_world(cx);
        match this.current_event.get(cx) {
            Some(e) if e.can_be_dispatched_in_world(cx, world) => {
                let realm = untra_js::to_js(cx, this);
                untra_js::to_js_in(cx, e, realm).into()
            }
            _ => JsValue::undefined(cx),
        }
    }
    /// Окна-открывателя нет (страница открыта не `window.open`).
    fn opener<'s>(_this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsValue<'s> {
        JsValue::null(cx)
    }
    /// HTML: `null` — отказ от открывателя (его и так нет); иное значение —
    /// собственное свойство данных окна `opener` поверх аксессора.
    fn set_opener<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        value: JsValue<'s>,
    ) -> Fallible<()> {
        if value.is_null() {
            return Ok(());
        }
        let global = untra_js::to_js(cx, this);
        if let Err(exc) = global.create_data_property(cx, "opener", value) {
            // У глобального объекта ловушек нет; брошенное всё же — сообщается
            // (бросить значение JS уровню 3 нечем).
            event_loop::report_exception(cx, exc);
        }
        Ok(())
    }
    fn set_timeout<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        handler: FunctionOrString<'s>,
        timeout: i32,
        arguments: Vec<JsValue<'s>>,
    ) -> Fallible<i32> {
        Ok(Global::Window(this).set_timer(cx, handler, timeout, &arguments, false))
    }
    fn set_interval<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        handler: FunctionOrString<'s>,
        timeout: i32,
        arguments: Vec<JsValue<'s>>,
    ) -> Fallible<i32> {
        Ok(Global::Window(this).set_timer(cx, handler, timeout, &arguments, true))
    }
    fn clear_timeout<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, handle: i32) {
        Global::Window(this).clear_timer(cx, handle);
    }
    fn clear_interval<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, handle: i32) {
        Global::Window(this).clear_timer(cx, handle);
    }
    fn btoa<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>, data: String) -> Fallible<String> {
        crate::global::btoa(&data)
    }
    fn atob<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>, data: String) -> Fallible<String> {
        crate::global::atob(&data)
    }

    /// HTML «structuredClone»: сериализация с переносом (`ArrayBuffer` отсоединяются,
    /// порты и потоки переносятся) и десериализация в этом контексте.
    fn structured_clone<'s>(
        _this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        value: JsValue<'s>,
        options: untra_bindings::StructuredSerializeOptions<'s>,
    ) -> Fallible<JsValue<'s>> {
        crate::messaging::structured_clone(cx, value, &options.transfer)
    }

    /// HTML: `window.focus()` — фокус страницы у кадра окна ([`crate::focus::focus_window`]); он уже там — событий нет.
    fn focus<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        crate::focus::focus_window(cx, this);
    }

    /// `alert()` — `alert("")` (Blink: пустая строка вместо `null`, `TruncateDialogMessage`).
    fn alert<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        crate::dialog::open(&this, cx, crate::DialogKind::Alert, "", "");
    }

    /// `LocalDOMWindow::alert` ([`crate::dialog`]).
    fn alert_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, message: String) {
        crate::dialog::open(&this, cx, crate::DialogKind::Alert, &message, "");
    }

    /// `LocalDOMWindow::confirm`: принят ли диалог.
    fn confirm<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, message: String) -> bool {
        crate::dialog::open(&this, cx, crate::DialogKind::Confirm, &message, "").is_some_and(|r| r.success)
    }

    /// `LocalDOMWindow::prompt`: введённый текст принятого диалога, иначе `null`.
    fn prompt<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, message: String, default_value: String) -> Option<String> {
        crate::dialog::open(&this, cx, crate::DialogKind::Prompt, &message, &default_value).filter(|r| r.success).map(|r| r.input)
    }

    fn blur<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) {}

    /// HTML «report an exception» для значения страницы.
    fn report_error<'s>(_this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, e: JsValue<'s>) {
        event_loop::report_exception(cx, e);
    }

    /// HTML «window post message steps» ([`crate::messaging::window_post`]).
    fn post_message<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        message: JsValue<'s>,
        target_origin: String,
        transfer: Vec<JsObject<'s>>,
    ) -> Fallible<()> {
        crate::messaging::window_post(cx, this, message, &target_origin, &transfer, None)
    }
    /// `postMessage(message, options)`: `targetOrigin` словаря (по умолчанию `"/"`).
    fn post_message_2<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        message: JsValue<'s>,
        options: untra_bindings::WindowPostMessageOptions<'s>,
    ) -> Fallible<()> {
        // `delegate: null` присутствует (Blink `hasDelegate`): строка — пустая.
        let o = &options;
        let delegate = o.base.delegate.as_ref().map(|d| d.as_deref().unwrap_or(""));
        crate::messaging::window_post(cx, this, message, &o.target_origin, &o.base.base.transfer, delegate)
    }

    fn queue_microtask<'s>(_this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, callback: JsFunction<'s>) {
        event_loop::queue_microtask(cx, callback);
    }
    /// HTML «AnimationFrameProvider» ([`crate::rendering`]): колбэк — в следующий кадр.
    fn request_animation_frame<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, callback: JsFunction<'s>) -> i32 {
        crate::rendering::request(cx, this, callback, false)
    }
    /// Blink `webkitRequestAnimationFrame`: отметка — псевдо-настенное время.
    fn webkit_request_animation_frame<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        callback: JsFunction<'s>,
    ) -> i32 {
        crate::rendering::request(cx, this, callback, true)
    }
    fn cancel_animation_frame<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, handle: i32) {
        crate::rendering::cancel(cx, this, handle);
    }
    fn webkit_cancel_animation_frame<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, id: i32) {
        crate::rendering::cancel(cx, this, id);
    }
    fn request_idle_callback<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        callback: JsFunction<'s>,
        options: untra_bindings::IdleRequestOptions,
    ) -> u32 {
        crate::idle::request(cx, this, callback, crate::idle::timeout_of(&options))
    }
    fn cancel_idle_callback<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, handle: u32) {
        crate::idle::cancel(cx, this, handle);
    }
    fn location<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Location> {
        Self::location(this, cx)
    }
    /// HTML: сериализация происхождения документа (`about:blank` верхнего уровня — `null`,
    /// `about:blank`-кадра — происхождение создателя).
    fn origin<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.origin_text(cx)
    }
    fn is_secure_context<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.secure_context(cx)
    }
    /// Blink `GetAgent()->GetAgentClusterKey().IsOriginKeyed()`: кластер с ключом по происхождению
    /// по умолчанию (`Origin-Agent-Cluster` не разбирается); у локальных схем (`file:`) Blink
    /// отдаёт общий файловый агент (`DocumentLoader`: `IsLocal()` → `CreateUniversalFileAgent`).
    fn origin_agent_cluster<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.origin_shared(cx).protocol() != "file"
    }
    /// Окно не в `credentialless`-iframe (политики `is_credentialless` у навигации нет).
    fn credentialless<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        false
    }
    /// Blink `LocalDOMWindow::offscreenBuffering`: всегда `true`.
    fn offscreen_buffering<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        true
    }
    /// Один объект на окно (Blink `styleMedia`, `media_`).
    fn style_media<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::StyleMedia> {
        if let Some(s) = this.style_media.get(cx) {
            return s;
        }
        let s = crate::StyleMedia::new(cx, this);
        this.style_media.set(cx, Some(s));
        s
    }
    /// Blink `crashReport`: у снятого кадра `null`, иначе один объект на окно.
    fn crash_report<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, crate::CrashReportContext>> {
        if this.is_closed(cx) {
            return None;
        }
        let extras = Self::ensure_extras(this, cx);
        if let Some(c) = extras.crash_report.get(cx) {
            return Some(c);
        }
        let c = crate::CrashReportContext::new(cx, this);
        extras.crash_report.set(cx, Some(c));
        Some(c)
    }
    /// Изоляции нет: заголовки COOP/COEP не разбираются.
    fn cross_origin_isolated<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        false
    }
    fn navigator<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Navigator>> {
        Self::navigator(this, cx)
    }
    /// Тот же объект, что `navigator`.
    fn client_information<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Navigator>> {
        Self::navigator(this, cx)
    }
    fn screen<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Screen>> {
        if let Some(s) = this.screen.get(cx) {
            return Some(s);
        }
        let s = Screen::new(cx, ScreenKind::Screen, this.profile.clone()?);
        this.screen.set(cx, Some(s));
        Some(s)
    }
    fn inner_width<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<i32> {
        Window::script_viewport(this, cx).map(|(w, _)| long(w))
    }
    fn inner_height<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<i32> {
        Window::script_viewport(this, cx).map(|(_, h)| long(h))
    }
    fn outer_width<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Option<i32> {
        this.frame().map(|w| long(w.outer_width))
    }
    fn outer_height<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Option<i32> {
        this.frame().map(|w| long(w.outer_height))
    }
    fn screen_x<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Option<i32> {
        this.frame().map(|w| w.screen_x)
    }
    fn screen_y<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Option<i32> {
        this.frame().map(|w| w.screen_y)
    }
    /// CSSOM View: псевдоним `screenX`.
    fn screen_left<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Option<i32> {
        this.frame().map(|w| w.screen_x)
    }
    /// CSSOM View: псевдоним `screenY`.
    fn screen_top<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Option<i32> {
        this.frame().map(|w| w.screen_y)
    }
    fn device_pixel_ratio<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Option<f64> {
        this.profile.as_deref().map(|p| crate::emulation::screen(p).device_pixel_ratio)
    }
    /// Смещение прокрутки окна (CSSOM View; Blink `LocalDOMWindow::scrollX`/`scrollY` после
    /// раскладки) — [`crate::style::window_scroll`].
    fn scroll_x<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        f64::from(crate::style::window_scroll(cx, this).0)
    }
    fn scroll_y<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        f64::from(crate::style::window_scroll(cx, this).1)
    }
    /// `scroll(options)` — `[ImplementedAs=scrollTo]`.
    fn scroll<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, options: untra_bindings::ScrollToOptions) -> Fallible<JsPromise<'s>> {
        <Self as WindowMethods<Dom>>::scroll_to(this, cx, options)
    }
    /// `scroll(x, y)` — `[ImplementedAs=scrollTo]`.
    fn scroll_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, x: f64, y: f64) -> Fallible<JsPromise<'s>> {
        <Self as WindowMethods<Dom>>::scroll_to_2(this, cx, x, y)
    }
    /// Blink `LocalDOMWindow::scrollTo(options)`: незаданная ось сохраняет смещение.
    fn scroll_to<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, options: untra_bindings::ScrollToOptions) -> Fallible<JsPromise<'s>> {
        crate::node_geometry::scroll_window_to(cx, this, options.left, options.top);
        crate::node_geometry::scroll_promise(cx)
    }
    /// Blink `LocalDOMWindow::scrollTo(x, y)` — `{left: x, top: y}`.
    fn scroll_to_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, x: f64, y: f64) -> Fallible<JsPromise<'s>> {
        crate::node_geometry::scroll_window_to(cx, this, Some(x), Some(y));
        crate::node_geometry::scroll_promise(cx)
    }
    /// Blink `LocalDOMWindow::scrollBy(options)`.
    fn scroll_by<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, options: untra_bindings::ScrollToOptions) -> Fallible<JsPromise<'s>> {
        crate::node_geometry::scroll_window_by(cx, this, options.left, options.top);
        crate::node_geometry::scroll_promise(cx)
    }
    /// Blink `LocalDOMWindow::scrollBy(x, y)` — `{left: x, top: y}`.
    fn scroll_by_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, x: f64, y: f64) -> Fallible<JsPromise<'s>> {
        crate::node_geometry::scroll_window_by(cx, this, Some(x), Some(y));
        crate::node_geometry::scroll_promise(cx)
    }
    /// Псевдоним `scrollX`.
    fn page_x_offset<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        <Self as WindowMethods<Dom>>::scroll_x(this, cx)
    }
    /// Псевдоним `scrollY`.
    fn page_y_offset<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        <Self as WindowMethods<Dom>>::scroll_y(this, cx)
    }
    fn locationbar<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, BarProp> {
        Self::bar(this, cx, 0)
    }
    fn menubar<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, BarProp> {
        Self::bar(this, cx, 1)
    }
    fn personalbar<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, BarProp> {
        Self::bar(this, cx, 2)
    }
    fn scrollbars<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, BarProp> {
        Self::bar(this, cx, 3)
    }
    fn statusbar<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, BarProp> {
        Self::bar(this, cx, 4)
    }
    fn toolbar<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, BarProp> {
        Self::bar(this, cx, 5)
    }
    fn history<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, History> {
        Self::history(this, cx)
    }
    fn cookie_store<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::cookie_store::CookieStore> {
        if let Some(c) = this.script_cookies.get(cx) {
            return c;
        }
        let c = crate::cookie_store::CookieStore::new(cx, this);
        this.script_cookies.set(cx, Some(c));
        c
    }
    fn navigation<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::navigation::Navigation> {
        crate::navigation::of(cx, this)
    }
    fn performance<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Performance> {
        if let Some(p) = this.performance.get(cx) {
            return p;
        }
        let p = Performance::new(cx, this);
        this.performance.set(cx, Some(p));
        p
    }
    fn scheduler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::scheduler::Scheduler> {
        if let Some(s) = this.scheduler.get(cx) {
            return s;
        }
        let s = crate::scheduler::Scheduler::new(cx, Some(this));
        this.scheduler.set(cx, Some(s));
        s
    }
    fn trusted_types<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::trusted_types::Factory> {
        if let Some(f) = this.trusted_types.get(cx) {
            return f;
        }
        let f = crate::trusted_types::Factory::new(cx, this);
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
    fn indexed_db<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::idb::IdbFactory> {
        crate::idb::factory(cx, &this.idb, this)
    }
    fn local_storage<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, untra_web::Storage>> {
        Window::storage_object(this, cx, "localStorage", true)
    }
    fn session_storage<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, untra_web::Storage>> {
        Window::storage_object(this, cx, "sessionStorage", false)
    }
    fn caches<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Gc<'s, crate::cache_storage::CacheStorage>> {
        crate::cache_storage::of_window(cx, this)
    }
    fn custom_elements<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
    ) -> Gc<'s, crate::custom_elements::CustomElementRegistry> {
        crate::custom_elements::registry(cx, this)
    }
    fn visual_viewport<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, VisualViewport> {
        if let Some(v) = this.visual_viewport.get(cx) {
            return v;
        }
        let v = VisualViewport::new(cx, this);
        this.visual_viewport.set(cx, Some(v));
        v
    }
    fn event_handler<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        name: &'static str,
    ) -> Option<JsObject<'s>> {
        events::current_handler(cx, events::Target::Window(this), &this.listeners, name)
    }
    fn set_event_handler<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        name: &'static str,
        value: Option<JsObject<'s>>,
    ) {
        // Blink `SetAttributeEventListener`: новый обработчик — через `AddEventListener`, где
        // `unload` закрыт выключенной возможностью политики (ADR 036 п. 3); политика документа
        // неизменна, так что прежнего обработчика тогда нет.
        if name == "onunload" && value.is_some() && !crate::permissions_policy::unload_enabled(cx, &this) {
            return;
        }
        events::set_event_handler(cx, &this.listeners, name, value);
    }
}

/// `long` IDL из размера профиля.
fn long(x: u32) -> i32 {
    i32::try_from(x).unwrap_or(i32::MAX)
}

/// Владелец кадра `w` — в теневом дереве (Blink `FrameClient::InShadowTree`).
fn in_shadow_tree<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> bool {
    let owner = w.frames_state(cx).and_then(|f| f.frame_element.get(cx));
    owner.is_some_and(|el| crate::node::root_of(cx, el).is_shadow_root())
}
