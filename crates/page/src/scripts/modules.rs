//! Модульные скрипты окна (HTML «fetch a single module script», Blink
//! `DocumentModuleScriptFetcher`, `ModuleScriptFetcher::WasModuleLoadSuccessful`):
//! загрузчик модулей изолята ([`ModuleLoader`] ядра) поверх загрузчика ресурсов
//! сети модулей окна realm ([`Net`]: загрузчик ресурсов и предзагрузки модулей сканера).

use super::Host;
use crate::encoding;
use crate::loader::{
    CacheMode, CredentialsMode, Destination, LoadResult, RedirectMode, ReferrerPolicy, Reply, Request, RequestMode, RequestSource,
    ResourceLoader, Response, referrer_by,
};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use super::integrity::IntegritySet;
use untra_dom::{CrossOrigin, ModulePreload as LinkModulePreload, ModulePreloadAs, Node, PendingModulePreload, SubPreload, Window};
use untra_js::event_loop::{self, TaskSource};
use untra_js::{Gc, Root, Scope};
use crate::csp::Initiator;
use crate::navtiming::Load;
use untra_js_core::glue::module::{FetchOptions, ModuleFetch, ModuleLoader, ModuleSource, ModuleType};
use url::Url;

/// Сеть модулей окна: загрузчик ресурсов, предзагрузки модулей сканера и записи карты модулей
/// документа, начатые сетью (Blink `ModuleMap`: загрузки графа и `link rel=modulepreload`).
/// Общая у исполнителя скриптов окна и учёта потока.
pub(super) struct Net {
    window: Root<Window>,
    loader: Option<Arc<dyn ResourceLoader>>,
    /// Предзагрузки модулей сканера (забирает первая подходящая загрузка карты).
    preloads: RefCell<Vec<ModulePreload>>,
    /// Записи карты модулей по (URL, тип).
    map: RefCell<Vec<MapEntry>>,
    policies: Policies,
    /// Загрузки классических скриптов окна, по одной на URL.
    pub(super) classic: RefCell<Vec<Rc<super::ClassicResource>>>,
    /// Сведения CSP корней `<script type=module src>` по URL до запроса ядра ([`Net::root`]) и
    /// блокирует ли запрос отрисовку.
    roots: RefCell<Vec<(Url, Inherited)>>,
    /// Сведения CSP потомков загруженных модулей по URL запроса и ответа модуля (Blink
    /// `ModuleTreeLinker::FetchDescendants`, `DynamicModuleResolver`: `nonce` и вставка
    /// разборщиком — модуля, целостность — карты импорта).
    /// По одной записи на загруженный модуль, как параметры загрузки у Blink `ModuleScript`;
    /// живут с сетью документа (`unregister` при его уходе). Блокировка отрисовки — модуля
    /// (Blink `ScriptFetchOptions::GetRenderBlockingBehavior`).
    descendants: RefCell<Vec<(String, Inherited)>>,
}

/// Что потомок модуля берёт от него.
#[derive(Clone)]
struct Inherited {
    csp: Initiator,
    /// Блокирует отрисовку.
    render_blocking: bool,
    /// Даёт запись `resource`: граф главного мира, в том числе `<script type=module>`, вставленный
    /// изолированным миром; `import()` изолированного мира и его потомки — нет (Blink
    /// `ModuleScriptLoader`: мир — модулятора).
    recorded: bool,
}

thread_local! {
    /// Сети модулей окон потока: загрузчик модулей изолята находит по окну
    /// realm его сеть. Запись снимает исполнитель окна при уничтожении.
    static NETS: RefCell<Vec<Rc<Net>>> = const { RefCell::new(Vec::new()) };
}

/// Учёт сети модулей окна `window` (новый документ окна — новая сеть).
pub(super) fn register(window: Root<Window>, loader: Option<Arc<dyn ResourceLoader>>) -> Rc<Net> {
    let net = Rc::new(Net {
        window,
        loader,
        preloads: RefCell::new(Vec::new()),
        map: RefCell::new(Vec::new()),
        policies: Policies::default(),
        classic: RefCell::new(Vec::new()),
        roots: RefCell::new(Vec::new()),
        descendants: RefCell::new(Vec::new()),
    });
    NETS.with(|n| n.borrow_mut().push(net.clone()));
    net
}

