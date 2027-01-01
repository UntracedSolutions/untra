//! Скрипты документа (ADR 025, ADR 034): inline и внешние классические
//! (`<script src>`), модульные (`type=module`, граф — ядро `glue::module`, сеть —
//! [`modules`]) и карты импорта (`type=importmap`), `async` и `defer`, события
//! `load`/`error` элемента и HTML «the end».
//!
//! Разбор блокирующий: разборщик `untra-dom` останавливается на `</script>` и
//! зовёт исполнитель ([`Host`], `ScriptHost`); inline исполняется сразу, внешний
//! без `async`/`defer` — «pending parsing-blocking script»: разбор ждёт доставку
//! (задачей цикла, не блокируя цикл), после исполнения продолжается отдельной
//! задачей. Загрузки начинаются до разбора по сканеру предзагрузки (как Chrome)
//! и забираются элементами, когда разборщик до них доходит.
//!
//! XML-документ окна (XHTML, SVG) разбирает `untra_dom::XmlParser` (Blink
//! `XMLDocumentParser` с `XMLParserScriptRunner`): `defer` — как блокирующий,
//! модуль без `async` не исполняется, разбор после блокирующего продолжается сразу.

mod integrity;
mod modules;
pub(crate) mod worker_modules;

use crate::encoding::{self, Mime};
use crate::lifecycle::{Lifecycle, Track};
use crate::navtiming::Load;
use crate::resources;
use crate::loader::{
    Destination, LoadResult, ReferrerPolicy, Reply, Request, ResourceLoader, Tainting,
};
use std::cell::RefCell;
use std::collections::{BTreeSet, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;
use integrity::IntegritySet;
use untra_dom::{
    CrossOrigin, HtmlParser, Node, NodeKind, ParseState, ParsedScript, Preload, ScriptHost, ScriptKind, SubPreload, Subresource, Window,
    XmlParser,
};
use untra_js::event_loop::{self, TaskSource};
use untra_js::{Gc, Root, Scope};
use untra_js_core::glue::{self, GlobalRef};
use untra_js_core::glue::module::{self, FetchOptions, GraphDone, ModuleScript};
use untra_js_core::v8;
use encoding_rs::Encoding;
use url::Url;

/// Скрипт, исполненный клеем: классический скрипт в текущем контексте.
pub(crate) struct Classic<'a> {
    pub text: &'a str,
    /// Имя ресурса (`ScriptOrigin`): URL документа для inline, URL ответа для внешнего.
    pub name: &'a str,
    /// Строка документа начала текста, с 1 (0 и 1 — с начала).
    pub line: u32,
    /// `ScriptOrigin::is_shared_cross_origin`: ошибки не приглушаются (inline,
    /// внешний того же происхождения); `false` — HTML «muted errors».
    pub shared: bool,
}

/// Исполняет классический скрипт: исключение — HTML «report an exception»
/// (событие `error` окна, не отменено — `Uncaught …` в stderr); прерывание
/// сторожем здесь не сообщается. Затем контрольная точка микрозадач.
pub(crate) fn run_classic(scope: &mut v8::PinScope<'_, '_>, script: &Classic<'_>) {
    run_classic_string(scope, script);
}

/// Как [`run_classic`]; результат скрипта — строка: `Some` (HTML «navigate to a
/// `javascript:` URL», Blink `ScriptController::ExecuteJavaScriptURL`).
pub(crate) fn run_classic_string(scope: &mut v8::PinScope<'_, '_>, script: &Classic<'_>) -> Option<String> {
    run_classic_in(scope, script, None)
}

/// Как [`run_classic_string`]; `host` — базовый URL скрипта и его параметры загрузки
/// для `import()` из него (опции хоста, `glue::module::host_options`); `None` — без
/// опций (базовый URL — имя ресурса).
fn run_classic_in(scope: &mut v8::PinScope<'_, '_>, script: &Classic<'_>, host: Option<(&str, &FetchOptions)>) -> Option<String> {
    let (caught, result) = {
        v8::tc_scope!(let tc, scope);
        let Some(src) = v8::String::new(tc, script.text) else {
            eprintln!("source is too large");
            return None;
        };
        let Some(name) = v8::String::new(tc, script.name) else {
            eprintln!("resource name is too long");
            return None;
        };
        let line = i32::try_from(script.line.saturating_sub(1)).unwrap_or(0);
        let opts = host.map(|(base, options)| module::host_options(tc, base, options));
        // Как у Chrome для классического скрипта: не `opaque`, номер скрипта
        // назначает V8; `shared_cross_origin` — по происхождению ответа.
        let origin = v8::ScriptOrigin::new(
            tc,
            name.into(),
            line,
            0,
            script.shared,
            -1,
            None,
            false,
            false,
            false,
            opts,
        );
        match v8::Script::compile(tc, src, Some(&origin)).and_then(|s| s.run(tc)) {
            Some(v) => (None, v.is_string().then(|| v.to_rust_string_lossy(tc))),
            // Сообщение `TryCatch` — место броска (или синтаксической ошибки).
            None if tc.can_continue() => (tc.exception().map(|e| glue::caught(e, tc.message())), None),
            None => (None, None),
        }
    };
    if let Some(c) = caught {
        event_loop::report_caught(glue::cx(scope), c);
    }
    glue::microtask_checkpoint(scope);
    result
}

/// Сообщение о входе, прерванном сторожем.
fn report_interrupt(what: &str, fired: bool, timeout: Option<Duration>) {
    if fired {
        crate::log_error(&crate::interrupted(what, timeout));
    }
}

/// Подключён ли элемент к документу окна.
fn connected<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, doc: Gc<'s, Node>) -> bool {
    let root = untra_dom::shadow_including_root(cx, el);
    Gc::ptr_eq(root, doc)
}

/// Текст классического скрипта (HTML «fetch a classic script»): BOM, затем
/// `charset` ответа, иначе кодировка документа (атрибут `charset` элемента —
/// долг: `untra_dom::ParsedScript` его не отдаёт); ошибки — заменой.
pub(crate) fn decode(body: &[u8], mime: Option<&Mime>, document: &'static Encoding) -> String {
    let enc = mime.and_then(Mime::charset).unwrap_or(document);
    encoding::decode(body, enc).0
}

/// Fetch «fetch a classic script», обработка ответа: сеть, статус не «ok»,
/// ORB для непрозрачного ответа, Fetch «should response be blocked due to its MIME type» (`image/*`,
/// `audio/*`, `video/*`, `text/csv`) и «due to nosniff» — `Failed` (строка в
/// stderr, как консоль); иначе текст и приглушение ошибок: ответ
/// непрозрачен (режим `no-cors`, хотя бы один URL цепочки другого
/// происхождения, чем документ) — `shared = false`.
fn process(
    result: Option<LoadResult>,
    request_url: &Url,
    doc_origin: &url::Origin,
    doc_encoding: &'static Encoding,
) -> Fetched {
    let fail = |why: String| {
        crate::log_error(&format!("untra: script {}: {why}", untra_url::without_userinfo(request_url.as_str())));
        Fetched::Failed
    };
    let r = match result {
        None => return fail("loader dropped the request".into()),
        Some(Err(e)) => return fail(e.0),
        Some(Ok(r)) => r,
    };
    // ORB сетевого сервиса (назначение `script` — блок как сетевая ошибка).
    if r.tainting == crate::loader::Tainting::Opaque && !untra_web::orb::allows(r.status, &r.headers, &r.body) {
        return fail("response blocked by ORB".into());
    }
    if !(200..=299).contains(&r.status) {
        return fail(format!("status {}", r.status));
    }
    let extracted = encoding::extract_mime(&r);
    let mime = extracted.as_ref().map_or("", |m| m.essence.as_str());
    // Проверка типа — у сетевых ответов: Chrome 157 исполняет и `data:image/png,…`, и `blob:` с типом
    // `image/png` (сверено).
    let blocked_type = mime.starts_with("image/") || mime.starts_with("audio/") || mime.starts_with("video/") || mime == "text/csv";
    if blocked_type && !matches!(r.url.scheme(), "data" | "blob") {
        return fail(format!("MIME type '{mime}' is not executable"));
    }
    // Fetch «determine nosniff»: первое значение заголовка.
    let nosniff = encoding::header_values(&r, "x-content-type-options")
        .is_some_and(|v| v[0].eq_ignore_ascii_case("nosniff"));
    if nosniff && !untra_dom::is_javascript_mime(mime) {
        return fail(format!("MIME type '{mime}' is not executable under nosniff"));
    }
    // CORS-same-origin: проверка CORS пройдена (`crossorigin`) или вся цепочка — того же
    // происхождения; `blob:` отдаётся только своему происхождению, в том числе непрозрачному.
    let shared = r.tainting == Tainting::Cors
        || r.url.scheme() == "blob"
        || std::iter::once(request_url)
            .chain(r.redirects.iter())
            .chain(std::iter::once(&r.url))
            .all(|u| u.origin() == *doc_origin);
    crate::note_address(&r.url);
    Fetched::Script(Text { source: decode(&r.body, extracted.as_ref(), doc_encoding).into(), url: r.url, shared })
}

