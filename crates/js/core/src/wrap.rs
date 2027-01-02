//! Обёртки: объект кучи ↔ JS-объект (`Object::wrap`/`unwrap`, ADR 001 п. 5).

use crate::callback::panic_error;
use crate::context::{self, Contexts};
use crate::gc::{AnyGc, Gc, GcBox, Trace, WrapperSlot};
use crate::{Error, Fallible, JsObject, RuntimeScope, Scope, roots, world};
use std::any::TypeId;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};
use std::panic::{AssertUnwindSafe, catch_unwind};
use v8::{Local, Object, PinScope};

thread_local! {
    /// Тип и интерфейс объектов за глобальным объектом ([`bind_global`]): у потока их единицы
    /// (`Window` или область воркера). Без `Drop` — чтение на каждом возврате обёртки.
    static GLOBAL_TYPES: Cell<[Option<(TypeId, &'static str)>; 4]> = const { Cell::new([None; 4]) };
}

/// `obj` — объект глобального интерфейса: обёртка бывает только глобальным прокси. Один
/// тип Rust может стоять за несколькими интерфейсами, поэтому сверяется и имя.
#[inline]
fn is_global_type<T: Wrappable>(obj: &T) -> bool {
    let id = TypeId::of::<T>();
    GLOBAL_TYPES.with(Cell::get).iter().flatten().any(|&(t, name)| t == id && name == obj.interface_name())
}

fn mark_global_type<T: Wrappable>(obj: &T) {
    if is_global_type(obj) {
        return;
    }
    let mut all = GLOBAL_TYPES.with(Cell::get);
    let free = all.iter_mut().find(|t| t.is_none()).expect("типов глобального объекта на потоке больше четырёх");
    *free = Some((TypeId::of::<T>(), obj.interface_name()));
    GLOBAL_TYPES.with(|t| t.set(all));
}

/// Один тег на все объекты: тип проверяется по заголовку `GcBox`.
const TAG: u16 = 1;

/// Хеш имён интерфейсов (FxHash): ключи — `&'static str` из таблиц клея, не
/// из страницы, поэтому стойкость SipHash не нужна, а поиск шаблона идёт на
/// каждую новую обёртку. Порядок обхода таблиц наружу не выходит (снимок
/// сортирует имена).
#[derive(Default, Clone, Copy)]
pub(crate) struct NameHasher(u64);

impl NameHasher {
    #[inline]
    fn add(&mut self, w: u64) {
        self.0 = (self.0.rotate_left(5) ^ w).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }
}

impl Hasher for NameHasher {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let (chunks, rest) = bytes.as_chunks::<8>();
        for c in chunks {
            self.add(u64::from_le_bytes(*c));
        }
        if !rest.is_empty() {
            let mut w = [0u8; 8];
            w[..rest.len()].copy_from_slice(rest);
            self.add(u64::from_le_bytes(w) ^ ((rest.len() as u64) << 59));
        }
    }

    #[inline]
    fn write_u8(&mut self, i: u8) {
        self.add(u64::from(i));
    }

    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
}

/// Множество имён интерфейсов с [`NameHasher`].
pub(crate) type NameSet = HashSet<&'static str, BuildHasherDefault<NameHasher>>;

#[derive(Default)]
pub(crate) struct Registry {
    pub(crate) templates:
        HashMap<&'static str, v8::Global<v8::FunctionTemplate>, BuildHasherDefault<NameHasher>>,
    /// Приватный ключ держателя объекта на глобальном объекте и шаблон держателя
    /// (`bind_global`); до первой привязки — `None`.
    global_key: Option<v8::Global<v8::Private>>,
    holder: Option<v8::Global<v8::ObjectTemplate>>,
    /// Ключ отметки своего промиса (`JsPromise::new`); до первого — `None`.
    pub(crate) own_promise: Option<v8::Global<v8::Private>>,
    provider: Option<InterfaceProvider>,
    /// Построитель `DOMException` (`set_exception_hook`).
    pub(crate) exception: Option<ExceptionHook>,
    /// Хук строит исключение сейчас (повторный вход — прежний построитель).
    pub(crate) in_exception: bool,
    /// Шаги (де)сериализации платформенных объектов (`set_host_codec`).
    pub(crate) host: Option<HostCodec>,
    /// Переносимые типы (`register_transferable`) по `TypeId`.
    pub(crate) transfer: HashMap<TypeId, TransferSteps>,
    /// Загрузчик модулей изолята (`glue::module::set_loader`).
    pub(crate) module_loader: Option<&'static dyn crate::module::ModuleLoader>,
    /// Интерфейсы, которые поставщик строит сейчас (защита от повторного входа).
    providing: Vec<&'static str>,
    /// Состояния контекстов (`context_mark`, отработавший поставщик).
    pub(crate) contexts: Contexts,
    /// Снимок: таблица внешних ссылок, построение, отметки контекста снимка.
    pub(crate) snap: crate::snapshot::IsolateSnap,
    /// Изолят воркера (`Runtime::new_worker`): без `console.memory`.
    pub(crate) worker: bool,
    /// Значение `console.memory` (`console::set_memory_info_hook`).
    pub(crate) memory_info: Option<crate::console::MemoryInfoHook>,
    /// Шаблон задачи `console.createTask`; до первой — `None`.
    pub(crate) console_task: Option<v8::Global<v8::ObjectTemplate>>,
    /// Тело колбэка потоковой компиляции WebAssembly (`wasm::set_wasm_streaming_hook`).
    pub(crate) wasm_streaming: Option<crate::wasm::WasmStreamingHook>,
    /// Имена ключей кэша `[CachedAccessor]` (`cached::cached_accessor_key`).
    pub(crate) cache_keys: Vec<&'static str>,
    /// Контекст уже создавался: новый ключ кэша — паника.
    pub(crate) contexts_made: bool,
    /// Приёмник журнала консоли (`console_sink::set_console_sink`).
    pub(crate) console_sink: Option<crate::console_sink::ConsoleSink>,
    /// Предел кадров записи консоли (`console_sink::set_console_stack`); 0 — верхний кадр.
    pub(crate) console_frames: i32,
    /// Хуки проверки доступа другого происхождения (`cross_origin::set_access_hooks`).
    pub(crate) access: Option<crate::cross_origin::Hooks>,
    /// Таблицы членов другого происхождения (`cross_origin::set_cross_origin`);
    /// номер — данные перехватчиков.
    pub(crate) cross_origin: Vec<crate::cross_origin::Table>,
    /// Изолированные миры изолята (`glue::new_world`, ADR 060).
    pub(crate) worlds: crate::world::Worlds,
}

/// Поставщик шаблонов (аналог `V8PerContextData::ConstructorForType`):
/// по имени интерфейса строит шаблон, если его нет в реестре, регистрирует
/// его [`register_interface`] и доводит интерфейс в текущем контексте (том,
/// где создаётся обёртка). Зовётся один раз на пару (контекст, интерфейс),
/// поэтому обязан быть идемпотентным по шаблону.
pub type InterfaceProvider = for<'s, 'i> fn(&mut PinScope<'s, 'i>, &'static str) -> Fallible<()>;

/// Построитель `DOMException` (WebIDL §3.14.3 «create»/«throw»): объект
/// исключения с именем и сообщением в текущем контексте. Его регистрирует клей,
/// определивший интерфейс (уровень 2); ядро зовёт его для `Error::Dom`.
pub type ExceptionHook =
    for<'s, 'i> fn(&mut PinScope<'s, 'i>, &'static str, String) -> Fallible<Local<'s, Object>>;

/// Задаёт построитель `DOMException` изолята (последний вызов действует). Без
/// него `Error::Dom` — `Error` с собственным свойством `name`.
pub fn set_exception_hook(scope: &mut PinScope<'_, '_, ()>, f: ExceptionHook) {
    registry(scope).exception = Some(f);
}

/// Шаги сериализации и десериализации платформенных объектов (HTML «serializable
/// objects», `[Serializable]`): их регистрирует клей (уровень 2), ядро зовёт из
/// делегатов `ValueSerializer`/`ValueDeserializer` для обёрток. Ядро имён
/// интерфейсов не знает: данные — байты клея.
#[derive(Clone, Copy)]
pub struct HostCodec {
    /// Данные объекта; `None` — объект не сериализуем («I object could not be cloned.»).
    pub write: for<'s, 'i> fn(&mut PinScope<'s, 'i>, Local<'s, Object>) -> Option<Vec<u8>>,
    /// Новый объект из данных `write` в текущем контексте; `None` — отказ.
    pub read: for<'s, 'i> fn(&mut PinScope<'s, 'i>, &[u8]) -> Option<Local<'s, Object>>,
}

/// Задаёт шаги (де)сериализации платформенных объектов изолята (последний вызов
/// действует). Без них ни один платформенный объект не клонируется.
pub fn set_host_codec(scope: &mut PinScope<'_, '_, ()>, codec: HostCodec) {
    registry(scope).host = Some(codec);
}

/// GC-объект, видимый из JS.
pub trait Wrappable: Trace + 'static {
    /// Слот обёртки — поле самого объекта. Слот вне объекта (чужой, общий,
    /// статический) — паника в [`to_js`], [`wrap_this`] и [`bind_global`].
    fn wrapper_slot(&self) -> &WrapperSlot;
    /// Имя интерфейса, шаблоном которого создаётся обёртка.
    fn interface_name(&self) -> &'static str;
}

/// Переносимый платформенный объект (HTML «transferable objects», `[Transferable]`):
/// какие типы переносимы, решает крейт, который их определяет
/// ([`register_transferable`]); ядро о них ничего не знает. Перенос пишет в клон
/// тег и номер объекта в списке переноса (как `kReadableStreamTransferTag` Blink),
/// а на принимающей стороне подставляет объект, созданный вызывающим
/// (`Serialized::deserialize_transfer`). Шаги переноса самого объекта (передача
/// потока в порт) — дело вызывающего после успешной сериализации.
pub trait Transferable: Wrappable {
    /// Проверка объекта из списка переноса, встреченного в значении (Blink
    /// `WriteDOMObject`, «A ReadableStream could not be cloned because it was
    /// locked»): `Err(текст)` — `DataCloneError`, сериализация прерывается.
    fn transfer_check(&self, _cx: &mut Scope<'_, '_>) -> Result<(), String> {
        Ok(())
    }

    /// Текст `DataCloneError` повтора в списке переноса (`index` — место в списке;
    /// Blink `ExtractTransferable`): «I at index N is a duplicate of an earlier I.».
    fn duplicate_message(&self, index: usize) -> String {
        let name = self.interface_name();
        format!("{name} at index {index} is a duplicate of an earlier {name}.")
    }

    /// Текст `DataCloneError` объекта в значении вне списка переноса (Blink
    /// `WriteDOMObject`): «A I could not be cloned because it was not transferred.»
    /// (`An` перед гласной: `An OffscreenCanvas`).
    fn not_transferred_message(&self) -> String {
        let name = self.interface_name();
        let article = if name.starts_with(['A', 'E', 'I', 'O', 'U']) { "An" } else { "A" };
        format!("{article} {name} could not be cloned because it was not transferred.")
    }
}

/// Шаги переносимого типа, мономорфизированные при регистрации.
#[derive(Clone, Copy)]
pub(crate) struct TransferSteps {
    pub(crate) check: fn(&mut Scope<'_, '_>, AnyGc<'_>) -> Result<(), String>,
    pub(crate) duplicate: fn(AnyGc<'_>, usize) -> String,
    pub(crate) not_transferred: fn(AnyGc<'_>) -> String,
}

fn transfer_check<T: Transferable>(cx: &mut Scope<'_, '_>, g: AnyGc<'_>) -> Result<(), String> {
    g.downcast::<T>().map_or(Ok(()), |t| t.transfer_check(cx))
}

fn duplicate_message<T: Transferable>(g: AnyGc<'_>, index: usize) -> String {
    g.downcast::<T>().map(|t| t.duplicate_message(index)).unwrap_or_default()
}

fn not_transferred_message<T: Transferable>(g: AnyGc<'_>) -> String {
    g.downcast::<T>().map(|t| t.not_transferred_message()).unwrap_or_default()
}

/// Отмечает тип `T` переносимым в изоляте (повторный вызов ничего не меняет).
/// Без отметки объект `T` в списке переноса — «Value at index N does not have a
/// transferable type.».
pub fn register_transferable<T: Transferable>(rs: &mut RuntimeScope<'_, '_>) {
    let steps = TransferSteps {
        check: transfer_check::<T>,
        duplicate: duplicate_message::<T>,
        not_transferred: not_transferred_message::<T>,
    };
    registry(rs.pin()).transfer.insert(TypeId::of::<T>(), steps);
}

/// Шаги переноса типа объекта кучи, если тип отмечен переносимым.
pub(crate) fn transfer_steps(isolate: &mut v8::Isolate, g: AnyGc<'_>) -> Option<TransferSteps> {
    registry(isolate).transfer.get(&g.type_id()).copied()
}

pub(crate) fn registry(isolate: &mut v8::Isolate) -> &mut Registry {
    isolate
        .get_slot_mut::<Registry>()
        .expect("Runtime без реестра")
}

/// Реестр только для чтения: хендл из него берётся в `Local` без копии
/// `v8::Global` (копия — создание и снятие глобального хендла V8).
pub(crate) fn registry_ref(isolate: &v8::Isolate) -> &Registry {
    isolate.get_slot::<Registry>().expect("Runtime без реестра")
}

/// Регистрирует шаблон интерфейса. Шаблон интерфейса в изоляте один:
/// повторная регистрация того же имени — паника (в колбэке и поставщике —
/// исключение `guard`), прежний шаблон остаётся.
#[track_caller]
pub fn register_interface(
    scope: &mut v8::PinScope<'_, '_, ()>,
    name: &'static str,
    templ: Local<v8::FunctionTemplate>,
) {
    assert!(
        !registry(scope).templates.contains_key(name),
        "интерфейс {name} уже зарегистрирован: второго шаблона не бывает"
    );
    let g = v8::Global::new(scope, templ);
    registry(scope).templates.insert(name, g);
}

/// Шаблон интерфейса по имени.
pub fn interface_template<'s>(
    scope: &mut v8::PinScope<'s, '_, ()>,
    name: &str,
) -> Option<Local<'s, v8::FunctionTemplate>> {
    let g = registry_ref(scope).templates.get(name)?;
    Some(Local::new(scope, g))
}

/// Задаёт поставщика шаблонов изолята (последний вызов действует): ядро
/// зовёт его перед первой новой обёрткой интерфейса в каждом контексте
/// (шаблона может ещё не быть в реестре).
pub fn set_interface_provider(scope: &mut PinScope<'_, '_, ()>, f: InterfaceProvider) {
    registry(scope).provider = Some(f);
}

/// Шаблон интерфейса для новой обёртки. Без поставщика — из реестра. С
/// поставщиком — он зовётся один раз на пару (контекст, интерфейс): при
/// промахе реестра и при первой обёртке интерфейса в контексте, где шаблон
/// построен другим. Тело поставщика — по правилам `guard`: вложенная
/// область, стек корней усекается, паника — `Error`. Повторный вход за тем же
/// интерфейсом без шаблона — ошибка, а не цикл (с шаблоном — шаблон, пару
/// отметит внешний вызов); при неудаче пара не отмечается, а шаблон, который
/// поставщик успел зарегистрировать, остаётся: по нему могли быть созданы
/// объекты, а второго шаблона интерфейса не бывает (`register_interface`).
fn provided_template<'s>(
    scope: &mut PinScope<'s, '_>,
    name: &'static str,
) -> Fallible<Local<'s, v8::FunctionTemplate>> {
    // Реестр — один раз: его поиск в слотах изолята не бесплатен.
    let reg = registry_ref(scope);
    let had = reg.templates.get(name).map(|g| Local::new(&*scope, g));
    let provider = reg.provider;
    let reentry = reg.providing.contains(&name);
    let Some(f) = provider else {
        return had.ok_or_else(|| Error::internal(&format!("интерфейс {name} не зарегистрирован")));
    };
    if let Some(t) = had {
        if reentry || context::current(scope).provided.contains(name) {
            return Ok(t);
        }
    } else if reentry {
        return Err(Error::internal(&format!("повторный вход поставщика: {name}")));
    }
    registry(scope).providing.push(name);
    let mark = roots::height();
    let r = catch_unwind(AssertUnwindSafe(|| {
        v8::scope!(let inner, &mut *scope);
        f(inner, name)
    }));
    roots::truncate(mark);
    let reg = registry(scope);
    if let Some(i) = reg.providing.iter().rposition(|n| *n == name) {
        reg.providing.remove(i);
    }
    r.unwrap_or_else(|p| Err(panic_error(&*p)))?;
    let t = interface_template(scope, name)
        .ok_or_else(|| Error::internal(&format!("поставщик не построил {name}")))?;
    context::current(scope).provided.insert(name);
    Ok(t)
}

/// Слот обёртки объекта; паника, если он лежит не внутри самого объекта.
#[track_caller]
fn slot<T: Wrappable>(obj: &T) -> &WrapperSlot {
    let s = obj.wrapper_slot();
    let (o, p) = (obj as *const T as usize, s as *const WrapperSlot as usize);
    assert!(
        p >= o && p + size_of::<WrapperSlot>() <= o + size_of::<T>(),
        "Wrappable::wrapper_slot у {} вернул слот вне объекта",
        T::NAME
    );
    s
}

/// Обёрток в изоляте построения снимка нет: объектов cppgc в снимке нет
/// (ADR 007 п. 4).
#[track_caller]
fn no_snapshot_wrappers(scope: &mut v8::Isolate, name: &str) {
    assert!(
        !crate::snapshot::building(scope),
        "снимок: обёртка {name} при построении (объектов cppgc в снимке нет, ADR 007 п. 4)"
    );
}

/// Привязывает `obj` к `gc` как его обёртку мира `world`.
fn attach<'s, T: Wrappable>(scope: &mut PinScope<'s, '_>, obj: Local<'s, Object>, gc: Gc<'s, T>, world: u32) {
    no_snapshot_wrappers(scope, gc.interface_name());
    let s = slot(&*gc);
    // SAFETY: тег один на всю кучу; тип при снятии проверяется по заголовку.
    unsafe { v8::Object::wrap::<TAG, GcBox<T>>(scope, obj, &gc.raw()) };
    world::set(s, scope, world, obj);
}

/// Обёртка объекта: существующая или новая (по шаблону его интерфейса) в
/// текущем контексте.
pub fn to_js<'s, T: Wrappable>(cx: &mut Scope<'s, '_>, gc: Gc<'s, T>) -> JsObject<'s> {
    JsObject(to_js_local(cx.pin(), gc))
}

