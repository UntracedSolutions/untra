//! ES-модули по модели HTML и Blink (`Modulator`, `ModuleMap`, `ModuleTreeLinker`,
//! `JSModuleScript`, `DynamicModuleResolver`): карта модулей realm (URL запроса →
//! запись), компиляция модульного скрипта, разрешение спецификаторов, загрузка
//! графа через загрузчик клея ([`ModuleLoader`]: сеть и разбор URL — его),
//! связывание и оценка с top-level await, `import.meta`, динамический `import()`.
//!
//! Владение (ADR 001): карта — объект кучи cppgc за держателем под приватным
//! ключом на глобальном объекте realm; записи — её `MemberVec`, модуль V8 —
//! `TracedReference` записи. Цикл «глобальный объект → карта → модуль → контекст»
//! собирается единой кучей. Корней у карты нет: незавершённые загрузки, ждущие
//! графы и задачи держат её слабо (`WeakPersistent`), промисы `import()` —
//! сама карта; ждущие лежат в карте и умирают с ней.

use sha2::{Digest, Sha256};
use std::cell::{RefCell, UnsafeCell};
use std::collections::{HashMap, HashSet};
use std::num::NonZeroI32;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;

use v8::{Local, PinScope, cppgc};

use crate::callback::{INTERNAL_MESSAGE, log_internal, panic_error};
use crate::event_loop::{InJs, Remote, TaskSource, checkpoint, is_detached, post_task, remote, report_exception};
use crate::gc::{Gc, GcBox, MemberVec, Root, Trace, TracedPromise, TracedRef, Visitor, erase};
use crate::import_map::{ImportMap, Specifier};
use crate::runtime::RtRef;
use crate::wrap::{new_holder, registry, unwrap_holder};
use crate::{Args, Error, Fallible, JsFunction, JsObject, JsPromise, JsValue, Scope, ScriptPromise, roots};

/// Загрузчик модулей клея (страница): сеть, MIME, CORS и разбор URL — его; ядро
/// сети не касается. Один на изолят ([`set_loader`]); realm узнаётся по текущему
/// контексту (`current_global`).
pub trait ModuleLoader: 'static {
    /// Разбор URL (WHATWG): `input` относительно `base` (`None` — без базы);
    /// неудача — `None`. Результат — сериализованный URL.
    fn parse_url(&self, input: &str, base: Option<&str>) -> Option<String>;
    /// Базовый URL документа текущего realm (HTML «fallback base URL» для
    /// `import()` из кода без своего базового URL). `None` — realm без
    /// загрузки модулей (Blink: нет `Modulator`).
    fn base_url(&self, cx: &mut Scope<'_, '_>) -> Option<String>;
    /// HTML «fetch a single module script»: загрузить `url` (уже разрешённый) как
    /// модуль типа `ty` (назначение запроса и проверка MIME ответа — загрузчика,
    /// Blink `ModuleScriptFetcher::ResolveModuleType`; реферер и параметры запроса —
    /// [`ModuleFetch::referrer`], [`ModuleFetch::options`]) и позже — задачей
    /// цикла, в контексте этого realm — вызвать [`ModuleFetch::finish`]. Повторов
    /// одной пары (URL, тип) в realm ядро не просит.
    fn fetch(&self, cx: &mut Scope<'_, '_>, url: &str, ty: ModuleType, done: ModuleFetch);
    /// Раздел кэша кода модулей текущего realm (как разбиение кэша Chrome по
    /// сайту верхнего уровня): у одного раздела кэш общий для всех изолятов
    /// процесса. `None` (по умолчанию) — модули realm кэш кода не используют.
    fn code_cache_partition(&self, _cx: &mut Scope<'_, '_>) -> Option<String> {
        None
    }
}

/// Ключ кэша кода: раздел загрузчика, URL ответа, SHA-256 текста (длину текста
/// V8 сверяет сам и отвергает чужой кэш — `rejected`).
type CacheKey = (String, String, [u8; 32]);

/// Кэш кода модулей процесса (Blink `ModuleScript::ProduceCache` после оценки
/// дерева, `V8CodeCache`): вытеснение давно не тронутых сверх `CODE_CACHE_BUDGET`.
#[derive(Default)]
struct CodeCache {
    entries: HashMap<CacheKey, (Arc<[u8]>, u64)>,
    bytes: usize,
    tick: u64,
}

const CODE_CACHE_BUDGET: usize = 32 << 20;
static CODE_CACHE: LazyLock<Mutex<CodeCache>> = LazyLock::new(Mutex::default);
static CODE_CACHE_HITS: AtomicUsize = AtomicUsize::new(0);

fn code_cache() -> std::sync::MutexGuard<'static, CodeCache> {
    CODE_CACHE.lock().unwrap_or_else(|e| e.into_inner())
}

fn cache_get(k: &CacheKey) -> Option<Arc<[u8]>> {
    let mut c = code_cache();
    c.tick += 1;
    let tick = c.tick;
    let e = c.entries.get_mut(k)?;
    e.1 = tick;
    Some(e.0.clone())
}

fn cache_drop(k: &CacheKey) {
    let mut c = code_cache();
    if let Some((d, _)) = c.entries.remove(k) {
        c.bytes -= d.len();
    }
}

fn cache_put(k: CacheKey, data: Arc<[u8]>) {
    if data.len() > CODE_CACHE_BUDGET {
        return;
    }
    let mut c = code_cache();
    c.tick += 1;
    let tick = c.tick;
    c.bytes += data.len();
    if let Some((old, _)) = c.entries.insert(k, (data, tick)) {
        c.bytes -= old.len();
    }
    while c.bytes > CODE_CACHE_BUDGET {
        let Some(oldest) = c.entries.iter().min_by_key(|(_, (_, t))| *t).map(|(k, _)| k.clone()) else { break };
        if let Some((d, _)) = c.entries.remove(&oldest) {
            c.bytes -= d.len();
        }
    }
}

/// Компиляций модулей с принятым кэшем кода в процессе (для тестов).
pub(crate) fn code_cache_hits() -> usize {
    CODE_CACHE_HITS.load(Ordering::Relaxed)
}

/// Тип модуля запроса (HTML «module type from module request», Blink
/// `ModulatorImplBase::ModuleTypeFromRequest`): без атрибута `type` — JS,
/// `json` — JSON, `text` — текст (`JavaScriptImportText`, stable). Модули CSS —
/// долг (SPEC): `css` отвергается как неизвестный тип.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ModuleType {
    JavaScript,
    Json,
    Text,
}

impl ModuleType {
    /// Имя типа в сообщениях загрузчика (Blink `ModuleTypeToString`).
    pub fn as_str(self) -> &'static str {
        match self {
            ModuleType::JavaScript => "JavaScript-or-Wasm",
            ModuleType::Json => "JSON",
            ModuleType::Text => "TEXT",
        }
    }
}

/// HTML «script fetch options» модульного графа (Blink `ScriptFetchOptions`):
/// корень задаёт клей (атрибуты `<script>`), потомки и `import()` наследуют.
/// Режим запроса модулей — всегда `cors`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FetchOptions {
    /// Режим учётных данных `include` (`crossorigin=use-credentials`); иначе
    /// `same-origin`.
    pub include_credentials: bool,
    /// Политика реферера (атрибут `referrerpolicy`); пусто — политика документа.
    pub referrer_policy: String,
}