/// Ответ остаётся в кэше памяти: без ошибки ресурса (сеть, ORB, статус от 400; Blink
/// `ResourceLoader::DidReceiveResponse` → `Resource::FinishAsError` убирает ресурс из
/// `MemoryCache`) и без `Cache-Control: no-store` (`HasCacheControlNoStoreHeader`).
fn reusable_response(result: Option<&LoadResult>) -> bool {
    let Some(Ok(r)) = result else { return false };
    let blocked = r.tainting == Tainting::Opaque && !untra_web::orb::allows(r.status, &r.headers, &r.body);
    let no_store = encoding::header_values(r, "cache-control")
        .is_some_and(|v| v.iter().any(|d| d.trim().eq_ignore_ascii_case("no-store")));
    !blocked && r.status < 400 && !no_store
}

/// Текст внешнего классического скрипта.
#[derive(Clone)]
struct Text {
    source: Rc<str>,
    url: Url,
    shared: bool,
}

/// Исход загрузки внешнего скрипта или графа модуля для исполнения.
enum Fetched {
    Script(Text),
    /// Граф модуля (`None` — загрузка не удалась: событие `error`); `external` —
    /// корень по `src` (после исполнения — `load`).
    Module { script: Option<ModuleScript>, external: bool },
    /// Fetch «network error» или отказ по статусу и типу: событие `error`.
    Failed,
}

/// Кто ждёт доставку загрузки.
enum Waiter {
    /// Предзагрузка: разборщик до элемента ещё не дошёл.
    Unclaimed,
    /// «pending parsing-blocking script».
    Blocking,
    /// «list of scripts that will execute when the document has finished parsing».
    Deferred,
    /// «set of scripts that will execute as soon as possible».
    Async(Root<Node>),
    /// «list of scripts that will execute in order as soon as possible».
    InOrder,
}

struct Fetch {
    result: Option<Fetched>,
    waiter: Waiter,
}

/// Загрузка, общая с обработчиком доставки.
type Slot = Rc<RefCell<Fetch>>;

enum Source {
    Inline { text: String, line: u32 },
    Network(Slot),
}

struct Entry {
    element: Root<Node>,
    source: Source,
}

impl Entry {
    fn ready(&self) -> bool {
        match &self.source {
            Source::Inline { .. } => true,
            Source::Network(slot) => slot.borrow().result.is_some(),
        }
    }
}

/// Разборщик документа окна.
#[derive(Clone)]
enum Parser {
    Html(Rc<HtmlParser>),
    /// Blink `XMLDocumentParser`: `document.write`/`open` нет.
    Xml(Rc<XmlParser>),
}

/// Атрибуты запроса классического скрипта (Blink `ScriptLoader::PrepareScript`,
/// `PreloadRequest::Start`): `crossorigin` — режим `cors` и учётные данные,
/// `referrerpolicy` (неизвестная — политика документа), `integrity` — разобранный набор для
/// сверки с предзагрузкой (проверка SRI у классических — долг SPEC).
#[derive(Clone)]
struct ClassicAttrs {
    cross_origin: Option<CrossOrigin>,
    referrer_policy: Option<ReferrerPolicy>,
    integrity: IntegritySet,
    /// `nonce`, `integrity` и вставка разборщиком для проверки CSP (ADR 106).
    csp: crate::csp::Initiator,
}

impl ClassicAttrs {
    fn of<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, parser_inserted: bool) -> Self {
        let integrity = el.attribute(cx, "integrity");
        ClassicAttrs {
            cross_origin: untra_dom::cross_origin(el.attribute(cx, "crossorigin").as_deref()),
            referrer_policy: el.attribute(cx, "referrerpolicy").as_deref().and_then(ReferrerPolicy::parse),
            integrity: IntegritySet::parse(integrity.as_deref()),
            csp: crate::csp::Initiator::element(untra_dom::element_nonce(cx, el), integrity.unwrap_or_default(), parser_inserted),
        }
    }

    /// Ответ предзагрузки с атрибутами `self` годится запросу с атрибутами `main` (Blink
    /// `ResourceFetcher::MatchPreload`): те же режим запроса и учётные данные
    /// (`Resource::CanReuse`; оба — от `crossorigin`), а непустые метаданные целостности
    /// `main` — те же (`MustRefetchDueToIntegrityMetadata`; сравниваются разобранные наборы).
    fn reusable_for(&self, main: &ClassicAttrs) -> bool {
        self.cross_origin == main.cross_origin && !main.integrity.must_refetch(&self.integrity)
    }
}

/// Загрузка классического скрипта в кэше памяти окна (Blink `MemoryCache` и
/// `ResourceFetcher::cached_resources_map_`): на URL без фрагмента — последняя, в том числе
/// начатая сканером; её берут следующие элементы с тем же адресом ([`Host::cached`]).
struct ClassicResource {
    url: Url,
    attrs: ClassicAttrs,
    state: RefCell<ResourceState>,
}

enum ResourceState {
    /// Грузится: места ждущих и поколения их разборов.
    Loading(Vec<(Slot, u32)>),
    /// `None` — тип ответа не исполняется.
    Done(Option<Text>),
}

/// URL одного ресурса: равны без фрагмента (Blink `MemoryCache::RemoveFragmentIdentifierIfNeeded`,
/// `PreloadKey`).
fn same_resource(a: &Url, b: &Url) -> bool {
    a[..url::Position::AfterQuery] == b[..url::Position::AfterQuery]
}

/// Загрузка классического скрипта сканером предзагрузки.
struct ClassicPreload {
    url: Url,
    attrs: ClassicAttrs,
    slot: Slot,
}