/// Снятие сети с учёта (исполнитель окна уничтожен).
pub(super) fn unregister(net: &Rc<Net>) {
    // На выходе потока учёт может быть уже уничтожен — тогда снимать нечего.
    let _ = NETS.try_with(|n| n.borrow_mut().retain(|x| !Rc::ptr_eq(x, net)));
}

fn current_window<'s>(cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Window>> {
    untra_js::current_global(cx).and_then(|g| g.downcast::<Window>())
}

/// Последняя учтённая сеть окна `window`.
fn net_of(cx: &mut Scope<'_, '_>, window: Gc<'_, Window>) -> Option<Rc<Net>> {
    let nets: Vec<Rc<Net>> = NETS.with(|n| n.borrow().iter().rev().cloned().collect());
    nets.into_iter().find(|n| Gc::ptr_eq(n.window.get(cx), window))
}

/// [`ModuleLoader::parse_url`] окон и воркеров.
pub(super) fn parse_url(input: &str, base: Option<&str>) -> Option<String> {
    let url = match base {
        None => Url::parse(input).ok()?,
        Some(b) => Url::parse(b).ok()?.join(input).ok()?,
    };
    Some(url.into())
}

/// Политики реферера ответов модулей по URL ответа (Blink
/// `ScriptFetchOptions::UpdateReferrerPolicyAfterResponseReceived`): параметры потомков модуля и
/// его `import()`; только непустые.
#[derive(Default)]
pub(super) struct Policies(RefCell<Vec<(String, String)>>);

impl Policies {
    /// Политика ответа модуля `url`.
    pub(super) fn of(&self, url: &str) -> Option<String> {
        self.0.borrow().iter().find(|(u, _)| u == url).map(|(_, p)| p.clone())
    }

    /// Учитывает ответ модуля.
    pub(super) fn note(&self, f: &Fetched) {
        let mut policies = self.0.borrow_mut();
        policies.retain(|(u, _)| *u != f.url);
        policies.extend(f.referrer_policy.clone().map(|p| (f.url.clone(), p)));
    }
}

/// Загрузчик модулей изолята окон.
pub(super) struct Loader;

pub(super) static LOADER: Loader = Loader;

impl ModuleLoader for Loader {
    fn parse_url(&self, input: &str, base: Option<&str>) -> Option<String> {
        parse_url(input, base)
    }

    fn base_url(&self, cx: &mut Scope<'_, '_>) -> Option<String> {
        let w = current_window(cx)?;
        Some(untra_dom::document_base_url(cx, w).into())
    }

    /// Окно без сети модулей (документ, созданный не загрузкой) — неудача
    /// (отброшенный `done`).
    fn fetch(&self, cx: &mut Scope<'_, '_>, url: &str, ty: ModuleType, done: ModuleFetch) {
        let Some(net) = current_window(cx).and_then(|w| net_of(cx, w)) else { return };
        let Ok(url) = Url::parse(url) else { return };
        net.fetch_module(cx, url, ty, done);
    }
}

/// HTML «script fetch options» элемента `script` (Blink
/// `ScriptLoader::PrepareScript`): [`options`] по его `crossorigin` и `referrerpolicy`
/// (нет — пустая: политика документа в момент запроса).
pub(super) fn fetch_options(cx: &mut Scope<'_, '_>, el: Gc<'_, Node>) -> FetchOptions {
    let cross_origin = untra_dom::cross_origin(el.attribute(cx, "crossorigin").as_deref());
    options(cross_origin, el.attribute(cx, "referrerpolicy").as_deref(), None)
}