/// Ключ карты модулей (HTML «module map»: URL и тип).
type Key = (String, ModuleType);

/// Ответ на загрузку модуля: итоговый URL ответа (после перенаправлений; базовый
/// URL модуля и имя ресурса) и текст.
pub struct ModuleSource {
    pub url: String,
    pub text: String,
}

/// Незавершённая загрузка одного модуля ([`ModuleLoader::fetch`]). Карту realm
/// держит слабо: realm не живёт ради загрузки. Отброшена без `finish` —
/// загрузка завершается неудачей задачей цикла (как [`Remote`]); снятие
/// контекста завершает её неудачей без уведомления ждущих.
pub struct ModuleFetch {
    map: WeakMap,
    key: Key,
    referrer: Option<String>,
    options: FetchOptions,
    abandon: Option<Remote<()>>,
    rt: RtRef,
}

type WeakMap = cppgc::WeakPersistent<GcBox<ModuleMap>>;

fn weak(map: Gc<'_, ModuleMap>) -> WeakMap {
    cppgc::WeakPersistent::new(&map.raw())
}

fn upgrade<'s>(_cx: &Scope<'s, '_>, w: &WeakMap) -> Option<Gc<'s, ModuleMap>> {
    erase(w).map(Gc::rooted)
}

/// Модульный скрипт — корень загруженного графа ([`fetch_graph`],
/// [`inline_graph`]); `'static`, хранится между задачами.
pub struct ModuleScript(Root<ModuleRecord>);

/// Завершение загрузки графа: `None` — загрузка какого-то модуля не удалась
/// (HTML: результат `null`, у `<script>` — событие `error`).
pub type GraphDone = Box<dyn for<'s, 'i> FnOnce(&mut Scope<'s, 'i>, Option<ModuleScript>)>;

/// Граф, ждущий запись карты (корень графа или потомок).
struct Waiter {
    g: Rc<RefCell<Graph>>,
    root: bool,
}

impl Waiter {
    fn call<'s>(self, cx: &mut Scope<'s, '_>, map: Gc<'s, ModuleMap>, index: Option<usize>) {
        on_record(cx, &self.g, map, index, self.root);
    }
}

const BARE: &str = "Relative references must start with either \"/\", \"./\", or \"../\".";
const INVALID: &str = "Invalid relative url or base scheme isn't hierarchical.";

pub(crate) struct ModuleRecord {
    module: UnsafeCell<v8::TracedReference<v8::Module>>,
    /// Ошибка разбора (`SyntaxError` V8 или ошибка запроса модуля Blink).
    parse_error: TracedRef,
    /// HTML «error to rethrow»: ошибка разбора графа или связывания.
    rethrow: TracedRef,
    /// Базовый URL (`import.meta.url`).
    base: String,
    /// Запросы модуля по порядку: спецификатор и тип → разрешённый URL.
    requests: Vec<(String, Key)>,
    /// Значение экспорта `default` синтетического модуля (JSON, текст).
    value: TracedRef,
    /// Ключ кэша кода, который ещё предстоит записать после первой оценки.
    cache: RefCell<Option<CacheKey>>,
}

// SAFETY: посещает обе ссылки на JS и модуль V8; остальное — данные Rust.
unsafe impl Trace for ModuleRecord {
    const NAME: &'static str = "ModuleRecord";
    fn trace(&self, v: &mut Visitor<'_>) {
        // SAFETY: запись только в `set_module` без удержания ссылки.
        v.traced(unsafe { &*self.module.get() });
        self.parse_error.trace(v);
        self.rethrow.trace(v);
        self.value.trace(v);
    }
}

impl ModuleRecord {
    fn module<'s>(&self, s: &PinScope<'s, '_>) -> Option<Local<'s, v8::Module>> {
        // SAFETY: см. `trace`.
        unsafe { &*self.module.get() }.get(s)
    }

    fn set_module<'s>(&self, s: &mut PinScope<'s, '_>, m: Local<'s, v8::Module>) {
        // SAFETY: других ссылок на ячейку сейчас нет; запись лежит в куче.
        unsafe { &mut *self.module.get() }.reset(s, Some(m));
    }
}

enum Entry {
    Fetching(Vec<Waiter>),
    Ready(Option<usize>),
}

#[derive(Default)]
struct MapState {
    entries: HashMap<Key, Entry>,
    /// Номер скрипта V8 → индекс записи (`ModuleRecordResolver` Blink).
    by_script: HashMap<i32, usize>,
    /// Хеш синтетического модуля V8 → индексы записей (номера скрипта у них нет).
    synthetic: HashMap<NonZeroI32, Vec<usize>>,
    /// Номер следующего `import()` ([`PendingImport::id`]).
    next_import: u64,
    /// Карта импорта realm ([`register_import_map`]).
    import_map: ImportMap,
}

pub(crate) struct ModuleMap {
    /// Глобальный объект realm: контекст карты — его контекст создания.
    global: TracedRef,
    records: MemberVec<ModuleRecord>,
    /// Незавершённые `import()` realm.
    imports: MemberVec<PendingImport>,
    state: RefCell<MapState>,
}

// SAFETY: посещает глобальный объект, записи и промисы `import()`. Ждущие
// (`Waiter`) ссылок на кучу не держат: карта приходит им аргументом.
unsafe impl Trace for ModuleMap {
    const NAME: &'static str = "ModuleMap";
    fn trace(&self, v: &mut Visitor<'_>) {
        self.global.trace(v);
        self.records.trace(v);
        self.imports.trace(v);
    }
}

impl ModuleMap {
    /// Контекст realm карты; `None` — realm ушёл: прокси отсоединён или уже у
    /// другого контекста (`glue::new_context_reusing`), и за ним не эта карта.
    fn context<'s>(&self, cx: &mut Scope<'s, '_>) -> Option<Local<'s, v8::Context>> {
        let g = self.global.get(cx)?.as_object()?;
        let ctx = g.0.get_creation_context(cx.pin())?;
        map_of(cx, ctx, false).is_some_and(|m| std::ptr::eq(&*m, self)).then_some(ctx)
    }

    fn record<'s>(&self, cx: &Scope<'s, '_>, key: &Key) -> Option<Gc<'s, ModuleRecord>> {
        let i = match self.state.borrow().entries.get(key) {
            Some(Entry::Ready(Some(i))) => *i,
            _ => return None,
        };
        self.records.get(cx, i)
    }

    fn by_module<'s>(&self, cx: &Scope<'s, '_>, m: Local<'_, v8::Module>) -> Option<Gc<'s, ModuleRecord>> {
        let id = m.script_id()?;
        let i = *self.state.borrow().by_script.get(&id)?;
        self.records.get(cx, i)
    }

    fn by_synthetic<'s>(&self, cx: &mut Scope<'s, '_>, m: Local<'_, v8::Module>) -> Option<Gc<'s, ModuleRecord>> {
        let ids = self.state.borrow().synthetic.get(&m.get_identity_hash())?.clone();
        let m: Local<v8::Data> = m.into();
        for i in ids {
            if let Some(r) = self.records.get(cx, i)
                && r.module(cx.pin()).is_some_and(|x| x == m)
            {
                return Some(r);
            }
        }
        None
    }
}