/// Обёртка объекта: существующая или новая в контексте создания `realm` (см.
/// [`try_to_js_in`]). Ошибка поставщика — паника, как у [`to_js`].
pub fn to_js_in<'s, T: Wrappable>(
    cx: &mut Scope<'s, '_>,
    gc: Gc<'s, T>,
    realm: JsObject<'s>,
) -> JsObject<'s> {
    let r = try_to_js_in(cx.pin(), gc, realm.0);
    JsObject(r.unwrap_or_else(|e| panic!("обёртка {}: {e:?}", gc.interface_name())))
}

/// Объект за глобальным объектом текущего контекста (HTML «relevant global
/// object» исполняемого кода; `bind_global`), если он привязан. Контекст, чей
/// прокси отсоединён или переиспользован другим (`glue::detach_global`,
/// `new_context_reusing`), — `None`: прокси ведёт уже не к его окну.
pub fn current_global<'s>(cx: &mut Scope<'s, '_>) -> Option<AnyGc<'s>> {
    let s = cx.pin();
    let ctx = s.get_current_context();
    if !crate::context::owns_global(s, ctx) {
        return None;
    }
    let global = ctx.global(s);
    unwrap_any(s, global)
}

/// Текущий контекст снят (`glue::detach_context`): Blink `!ScriptState::ContextIsValid`
/// у состояния текущего realm — код страницы в нём больше не исполняется.
pub fn current_context_detached(cx: &mut Scope<'_, '_>) -> bool {
    let s = cx.pin();
    let ctx = s.get_current_context();
    crate::event_loop::is_detached(s, ctx)
}