/// Состояние загрузки документа (сбрасывается `document.open`).
#[derive(Default)]
struct Runner {
    parser: Option<Parser>,
    /// Разборщик от `document.open` (Blink `kForceSynchronousParsing`): после блокирующего
    /// скрипта разбор продолжается сразу, а не отдельной задачей.
    sync: bool,
    pending: Option<Entry>,
    deferred: VecDeque<Entry>,
    /// «list of scripts that will execute in order as soon as possible» (Blink
    /// `ScriptRunner::pending_in_order_scripts_`).
    in_order: VecDeque<Entry>,
    /// Загрузки классических скриптов сканера предзагрузки.
    preloads: Vec<ClassicPreload>,
    /// Места `async`-модулей до итога графа: граф держит место слабо
    /// ([`Host::graph_done`]), очередей у `async` нет.
    async_modules: Vec<Slot>,
    /// Скрипты, задерживающие `load` окна (`async` и «по порядку»; Blink
    /// `IncrementLoadEventDelayCount` в `ScriptRunner::QueueScriptForExecution`).
    async_left: usize,
    parsed: bool,
    content_loaded: bool,
    /// «the end» этого разбора пройден.
    done: bool,
    /// Разбор прерван ([`ScriptHost::aborted`]): «the end» нет, остались только `async`.
    aborted: bool,
    /// Поколение разбора: доставки прерванного `document.open` разбора отбрасываются.
    generation: u32,
}

/// Исполнитель скриптов документа окна (`ScriptHost` разборщика). Держит
/// страница — до среды (корни уходят раньше изолята).
pub(crate) struct Host {
    window: Root<Window>,
    /// Контекст главного мира окна: в нём исполняются скрипты, из какого бы контекста их ни
    /// вставили (Blink `ClassicScript::RunScript` — `ToScriptStateForMainWorld`).
    context: GlobalRef<v8::Context>,
    loader: Option<Arc<dyn ResourceLoader>>,
    timeout: Option<Duration>,
    encoding: &'static Encoding,
    runner: RefCell<Runner>,
    /// Кадр окна и журнал жизненного цикла страницы.
    track: Track,
    /// Сеть модулей окна (учтена в [`modules`] до конца исполнителя).
    modules: Rc<modules::Net>,
}

impl Drop for Host {
    fn drop(&mut self) {
        modules::unregister(&self.modules);
    }
}

/// HTML «execute the script element»: исполнение (inline или ответ) и `load`,
/// либо `error` для неудачной загрузки.
fn execute(scope: &mut v8::PinScope<'_, '_>, w: &Root<Window>, entry: Entry, timeout: Option<Duration>) {
    let el = entry.element;
    match entry.source {
        Source::Inline { text, line } => {
            let cx = glue::cx(scope);
            let window = w.get(cx);
            let name = String::from(window.url(cx));
            let base = String::from(untra_dom::document_base_url(cx, window));
            let e = el.get(cx);
            let options = modules::fetch_options(cx, e);
            let s = Classic { text: &text, name: &name, line, shared: true };
            untra_dom::set_current_script(cx, e);
            let (_, fired) = glue::watched(scope, |scope| run_classic_in(scope, &s, Some((&base, &options))));
            let cx = glue::cx(scope);
            untra_dom::clear_current_script(cx);
            report_interrupt("script", fired, timeout);
        }
        Source::Network(slot) => {
            let fetched = slot.borrow_mut().result.take().unwrap_or(Fetched::Failed);
            let (_, fired) = glue::watched(scope, |scope| match fetched {
                Fetched::Script(Text { source, url, shared }) => {
                    let s = Classic { text: &source, name: url.as_str(), line: 0, shared };
                    let cx = glue::cx(scope);
                    let e = el.get(cx);
                    let options = modules::fetch_options(cx, e);
                    untra_dom::set_current_script(cx, e);
                    run_classic_in(scope, &s, Some((url.as_str(), &options)));
                    let cx = glue::cx(scope);
                    untra_dom::clear_current_script(cx);
                    let e = el.get(cx);
                    untra_dom::fire_element_event(cx, e, "load");
                }
                // HTML «execute the script element» для модуля: `currentScript` —
                // `null`, исполнение (ошибка графа — в обработчик ошибок), `load` —
                // только у внешнего.
                Fetched::Module { script: Some(m), external } => {
                    let cx = glue::cx(scope);
                    m.run(cx);
                    if external {
                        let e = el.get(cx);
                        untra_dom::fire_element_event(cx, e, "load");
                    }
                }
                Fetched::Failed | Fetched::Module { script: None, .. } => {
                    let cx = glue::cx(scope);
                    let e = el.get(cx);
                    untra_dom::fire_element_event(cx, e, "error");
                }
            });
            report_interrupt("script", fired, timeout);
        }
    }
}

impl Host {
    fn generation(&self) -> u32 {
        self.runner.borrow().generation
    }

    /// Разбор поколения `generation` заменён `document.open` или прерван.
    fn stale(&self, generation: u32) -> bool {
        let r = self.runner.borrow();
        r.generation != generation || r.aborted
    }

    /// Разбор и «the end» документа окончены: `load` окна разослан или отложен.
    pub(crate) fn done(&self) -> bool {
        self.runner.borrow().done
    }

    /// Документ исполнителя ушёл из окна (окно переиспользовано): его скрипты не исполняются.
    pub(crate) fn retire(&self) {
        let mut r = self.runner.borrow_mut();
        *r = Runner { generation: r.generation + 1, aborted: true, done: true, ..Runner::default() };
    }

    /// Запрос классического скрипта с атрибутами `attrs` и место для его исхода:
    /// без `crossorigin` — `no-cors` и `include`, с ним — `cors` и учётные данные по
    /// значению ([`resources::request`]); запрос уходит загрузчику в [`Host::send`]. Запись
    /// `resource` ([`Load`]) — до исхода ждущим; `render_blocking` — запрос блокирует отрисовку.
    fn request(
        self: &Rc<Self>,
        cx: &mut Scope<'_, '_>,
        url: Url,
        attrs: &ClassicAttrs,
        async_or_defer: bool,
        render_blocking: bool,
    ) -> (Slot, Request, Reply) {
        crate::note_address(&url);
        let slot: Slot = Rc::new(RefCell::new(Fetch { result: None, waiter: Waiter::Unclaimed }));
        let resource = Rc::new(ClassicResource {
            url: url.clone(),
            attrs: attrs.clone(),
            state: RefCell::new(ResourceState::Loading(vec![(slot.clone(), self.generation())])),
        });
        self.modules.forget_classic(&url);
        self.modules.classic.borrow_mut().push(resource.clone());
        let window = self.window.get(cx);
        let doc_url = window.url(cx);
        let policy = attrs.referrer_policy.or_else(|| resources::document_policy(window));
        let mut request = resources::request(cx, window, url.clone(), Destination::Script, attrs.cross_origin, policy);
        request.async_or_defer = async_or_defer;
        request.client_hints = resources::hints(cx, window);
        let load = Load::new(cx, Some(window), &request, "script", render_blocking);
        let doc_origin = doc_url.origin();
        let (me, enc) = (self.clone(), self.encoding);
        let (csp, initiator) = (untra_dom::csp_policies(cx, window), attrs.csp.clone());
        let remote = event_loop::remote(cx, TaskSource::Networking, move |cx, result: Option<LoadResult>| {
            let result = crate::csp::checked(cx, &csp, Destination::Script, result, &initiator);
            load.settle(cx, result.as_ref());
            let keep = reusable_response(result.as_ref()) && !me.load_finished(cx);
            let text = match process(result, &url, &doc_origin, enc) {
                Fetched::Script(t) => Some(t),
                _ => None,
            };
            if !keep {
                me.modules.classic.borrow_mut().retain(|r| !Rc::ptr_eq(r, &resource));
            }
            let state = resource.state.replace(ResourceState::Done(text.clone()));
            let ResourceState::Loading(waiting) = state else { return Ok(()) };
            for (slot, generation) in waiting {
                me.delivered(cx, &slot, text.clone().map_or(Fetched::Failed, Fetched::Script), generation);
            }
            Ok(())
        });
        (slot, request, Reply::to_loop(remote))
    }