/// Загрузчик изолята (действует последний вызов) и колбэки V8 модулей
/// (`HostImportModuleDynamically`, `HostInitializeImportMetaObject`).
pub fn set_loader(scope: &mut v8::Isolate, loader: &'static dyn ModuleLoader) {
    registry(scope).module_loader = Some(loader);
    scope.set_host_import_module_dynamically_callback(dynamic_import);
    scope.set_host_initialize_import_meta_object_callback(import_meta);
}

fn loader(s: &mut PinScope<'_, '_>) -> Option<&'static dyn ModuleLoader> {
    registry(s).module_loader
}

fn map_key<'s>(s: &mut PinScope<'s, '_>) -> Local<'s, v8::Private> {
    let name = v8::String::new(s, "untra.modules").expect("строка ключа");
    v8::Private::for_api(s, Some(name))
}

/// Карта модулей realm `ctx`; `create` — создать, если её нет. Прокси `ctx`
/// отсоединён или у другого контекста — `None`: карта лежит за прокси, и он ведёт
/// уже не к realm `ctx`.
fn map_of<'s>(cx: &mut Scope<'s, '_>, ctx: Local<'s, v8::Context>, create: bool) -> Option<Gc<'s, ModuleMap>> {
    let s = cx.pin();
    if !crate::context::owns_global(s, ctx) {
        return None;
    }
    let key = map_key(s);
    let global = ctx.global(s);
    if let Some(h) = global.get_private(s, key).and_then(|v| Local::<v8::Object>::try_from(v).ok())
        && let Some(m) = unwrap_holder(s, h).and_then(|a| a.downcast::<ModuleMap>())
    {
        return Some(m);
    }
    if !create {
        return None;
    }
    let map = Gc::new(
        cx,
        ModuleMap {
            global: TracedRef::empty(),
            records: MemberVec::new(),
            imports: MemberVec::new(),
            state: RefCell::new(MapState::default()),
        },
    );
    map.global.set(cx, Some(JsValue(global.into())));
    let s = &mut v8::ContextScope::new(cx.pin(), ctx);
    let holder = new_holder(s, map);
    global.set_private(s, key, holder.into());
    Some(map)
}

/// Карта текущего realm; `None` — прокси контекста отсоединён или переиспользован.
fn current_map<'s>(cx: &mut Scope<'s, '_>) -> Option<Gc<'s, ModuleMap>> {
    let ctx = cx.pin().get_current_context();
    map_of(cx, ctx, true)
}

/// HTML «resolve a module specifier» (Blink `ModulatorImplBase::ResolveModuleSpecifier`,
/// `ParsedSpecifier`): сначала карта импорта realm `map`; иначе абсолютный URL или
/// `/`, `./`, `../` относительно `base`; «голый» — отказ. Успех пополняет
/// «resolved module set» карты (ключ разрешён из-под `base`).
fn resolve(l: &dyn ModuleLoader, map: Option<&ModuleMap>, specifier: &str, base: &str) -> Result<String, String> {
    let Some(parsed) = Specifier::parse(l, specifier, base) else {
        return Err(INVALID.into());
    };
    let mapped = map.and_then(|m| m.state.borrow().import_map.resolve(l, &parsed, base));
    let url = match (mapped, &parsed) {
        (Some(r), _) => r,
        (None, Specifier::Url(u)) => Ok(u.clone()),
        (None, Specifier::Bare(_)) => return Err(BARE.into()),
    };
    // Шаг 13.1 «resolve a module specifier» — только при итоге (выше «голый» без
    // правила и неверный спецификатор вышли без него). Заблокированное картой
    // правило (`Err`) у Blink 157 тоже итог: `modulator_impl_base.cc:149` даёт
    // `result = KURL()`, и `:179-181` пополняет set до возврата пустого URL.
    if let Some(m) = map {
        m.state.borrow_mut().import_map.add_resolved(base, parsed.key());
    }
    url
}

#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Type,
    Syntax,
    Plain,
}

fn error<'s>(s: &mut PinScope<'s, '_>, kind: Kind, msg: &str) -> Local<'s, v8::Value> {
    let m = v8::String::new(s, msg).unwrap_or_else(|| v8::String::empty(s));
    match kind {
        Kind::Type => v8::Exception::type_error(s, m),
        Kind::Syntax => v8::Exception::syntax_error(s, m),
        Kind::Plain => v8::Exception::error(s, m),
    }
}

/// Тип модуля запроса по атрибутам (`[ключ, значение, …]`, шаг `step` — 3 у
/// статических с позицией, 2 у `import()`): ошибка — как у Blink.
fn check_attributes<'s>(
    s: &mut PinScope<'s, '_>,
    attrs: Local<'s, v8::FixedArray>,
    step: usize,
) -> Result<ModuleType, (Kind, String)> {
    let mut ty = None;
    let mut i = 0;
    while i + 1 < attrs.length() {
        let key = attrs.get(s, i).and_then(|d| Local::<v8::String>::try_from(d).ok());
        let key = key.map(|k| k.to_rust_string_lossy(s)).unwrap_or_default();
        if key != "type" {
            return Err((Kind::Syntax, format!("Invalid attribute key \"{key}\".")));
        }
        let val = attrs.get(s, i + 1).and_then(|d| Local::<v8::String>::try_from(d).ok());
        ty = Some(val.map(|v| v.to_rust_string_lossy(s)).unwrap_or_default());
        i += step;
    }
    match ty.as_deref() {
        None => Ok(ModuleType::JavaScript),
        Some("json") => Ok(ModuleType::Json),
        Some("text") => Ok(ModuleType::Text),
        // Модули CSS — долг (SPEC): `css` отвергается и в окне.
        Some(t) => Err((Kind::Type, format!("\"{t}\" is not a valid module type."))),
    }
}

/// Опции хоста скрипта (Blink `ReferrerScriptInfo`): базовый URL — по нему
/// `import()` из этого скрипта разрешает спецификатор (он же реферер запроса) — и
/// параметры загрузки `options`, которые `import()` наследует. Для `ScriptOrigin`
/// классических скриптов клея и модулей ядра.
pub fn host_options<'s>(scope: &mut PinScope<'s, '_>, base_url: &str, options: &FetchOptions) -> Local<'s, v8::Data> {
    let a = v8::PrimitiveArray::new(scope, 3);
    let credentials = if options.include_credentials { "include" } else { "same-origin" };
    for (i, v) in [base_url, credentials, &options.referrer_policy].into_iter().enumerate() {
        let v = v8::String::new(scope, v).unwrap_or_else(|| v8::String::empty(scope));
        a.set(scope, i, v.into());
    }
    a.into()
}

/// Параметры загрузки из опций хоста ([`host_options`]); других опций (скрипт
/// без них) — по умолчанию.
fn options_of(s: &mut PinScope<'_, '_>, options: Local<'_, v8::Data>) -> FetchOptions {
    let Ok(a) = Local::<v8::FixedArray>::try_from(options) else { return FetchOptions::default() };
    let at = |i: usize| {
        (i < a.length())
            .then(|| a.get(s, i).and_then(|d| Local::<v8::String>::try_from(d).ok()))
            .flatten()
            .map(|v| v.to_rust_string_lossy(s))
            .unwrap_or_default()
    };
    FetchOptions { include_credentials: at(1) == "include", referrer_policy: at(2) }
}