/// Объект за глобальным объектом incumbent realm (HTML «incumbent settings
/// object»/«incumbent global object»; Blink `IncumbentDOMWindow`:
/// `v8::Isolate::GetIncumbentContext`): realm верхнего кадра JS (функция автора или
/// встроенная V8 с JS-связкой; нативные функции кадра не дают), без кадров JS — верх стека
/// запасных incumbent V8 (`Context::BackupIncumbentScope`; ядро его не ставит, см.
/// `SPEC.md`), иначе входной контекст или контекст микрозадачи. Привязка и `None` —
/// как у [`current_global`]: снятый контекст (`glue::detach_context`) окно отдаёт
/// (Blink `ScriptState` переживает `DisposePerContextData`), отсоединённый или
/// переиспользованный прокси и глобальный объект без `bind_global` — `None`.
pub fn incumbent_global<'s>(cx: &mut Scope<'s, '_>) -> Option<AnyGc<'s>> {
    let s = cx.pin();
    let ctx = crate::event_loop::incumbent_context_raw(s)?;
    if !crate::context::owns_global(s, ctx) {
        return None;
    }
    let global = ctx.global(s);
    unwrap_any(s, global)
}

/// Объект за глобальным объектом realm создания `obj` (контекст создания объекта
/// или функции, V8 `GetCreationContext`; HTML «relevant global object» объекта, как
/// `ScriptState::ForRelevantRealm`/`GetCreationContext` Blink у колбэка слушателя):
/// свойства `obj` не читаются (подмена `constructor` не действует), код страницы не
/// исполняется. Прокси — realm создания самого прокси, не цели (как `GetCreationContext`
/// в Blink). Без контекста создания (удалённый контекст), снятый контекст
/// (`glue::detach_context`), контекст с отсоединённым или переиспользованным прокси
/// (`glue::detach_global`), глобальный объект без привязки `bind_global` — `None`.
pub fn creation_global<'s>(cx: &mut Scope<'s, '_>, obj: JsObject<'s>) -> Option<AnyGc<'s>> {
    let s = cx.pin();
    let ctx = obj.0.get_creation_context(s)?;
    if crate::event_loop::is_detached(s, ctx) || !crate::context::owns_global(s, ctx) {
        return None;
    }
    let global = ctx.global(s);
    unwrap_any(s, global)
}