/// Параметры графа модуля: учётные данные по `crossorigin` (нет и `anonymous` —
/// `same-origin`, `use-credentials` — `include`; Blink
/// `ScriptLoader::ModuleScriptCredentialsMode`), политика реферера — `referrerpolicy`,
/// неизвестная — `document` (сканер: политика документа на месте тега), иначе пустая (политика
/// документа в момент запроса, [`module_request`]).
fn options(cross_origin: Option<CrossOrigin>, referrer_policy: Option<&str>, document: Option<&str>) -> FetchOptions {
    FetchOptions {
        include_credentials: cross_origin == Some(CrossOrigin::UseCredentials),
        referrer_policy: referrer_policy
            .filter(|v| ReferrerPolicy::parse(v).is_some())
            .or(document)
            .map(|v| v.to_ascii_lowercase())
            .unwrap_or_default(),
    }
}

/// Запрос модуля (Blink `ModuleScriptFetchRequest`, `ScriptLoader::PrepareScript`):
/// режим `cors`, учётные данные и политика реферера — параметров графа (пустая — документа окна
/// `window`); реферер — ссылающийся скрипт `referrer`, иначе документ.
///
/// Приоритет — всегда высокий, без `async_or_defer`, и у сканера, и у графа: модули
/// Blink грузит с `kLazyLoad` (`module_script_loader.cc:266-267`), но понижает по
/// нему только классические скрипты (`resource_fetcher.cc:627-639`), так что модуль
/// остаётся `kHigh` типа `kScript` (`resource_fetcher.cc:185-187`).
fn module_request<'s>(
    cx: &mut Scope<'s, '_>,
    window: Gc<'s, Window>,
    url: Url,
    kind: Kind,
    referrer: Option<&str>,
    options: &FetchOptions,
) -> Request {
    crate::note_address(&url);
    let policy =
        ReferrerPolicy::parse(&options.referrer_policy).or_else(|| crate::resources::document_policy(window)).unwrap_or_default();
    let source = referrer.and_then(|r| Url::parse(r).ok()).or_else(|| Window::outgoing_referrer(window, cx));
    let client_hints = crate::resources::hints(cx, window);
    Request {
        referrer: source.and_then(|source| referrer_by(policy, &source, &url)),
        url,
        method: "GET".into(),
        headers: Vec::new(),
        body: None,
        // Модули JSON и текста у Chrome — назначения `json` и `text` (долг SPEC:
        // `Destination` их не знает).
        destination: if kind == Kind::Css { Destination::Style } else { Destination::Script },
        mode: RequestMode::Cors,
        initiator: Some(window.origin_text(cx)),
        credentials: if options.include_credentials { CredentialsMode::Include } else { CredentialsMode::SameOrigin },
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
        downloads_sandboxed: false,
        body_from_history: false,
        cache: CacheMode::Default,
        client_hints,
    }
}

/// MIME JSON (MIME Sniffing «JSON MIME type»).
fn is_json_mime(essence: &str) -> bool {
    essence == "application/json" || essence == "text/json" || essence.ends_with("+json")
}

/// Ответ на запрос модуля вида `kind` (Blink `ModuleScriptFetcher::WasModuleLoadSuccessful`):
/// сеть (CORS — у сети) и статус не «ok» — неудача (строка в stderr, как у
/// классического); тип MIME не того вида — неудача с сообщением консоли Chrome;
/// иначе текст UTF-8 и URL ответа.
pub(super) fn process(result: Option<LoadResult>, request_url: &Url, kind: Kind) -> Option<Fetched> {
    let fail = |why: String| {
        crate::log_error(&format!("untra: module {}: {why}", untra_url::without_userinfo(request_url.as_str())));
        None
    };
    let r = match result {
        None => return fail("loader dropped the request".into()),
        Some(Err(e)) => return fail(e.0),
        Some(Ok(r)) => r,
    };
    if !(200..=299).contains(&r.status) {
        return fail(format!("status {}", r.status));
    }
    let extracted = encoding::extract_mime(&r);
    let mime = extracted.as_ref().map_or("", |m| m.essence.as_str());
    let ok = match kind {
        Kind::Core(ModuleType::JavaScript) => untra_dom::is_javascript_mime(mime),
        Kind::Core(ModuleType::Json) => is_json_mime(mime),
        Kind::Core(ModuleType::Text) => true,
        Kind::Css => mime == "text/css",
    };
    if !ok {
        crate::log_error(&format!(
            "Failed to load module script: Expected a {} module script but the server responded with a MIME type of \"{mime}\". \
             Strict MIME type checking is enforced for module scripts per HTML spec.",
            kind.as_str()
        ));
        return None;
    }
    crate::note_address(&r.url);
    let text = encoding::decode(&r.body, encoding_rs::UTF_8).0;
    Some(Fetched::new(r, text))
}