/// HTML «create a JavaScript module script» (Blink `JSModuleScript::Create`):
/// компиляция, затем проверка запросов; запись — в карту `map`, итог — её индекс.
fn compile<'s>(
    cx: &mut Scope<'s, '_>,
    map: Gc<'s, ModuleMap>,
    text: &str,
    source_url: &str,
    base: &str,
    line: i32,
    options: &FetchOptions,
) -> usize {
    let l = loader(cx.pin());
    let key = l.and_then(|l| l.code_cache_partition(cx)).map(|p| {
        (p, source_url.to_owned(), Sha256::digest(text.as_bytes()).into())
    });
    let cached = key.as_ref().and_then(cache_get);
    let mut produce = key.clone();
    let mut requests = Vec::new();
    let (module, err) = {
        let s = cx.pin();
        v8::tc_scope!(let tc, s);
        let compiled = (|| {
            use v8::script_compiler::{CachedData, CompileOptions, NoCacheReason, Source, compile_module2};
            let code = v8::String::new(tc, text)?;
            let name = v8::String::new(tc, source_url)?;
            let opts = host_options(tc, base, options);
            // Blink `V8ScriptRunner::CompileModule`: модуль загружен в режиме `cors` —
            // `resource_is_shared_cross_origin` (ошибки не приглушаются).
            let origin = v8::ScriptOrigin::new(tc, name.into(), line, 0, true, -1, None, false, false, true, Some(opts));
            let Some(data) = &cached else {
                let mut src = Source::new(code, Some(&origin));
                return compile_module2(tc, &mut src, CompileOptions::NoCompileOptions, NoCacheReason::NoReason);
            };
            // `data` живёт дольше `src`: кэш V8 буфер не копирует.
            let mut src = Source::new_with_cached_data(code, Some(&origin), CachedData::new(data));
            let m = compile_module2(tc, &mut src, CompileOptions::ConsumeCodeCache, NoCacheReason::NoReason);
            if src.get_cached_data().is_some_and(|c| !c.rejected()) {
                CODE_CACHE_HITS.fetch_add(1, Ordering::Relaxed);
                produce = None;
            } else if let Some(k) = &key {
                cache_drop(k);
            }
            m
        })();
        match compiled {
            None => (None, Some(tc.exception().unwrap_or_else(|| v8::undefined(tc).into()))),
            Some(m) => {
                let reqs = m.get_module_requests();
                let mut err = None;
                for i in 0..reqs.length() {
                    let Some(r) = reqs.get(tc, i).and_then(|d| Local::<v8::ModuleRequest>::try_from(d).ok()) else {
                        continue;
                    };
                    let spec = r.get_specifier().to_rust_string_lossy(tc);
                    let failure = match check_attributes(tc, r.get_import_attributes(), 3) {
                        Err((Kind::Syntax, m)) => Some((Kind::Syntax, m)),
                        ty => match l.map(|l| resolve(l, Some(&*map), &spec, base)) {
                            Some(Ok(url)) => match ty {
                                Ok(ty) => {
                                    requests.push((spec.clone(), (url, ty)));
                                    None
                                }
                                Err(e) => Some(e),
                            },
                            Some(Err(why)) => {
                                Some((Kind::Type, format!("Failed to resolve module specifier \"{spec}\". {why}")))
                            }
                            None => Some((Kind::Type, format!("Failed to resolve module specifier \"{spec}\". {INVALID}"))),
                        },
                    };
                    if let Some((k, msg)) = failure {
                        err = Some(error(tc, k, &msg));
                        break;
                    }
                }
                if err.is_some() { (None, err) } else { (Some(m), None) }
            }
        }
    };
    let ok = module.is_some();
    let index = push_record(cx, map, module, None, err, base, requests);
    if ok && let Some(rec) = map.records.get(cx, index) {
        *rec.cache.borrow_mut() = produce;
    }
    index
}

/// Кэш кода дерева после первой оценки корня `root` (Blink
/// `ModulatorImplBase::ProduceCacheModuleTreeTopLevel`): у каждой записи
/// дерева с невыполненным ключом — `UnboundModuleScript::CreateCodeCache`.
fn produce_cache<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, ModuleRecord>) {
    let ctx = cx.pin().get_current_context();
    let Some(map) = map_of(cx, ctx, false) else { return };
    let mut stack = vec![root];
    let mut seen = HashSet::new();
    while let Some(rec) = stack.pop() {
        let key = rec.cache.borrow_mut().take();
        if let Some(k) = key
            && let Some(m) = rec.module(cx.pin())
            && m.get_status() != v8::ModuleStatus::Errored
            && let Some(data) = m.get_unbound_module_script(cx.pin()).create_code_cache()
        {
            cache_put(k, Arc::from(&data[..]));
        }
        for (_, key) in &rec.requests {
            if seen.insert(key.clone())
                && let Some(child) = map.record(cx, key)
            {
                stack.push(child);
            }
        }
    }
}

/// Запись карты `map`: модуль (или ошибка разбора), значение синтетического
/// модуля; итог — индекс записи.
fn push_record<'s>(
    cx: &mut Scope<'s, '_>,
    map: Gc<'s, ModuleMap>,
    module: Option<Local<'s, v8::Module>>,
    value: Option<Local<'s, v8::Value>>,
    err: Option<Local<'s, v8::Value>>,
    base: &str,
    requests: Vec<(String, Key)>,
) -> usize {
    let rec = Gc::new(
        cx,
        ModuleRecord {
            module: UnsafeCell::new(v8::TracedReference::empty()),
            parse_error: TracedRef::empty(),
            rethrow: TracedRef::empty(),
            base: base.to_owned(),
            requests,
            value: TracedRef::empty(),
            cache: RefCell::new(None),
        },
    );
    let index = map.records.len(cx);
    map.records.push(cx, rec);
    if let Some(m) = module {
        rec.set_module(cx.pin(), m);
        if let Some(id) = m.script_id() {
            map.state.borrow_mut().by_script.insert(id, index);
        } else if m.is_synthetic_module() {
            map.state.borrow_mut().synthetic.entry(m.get_identity_hash()).or_default().push(index);
        }
    }
    if let Some(v) = value {
        rec.value.set(cx, Some(JsValue(v)));
    }
    if let Some(e) = err {
        rec.parse_error.set(cx, Some(JsValue(e)));
    }
    index
}

/// Blink `ValueWrapperSyntheticModuleScript::Create{JSON,Text}WrapperSyntheticModuleScript`:
/// синтетический модуль с единственным экспортом `default` — `JSON.parse(text)`
/// (исключение — ошибка разбора записи) или сам текст. Базового URL нет.
fn synthetic<'s>(cx: &mut Scope<'s, '_>, map: Gc<'s, ModuleMap>, ty: ModuleType, text: &str, url: &str) -> usize {
    let (module, value, err) = {
        let s = cx.pin();
        v8::tc_scope!(let tc, s);
        let parsed = v8::String::new(tc, text).and_then(|code| match ty {
            ModuleType::Json => v8::json::parse(tc, code),
            _ => Some(code.into()),
        });
        match parsed {
            None => (None, None, Some(tc.exception().unwrap_or_else(|| v8::undefined(tc).into()))),
            Some(v) => {
                let name = v8::String::new(tc, url).unwrap_or_else(|| v8::String::empty(tc));
                let default = v8::String::new(tc, "default").expect("строка экспорта");
                let m = v8::Module::create_synthetic_module(tc, name, &[default], synthetic_steps);
                (Some(m), Some(v), None)
            }
        }
    };
    push_record(cx, map, module, value, err, "", Vec::new())
}