/// Мир текущего контекста (Blink `ScriptState::ForCurrentRealm(isolate)->World()`): мир
/// исполняемого кода, например при создании `ErrorEvent`.
pub fn current_world(cx: &mut Scope<'_, '_>) -> world::WorldId {
    world::WorldId(world::current(cx.pin()))
}

/// Мир realm создания `obj` (V8 `GetCreationContext`, Blink `JSBasedEventListener::GetWorld`
/// у колбэка слушателя): свойства `obj` не читаются, код страницы не исполняется. Снятый или
/// отсоединённый контекст мир сохраняет; без контекста создания — `None`.
pub fn creation_world(cx: &mut Scope<'_, '_>, obj: JsObject<'_>) -> Option<world::WorldId> {
    let s = cx.pin();
    let ctx = obj.0.get_creation_context(s)?;
    Some(world::context_world(s, ctx))
}

/// Исполняет `f` в realm создания `obj` (V8 `GetCreationContext` + `Context::Scope`,
/// как `ScriptState::Scope` Blink — например, `JSEventHandlerForContentAttribute::
/// GetCompiledHandler` компилирует обработчик в realm документа элемента, а не в
/// текущем): внутри `f` текущий контекст — этот realm (`compile_function`, `to_js`,
/// `current_global` — его), на выходе (и при панике) — прежний. Новой области
/// хендлов нет: хендлы из `f` живут во внешней области (`'s`) и годны после выхода.
/// Код страницы сам вход не исполняет. Без контекста создания (удалённый контекст),
/// снятый контекст (`glue::detach_context`), контекст с отсоединённым или
/// переиспользованным прокси (`glue::detach_global`) — `None`, `f` не вызывается;
/// правило — как у [`creation_global`], но привязка `bind_global` не нужна.
pub fn with_context_of<'s, 'i, R>(
    cx: &mut Scope<'s, 'i>,
    obj: JsObject<'s>,
    f: impl FnOnce(&mut Scope<'s, 'i>) -> R,
) -> Option<R> {
    let s = cx.pin();
    let ctx = obj.0.get_creation_context(s)?;
    if crate::event_loop::is_detached(s, ctx) || !crate::context::owns_global(s, ctx) {
        return None;
    }
    if ctx == s.get_current_context() {
        return Some(f(cx));
    }
    let cs = &mut v8::ContextScope::new(s, ctx);
    Some(f(Scope::from_pin(cs)))
}