/// Тип записи карты модулей (Blink `ModuleType`): типы карты модулей ядра и CSS (только
/// `link rel=modulepreload as=style`: модулей CSS у ядра нет — долг SPEC).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Core(ModuleType),
    Css,
}

impl Kind {
    /// Имя типа в сообщениях загрузчика (Blink `ModuleTypeToString`).
    fn as_str(self) -> &'static str {
        match self {
            Kind::Core(ty) => ty.as_str(),
            Kind::Css => "CSS",
        }
    }
}

/// Загруженный модуль: URL ответа, текст и политика реферера.
#[derive(Clone)]
pub(crate) struct Fetched {
    url: String,
    text: String,
    /// Политика заголовка `Referrer-Policy` ответа.
    referrer_policy: Option<String>,
}

impl Fetched {
    /// Ответ `r` с раскодированным текстом.
    pub(super) fn new(r: Response, text: String) -> Fetched {
        Fetched {
            text,
            referrer_policy: r.header_combined("referrer-policy").as_deref().and_then(crate::resources::header_referrer_policy),
            url: r.url.into(),
        }
    }

    pub(super) fn source(&self) -> ModuleSource {
        ModuleSource { url: self.url.clone(), text: self.text.clone() }
    }
}

/// Продолжение загрузки по ответу.
type Continue = Box<dyn FnOnce(&mut Scope<'_, '_>, Option<LoadResult>)>;

/// Предзагрузка модуля сканером: ответ ждёт загрузку карты или загрузка — ответ.
enum Preloaded {
    Waiting(Option<Continue>),
    Arrived(Option<LoadResult>),
}

type PreloadSlot = Rc<RefCell<Preloaded>>;

/// Предзагрузка модуля сканером: режим учётных данных и метаданные целостности запроса.
struct ModulePreload {
    url: Url,
    include_credentials: bool,
    integrity: IntegritySet,
    slot: PreloadSlot,
}

/// Состояние записи карты модулей (Blink `ModuleMap::Entry`).
enum State {
    /// Загрузка идёт: ждут карты модулей ядра (карта realm просит запись один раз) и `link`.
    Fetching { graphs: Vec<ModuleFetch>, links: Vec<PendingModulePreload> },
    /// Загружен до запроса ядра (`link rel=modulepreload`): текст ждёт граф.
    Loaded(Fetched),
    /// Загружен, текст отдан ядру (или запись CSS загружена).
    Settled,
}

struct MapEntry {
    url: Url,
    kind: Kind,
    state: State,
}

/// Параметры загрузки записи: ссылающийся модуль, параметры графа, метаданные целостности,
/// сведения CSP.
struct Params<'a> {
    referrer: Option<&'a str>,
    options: &'a FetchOptions,
    integrity: &'a IntegritySet,
    inherited: Inherited,
}