/// `[[EvaluationSteps]]` синтетического модуля (Blink
/// `ValueWrapperSyntheticModuleScript::EvaluationSteps`): экспорт `default` —
/// значение записи; итог — разрешённый промис.
fn synthetic_steps<'s>(context: Local<'s, v8::Context>, module: Local<'s, v8::Module>) -> Option<Local<'s, v8::Value>> {
    v8::callback_scope!(unsafe s, context);
    let mark = roots::height();
    let r = catch_unwind(AssertUnwindSafe(|| {
        let cx = Scope::from_pin(s);
        let map = map_of(cx, context, false)?;
        let rec = map.by_synthetic(cx, module)?;
        rec.value.get(cx).map(|v| v.0)
    }));
    roots::truncate(mark);
    let Some(value) = found(r, "synthetic module not in the module map") else {
        let e = error(s, Kind::Type, INTERNAL_MESSAGE);
        s.throw_exception(e);
        return None;
    };
    let name = v8::String::new(s, "default")?;
    module.set_synthetic_module_export(s, name, value)?;
    let resolver = v8::PromiseResolver::new(s)?;
    let u = v8::undefined(s).into();
    resolver.resolve(s, u)?;
    Some(resolver.get_promise(s).into())
}

impl ModuleFetch {
    /// Реферер запроса (HTML «fetch a single module script» `referrer`): базовый
    /// URL ссылающегося модуля или скрипта `import()`; `None` — клиент (документ):
    /// корень графа `<script>` и `import()` без своего базового URL.
    pub fn referrer(&self) -> Option<&str> {
        self.referrer.as_deref()
    }

    /// Параметры загрузки графа.
    pub fn options(&self) -> &FetchOptions {
        &self.options
    }

    /// Итог загрузки: `Some` — текст модуля (компилируется в realm карты),
    /// `None` — неудача (сеть, статус, MIME). Ждущие этот URL графы продолжаются.
    /// Realm уже собран — ничего.
    pub fn finish(self, cx: &mut Scope<'_, '_>, source: Option<ModuleSource>) {
        let ModuleFetch { map, key, abandon, rt, options, .. } = self;
        rt.assert_alive("ModuleFetch");
        if let Some(r) = abandon {
            r.deliver(());
        }
        if let Some(map) = upgrade(cx, &map) {
            complete(cx, map, key, source, &options);
        }
    }
}

/// Завершение загрузки `url` карты `map`: запись (или неудача) и ждущие. Запись
/// уже не загружается (снятие контекста, повтор) — ничего. Контекст карты снят —
/// неудача без уведомления ждущих (задачи снятого контекста не исполняются);
/// контекста нет — ждущие получают неудачу в текущем контексте.
fn complete<'s>(
    cx: &mut Scope<'s, '_>,
    map: Gc<'s, ModuleMap>,
    key: Key,
    source: Option<ModuleSource>,
    options: &FetchOptions,
) {
    if !matches!(map.state.borrow().entries.get(&key), Some(Entry::Fetching(_))) {
        return;
    }
    let Some(ctx) = map.context(cx) else {
        notify(cx, map, key, None);
        return;
    };
    if is_detached(cx.pin(), ctx) {
        let old = map.state.borrow_mut().entries.insert(key, Entry::Ready(None));
        drop(old);
        return;
    }
    let s = &mut v8::ContextScope::new(cx.pin(), ctx);
    let cx = Scope::from_pin(s);
    let index = source.map(|src| match key.1 {
        ModuleType::JavaScript => compile(cx, map, &src.text, &src.url, &src.url, 0, options),
        ty => synthetic(cx, map, ty, &src.text, &src.url),
    });
    notify(cx, map, key, index);
}

/// Запись `key` готова (`index`) или не удалась (`None`): ждущие — сейчас.
fn notify<'s>(cx: &mut Scope<'s, '_>, map: Gc<'s, ModuleMap>, key: Key, index: Option<usize>) {
    let old = map.state.borrow_mut().entries.insert(key, Entry::Ready(index));
    if let Some(Entry::Fetching(waiters)) = old {
        for w in waiters {
            w.call(cx, map, index);
        }
    }
}

/// Снятие контекста `ctx` (`detach_context`): незавершённые загрузки его карты
/// завершаются неудачей, ждущие отпускаются без уведомления.
pub(crate) fn detach(s: &mut PinScope<'_, '_>, ctx: Local<'_, v8::Context>) {
    let ctx = Local::new(s, ctx);
    let cx = Scope::from_pin(s);
    let Some(map) = map_of(cx, ctx, false) else { return };
    let released: Vec<Entry> = {
        let mut st = map.state.borrow_mut();
        let keys: Vec<Key> = st
            .entries
            .iter()
            .filter(|(_, e)| matches!(e, Entry::Fetching(_)))
            .map(|(u, _)| u.clone())
            .collect();
        keys.into_iter().filter_map(|k| st.entries.insert(k, Entry::Ready(None))).collect()
    };
    drop(released);
}

/// HTML «fetch a single module script» по карте: готовая запись — задачей
/// (Blink `ModuleMap::Entry::AddClient`), загружаемая — в очередь ждущих, новая —
/// загрузчику с реферером `referrer` и параметрами графа ждущего (без
/// загрузчика — неудача задачей). Текущий контекст — карты.
fn fetch_single<'s>(cx: &mut Scope<'s, '_>, map: Gc<'s, ModuleMap>, key: Key, w: Waiter, referrer: Option<&str>) {
    let options = w.g.borrow().options.clone();
    let ready = {
        let mut st = map.state.borrow_mut();
        match st.entries.get_mut(&key) {
            Some(Entry::Fetching(ws)) => {
                ws.push(w);
                return;
            }
            Some(Entry::Ready(r)) => Some((*r, w)),
            None => {
                st.entries.insert(key.clone(), Entry::Fetching(vec![w]));
                None
            }
        }
    };
    if let Some((r, w)) = ready {
        let wm = weak(map);
        post_task(cx, TaskSource::Networking, move |cx| {
            if let Some(m) = upgrade(cx, &wm) {
                w.call(cx, m, r);
            }
            Ok(())
        });
        return;
    }
    let wm = weak(map);
    let k = key.clone();
    let abandon = remote(cx, TaskSource::Networking, move |cx, delivered: Option<()>| {
        if delivered.is_none()
            && let Some(m) = upgrade(cx, &wm)
        {
            complete(cx, m, k, None, &FetchOptions::default());
        }
        Ok(())
    });
    let (url, ty) = key.clone();
    let fetch = ModuleFetch {
        map: weak(map),
        key,
        abandon: Some(abandon),
        rt: RtRef::current(),
        referrer: referrer.map(str::to_owned),
        options,
    };
    if let Some(l) = loader(cx.pin()) {
        l.fetch(cx, &url, ty, fetch);
    }
}

/// Кому отдать итог графа.
enum Done {
    /// Клей ([`fetch_graph`], [`inline_graph`]).
    Script(GraphDone),
    /// `import()`: промис — в [`ModuleMap::imports`] под номером `id`.
    Import { id: u64, url: String },
}