/// Исполняет `f` в контексте главного мира объекта `global`, привязанного [`bind_global`]
/// (Blink `ToScriptStateForMainWorld` + `ScriptState::Scope`), какой бы мир ни был текущим.
/// Главного контекста нет, он снят или его прокси отсоединён — `None`, `f` не вызывается
/// (правила входа — [`with_context_of`]).
pub fn with_main_world_of<'s, 'i, T: Wrappable, R>(
    cx: &mut Scope<'s, 'i>,
    global: Gc<'s, T>,
    f: impl FnOnce(&mut Scope<'s, 'i>) -> R,
) -> Option<R> {
    let proxy = world::get(slot(&*global), cx.pin(), world::WorldId::MAIN.0)?;
    with_context_of(cx, JsObject(proxy), f)
}

/// То же для клея: хендл `v8`. Шаблона нет и поставщик не построил его —
/// паника (в колбэке — исключение `guard`).
pub fn to_js_local<'s, T: Wrappable>(
    scope: &mut PinScope<'s, '_>,
    gc: Gc<'s, T>,
) -> Local<'s, Object> {
    try_to_js(scope, gc).unwrap_or_else(|e| panic!("обёртка {}: {e:?}", gc.interface_name()))
}

/// Обёртка объекта; ошибка поставщика шаблона (или исключение при создании
/// обёртки) — `Err` для `guard`.
pub fn try_to_js<'s, T: Wrappable>(
    scope: &mut PinScope<'s, '_>,
    gc: Gc<'s, T>,
) -> Fallible<Local<'s, Object>> {
    try_to_js_created(scope, gc).map(|(o, _)| o)
}

/// [`try_to_js`] с признаком новой обёртки: `true` — до вызова её не было (создана
/// этим вызовом или поставщиком шаблона внутри него), `false` — готовая. Как
/// `DOMDataStore::Wrap` Blink: готовой обёртке доводка формы (`ensure_named`) и
/// поиск контекста создания не нужны.
pub fn try_to_js_created<'s, T: Wrappable>(
    scope: &mut PinScope<'s, '_>,
    gc: Gc<'s, T>,
) -> Fallible<(Local<'s, Object>, bool)> {
    // Мир текущего контекста (Blink `DOMDataStore::GetWrapper`): без изолированных
    // миров на потоке — главный, без поиска.
    let w = world::current(scope);
    if let Some(obj) = world::get(slot(&*gc), scope, w) {
        return Ok((obj, false));
    }
    new_wrapper(scope, gc, w).map(|o| (o, true))
}

/// Новая обёртка мира `world` (у объекта на входе её нет) в текущем контексте
/// (он из этого мира).
fn new_wrapper<'s, T: Wrappable>(
    scope: &mut PinScope<'s, '_>,
    gc: Gc<'s, T>,
    world: u32,
) -> Fallible<Local<'s, Object>> {
    if is_global_type(&*gc) {
        // Blink `DOMWindow::AssociateWithWrapper` — `NOTREACHED`: обычного экземпляра
        // окна нет, у него геттеры `[CachedAccessor]` без значения — `CHECK` V8.
        return Err(Error::internal(&format!("у {} нет глобального прокси", gc.interface_name())));
    }
    let templ = provided_template(scope, gc.interface_name())?;
    // Поставщик мог сам обернуть этот объект.
    if let Some(obj) = world::get(slot(&*gc), scope, world) {
        return Ok(obj);
    }
    let obj = templ
        .instance_template(scope)
        .new_instance(scope)
        .ok_or(Error::Thrown)?;
    attach(scope, obj, gc, world);
    Ok(obj)
}

/// Обёртка объекта; новая строится в контексте создания `realm` (его прототипы и
/// доводка поставщика), а не в текущем — правило Blink для возвращаемых значений:
/// контекст создания получателя (`V8SetReturnValue(info, value, receiver)`,
/// `ScriptState::ForRelevantRealm`). Обёртка у объекта одна на мир (ADR 060),
/// поэтому первая обёртка мира решает realm навсегда; мир — мир контекста
/// создания `realm` (Blink `DOMDataStore::SetReturnValue(.., context)`). Без
/// контекста создания у `realm` (удалённый контекст) — текущий, как у Blink.
pub fn try_to_js_in<'s, T: Wrappable>(
    scope: &mut PinScope<'s, '_>,
    gc: Gc<'s, T>,
    realm: Local<'s, Object>,
) -> Fallible<Local<'s, Object>> {
    try_to_js_in_created(scope, gc, realm).map(|(o, _)| o)
}