    /// Место с исходом загрузки того же адреса из кэша памяти (Blink
    /// `ResourceFetcher::DetermineRevalidationPolicy`): режим и учётные данные те же, метаданные
    /// целостности подходят ([`ClassicAttrs::reusable_for`]); загружающаяся — всегда,
    /// загруженная — до конца `load` окна (`IsLoadComplete`; после него — запрос через кэш HTTP
    /// сети, а после `document.open` — снова) и если осталась в кэше ([`reusable_response`]).
    /// Отзыв `blob:` URL убирает из кэша и загружающуюся (Blink `URLFileAPI::revokeObjectURL` →
    /// `MemoryCache::RemoveURLFromCache`).
    fn cached(&self, cx: &mut Scope<'_, '_>, url: &Url, attrs: &ClassicAttrs) -> Option<Slot> {
        let found = self.modules.classic.borrow().iter().find(|r| same_resource(&r.url, url)).cloned()?;
        if !found.attrs.reusable_for(attrs) {
            return None;
        }
        if url.scheme() == "blob" {
            let origin = self.window.get(cx).origin_text(cx);
            if !untra_web::blob_url_exists(&origin, url) {
                return None;
            }
        }
        let slot: Slot = Rc::new(RefCell::new(Fetch { result: None, waiter: Waiter::Unclaimed }));
        let complete = self.load_finished(cx);
        match &mut *found.state.borrow_mut() {
            ResourceState::Loading(waiting) => waiting.push((slot.clone(), self.generation())),
            ResourceState::Done(_) if complete => return None,
            ResourceState::Done(text) => {
                slot.borrow_mut().result = Some(text.clone().map_or(Fetched::Failed, Fetched::Script));
            }
        }
        Some(slot)
    }

    /// Место запроса, запрещённого CSP: ошибка сети задачей, как ответ загрузчика (Blink
    /// `ResourceForBlockedRequest`, клиенту — `NotifyFinished` асинхронно); кэш памяти не тронут.
    fn csp_blocked(self: &Rc<Self>, cx: &mut Scope<'_, '_>) -> Slot {
        let slot: Slot = Rc::new(RefCell::new(Fetch { result: None, waiter: Waiter::Unclaimed }));
        let (me, place, generation) = (self.clone(), slot.clone(), self.generation());
        let remote = event_loop::remote(cx, TaskSource::Networking, move |cx, _: Option<LoadResult>| {
            me.delivered(cx, &place, Fetched::Failed, generation);
            Ok(())
        });
        Reply::to_loop(remote).send(Err(crate::csp::blocked()));
        slot
    }

    /// Запрос, уже разрешённый CSP, — загрузчику; без загрузчика — ошибка сети (событие `error`
    /// элемента).
    fn send(&self, cx: &mut Scope<'_, '_>, request: Request, reply: Reply) {
        let window = self.window.get(cx);
        send(self.loader.as_ref(), request, crate::netlog_origin::mark(cx, Some(window), "parser", None, reply));
    }

    fn delivered(self: &Rc<Self>, cx: &mut Scope<'_, '_>, slot: &Slot, fetched: Fetched, generation: u32) {
        if self.generation() != generation {
            return;
        }
        let waiter = {
            let mut f = slot.borrow_mut();
            f.result = Some(fetched);
            match &f.waiter {
                Waiter::Async(_) => Some(std::mem::replace(&mut f.waiter, Waiter::Unclaimed)),
                Waiter::Blocking => Some(Waiter::Blocking),
                Waiter::Deferred => Some(Waiter::Deferred),
                Waiter::InOrder => Some(Waiter::InOrder),
                Waiter::Unclaimed => None,
            }
        };
        match waiter {
            Some(Waiter::Async(element)) => self.run_async(cx, Entry { element, source: Source::Network(slot.clone()) }),
            Some(Waiter::Blocking) => self.drive(cx),
            Some(Waiter::Deferred) if self.runner.borrow().parsed => self.pump_end(cx),
            Some(Waiter::InOrder) => self.pump_in_order(cx),
            _ => {}
        }
    }

    /// Исполнение с HTML «ignore-destructive-writes counter» для внешнего и модуля.
    fn execute(&self, cx: &mut Scope<'_, '_>, entry: Entry) {
        // HTML «execute the script element»: «unblock rendering» до исполнения (Blink
        // `PendingScript::ExecuteScriptBlock` → `RemovePendingScript`).
        let e = entry.element.get(cx);
        untra_dom::script_render_unblock(cx, e);
        let window = self.window.get(cx);
        if !untra_dom::script_in_window_document(cx, e, window) {
            return;
        }
        let external = matches!(entry.source, Source::Network(_));
        let doc = Root::new(self.window.get(cx).document(cx));
        if external {
            let d = doc.get(cx);
            untra_dom::ignore_destructive_writes(cx, d, true);
        }
        {
            let pin = glue::pin(cx);
            let context = self.context.get(pin);
            let scope = &mut v8::ContextScope::new(pin, context);
            execute(scope, &self.window, entry, self.timeout);
        }
        if external {
            let d = doc.get(cx);
            untra_dom::ignore_destructive_writes(cx, d, false);
        }
    }

    fn run_async(self: &Rc<Self>, cx: &mut Scope<'_, '_>, entry: Entry) {
        self.execute(cx, entry);
        self.async_done(cx);
    }

    /// Blink `ScriptRunner::PendingScriptFinished` (`kInOrder`): готовые с начала очереди
    /// «по порядку» — каждый своей задачей `Networking` (исполнение, затем снятие задержки
    /// `load`); неготовый первый держит остальные.
    fn pump_in_order(self: &Rc<Self>, cx: &mut Scope<'_, '_>) {
        loop {
            let entry = {
                let mut r = self.runner.borrow_mut();
                match r.in_order.front() {
                    Some(e) if e.ready() => r.in_order.pop_front().expect("front"),
                    _ => return,
                }
            };
            let (me, generation) = (self.clone(), self.generation());
            event_loop::post_task(cx, TaskSource::Networking, move |cx| {
                if me.generation() == generation {
                    me.run_async(cx, entry);
                }
                Ok(())
            });
        }
    }

    /// Продолжает разбор документа окна; встал на блокирующем — исполняет его,
    /// если он загружен.
    fn drive(self: &Rc<Self>, cx: &mut Scope<'_, '_>) {
        let Some(parser) = self.runner.borrow().parser.clone() else { return };
        let state = match parser {
            Parser::Html(p) => p.run(cx),
            Parser::Xml(p) => p.run(cx),
        };
        if state == ParseState::Blocked {
            self.run_pending(cx);
        }
    }

    /// Исполняет загруженный «pending parsing-blocking script». HTML: разбор
    /// продолжает задача с нулевой задержкой (Chrome: таймер 0 мс из внешнего
    /// скрипта срабатывает раньше продолжения разбора). Разборщик от `document.open` продолжает
    /// сразу (Blink `ResumeParsingAfterPause`), но следующий уже загруженный скрипт исполняет
    /// задача ([`Host::blocked`]): пределы и отмена цикла проверяются между задачами, и скрипт,
    /// который пишет сам себя, их не обходит. XML: сразу (Blink
    /// `XMLParserScriptRunner::PendingScriptFinished` → `NotifyScriptExecuted` →
    /// `ResumeParsing`); следующий блокирующий там ещё не загружен — готовый
    /// исполнил [`Host::prepare_script`].
    fn run_pending(self: &Rc<Self>, cx: &mut Scope<'_, '_>) {
        let (entry, parser, sync) = {
            let mut r = self.runner.borrow_mut();
            let ready = r.pending.as_ref().is_some_and(Entry::ready) && r.parser.is_some();
            if !ready {
                return;
            }
            (r.pending.take().expect("pending"), r.parser.clone().expect("parser"), r.sync)
        };
        let parser = match parser {
            Parser::Html(p) => p,
            Parser::Xml(p) => {
                p.execute_blocking(cx, |cx| self.execute(cx, entry));
                return;
            }
        };
        parser.execute_blocking(cx, |cx| self.execute(cx, entry));
        if sync {
            if parser.run(cx) == ParseState::Blocked {
                self.clone().blocked(cx);
            }
            return;
        }
        let me = self.clone();
        event_loop::post_delayed_task(cx, TaskSource::Networking, Duration::ZERO, move |cx| {
            me.drive(cx);
            Ok(())
        });
    }