struct Graph {
    /// Индекс корня в карте.
    root: Option<usize>,
    options: FetchOptions,
    pending: usize,
    visited: HashSet<Key>,
    done: Option<Done>,
}

/// HTML «fetch a module script graph» (внешний `<script type=module>`, `import()`):
/// корень `url` и все зависимости; затем связывание. Итог — `done` задачей;
/// прокси текущего контекста отсоединён или переиспользован — `done` не зовётся.
/// Реферер корня — клиент (документ), параметры загрузки графа — `options`.
pub fn fetch_graph(cx: &mut Scope<'_, '_>, url: &str, options: FetchOptions, done: GraphDone) {
    let Some(map) = current_map(cx) else { return };
    start_graph(cx, map, (url.to_owned(), ModuleType::JavaScript), None, options, Done::Script(done));
}

fn start_graph<'s>(
    cx: &mut Scope<'s, '_>,
    map: Gc<'s, ModuleMap>,
    key: Key,
    referrer: Option<&str>,
    options: FetchOptions,
    done: Done,
) {
    let g = Rc::new(RefCell::new(Graph {
        root: None,
        options,
        pending: 1,
        visited: HashSet::from([key.clone()]),
        done: Some(done),
    }));
    fetch_single(cx, map, key, Waiter { g, root: true }, referrer);
}

/// HTML «register an import map» (Blink `ScriptLoader::PrepareScript` для
/// `type=importmap`, `DocumentModulatorImpl::MergeExistingAndNewImportMaps`):
/// карта из текста `text` с базовым URL `base_url` сливается с картой импорта
/// текущего realm. Предупреждения консоли (отброшенные ключи и значения, правила,
/// снятые слиянием) — по порядку в `warn`; ошибка разбора — исключение сообщается
/// (`report_exception`), карта не меняется.
pub fn register_import_map(cx: &mut Scope<'_, '_>, text: &str, base_url: &str, warn: &mut dyn FnMut(&str)) {
    let (Some(l), Some(map)) = (loader(cx.pin()), current_map(cx)) else { return };
    let mut msgs = Vec::new();
    let parsed = crate::import_map::parse(cx.pin(), l, text, base_url, &mut msgs);
    for m in msgs.drain(..) {
        warn(&m);
    }
    match parsed {
        Ok(new) => map.state.borrow_mut().import_map.merge(new, &mut msgs),
        Err((kind, msg)) => {
            let e = error(cx.pin(), kind, &msg);
            report_exception(cx, JsValue(e));
        }
    }
    for m in &msgs {
        warn(m);
    }
}

/// HTML «fetch an inline module script graph»: текст `text`, имя ресурса
/// `source_url` (URL документа) со строки документа `line` (с 1; 0 и 1 — с
/// начала), базовый URL `base_url` (он же реферер зависимостей), параметры
/// загрузки `options`. Итог — `done` задачей; прокси
/// текущего контекста отсоединён или переиспользован — `done` не зовётся.
pub fn inline_graph(
    cx: &mut Scope<'_, '_>,
    text: &str,
    source_url: &str,
    base_url: &str,
    line: u32,
    options: FetchOptions,
    done: GraphDone,
) {
    let Some(map) = current_map(cx) else { return };
    let line = i32::try_from(line.saturating_sub(1)).unwrap_or(0);
    let index = compile(cx, map, text, source_url, base_url, line, &options);
    let g = Rc::new(RefCell::new(Graph {
        root: None,
        options,
        pending: 1,
        visited: HashSet::new(),
        done: Some(Done::Script(done)),
    }));
    let wm = weak(map);
    post_task(cx, TaskSource::Networking, move |cx| {
        if let Some(m) = upgrade(cx, &wm) {
            on_record(cx, &g, m, Some(index), true);
        }
        Ok(())
    });
}

/// Итог графа: `script` — корень (`None` — загрузка не удалась).
fn finish_graph<'s>(cx: &mut Scope<'s, '_>, map: Gc<'s, ModuleMap>, done: Done, script: Option<ModuleScript>) {
    match done {
        Done::Script(f) => f(cx, script),
        Done::Import { id, url } => {
            let n = map.imports.len(cx);
            let Some(i) = (0..n).find(|&i| map.imports.get(cx, i).is_some_and(|p| p.id == id)) else {
                return;
            };
            let promise = map.imports.get(cx, i).and_then(|p| p.promise.get(cx));
            map.imports.remove(cx, i);
            if let Some(p) = promise {
                finish_import(cx, p, script, &url);
            }
        }
    }
}

/// HTML «fetch the descendants of and link a module script».
fn on_record<'s>(
    cx: &mut Scope<'s, '_>,
    g: &Rc<RefCell<Graph>>,
    map: Gc<'s, ModuleMap>,
    index: Option<usize>,
    root: bool,
) {
    let mut gb = g.borrow_mut();
    if gb.done.is_none() {
        return;
    }
    gb.pending -= 1;
    let Some(rec) = index.and_then(|i| map.records.get(cx, i)) else {
        let done = gb.done.take();
        drop(gb);
        if let Some(d) = done {
            finish_graph(cx, map, d, None);
        }
        return;
    };
    if root {
        gb.root = index;
    }
    let mut next = Vec::new();
    let referrer = rec.base.clone();
    if rec.parse_error.get(cx).is_none() {
        for (_, key) in &rec.requests {
            if gb.visited.insert(key.clone()) {
                gb.pending += 1;
                next.push(key.clone());
            }
        }
    }
    drop(gb);
    for key in next {
        fetch_single(cx, map, key, Waiter { g: g.clone(), root: false }, Some(&referrer));
    }
    let ready = {
        let gb = g.borrow();
        gb.pending == 0 && gb.done.is_some()
    };
    if ready {
        link(cx, g, map);
    }
}

/// Граф загружен: первая ошибка разбора или связывание корня (V8
/// `InstantiateModule`), ошибка — «error to rethrow» корня.
fn link<'s>(cx: &mut Scope<'s, '_>, g: &Rc<RefCell<Graph>>, map: Gc<'s, ModuleMap>) {
    let (done, root) = {
        let mut gb = g.borrow_mut();
        let Some(root) = gb.root else { return };
        (gb.done.take(), root)
    };
    let Some(done) = done else { return };
    let Some(rec) = map.records.get(cx, root) else {
        finish_graph(cx, map, done, None);
        return;
    };
    let mut seen = HashSet::new();
    if let Some(e) = first_parse_error(cx, map, rec, &mut seen) {
        rec.rethrow.set(cx, Some(e));
    } else if let Some(m) = rec.module(cx.pin()) {
        let exc = {
            let s = cx.pin();
            v8::tc_scope!(let tc, s);
            match m.instantiate_module(tc, resolve_callback) {
                Some(true) => None,
                _ => Some(tc.exception().unwrap_or_else(|| v8::undefined(tc).into())),
            }
        };
        if let Some(e) = exc {
            rec.rethrow.set(cx, Some(JsValue(e)));
        }
    }
    finish_graph(cx, map, done, Some(ModuleScript(Root::new(rec))));
}