/// [`try_to_js_in`] с признаком новой обёртки, как [`try_to_js_created`]:
/// готовая — `false`, и контекст создания `realm` не ищется.
pub fn try_to_js_in_created<'s, T: Wrappable>(
    scope: &mut PinScope<'s, '_>,
    gc: Gc<'s, T>,
    realm: Local<'s, Object>,
) -> Fallible<(Local<'s, Object>, bool)> {
    if !world::active() {
        if let Some(obj) = slot(&*gc).get(scope) {
            return Ok((obj, false));
        }
        return in_realm(scope, gc, realm.get_creation_context(scope), 0).map(|o| (o, true));
    }
    let ctx = realm.get_creation_context(scope);
    let target = ctx.unwrap_or_else(|| scope.get_current_context());
    let w = world::world_of(scope, target);
    if let Some(obj) = world::get(slot(&*gc), scope, w) {
        return Ok((obj, false));
    }
    in_realm(scope, gc, ctx, w).map(|o| (o, true))
}

/// Значение для страницы: обёртка `gc` ([`try_to_js_in`]; без `realm` — [`try_to_js`]),
/// а у объекта глобального интерфейса — прокси из слота мира, без него `null`. Как Blink:
/// `ScriptWrappable::ToV8` берёт готовую обёртку, и у окна удалённого кадра она остаётся
/// (`LocalWindowProxy::DisposeContext`, `kFrameIsDetached`); навигация её стирает
/// ([`unbind_global`]), тогда `DOMWindow::Wrap` без кадра даёт `null`.
pub fn try_to_js_value<'s, T: Wrappable>(
    scope: &mut PinScope<'s, '_>,
    gc: Gc<'s, T>,
    realm: Option<Local<'s, Object>>,
) -> Fallible<Local<'s, v8::Value>> {
    if is_global_type(&*gc) {
        let ctx = realm.and_then(|r| r.get_creation_context(scope)).unwrap_or_else(|| scope.get_current_context());
        let w = world::world_of(scope, ctx);
        return Ok(world::get(slot(&*gc), scope, w).map_or_else(|| v8::null(scope).into(), Into::into));
    }
    match realm {
        Some(r) => try_to_js_in(scope, gc, r),
        None => try_to_js(scope, gc),
    }
    .map(Into::into)
}

/// Новая обёртка мира `world` в контексте `ctx` (`None` — в текущем).
fn in_realm<'s, T: Wrappable>(
    scope: &mut PinScope<'s, '_>,
    gc: Gc<'s, T>,
    ctx: Option<Local<'s, v8::Context>>,
    world: u32,
) -> Fallible<Local<'s, Object>> {
    match ctx {
        Some(ctx) if ctx != scope.get_current_context() => {
            let cs = &mut v8::ContextScope::new(scope, ctx);
            new_wrapper(cs, gc, world)
        }
        _ => new_wrapper(scope, gc, world),
    }
}

/// Привязывает объект к `this` конструктора (`new X()`).
pub fn wrap_this<'s, T: Wrappable>(
    scope: &mut PinScope<'s, '_>,
    this: Local<'s, Object>,
    gc: Gc<'s, T>,
) -> Fallible<()> {
    let w = world::current(scope);
    if !this.is_api_wrapper()
        || unwrap_any(scope, this).is_some()
        || world::get(slot(&*gc), scope, w).is_some()
    {
        return Err(Error::Type("Illegal constructor".into()));
    }
    attach(scope, this, gc, w);
    Ok(())
}

/// Объект кучи за JS-объектом, если он есть.
#[inline]
pub fn unwrap_any<'s>(scope: &mut PinScope<'s, '_>, obj: Local<'s, Object>) -> Option<AnyGc<'s>> {
    if obj.is_api_wrapper() {
        // SAFETY: указатель сразу проверяется по заголовку в `AnyGc::downcast`.
        if let Some(raw) = unsafe { v8::Object::unwrap::<TAG, GcBox<()>>(scope, obj) } {
            return Some(AnyGc::from_unwrapped(raw));
        }
    }
    bound_global(scope, obj)
}

/// Объект за глобальным объектом `obj` (`bind_global`): держатель по приватному
/// ключу — собственное свойство (V8 ищет его на глобальном объекте за прокси, без
/// перехватчиков, ловушек `Proxy` и проверок доступа), JS его не видит.
fn bound_global<'s>(scope: &mut PinScope<'s, '_>, obj: Local<'s, Object>) -> Option<AnyGc<'s>> {
    let key = Local::new(scope, registry_ref(scope).global_key.as_ref()?);
    let holder: Local<Object> = obj.get_private(scope, key)?.try_into().ok()?;
    // SAFETY: держатель создан в `bind_global` с тем же тегом; указатель
    // проверяется по заголовку в `AnyGc::downcast`.
    let raw = unsafe { v8::Object::unwrap::<TAG, GcBox<()>>(scope, holder) }?;
    Some(AnyGc::from_unwrapped(raw))
}

/// Приватный ключ держателя; создаётся при первой привязке.
fn global_key<'s>(scope: &mut PinScope<'s, '_>) -> Local<'s, v8::Private> {
    if let Some(k) = registry_ref(scope).global_key.as_ref() {
        return Local::new(scope, k);
    }
    let k = v8::Private::new(scope, None);
    let g = v8::Global::new(scope, k);
    registry(scope).global_key = Some(g);
    k
}