    /// HTML «the end» после «interactive»: `defer` по порядку, `DOMContentLoaded`,
    /// и если `async` не осталось — «complete» и `load` окна сразу (как Chrome,
    /// когда ждать нечего).
    fn pump_end(&self, cx: &mut Scope<'_, '_>) {
        let generation = self.generation();
        loop {
            // Скрипт открыл документ заново или прервал разбор (снял кадр, начал навигацию).
            if self.stale(generation) {
                return;
            }
            let next = {
                let mut r = self.runner.borrow_mut();
                match r.deferred.front() {
                    None => break,
                    Some(e) if !e.ready() => return,
                    Some(_) => r.deferred.pop_front().expect("front"),
                }
            };
            self.execute(cx, next);
        }
        let dcl = !std::mem::replace(&mut self.runner.borrow_mut().content_loaded, true);
        if dcl {
            self.watched(cx, "DOMContentLoaded", untra_dom::content_loaded);
            // Blink `Document::FinishedParsing`: `probe::DomContentLoadedEventFired` после рассылки.
            self.track.log.push(self.track.frame, self.track.document, Lifecycle::DomContentLoaded);
        }
        if !self.stale(generation) && self.runner.borrow().async_left == 0 {
            self.finish(cx);
        }
    }

    fn watched(&self, cx: &mut Scope<'_, '_>, what: &str, f: impl for<'s> FnOnce(&mut Scope<'s, '_>, Gc<'s, Window>)) {
        let window = &self.window;
        let (_, fired) = glue::watched(glue::pin(cx), |scope| {
            let cx = glue::cx(scope);
            let w = window.get(cx);
            f(cx, w);
        });
        report_interrupt(what, fired, self.timeout);
    }

    /// «complete» и `load` окна; открытому внутри рассылки `load` документу `load` не повторяется.
    fn finish(&self, cx: &mut Scope<'_, '_>) {
        if std::mem::replace(&mut self.runner.borrow_mut().done, true) {
            return;
        }
        // `probe::LoadEventFired` — после рассылки `load` окна: ждёт её в журнале до рассылки,
        // сразу или отложенной (таблицы стилей, медиа, кадры-потомки), — запись делает
        // `FrameHost::onload_handled`, в порядке Blink (окно раньше предков, которых оно завершило).
        let w = self.window.get(cx);
        if w.load_needed(cx) {
            self.track.log.defer(cx, self.track.frame, self.track.document, w);
        }
        self.watched(cx, "load", untra_dom::window_loaded);
        // Без хозяина кадров страницы — разосланные `load` в журнал здесь.
        self.track.log.settle(cx);
    }

    /// Blink `Document::LoadEventFinished`: рассылка `load` окна закончена (в его слушателях — нет).
    fn load_finished(&self, cx: &mut Scope<'_, '_>) -> bool {
        self.window.get(cx).load_dispatched(cx)
    }

    /// Исполнен `async`: если `DOMContentLoaded` уже был и `async` больше нет —
    /// `load` окна отдельной задачей с нулевой задержкой (Chrome: таймер 0 мс из
    /// последнего `async` срабатывает раньше `load`).
    fn async_done(self: &Rc<Self>, cx: &mut Scope<'_, '_>) {
        let ready = {
            let mut r = self.runner.borrow_mut();
            r.async_left = r.async_left.saturating_sub(1);
            r.async_left == 0 && r.content_loaded
        };
        if ready {
            let (me, generation) = (self.clone(), self.generation());
            event_loop::post_delayed_task(cx, TaskSource::DomManipulation, Duration::ZERO, move |cx| {
                if me.generation() == generation {
                    me.finish(cx);
                }
                Ok(())
            });
        }
    }
}

impl Host {
    /// HTML «prepare the script element» для вставленного разборщиком; `xml` —
    /// разборщиком XML (Blink `XMLParserScriptRunner::ProcessScriptElement`):
    /// модуль без `async` — сообщение консоли, `defer` — как блокирующий,
    /// загруженный блокирующий исполняется сразу (`false`). `in_order` — вставленный не
    /// разборщиком внешний без `async` со снятым «force async»
    /// ([`ScriptHost::prepare_inserted`]).
    fn prepare_script<'s>(
        self: Rc<Self>,
        cx: &mut Scope<'s, '_>,
        element: Gc<'s, Node>,
        xml: bool,
        in_order: bool,
        parser_inserted: bool,
    ) -> bool {
        let window = self.window.get(cx);
        let doc = window.document(cx);
        if !connected(cx, element, doc) {
            return false;
        }
        let Some(s) = untra_dom::parsed_script(cx, element) else { return false };
        if xml && s.kind == ScriptKind::Module && !s.is_async {
            crate::log_error(
                "Module scripts in XML documents are currently not supported. See crbug.com/717643",
            );
            return false;
        }
        // HTML: без `src` и с пустым текстом — ничего.
        if s.src.is_none() && s.text.is_empty() {
            return false;
        }
        match s.kind {
            ScriptKind::ImportMap => {
                self.import_map(cx, s);
                return false;
            }
            ScriptKind::Module => {
                self.prepare_module(cx, s, in_order, parser_inserted);
                return false;
            }
            // `nomodule` у классического — не исполняется (модули поддержаны).
            ScriptKind::Classic if s.nomodule => return false,
            ScriptKind::Classic => {}
        }
        let Some(src) = s.src else {
            if !s.text.is_empty() {
                self.execute(cx, Entry { element: s.element, source: Source::Inline { text: s.text, line: s.line } });
            }
            return false;
        };
        let base = untra_dom::document_base_url(cx, window);
        let url = if src.is_empty() { None } else { base.join(&src).ok() };
        let Some(url) = url else {
            // Пустой или неразборный `src` — `error` задачей элемента.
            error_task(cx, s.element);
            return false;
        };
        // HTML «prepare the script element», шаг 31.7: «block rendering».
        untra_dom::script_render_block(cx, element, true);
        let attrs = ClassicAttrs::of(cx, element, parser_inserted);
        // Blink `ResourceFetcher::RequestResource`: CSP (`PrepareRequest` → `CanRequest`) — до
        // `MatchPreload` и кэша памяти; запрещённый запрос предзагрузку не забирает.
        let csp = untra_dom::csp_policies(cx, window);
        let allowed = crate::csp::allow(cx, &csp, Destination::Script, &url, &attrs.csp);
        let preloaded = allowed.then(|| {
            let mut r = self.runner.borrow_mut();
            let at = r.preloads.iter().position(|p| same_resource(&p.url, &url) && p.attrs.reusable_for(&attrs));
            at.map(|i| r.preloads.remove(i).slot)
        });
        let reused = preloaded.flatten().or_else(|| allowed.then(|| self.cached(cx, &url, &attrs)).flatten());
        let slot = reused.unwrap_or_else(|| {
            let blocking = untra_dom::script_render_blocking(cx, element, true);
            if !allowed {
                Load::refused(cx, window, url, "script", blocking);
                return self.csp_blocked(cx);
            }
            // Blink `ScriptLoader::PrepareScript`: не от разборщика — `kLazyLoad`, как `async`.
            let (slot, request, reply) = self.request(cx, url, &attrs, s.is_async || s.defer || in_order, blocking);
            self.send(cx, request, reply);
            slot
        });
        let ready = slot.borrow().result.is_some();
        let entry = Entry { element: s.element, source: Source::Network(slot.clone()) };
        if in_order {
            {
                let mut r = self.runner.borrow_mut();
                r.async_left += 1;
                r.in_order.push_back(entry);
            }
            if ready {
                self.pump_in_order(cx);
            } else {
                slot.borrow_mut().waiter = Waiter::InOrder;
            }
            false
        } else if s.is_async {
            self.runner.borrow_mut().async_left += 1;
            if ready {
                let (me, generation) = (self.clone(), self.generation());
                event_loop::post_task(cx, TaskSource::Networking, move |cx| {
                    if me.generation() == generation {
                        me.run_async(cx, entry);
                    }
                    Ok(())
                });
            } else {
                slot.borrow_mut().waiter = Waiter::Async(entry.element);
            }
            false
        } else if s.defer && !xml {
            slot.borrow_mut().waiter = Waiter::Deferred;
            self.runner.borrow_mut().deferred.push_back(entry);
            false
        } else if xml && ready {
            // Blink `PendingScript::WatchForLoad` готового: исполнение внутри
            // `ProcessScriptElement`, разбор не встаёт.
            self.execute(cx, entry);
            false
        } else {
            slot.borrow_mut().waiter = Waiter::Blocking;
            self.runner.borrow_mut().pending = Some(entry);
            true
        }
    }
}