impl Host {
    /// Предзагрузка модуля сканером (`type=module` и `link rel=modulepreload`; Blink
    /// `PreloadRequest::Start` для `ScriptType::kModule`): режим `cors`, параметры —
    /// [`options`] атрибутов и политики документа сканера; учтена в сети модулей, запрос
    /// уходит в [`Host::send`]. `fetchpriority` не применяется (долг SPEC).
    pub(super) fn preload_module(&self, cx: &mut Scope<'_, '_>, sub: SubPreload) -> (Request, Reply) {
        let window = self.window.get(cx);
        let options = options(sub.cross_origin, sub.referrer_policy.as_deref(), sub.document_referrer_policy);
        let url = sub.url;
        self.modules.forget_classic(&url);
        let request = module_request(cx, window, url.clone(), Kind::Core(ModuleType::JavaScript), None, &options);
        let load = Load::new(cx, Some(window), &request, sub.initiator, sub.render_blocking);
        let slot: PreloadSlot = Rc::new(RefCell::new(Preloaded::Waiting(None)));
        let sl = slot.clone();
        let integrity = IntegritySet::parse(sub.integrity.as_deref());
        let include_credentials = options.include_credentials;
        self.modules.preloads.borrow_mut().push(ModulePreload { url, include_credentials, integrity, slot });
        let remote = event_loop::remote(cx, TaskSource::Networking, move |cx, result: Option<LoadResult>| {
            load.settle(cx, result.as_ref());
            let waiting = match &mut *sl.borrow_mut() {
                Preloaded::Waiting(f) => f.take(),
                Preloaded::Arrived(_) => None,
            };
            match waiting {
                Some(then) => then(cx, result),
                None => *sl.borrow_mut() = Preloaded::Arrived(result),
            }
            Ok(())
        });
        (request, Reply::to_loop(remote))
    }

    /// `link rel=modulepreload` (Blink `ModulePreloadIfNeeded` → `FetchSingle` без потомков):
    /// запись карты модулей (URL, тип) — уже есть: `load` задачей (загружающаяся — по её итогу), без
    /// запроса; нет — загрузка ([`Net::start`]) с параметрами атрибутов `link`, реферер —
    /// документ. `integrity` только сверяется с предзагрузкой (проверка содержимого — долг SPEC).
    pub(super) fn link_module_preload(&self, cx: &mut Scope<'_, '_>, request: LinkModulePreload, link: PendingModulePreload) {
        let kind = match request.module {
            ModulePreloadAs::Script => Kind::Core(ModuleType::JavaScript),
            ModulePreloadAs::Json => Kind::Core(ModuleType::Json),
            ModulePreloadAs::Style => Kind::Css,
        };
        let net = &self.modules;
        {
            let mut map = net.map.borrow_mut();
            match map.iter_mut().find(|e| e.url == request.url && e.kind == kind).map(|e| &mut e.state) {
                Some(State::Fetching { links, .. }) => {
                    links.push(link);
                    return;
                }
                Some(State::Loaded(_) | State::Settled) => {
                    link.finish(cx, true);
                    return;
                }
                None => map.push(MapEntry {
                    url: request.url.clone(),
                    kind,
                    state: State::Fetching { graphs: Vec::new(), links: vec![link] },
                }),
            }
        }
        let options = options(request.cross_origin, request.referrer_policy.as_deref(), None);
        let integrity = IntegritySet::parse(request.integrity.as_deref());
        // CSP: `nonce` и `integrity` элемента, не разборщиком (Blink `ModulePreloadIfNeeded`).
        let csp = Initiator::element(request.nonce, request.integrity.unwrap_or_default(), false);
        let params =
            Params { referrer: None, options: &options, integrity: &integrity, inherited: Inherited { csp, render_blocking: false, recorded: true } };
        net.start(cx, request.url, kind, params);
    }
}

impl Net {
    /// Новая загрузка скрипта или модуля `url` занимает его место в кэше памяти (Blink
    /// `MemoryCache`: один ресурс на URL).
    pub(super) fn forget_classic(&self, url: &Url) {
        self.classic.borrow_mut().retain(|r| !super::same_resource(&r.url, url));
    }

    /// Сведения CSP корня графа `<script type=module src=url>` (Blink `ScriptLoader::PrepareScript`:
    /// `nonce`, `integrity`, вставка разборщиком): их берёт запрос ядра этого URL без ссылающегося
    /// скрипта.
    pub(super) fn root(&self, url: Url, csp: Initiator, render_blocking: bool) {
        let mut roots = self.roots.borrow_mut();
        roots.retain(|(u, ..)| *u != url);
        roots.push((url, Inherited { csp, render_blocking, recorded: true }));
    }

    /// Снять сведения корня `url`, не взятые ядром (запись уже в карте модулей): ядро просит
    /// корень синхронно внутри `module::fetch_graph`, позже он не нужен — без накопления.
    pub(super) fn forget_root(&self, url: &Url) {
        self.roots.borrow_mut().retain(|(u, ..)| u != url);
    }