/// Делает `gc` объектом за глобальным объектом контекста (Window). Корней нет
/// (как `V8DOMWrapper::SetNativeInfoForGlobal` Blink): глобальный объект ведёт к
/// `gc` через держатель — обёртку `gc` под приватным ключом, — а обёртка `gc` мира
/// контекста (слот или таблица миров, ADR 060) — глобальный прокси. Оба ребра трассируются, поэтому окно и контекст живут, пока
/// достижим любой из них (окно — из кучи DOM, прокси — из JS), и собираются
/// вместе, когда снятый кадр больше никому не нужен. Повторная привязка того же
/// контекста заменяет держатель (слот прежнего объекта снимает [`unbind_global`]).
/// Контекст, чей прокси отсоединён или у другого контекста, — паника.
pub fn bind_global<'s, T: Wrappable>(
    scope: &mut PinScope<'s, '_>,
    context: Local<'s, v8::Context>,
    gc: Gc<'s, T>,
) {
    no_snapshot_wrappers(scope, gc.interface_name());
    assert!(
        crate::context::owns_global(scope, context),
        "bind_global: глобальный прокси контекста отсоединён или у другого контекста"
    );
    mark_global_type(&*gc);
    let key = global_key(scope);
    let w = world::world_of(scope, context);
    let scope = &mut v8::ContextScope::new(scope, context);
    let holder = new_holder(scope, gc);
    let global = context.global(scope);
    global.set_private(scope, key, holder.into());
    world::set(slot(&*gc), scope, w, global);
}

/// Держатель объекта кучи в текущем контексте: пустой объект API шаблона ядра с
/// обёрткой `gc` (`Object::wrap`). Сам ничего не укореняет: живёт, пока достижим
/// (держатели лежат под приватными ключами на глобальном объекте).
pub(crate) fn new_holder<'s, T: Trace + 'static>(scope: &mut PinScope<'s, '_>, gc: Gc<'s, T>) -> Local<'s, Object> {
    let templ = match registry_ref(scope).holder.as_ref() {
        Some(t) => Local::new(scope, t),
        None => {
            // Экземпляр шаблона функции — объект API со слотом `Object::wrap`
            // (у голого `ObjectTemplate` конструктора нет — обычный объект).
            // Функция шаблона никуда не выставляется.
            let f = v8::FunctionTemplate::new(scope, |_: &mut PinScope, _: v8::FunctionCallbackArguments, _: v8::ReturnValue| {});
            let t = f.instance_template(scope);
            let g = v8::Global::new(scope, t);
            registry(scope).holder = Some(g);
            t
        }
    };
    let holder = templ
        .new_instance(scope)
        .expect("держатель глобального объекта не создан");
    assert!(holder.is_api_wrapper(), "держатель глобального объекта — не объект API");
    // SAFETY: тег один на всю кучу; тип при снятии проверяется по заголовку.
    unsafe { v8::Object::wrap::<TAG, GcBox<T>>(scope, holder, &gc.raw()) };
    holder
}

/// Объект кучи за держателем [`new_holder`]; тип проверяет `AnyGc::downcast`.
pub(crate) fn unwrap_holder<'s>(scope: &mut PinScope<'s, '_>, holder: Local<'s, Object>) -> Option<AnyGc<'s>> {
    if !holder.is_api_wrapper() {
        return None;
    }
    // SAFETY: тег один на всю кучу; указатель проверяется по заголовку в `AnyGc::downcast`.
    let raw = unsafe { v8::Object::unwrap::<TAG, GcBox<()>>(scope, holder) }?;
    Some(AnyGc::from_unwrapped(raw))
}

/// Снимает привязку [`bind_global`] (Blink `ClearNativeInfo` глобального объекта
/// перед его переиспользованием при навигации): глобальный объект `context` больше
/// не ведёт к `gc`, обёртка `gc` мира `context`, если это этот глобальный объект,
/// снимается. Окно снятого кадра так не освобождают: оно остаётся за прокси, пока
/// прокси достижим из JS (`closed` и др.), а корней у привязки нет. Снимать — до
/// `glue::detach_global` (порядок Blink): контекст, чей прокси отсоединён или у
/// другого контекста, — ничего (через прокси видна уже не его привязка).
pub fn unbind_global<'s, T: Wrappable>(
    scope: &mut PinScope<'s, '_>,
    context: Local<'s, v8::Context>,
    gc: Gc<'s, T>,
) {
    if !crate::context::owns_global(scope, context) {
        return;
    }
    let global = context.global(scope);
    if bound_global(scope, global).is_some_and(|a| a.downcast::<T>().is_some_and(|b| Gc::ptr_eq(b, gc))) {
        let key = global_key(scope);
        global.delete_private(scope, key);
    }
    let s = slot(&*gc);
    let w = world::world_of(scope, context);
    if world::get(s, scope, w) == Some(global) {
        world::clear(s, scope, w);
    }
}

unsafe extern "C" {
    /// `FunctionTemplate::NewWithCache` через прослойку `v8_api.cc` (ADR 057):
    /// крейт `v8` 152.2.0 его не связывает. Хендлы — указатели `Local` крейта
    /// (`support.h`: `ptr_to_local`/`local_to_ptr`), пустая подпись и пустой
    /// ответ — нуль; `FunctionCallback` — `void(*)(const FunctionCallbackInfo<Value>&)`,
    /// `SideEffectType` — `enum class` с `int` в основе (`#[repr(C)]` крейта).
    fn untra_function_template_new_with_cache(
        isolate: *mut std::ffi::c_void,
        callback: v8::FunctionCallback,
        cache_property: *const v8::Private,
        data: *const v8::Value,
        signature: *const v8::Signature,
        length: i32,
        side_effect_type: v8::SideEffectType,
    ) -> *const v8::FunctionTemplate;

    /// `ObjectTemplate::MarkAsUndetectable` через `v8_api.cc` (крейт `v8` не
    /// связывает).
    fn untra_object_template_mark_as_undetectable(this: *const v8::ObjectTemplate);

    /// `Message::GetScriptOrigin().ScriptId()` через `v8_api.cc` (крейт `v8` не
    /// связывает).
    fn untra_message_script_id(this: *const v8::Message) -> std::ffi::c_int;

    /// Связка крейта `v8` (`binding.cc`, `extern "C"`) для
    /// `ObjectTemplate::SetCallAsFunctionHandler`: обёртка крейта принимает
    /// только типы-функции (`MapFnTo`), а колбэк клея — указатель из таблицы
    /// снимка (`snapshot::function_ptr`).
    fn v8__ObjectTemplate__SetCallAsFunctionHandler(
        this: *const v8::ObjectTemplate,
        callback: v8::FunctionCallback,
        data_or_null: *const v8::Value,
    );
}