/// Событие `error` элемента задачей `DomManipulation`.
fn error_task(cx: &mut Scope<'_, '_>, el: Root<Node>) {
    event_loop::post_task(cx, TaskSource::DomManipulation, move |cx| {
        let e = el.get(cx);
        untra_dom::fire_element_event(cx, e, "error");
        Ok(())
    });
}

/// Логины и пароли ([`crate::userinfo_part`]), которые могут назвать сообщения о карте импорта
/// `text`: базового URL и адресов самой карты — разобранных от `base` и как записаны (неразобранные).
fn map_userinfo(text: &str, base: &Url) -> BTreeSet<String> {
    let mut out: BTreeSet<String> = crate::userinfo_part(base.as_str()).into_iter().collect();
    for s in crate::manifest::json_strings(text) {
        out.extend(crate::userinfo_part(&s));
        out.extend(base.join(&s).ok().and_then(|u| crate::userinfo_part(u.as_str())));
    }
    out
}

impl Host {
    /// HTML «prepare the script element» для карты импорта: внешняя — сообщение
    /// консоли и `error` задачей (Blink: внешних карт нет); inline — сразу
    /// «register an import map» с базовым URL документа (ошибка разбора — в
    /// обработчик ошибок окна, предупреждения — в stderr).
    fn import_map(&self, cx: &mut Scope<'_, '_>, s: ParsedScript) {
        if s.src.is_some() {
            crate::log_error("External import maps are not yet supported.");
            error_task(cx, s.element);
            return;
        }
        // Карта — у окна документа, а не у контекста вызвавшего `write` (Blink `Modulator::From` окна элемента).
        let pin = glue::pin(cx);
        let context = self.context.get(pin);
        let scope = &mut v8::ContextScope::new(pin, context);
        let cx = glue::cx(scope);
        let window = self.window.get(cx);
        let base = untra_dom::document_base_url(cx, window);
        let known = map_userinfo(&s.text, &base);
        known.iter().for_each(|u| crate::note_userinfo(u.clone()));
        let (_, fired) = glue::watched(glue::pin(cx), |scope| {
            module::register_import_map(glue::cx(scope), &s.text, base.as_str(), &mut |w| {
                eprintln!("{}", crate::hide_userinfo(&crate::cut(w, &known)));
            });
        });
        report_interrupt("import map", fired, self.timeout);
    }

    /// HTML «prepare the script element» для модуля: граф по `src` или inline
    /// (параметры загрузки — атрибуты элемента), затем очередь: «по порядку» (не
    /// от разборщика без `async`), `async` (и «force async»), иначе — после разбора
    /// вместе с `defer`. Разбор модуль не блокирует. Сведения CSP внешнего корня (`nonce`,
    /// `integrity`, `parser_inserted`) — сети модулей до запроса.
    fn prepare_module(self: Rc<Self>, cx: &mut Scope<'_, '_>, s: ParsedScript, in_order: bool, parser_inserted: bool) {
        // Граф — в карте модулей окна документа (как [`Host::import_map`]).
        let pin = glue::pin(cx);
        let context = self.context.get(pin);
        let scope = &mut v8::ContextScope::new(pin, context);
        let cx = glue::cx(scope);
        let window = self.window.get(cx);
        let e = s.element.get(cx);
        let options = modules::fetch_options(cx, e);
        let base = untra_dom::document_base_url(cx, window);
        let slot: Slot = Rc::new(RefCell::new(Fetch { result: None, waiter: Waiter::Unclaimed }));
        let done = self.graph_done(&slot, s.src.is_some());
        match &s.src {
            Some(src) => {
                let url = if src.is_empty() { None } else { base.join(src).ok() };
                let Some(url) = url else {
                    error_task(cx, s.element);
                    return;
                };
                untra_dom::script_render_block(cx, e, false);
                let csp = ClassicAttrs::of(cx, e, parser_inserted).csp;
                let blocking = untra_dom::script_render_blocking(cx, e, false);
                self.modules.root(url.clone(), csp, blocking);
                module::fetch_graph(cx, url.as_str(), options, done);
                self.modules.forget_root(&url);
            }
            None => {
                untra_dom::script_render_block(cx, e, false);
                let name = String::from(window.url(cx));
                module::inline_graph(cx, &s.text, &name, base.as_str(), s.line, options, done);
            }
        }
        let entry = Entry { element: s.element, source: Source::Network(slot.clone()) };
        let mut r = self.runner.borrow_mut();
        if in_order {
            r.async_left += 1;
            r.in_order.push_back(entry);
            slot.borrow_mut().waiter = Waiter::InOrder;
        } else if s.is_async {
            r.async_left += 1;
            r.async_modules.push(slot.clone());
            slot.borrow_mut().waiter = Waiter::Async(entry.element);
        } else {
            slot.borrow_mut().waiter = Waiter::Deferred;
            r.deferred.push_back(entry);
        }
    }

    /// Итог графа модуля — в место `slot` (держат его очереди исполнителя; граф —
    /// только слабо: ждущие лежат в карте модулей кучи).
    fn graph_done(self: &Rc<Self>, slot: &Slot, external: bool) -> GraphDone {
        let (me, sl, generation) = (Rc::downgrade(self), Rc::downgrade(slot), self.generation());
        Box::new(move |cx: &mut Scope<'_, '_>, script: Option<ModuleScript>| {
            if let (Some(me), Some(sl)) = (me.upgrade(), sl.upgrade()) {
                me.runner.borrow_mut().async_modules.retain(|s| !Rc::ptr_eq(s, &sl));
                me.delivered(cx, &sl, Fetched::Module { script, external }, generation);
            }
        })
    }
}