    /// Сведения CSP, блокировка отрисовки и мир загрузки записи `url` по ссылающемуся скрипту `referrer`: корень — от
    /// [`Net::root`], потомок и `import()` модуля — от модуля; остальные (корень inline, `import()`
    /// классического скрипта) — неизвестны.
    fn inherited(&self, cx: &mut Scope<'_, '_>, url: &Url, referrer: Option<&str>) -> Inherited {
        match referrer {
            None => {
                let mut roots = self.roots.borrow_mut();
                let at = roots.iter().position(|(u, ..)| u == url);
                at.map(|i| roots.remove(i).1)
            }
            Some(r) => self.descendants.borrow().iter().rev().find(|(u, _)| u == r).map(|(_, i)| i.clone()),
        }
        .unwrap_or_else(|| Inherited {
            csp: Initiator::UNKNOWN,
            render_blocking: false,
            recorded: untra_js::current_world(cx).is_main(),
        })
    }

    /// Загрузка модуля для карты модулей realm окна (ядро просит запись один раз): запись,
    /// начатая `link rel=modulepreload`, — её итог (без запроса), иначе загрузка
    /// ([`Net::start`]) с параметрами графа.
    fn fetch_module(self: &Rc<Self>, cx: &mut Scope<'_, '_>, url: Url, ty: ModuleType, done: ModuleFetch) {
        let kind = Kind::Core(ty);
        let loaded = {
            let mut map = self.map.borrow_mut();
            let at = map.iter().position(|e| e.url == url && e.kind == kind);
            match at.map(|i| &mut map[i].state) {
                Some(State::Fetching { graphs, .. }) => {
                    graphs.push(done);
                    return;
                }
                Some(state @ State::Loaded(_)) => match std::mem::replace(state, State::Settled) {
                    State::Loaded(f) => Some(f),
                    _ => unreachable!("запись — загруженная"),
                },
                // Итог отдан карте ядра, а запись просит снова (другая карта того же окна): новая загрузка.
                Some(State::Settled) => {
                    map.remove(at.expect("запись найдена"));
                    None
                }
                None => None,
            }
        };
        if let Some(f) = loaded {
            event_loop::post_task(cx, TaskSource::Networking, move |cx| {
                done.finish(cx, Some(f.source()));
                Ok(())
            });
            return;
        }
        let referrer = done.referrer().map(str::to_owned);
        let mut options = done.options().clone();
        if let Some(policy) = referrer.as_deref().and_then(|r| self.policies.of(r)) {
            options.referrer_policy = policy;
        }
        self.map.borrow_mut().push(MapEntry {
            url: url.clone(),
            kind,
            state: State::Fetching { graphs: vec![done], links: Vec::new() },
        });
        // Метаданные целостности графа ядро не передаёт (долг SPEC): пустые.
        let integrity = IntegritySet::default();
        let inherited = self.inherited(cx, &url, referrer.as_deref());
        let params = Params {
            referrer: referrer.as_deref(),
            options: &options,
            integrity: &integrity,
            inherited,
        };
        self.start(cx, url, kind, params);
    }