/// HTML «find the first parse error»: обход в глубину в порядке запросов.
fn first_parse_error<'s>(
    cx: &mut Scope<'s, '_>,
    map: Gc<'s, ModuleMap>,
    rec: Gc<'s, ModuleRecord>,
    seen: &mut HashSet<Key>,
) -> Option<JsValue<'s>> {
    if let Some(e) = rec.parse_error.get(cx) {
        return Some(e);
    }
    for (_, key) in &rec.requests {
        if seen.insert(key.clone())
            && let Some(child) = map.record(cx, key)
            && let Some(e) = first_parse_error(cx, map, child, seen)
        {
            return Some(e);
        }
    }
    None
}

/// `ResolveModuleCallback` V8: запрос `specifier` с атрибутами `attributes`
/// модуля `referrer` — запись карты по URL, разрешённому при компиляции, и типу
/// (Blink `ModuleRecordResolverImpl::Resolve`).
fn resolve_callback<'s>(
    context: Local<'s, v8::Context>,
    specifier: Local<'s, v8::String>,
    attributes: Local<'s, v8::FixedArray>,
    referrer: Local<'s, v8::Module>,
) -> Option<Local<'s, v8::Module>> {
    v8::callback_scope!(unsafe s, context);
    let mark = roots::height();
    let r = catch_unwind(AssertUnwindSafe(|| {
        let cx = Scope::from_pin(s);
        let map = map_of(cx, context, false)?;
        let rec = map.by_module(cx, referrer)?;
        let spec = specifier.to_rust_string_lossy(cx.pin());
        let ty = check_attributes(cx.pin(), attributes, 3).ok()?;
        let key = rec.requests.iter().find(|(sp, k)| *sp == spec && k.1 == ty)?.1.clone();
        map.record(cx, &key)?.module(cx.pin())
    }));
    roots::truncate(mark);
    let r = found(r, "module not in the module map");
    if r.is_none() {
        let e = error(s, Kind::Type, INTERNAL_MESSAGE);
        s.throw_exception(e);
    }
    r
}

/// Итог поиска на границе с V8; причина неудачи (паника или `missing`) — в stderr.
fn found<T>(r: std::thread::Result<Option<T>>, missing: &str) -> Option<T> {
    match r {
        Ok(Some(v)) => return Some(v),
        Ok(None) => log_internal(format_args!("{missing}")),
        Err(p) => {
            panic_error(&*p);
        }
    }
    None
}

/// `HostInitializeImportMetaObject` (Blink `HostGetImportMetaProperties`):
/// `url` — базовый URL модуля, `resolve` — разрешение спецификатора от него.
extern "C" fn import_meta(context: Local<v8::Context>, module: Local<v8::Module>, meta: Local<v8::Object>) {
    v8::callback_scope!(unsafe s, context);
    let mark = roots::height();
    let r = catch_unwind(AssertUnwindSafe(|| {
        let cx = Scope::from_pin(s);
        let Some(map) = map_of(cx, context, false) else { return };
        let Some(rec) = map.by_module(cx, module) else { return };
        let url = JsValue::string(cx, &rec.base);
        let s = cx.pin();
        let k = v8::String::new(s, "url").expect("строка");
        meta.create_data_property(s, k.into(), url.0);
        let cx = Scope::from_pin(s);
        // Blink `HostGetImportMetaProperties`: `SetName("resolve")`.
        if let Some(f) = JsFunction::native_with_data(cx, meta_resolve, "resolve", 1, url) {
            let s = cx.pin();
            let k = v8::String::new(s, "resolve").expect("строка");
            meta.create_data_property(s, k.into(), f.0.into());
        }
    }));
    roots::truncate(mark);
    if let Err(p) = r {
        panic_error(&*p);
    }
}

/// `import.meta.resolve(specifier)` (Blink `ModuleImportMeta::Resolve`).
fn meta_resolve<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    let spec = a.get(0).to_string(cx).map_err(|e| Error::value(cx, e))?;
    let base = a.data().to_string_lossy(cx);
    let l = loader(cx.pin()).ok_or_else(|| Error::Type("Unknown failure".into()))?;
    let map = current_map(cx);
    match resolve(l, map.as_deref(), &spec, &base) {
        Ok(u) => Ok(JsValue::string(cx, &u)),
        Err(why) => Err(Error::Type(format!("Failed to resolve module specifier {spec}: {why}"))),
    }
}

impl ModuleScript {
    /// HTML «run a module script» (Blink `ModuleScript::RunScriptOnScriptState`,
    /// ошибки сообщаются): «error to rethrow» — в обработчик ошибок сразу, `None`;
    /// иначе оценка (`Module::Evaluate`) и промис оценки (top-level await):
    /// отклонение сообщается как исключение. Затем контрольная точка микрозадач.
    /// Контекст — текущий (realm скрипта); сторож — забота клея (`glue::watched`).
    pub fn run<'s>(&self, cx: &mut Scope<'s, '_>) -> Option<ScriptPromise<'s>> {
        let r = match evaluate(cx, &self.0) {
            Ok(Some(p)) => {
                let u = JsValue::undefined(cx);
                let _ = p.upon_rejection(cx, report_rejection, u);
                Some(p)
            }
            Ok(None) => None,
            Err(e) => {
                report_exception(cx, e);
                None
            }
        };
        checkpoint(cx.pin());
        r
    }

    /// Ошибка, которую бросит [`ModuleScript::run`] (разбор графа или связывание).
    pub fn error<'s>(&self, cx: &mut Scope<'s, '_>) -> Option<JsValue<'s>> {
        let rec = self.0.get(cx);
        rec.rethrow.get(cx).or_else(|| rec.parse_error.get(cx))
    }
}

/// Оценка записи: `Err` — ошибка до оценки или исключение; `Ok(None)` — прервано.
fn evaluate<'s>(cx: &mut Scope<'s, '_>, root: &Root<ModuleRecord>) -> Result<Option<ScriptPromise<'s>>, JsValue<'s>> {
    let rec = root.get(cx);
    if let Some(e) = rec.rethrow.get(cx).or_else(|| rec.parse_error.get(cx)) {
        return Err(e);
    }
    let Some(m) = rec.module(cx.pin()) else {
        return Ok(None);
    };
    let r = {
        let _js = InJs::enter();
        let s = cx.pin();
        v8::tc_scope!(let tc, s);
        match m.evaluate(tc) {
            Some(v) => Ok(Local::<v8::Promise>::try_from(v).ok().map(ScriptPromise)),
            None if tc.has_terminated() => Ok(None),
            None => Err(JsValue(tc.exception().unwrap_or_else(|| v8::undefined(tc).into()))),
        }
    };
    if matches!(r, Ok(Some(_))) {
        produce_cache(cx, rec);
    }
    r
}

fn report_rejection<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    report_exception(cx, a.get(0));
    Ok(JsValue::undefined(cx))
}

/// Промис `import()` между задачами; держит его карта realm ([`ModuleMap::imports`]).
struct PendingImport {
    id: u64,
    promise: TracedPromise,
}

// SAFETY: посещает единственную ссылку.
unsafe impl Trace for PendingImport {
    const NAME: &'static str = "PendingImport";
    fn trace(&self, v: &mut Visitor<'_>) {
        self.promise.trace(v);
    }
}