impl ScriptHost for Host {
    /// HTML «prepare the script element» для вставленного разборщиком.
    fn prepare<'s>(self: Rc<Self>, cx: &mut Scope<'s, '_>, element: Gc<'s, Node>) -> bool {
        self.prepare_script(cx, element, false, false, true)
    }

    /// Не от разборщика (Blink `ScriptLoader::PrepareScript` с `kDeny`): `in_order` —
    /// очередь «по порядку» (Blink `ScriptRunner`, `kInOrder`), иначе — как `async`.
    fn prepare_inserted<'s>(self: Rc<Self>, cx: &mut Scope<'s, '_>, element: Gc<'s, Node>, in_order: bool) {
        let blocking = self.prepare_script(cx, element, false, in_order, false);
        debug_assert!(!blocking, "не от разборщика — не блокирует разбор");
    }

    /// Blink `XMLParserScriptRunner::ProcessScriptElement`: контрольная точка
    /// микрозадач, затем «prepare the script element» разбора XML.
    fn prepare_xml<'s>(self: Rc<Self>, cx: &mut Scope<'s, '_>, element: Gc<'s, Node>) -> bool {
        let (_, fired) = glue::watched(glue::pin(cx), glue::microtask_checkpoint);
        report_interrupt("microtasks", fired, self.timeout);
        self.prepare_script(cx, element, true, false, true)
    }

    fn blocked(self: Rc<Self>, cx: &mut Scope<'_, '_>) {
        // Загруженный исполнится задачей (не внутри `document.write`), иначе — по доставке.
        if self.runner.borrow().pending.as_ref().is_some_and(Entry::ready) {
            event_loop::post_task(cx, TaskSource::Networking, move |cx| {
                self.run_pending(cx);
                Ok(())
            });
        }
    }

    fn parsing_finished(&self, cx: &mut Scope<'_, '_>) {
        self.runner.borrow_mut().parsed = true;
        let generation = self.generation();
        self.watched(cx, "readystatechange", untra_dom::document_interactive);
        if !self.stale(generation) {
            self.pump_end(cx);
        }
    }

    fn aborted(&self, _cx: &mut Scope<'_, '_>) {
        let parser = {
            let mut r = self.runner.borrow_mut();
            r.aborted = true;
            r.done = true;
            r.parsed = false;
            r.pending = None;
            r.deferred.clear();
            r.parser.take()
        };
        if let Some(Parser::Xml(p)) = parser {
            p.abort();
        }
    }

    fn module_preload(
        self: Rc<Self>,
        cx: &mut Scope<'_, '_>,
        request: untra_dom::ModulePreload,
        pending: untra_dom::PendingModulePreload,
    ) {
        self.link_module_preload(cx, request, pending);
    }

    fn opened(&self, _cx: &mut Scope<'_, '_>, parser: Rc<HtmlParser>) {
        {
            let mut r = self.runner.borrow_mut();
            *r = Runner {
                parser: Some(Parser::Html(parser)),
                sync: true,
                generation: r.generation + 1,
                ..Runner::default()
            };
        }
        // Blink `Document::open` → `FrameLoader::DidExplicitOpen` → `probe::DidOpenDocument`.
        self.track.log.push(self.track.frame, self.track.document, Lifecycle::Opened);
    }
}

/// Создаёт исполнитель, начинает загрузки сканера предзагрузки и разбирает
/// `html` в документ окна `window`. Синхронно — всё, что готово без сети
/// (разбор и inline до первого внешнего блокирующего, без внешних — и «the
/// end»); остальное — задачами цикла по мере доставок.
#[allow(clippy::too_many_arguments)]
pub(crate) fn start<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: Gc<'s, Window>,
    html: &str,
    loader: Option<Arc<dyn ResourceLoader>>,
    timeout: Option<Duration>,
    encoding: &'static Encoding,
    track: Track,
    before: impl FnOnce(&mut Scope<'_, '_>) -> bool,
) -> Rc<Host> {
    let host = new_host(scope, window, loader, timeout, encoding, track);
    let cx = glue::cx(scope);
    let scan = untra_dom::preload_scan(cx, window, html);
    // Сначала блокирующие, затем классические `async` и `defer`, каждые по порядку
    // документа. Так у Chrome: запросы приоритета ниже LOW (`async`/`defer`)
    // планировщик ресурсов выпускает после прочих той же порции сканера
    // предзагрузки (сверено с `./x ref …/subresources`, `order_runs`).
    // Таблицы стилей и изображения — с блокирующими скриптами по порядку документа; повторы
    // отсекает окно (их не запросят и элементы).
    let mut now = Vec::new();
    let mut later = Vec::new();
    // Скрипт с URL уже начатой предзагрузки скрипта не запрашивается (Blink
    // `ResourceFetcher::MatchPreload`: спекулятивная предзагрузка забирает первую по URL и
    // типу `kScript` без сверки параметров, кроме непустых метаданных целостности
    // (`MustRefetchDueToIntegrityMetadata`); новая не заменяет первую в `preloads_`, а прежнюю
    // неиспользованную из кеша памяти спекулятивная не берёт).
    let mut scripts: Vec<(Url, IntegritySet)> = Vec::new();
    let mut first = |sub: &SubPreload| {
        let integrity = IntegritySet::parse(sub.integrity.as_deref());
        match scripts.iter().find(|(u, _)| same_resource(u, &sub.url)) {
            Some((_, prior)) => integrity.must_refetch(prior),
            None => {
                scripts.push((sub.url.clone(), integrity));
                true
            }
        }
    };
    // Политика реферера запроса сканера: допустимый `referrerpolicy`, иначе политика документа
    // на месте тега (`<meta name=referrer>`; Blink `PreloadRequest` из `StartTagScanner`).
    let policy_of = |sub: &SubPreload, parse: fn(&str) -> Option<ReferrerPolicy>| {
        sub.referrer_policy.as_deref().and_then(parse).or_else(|| sub.document_referrer_policy.and_then(ReferrerPolicy::parse))
    };
    // Запрещённое CSP сканер не запрашивает и не заявляет: запрос элемента сообщит о нарушении.
    let csp = untra_dom::csp_policies(cx, window);
    for p in scan {
        let (kind, destination, sub) = match p {
            // Модуль — высокого приоритета и с `async`/`defer` ([`modules`]): с
            // блокирующими, по порядку документа.
            Preload::Script { sub, kind: Some(ScriptKind::Module), .. } => {
                if first(&sub)
                    && crate::csp::allow_preload(cx, &csp, Destination::Script, &sub.url, &preload_initiator(&sub), false)
                {
                    let (request, reply) = host.preload_module(cx, sub);
                    now.push((request, reply));
                }
                continue;
            }
            Preload::Script { sub, kind, is_async, defer, nomodule } => {
                if kind != Some(ScriptKind::Classic) || nomodule || !first(&sub) {
                    continue;
                }
                let lazy = is_async || defer;
                // `fetchpriority` не применяется (долг SPEC); `nonce` — для CSP.
                let attrs = ClassicAttrs {
                    cross_origin: sub.cross_origin,
                    referrer_policy: policy_of(&sub, ReferrerPolicy::parse),
                    integrity: IntegritySet::parse(sub.integrity.as_deref()),
                    csp: preload_initiator(&sub),
                };
                if !crate::csp::allow_preload(cx, &csp, Destination::Script, &sub.url, &attrs.csp, true) {
                    continue;
                }
                let (slot, request, reply) = host.request(cx, sub.url.clone(), &attrs, lazy, sub.render_blocking);
                host.runner.borrow_mut().preloads.push(ClassicPreload { url: sub.url, attrs, slot });
                if lazy { &mut later } else { &mut now }.push((request, reply));
                continue;
            }
            Preload::Style(s) => (Subresource::Style, Destination::Style, s),
            Preload::Image(s) => (Subresource::Image, Destination::Image, s),
        };
        let initiator = preload_initiator(&sub);
        if !(resources::fetchable(&sub.url) || sub.url.scheme() == "blob")
            || !crate::csp::allow_preload(cx, &csp, destination, &sub.url, &initiator, false)
            || !untra_dom::claim_subresource(window, kind, sub.cross_origin, &sub.url)
        {
            continue;
        }
        let parse = if kind == Subresource::Image { ReferrerPolicy::parse_legacy } else { ReferrerPolicy::parse };
        let policy = policy_of(&sub, parse);
        let mut request = resources::request(cx, window, sub.url, destination, sub.cross_origin, policy);
        request.client_hints = resources::hints(cx, window);
        let load = Load::new(cx, Some(window), &request, sub.initiator, sub.render_blocking);
        let reply = resources::deliver(cx, window, kind, sub.cross_origin, request.url.clone(), initiator, load);
        now.push((request, reply));
    }
    for (request, reply) in now.into_iter().chain(later) {
        host.send(cx, request, reply);
    }
    let doc = window.document(cx);
    let h: Rc<dyn ScriptHost> = host.clone();
    let parser = HtmlParser::new(cx, doc, html, &h);
    host.runner.borrow_mut().parser = Some(Parser::Html(parser));
    if before(cx) {
        host.drive(cx);
    }
    host
}