// `v8_api.cc` (ADR 057): крейт `v8` 152.2.0 не связывает
// `Template::SetLazyDataProperty`; перенумерация ключей глобального объекта — ADR 118.
unsafe extern "C" {
    fn untra_template_set_lazy_data_property(
        this: *const v8::Template,
        name: *const v8::Name,
        getter: v8::AccessorNameGetterCallback,
        data: *const v8::Value,
        attr: v8::PropertyAttribute,
    );
    fn untra_global_renumber_keys(
        context: *const v8::Context,
        keys: *const *const v8::Name,
        n: usize,
        scratch: *mut u64,
    ) -> std::ffi::c_int;
}

/// `Template::SetLazyDataProperty` (`glue::template_lazy_data_property`).
pub(crate) fn template_set_lazy_data_property(
    t: Local<'_, v8::Template>,
    name: Local<'_, v8::Name>,
    getter: v8::AccessorNameGetterCallback,
    data: Local<'_, v8::Value>,
    attr: v8::PropertyAttribute,
) {
    // SAFETY: хендлы живы (`'_` области, открытой у вызывающего); сигнатура — как
    // в `v8_api.cc`; геттер — `extern "C"` того же типа, что строит крейт (`MapFnTo`).
    unsafe { untra_template_set_lazy_data_property(&raw const *t, &raw const *name, getter, &raw const *data, attr) };
}

/// Перенумерация собственных ключей `keys` глобального объекта `ctx`
/// (`glue::renumber_global_keys`, ADR 118); ответ — код `v8_api.cc`, 0 — успех.
pub(crate) fn global_renumber_keys(ctx: Local<'_, v8::Context>, keys: &[Local<'_, v8::Name>]) -> std::ffi::c_int {
    let ptrs: Vec<*const v8::Name> = keys.iter().map(|k| &raw const **k).collect();
    let mut scratch = vec![0u64; 4 * keys.len()];
    // SAFETY: хендлы `ctx` и `keys` живы (`'_` области у вызывающего); `scratch` —
    // `4 * n` слов, как требует `v8_api.cc`; функция не вызывает JS.
    unsafe { untra_global_renumber_keys(&raw const *ctx, ptrs.as_ptr(), ptrs.len(), scratch.as_mut_ptr()) }
}

/// `ObjectTemplate::MarkAsUndetectable` и обработчик вызова `call`
/// (`glue::mark_as_undetectable`).
pub(crate) fn object_template_mark_as_undetectable(template: Local<'_, v8::ObjectTemplate>, call: v8::FunctionCallback) {
    // SAFETY: `template` — живой хендл (`'_` области, которая открыта у
    // вызывающего, значит изолят вошёл); сигнатуры — как в объявлениях выше. Обе
    // функции меняют только шаблон и не исполняют JS; `call` — колбэк с
    // раскладкой `FunctionCallback`, данных нет (нуль).
    unsafe {
        untra_object_template_mark_as_undetectable(&raw const *template);
        v8__ObjectTemplate__SetCallAsFunctionHandler(&raw const *template, call, std::ptr::null());
    }
}

/// Номер скрипта сообщения (`glue::message_script_id`).
pub(crate) fn message_script_id(_scope: &mut PinScope<'_, '_>, message: Local<'_, v8::Message>) -> i32 {
    // SAFETY: `message` — живой хендл; `_scope` держит открытыми область хендлов
    // (в неё V8 кладёт поля `ScriptOrigin`) и контекст; JS не исполняется.
    unsafe { untra_message_script_id(&raw const *message) }
}

/// `FunctionTemplate::NewWithCache` (`glue::function_template_with_cache`).
pub(crate) fn function_template_new_with_cache<'s>(
    scope: &mut PinScope<'s, '_, ()>,
    cb: v8::FunctionCallback,
    key: Local<'s, v8::Private>,
    data: Local<'s, v8::Value>,
    signature: Option<Local<'s, v8::Signature>>,
    length: i32,
) -> Local<'s, v8::FunctionTemplate> {
    let sig = signature.map_or(std::ptr::null(), |s| &raw const *s);
    // SAFETY: `as_raw_isolate_ptr` даёт `UnsafeRawIsolatePtr` — `repr(transparent)`
    // над указателем `v8::Isolate*` C++ (так же `event_loop::incumbent_context_raw`);
    // `&Isolate` крейта — обёртка, а не этот указатель.
    let isolate: *mut std::ffi::c_void = unsafe { std::mem::transmute(scope.as_raw_isolate_ptr()) };
    // SAFETY: изолят вошёл, текущая область хендлов — `scope` (новый хендл
    // шаблона ложится в неё и живёт `'s`); аргументы — живые хендлы этой области
    // или нуль для пустой подписи; сигнатура — как в объявлении выше.
    // Функция не исполняет JS и не бросает (`EnterV8NoScriptNoExceptionScope`).
    let raw = unsafe {
        untra_function_template_new_with_cache(isolate, cb, &raw const *key, &raw const *data, sig, length, v8::SideEffectType::HasSideEffect)
    };
    let nn = std::ptr::NonNull::new(raw.cast_mut()).expect("FunctionTemplate::NewWithCache: пустой хендл");
    // SAFETY: `Local<'s, T>` крейта — `#[repr(C)]` из `NonNull<T>` и `PhantomData`,
    // то есть те же биты хендла; хендл в области `scope`, живущей `'s`.
    unsafe { std::mem::transmute::<std::ptr::NonNull<v8::FunctionTemplate>, Local<'s, v8::FunctionTemplate>>(nn) }
}