    /// Загрузка записи (URL, тип) (Blink `ModuleScriptLoader::Fetch` → `ResourceFetcher::MatchPreload`):
    /// предзагрузка сканера того же URL с тем же режимом учётных данных забирается
    /// (`Resource::CanReuse`: режим запроса модулей — всегда `cors`, политика реферера и
    /// назначение не сравниваются), если непустые метаданные целостности загрузки — те же
    /// (`MustRefetchDueToIntegrityMetadata`); иначе — запрос ([`module_request`]). Итог —
    /// [`Net::settle`].
    fn start(self: &Rc<Self>, cx: &mut Scope<'_, '_>, url: Url, kind: Kind, params: Params<'_>) {
        let include_credentials = params.options.include_credentials;
        let preloaded = {
            let mut p = self.preloads.borrow_mut();
            p.iter()
                .position(|m| {
                    m.url == url && m.include_credentials == include_credentials && !params.integrity.must_refetch(&m.integrity)
                })
                .map(|i| p.remove(i).slot)
        };
        let net = Rc::downgrade(self);
        let request_url = url.clone();
        let inherited = params.inherited;
        let (initiator, render_blocking, recorded) = (inherited.csp.clone(), inherited.render_blocking, inherited.recorded);
        let then = move |cx: &mut Scope<'_, '_>, result: Option<LoadResult>| {
            if let Some(net) = net.upgrade() {
                net.settle(cx, &request_url, kind, result, inherited);
            }
        };
        if let Some(slot) = preloaded {
            let arrived = match std::mem::replace(&mut *slot.borrow_mut(), Preloaded::Waiting(None)) {
                Preloaded::Arrived(result) => Some(result),
                Preloaded::Waiting(_) => None,
            };
            match arrived {
                Some(result) => event_loop::post_task(cx, TaskSource::Networking, move |cx| {
                    then(cx, result);
                    Ok(())
                }),
                None => *slot.borrow_mut() = Preloaded::Waiting(Some(Box::new(then))),
            }
            return;
        }
        let window = self.window.get(cx);
        self.forget_classic(&url);
        let request = module_request(cx, window, url, kind, params.referrer, params.options);
        let (csp, destination) = (untra_dom::csp_policies(cx, window), request.destination);
        let allowed = crate::csp::allow(cx, &csp, destination, &request.url, &initiator);
        let load =
            if recorded { Load::any_world(cx, Some(window), &request, "script", render_blocking) } else { Load::none() };
        let record = load.clone();
        let remote = event_loop::remote(cx, TaskSource::Networking, move |cx, result: Option<LoadResult>| {
            let result = crate::csp::checked(cx, &csp, destination, result, &initiator);
            record.settle(cx, result.as_ref());
            then(cx, result);
            Ok(())
        });
        if !allowed {
            load.finish(cx, None);
            return Reply::to_loop(remote).send(Err(crate::csp::blocked()));
        }
        super::send(self.loader.as_ref(), request, Reply::to_loop(remote));
    }

    /// Итог загрузки записи (Blink `ModuleMap::Entry::NotifyNewSingleModuleFinished`): карты
    /// ядра получают его сейчас, `link` — `load`/`error` задачей; без карт загруженный ждёт
    /// запрос ядра; неудача из карты удаляется (Blink `ModuleMapDoNotCacheFailedFetch`).
    fn settle(&self, cx: &mut Scope<'_, '_>, url: &Url, kind: Kind, result: Option<LoadResult>, from: Inherited) {
        let fetched = process(result, url, kind);
        let ok = fetched.is_some();
        if let Some(f) = &fetched {
            self.policies.note(f);
            // Параметры потомков (HTML «descendant script fetch options»): целостность — не корня.
            let csp = Initiator { integrity: String::new(), integrity_known: false, ..from.csp };
            let child = Inherited { csp, ..from };
            let mut d = self.descendants.borrow_mut();
            d.retain(|(u, ..)| *u != f.url && u != url.as_str());
            d.push((url.to_string(), child.clone()));
            if f.url != url.as_str() {
                d.push((f.url.clone(), child));
            }
        }
        let (graphs, links) = {
            let mut map = self.map.borrow_mut();
            let Some(i) = map.iter().position(|e| e.url == *url && e.kind == kind && matches!(e.state, State::Fetching { .. }))
            else {
                return;
            };
            let (graphs, links) = match std::mem::replace(&mut map[i].state, State::Settled) {
                State::Fetching { graphs, links } => (graphs, links),
                _ => unreachable!("запись — загружающаяся"),
            };
            match &fetched {
                None => drop(map.remove(i)),
                Some(f) if graphs.is_empty() && kind != Kind::Css => map[i].state = State::Loaded(f.clone()),
                Some(_) => {}
            }
            (graphs, links)
        };
        for link in links {
            link.finish(cx, ok);
        }
        for done in graphs {
            done.finish(cx, fetched.as_ref().map(Fetched::source));
        }
    }
}