/// Сведения CSP запроса сканера предзагрузки (Blink `PreloadRequest`: `nonce` тега, вставка
/// разборщиком).
fn preload_initiator(sub: &SubPreload) -> crate::csp::Initiator {
    crate::csp::Initiator::element(sub.nonce.clone().unwrap_or_default(), sub.integrity.clone().unwrap_or_default(), true)
}

/// Ответ на запрос `data:` без сети (Blink `ResourceFetcher::CreateResourceForStaticData`,
/// Fetch «scheme fetch»): статус 200, тип из URL (пустой — `text/plain;charset=US-ASCII`);
/// неверный base64 и отсутствие запятой — ошибка сети.
fn data_response(request: &Request) -> Result<crate::loader::Response, crate::loader::LoadError> {
    let (mime, body) = untra_dom::data_url(&request.url).ok_or_else(|| crate::loader::LoadError("net::ERR_INVALID_URL".into()))?;
    let mime = if mime.is_empty() {
        "text/plain;charset=US-ASCII".to_string()
    } else if mime.starts_with(';') {
        format!("text/plain{mime}")
    } else {
        mime
    };
    Ok(crate::loader::Response {
        status: 200,
        status_text: "OK".into(),
        headers: vec![("Content-Type".into(), mime)],
        body,
        url: request.url.clone(),
        redirects: Vec::new(),
        tainting: crate::loader::Tainting::Basic,
        nav: None,
    })
}

/// Ответ на запрос `blob:` из хранилища blob URL (Fetch «scheme fetch»; Blink `LoaderFactoryForFrame` →
/// `PublicURLManager::Resolve`): запись видна происхождению инициатора запроса и берётся сейчас —
/// отзыв URL после начала загрузки ей не мешает.
pub(crate) fn blob_response(request: &Request) -> LoadResult {
    let origin = request.initiator.as_deref().unwrap_or("null");
    let r = untra_web::load_blob(origin, &request.url, &request.method)
        .map_err(|_| crate::loader::LoadError(if request.method == "GET" { "net::ERR_FILE_NOT_FOUND" } else { "net::ERR_METHOD_NOT_SUPPORTED" }.into()))?;
    Ok(crate::loader::Response {
        status: r.status,
        status_text: r.status_text,
        headers: r.headers,
        body: r.body,
        url: r.url,
        redirects: Vec::new(),
        tainting: Tainting::Basic,
        nav: None,
    })
}

/// Ответ без загрузчика: `data:` ([`data_response`]) и `blob:` ([`blob_response`]); прочие схемы — `None`.
pub(crate) fn local_response(request: &Request) -> Option<LoadResult> {
    match request.url.scheme() {
        "data" => Some(data_response(request)),
        "blob" => Some(blob_response(request)),
        _ => None,
    }
}

/// Запрос загрузчику `loader`; `data:` и `blob:` — ответ на месте ([`local_response`]), без загрузчика;
/// без загрузчика остальное — ошибка сети.
fn send(loader: Option<&Arc<dyn ResourceLoader>>, request: Request, reply: Reply) {
    if let Some(result) = local_response(&request) {
        return reply.send(result);
    }
    match loader {
        Some(l) => l.start(request, reply),
        None => reply.send(Err(crate::loader::LoadError("no loader (network is not allowed)".into()))),
    }
}

/// Исполнитель окна `window`; загрузчик модулей изолята — окон ([`modules`]).
///
/// Текущий контекст — главного мира окна.
pub(crate) fn new_host(
    scope: &mut v8::PinScope<'_, '_>,
    window: Gc<'_, Window>,
    loader: Option<Arc<dyn ResourceLoader>>,
    timeout: Option<Duration>,
    encoding: &'static Encoding,
    track: Track,
) -> Rc<Host> {
    module::set_loader(scope, &modules::LOADER);
    let modules = modules::register(Root::new(window), loader.clone());
    let context = scope.get_current_context();
    Rc::new(Host {
        window: Root::new(window),
        context: GlobalRef::new(scope, context),
        loader,
        timeout,
        encoding,
        runner: RefCell::new(Runner::default()),
        track,
        modules,
    })
}

/// Пустой документ для ответа с типом `content_type` (без параметров; Blink
/// `DocumentInit::ComputeDocumentType` → `DOMImplementation::createDocument`): типы XML
/// ([`encoding::xml_type`]) — `XMLDocument` своего вида, иначе HTML-документ.
pub(crate) fn new_document<'s>(cx: &mut Scope<'s, '_>, content_type: &str) -> Gc<'s, Node> {
    match encoding::xml_type(content_type) {
        Some(ty) => Node::new(cx, NodeKind::Document { ty }),
        None => untra_dom::new_document(cx),
    }
}

/// Разбор текста документа окна `window` по типу `content_type`: XML-документ —
/// [`start_xml`], иначе разборщиком HTML со скриптами ([`start`]). `before` — после создания
/// разборщика (готовность «loading»), до разбора (Blink `CreateParserPostCommit`, затем
/// `ScriptController::UpdateDocument` с шагами нового документа инспектора); `false` — кадр
/// снят, разбора нет.
#[allow(clippy::too_many_arguments)]
pub(crate) fn load<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: Gc<'s, Window>,
    text: &str,
    content_type: &str,
    loader: Option<Arc<dyn ResourceLoader>>,
    timeout: Option<Duration>,
    encoding: &'static Encoding,
    track: Track,
    before: impl FnOnce(&mut Scope<'_, '_>) -> bool,
) -> Rc<Host> {
    if encoding::xml_type(content_type).is_some() {
        start_xml(scope, window, text, loader, timeout, encoding, track, before)
    } else {
        start(scope, window, text, loader, timeout, encoding, track, before)
    }
}

/// XML-документ окна (Blink `XMLDocumentParser`): разбор `untra_dom::XmlParser` со
/// скриптами ([`Host::prepare_xml`]), встаёт на внешнем блокирующем до доставки; затем
/// HTML «the end» (Blink `Document::FinishedParsing`: «interactive», `DOMContentLoaded`,
/// «complete» и `load` окна). Сканера предзагрузки у разбора XML нет (как у Blink).
#[allow(clippy::too_many_arguments)]
fn start_xml<'s>(
    scope: &mut v8::PinScope<'s, '_>,
    window: Gc<'s, Window>,
    text: &str,
    loader: Option<Arc<dyn ResourceLoader>>,
    timeout: Option<Duration>,
    encoding: &'static Encoding,
    track: Track,
    before: impl FnOnce(&mut Scope<'_, '_>) -> bool,
) -> Rc<Host> {
    let host = new_host(scope, window, loader, timeout, encoding, track);
    let cx = glue::cx(scope);
    let doc = window.document(cx);
    let h: Rc<dyn ScriptHost> = host.clone();
    let parser = XmlParser::new(cx, doc, text, &h);
    host.runner.borrow_mut().parser = Some(Parser::Xml(parser));
    if before(cx) {
        host.drive(cx);
    }
    host
}