/// `HostImportModuleDynamically` (Blink `HostImportModuleWithPhaseDynamically`
/// и `DynamicModuleResolver::ResolveDynamically`).
fn dynamic_import<'s>(
    s: &mut PinScope<'s, '_>,
    options: Local<'s, v8::Data>,
    resource: Local<'s, v8::Value>,
    specifier: Local<'s, v8::String>,
    attributes: Local<'s, v8::FixedArray>,
) -> Option<Local<'s, v8::Promise>> {
    let mark = roots::height();
    let cx = Scope::from_pin(s);
    let Some(promise) = JsPromise::new(cx) else {
        roots::truncate(mark);
        let s = cx.pin();
        log_internal(format_args!("import() promise"));
        let e = error(s, Kind::Plain, INTERNAL_MESSAGE);
        s.throw_exception(e);
        return None;
    };
    let r = catch_unwind(AssertUnwindSafe(|| start_import(cx, promise, options, resource, specifier, attributes)));
    roots::truncate(mark);
    if let Err(panic) = r
        && let Some(e) = crate::glue::exception_value(cx.pin(), panic_error(&*panic))
    {
        let _ = promise.reject(cx, JsValue(e));
    }
    Some(promise.promise(cx).0)
}

fn start_import<'s>(
    cx: &mut Scope<'s, '_>,
    promise: JsPromise<'s>,
    options: Local<'s, v8::Data>,
    resource: Local<'s, v8::Value>,
    specifier: Local<'s, v8::String>,
    attributes: Local<'s, v8::FixedArray>,
) {
    // Realm ушёл (прокси отсоединён или у другого контекста) — как у Blink кадр
    // без `Modulator`.
    let ctx = cx.pin().get_current_context();
    let active = crate::context::owns_global(cx.pin(), ctx);
    let fallback = loader(cx.pin()).filter(|_| active).and_then(|l| l.base_url(cx).map(|b| (l, b)));
    let Some((l, fallback)) = fallback else {
        let e = error(cx.pin(), Kind::Plain, "Cannot import module from an inactive browsing context.");
        let _ = promise.reject(cx, JsValue(e));
        return;
    };
    // Порядок Blink (`HostImportModuleWithPhaseDynamically`,
    // `DynamicModuleResolver::ResolveDynamically`): ключ атрибута, разрешение
    // спецификатора, тип модуля; все — `TypeError`.
    let attrs = check_attributes(cx.pin(), attributes, 2);
    if let Err((Kind::Syntax, msg)) = &attrs {
        let e = error(cx.pin(), Kind::Type, msg);
        let _ = promise.reject(cx, JsValue(e));
        return;
    }
    let Some(map) = current_map(cx) else {
        let e = error(cx.pin(), Kind::Plain, "Cannot import module from an inactive browsing context.");
        let _ = promise.reject(cx, JsValue(e));
        return;
    };
    let spec = specifier.to_rust_string_lossy(cx.pin());
    let referrer = referrer_base(cx.pin(), options, resource);
    let fetch_options = options_of(cx.pin(), options);
    let base = referrer.clone().unwrap_or(fallback);
    let url = resolve(l, Some(&*map), &spec, &base);
    let failure = match (&url, &attrs) {
        (Err(_), _) => {
            let mut m = format!("Failed to resolve module specifier '{spec}'");
            if referrer.as_deref().is_some_and(is_about_blank) && is_about_blank(&base) {
                m.push_str(". The base URL is about:blank because import() is called from a CORS-cross-origin script.");
            }
            Some(m)
        }
        (Ok(_), Err((_, m))) => Some(m.clone()),
        (Ok(_), Ok(_)) => None,
    };
    let (Ok(url), Ok(ty), None) = (url, attrs, failure.as_deref()) else {
        let e = error(cx.pin(), Kind::Type, failure.as_deref().unwrap_or_default());
        let _ = promise.reject(cx, JsValue(e));
        return;
    };
    let id = {
        let mut st = map.state.borrow_mut();
        st.next_import += 1;
        st.next_import
    };
    let pending = Gc::new(cx, PendingImport { id, promise: TracedPromise::empty() });
    pending.promise.set(cx, Some(promise));
    map.imports.push(cx, pending);
    let done = Done::Import { id, url: url.clone() };
    start_graph(cx, map, (url, ty), referrer.as_deref(), fetch_options, done);
}

/// Blink `KURL::IsAboutBlankUrl`: схема `about`, путь `blank` (запрос и фрагмент — любые).
fn is_about_blank(u: &str) -> bool {
    u.strip_prefix("about:blank").is_some_and(|r| r.is_empty() || r.starts_with(['?', '#']))
}

/// Базовый URL того, кто зовёт `import()`: опции хоста ([`host_options`]),
/// иначе имя ресурса скрипта (Blink `ReferrerScriptInfo::FromV8HostDefinedOptions`).
fn referrer_base(s: &mut PinScope<'_, '_>, options: Local<'_, v8::Data>, resource: Local<'_, v8::Value>) -> Option<String> {
    if options.is_fixed_array()
        && let Ok(a) = Local::<v8::FixedArray>::try_from(options)
        && a.length() >= 1
        && let Some(b) = a.get(s, 0).and_then(|d| Local::<v8::String>::try_from(d).ok())
    {
        let b = b.to_rust_string_lossy(s);
        if !b.is_empty() {
            return Some(b);
        }
    }
    let r = Local::<v8::String>::try_from(resource).ok()?.to_rust_string_lossy(s);
    (!r.is_empty()).then_some(r)
}

/// Blink `DynamicImportTreeClient::NotifyModuleTreeLoadFinished`.
fn finish_import<'s>(cx: &mut Scope<'s, '_>, promise: JsPromise<'s>, script: Option<ModuleScript>, url: &str) {
    let Some(script) = script else {
        let e = error(cx.pin(), Kind::Type, &format!("Failed to fetch dynamically imported module: {url}"));
        let _ = promise.reject(cx, JsValue(e));
        return;
    };
    match evaluate(cx, &script.0) {
        Err(e) => {
            let _ = promise.reject(cx, e);
        }
        Ok(None) => {}
        Ok(Some(p)) => {
            let rec = script.0.get(cx);
            let Some(m) = rec.module(cx.pin()) else { return };
            let ns = JsValue(m.get_module_namespace());
            let po = promise.object(cx);
            let data = JsObject::array(cx, &[po.into(), ns]);
            let _ = p.then(cx, import_fulfilled, import_rejected, data.into());
        }
    }
}

fn import_fulfilled<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    settle(cx, a, true)
}

fn import_rejected<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>) -> Fallible<JsValue<'s>> {
    settle(cx, a, false)
}

fn settle<'s>(cx: &mut Scope<'s, '_>, a: &Args<'s>, ok: bool) -> Fallible<JsValue<'s>> {
    let data = a.data().as_object().ok_or_else(|| Error::internal("import data"))?;
    let get = |cx: &mut Scope<'s, '_>, k: &str| data.get(cx, k).map_err(|e| Error::value(cx, e));
    let promise = get(cx, "0")?
        .as_own_promise(cx)
        .ok_or_else(|| Error::internal("import promise"))?;
    let r = if ok {
        let ns = get(cx, "1")?;
        promise.resolve(cx, ns)
    } else {
        promise.reject(cx, a.get(0))
    };
    r.map_err(|e| Error::value(cx, e))?;
    Ok(JsValue::undefined(cx))
}
