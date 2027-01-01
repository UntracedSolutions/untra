//! Форма интерфейсов (ADR 018): установка шаблонов по таблицам генератора,
//! заглушки членов без поведения и счётчик их попаданий. Уровень 2 (клей).

use crate::conv::{self, Ctx};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use untra_js::{Error, Fallible};
use untra_js_core::glue;
use untra_js_core::v8::{self, Local, PinScope, PropertyAttribute as A};

/// Создатель шаблона функции реализованного члена: `(область, данные, length,
/// Signature)`; данные получает колбэк с данными (обработчики событий — номер имени).
pub(crate) type Mk = for<'s, 'i> fn(
    &mut PinScope<'s, 'i, ()>,
    u32,
    i32,
    Option<Local<'s, v8::Signature>>,
) -> Local<'s, v8::FunctionTemplate>;

/// Создатель шаблона реализованного члена по номеру (обобщён по `DomTypes`).
pub(crate) type ImplMk = fn(u16) -> Mk;

/// Установщик перехватчиков коллекции (WebIDL §3.9, `glue::collection`) на
/// шаблон экземпляра.
/// Исход — индексные свойства для доступа другого происхождения (`glue::collection`).
pub(crate) type CollMk =
    for<'s, 'i> fn(&mut PinScope<'s, 'i, ()>, Local<'s, v8::ObjectTemplate>) -> Option<glue::CrossIndexed>;

/// Установщик коллекции по номеру (обобщён по `DomTypes`).
pub(crate) type CollImpl = fn(u16) -> CollMk;

/// Таблицы реализации (обобщены по `DomTypes`), которые `install::<D>` отдаёт
/// установке: члены, коллекции, итерации, асинхронные итерации, [[IsHTMLDDA]],
/// `[HTMLConstructor]` и объект Rust пустого экземпляра.
pub(crate) struct Tables {
    pub imp: ImplMk,
    pub coll: CollImpl,
    pub iter: IterImpl,
    pub asy: AsyncImpl,
    pub dda: DdaMk,
    pub html: Option<HtmlHooks>,
    pub empty: EmptyMk,
}

/// Шаги `[HTMLConstructor]` реализации (обобщены по `DomTypes`; HTML §3.2.3, Blink
/// `V8HTMLConstructor::HtmlConstructor`): `check` — шаги 3–5 (определение с
/// конструктором NewTarget и его совместимость с интерфейсом активной функции);
/// `element` — шаг 8 и обёртка: элемент (новый или со стека конструирования),
/// `this` вызова становится его обёрткой, а у элемента с обёрткой — она.
#[derive(Clone, Copy)]
pub(crate) struct HtmlHooks {
    pub check: HtmlCheck,
    pub element: HtmlElement,
}

/// `HtmlHooks::check`: интерфейс активной функции и NewTarget.
pub(crate) type HtmlCheck = for<'s, 'i> fn(&mut PinScope<'s, 'i>, &'static str, Local<'s, v8::Object>) -> Fallible<()>;

/// `HtmlHooks::element`: NewTarget и `this` вызова → обёртка элемента.
pub(crate) type HtmlElement =
    for<'s, 'i> fn(&mut PinScope<'s, 'i>, Local<'s, v8::Object>, Local<'s, v8::Object>) -> Fallible<Local<'s, v8::Object>>;

/// Объект Rust пустого экземпляра интерфейса `iface` (уточнение ADR 018 п. 2):
/// наследнику `EventTarget` реализация привязывает свою цель событий.
pub(crate) type EmptyMk = for<'s, 'i> fn(&mut PinScope<'s, 'i>, Local<'s, v8::Object>, &'static str);

/// Метка [[IsHTMLDDA]] шаблона экземпляра `HTMLAllCollection` с `legacycaller`
/// (`glue::mark_as_undetectable`; обобщена по `DomTypes`).
pub(crate) type DdaMk = for<'s, 'i> fn(&mut PinScope<'s, 'i, ()>, Local<'s, v8::ObjectTemplate>);

/// Пара номер `index` реализованной итерации (WebIDL §3.7.10 «value pairs to
/// iterate over») объекта `target`: ключ и значение в JS; `None` — за концом
/// (и объект без данных Rust).
pub(crate) type IterFn = for<'s, 'i> fn(
    &mut PinScope<'s, 'i>,
    Local<'s, v8::Object>,
    u32,
) -> Fallible<Option<(Local<'s, v8::Value>, Local<'s, v8::Value>)>>;

/// Функция пар по номеру (обобщена по `DomTypes`).
pub(crate) type IterImpl = fn(u16) -> IterFn;

/// Шаг реализованной асинхронной итерации (WebIDL §3.7.10.2) объекта `target` с
/// состоянием `source` (`async_iter_init`): `None` — «get the next iteration
/// result» (`async_iter_next`), `Some(v)` — «asynchronous iterator return»
/// (`async_iter_return`); исход — промис реализации.
pub(crate) type AsyncFn = for<'s, 'i> fn(
    &mut PinScope<'s, 'i>,
    Local<'s, v8::Object>,
    Local<'s, v8::Value>,
    Option<Local<'s, v8::Value>>,
) -> Fallible<Local<'s, v8::Value>>;

/// Шаг асинхронной итерации по номеру (обобщён по `DomTypes`).
pub(crate) type AsyncImpl = fn(u16) -> AsyncFn;

/// Вид итерации (WebIDL «kind» объекта-итератора): `entries` — пары, `keys` —
/// ключи, `values` — значения. Реализация асинхронной итерации пар получает его
/// в `async_iter_init` и строит итог шага [`async_iter_pair`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IterKind {
    KeyValue,
    Key,
    Value,
}

thread_local! {
    /// Реализованные члены (`install::<D>`): нужны и шаблонам, построенным позже.
    static IMPL: Cell<Option<ImplMk>> = const { Cell::new(None) };
    /// Коллекции реализованных интерфейсов (`install::<D>`).
    static COLL: Cell<Option<CollImpl>> = const { Cell::new(None) };
    /// Метка [[IsHTMLDDA]] (`install::<D>`).
    static DDA: Cell<Option<DdaMk>> = const { Cell::new(None) };
    /// Шаги `[HTMLConstructor]` (`install::<D>`).
    static HTML: Cell<Option<HtmlHooks>> = const { Cell::new(None) };
    /// Объект Rust пустого экземпляра (`install::<D>`).
    static EMPTY: Cell<Option<EmptyMk>> = const { Cell::new(None) };
    /// Реализованные итерации (`install::<D>`).
    static ITER: Cell<Option<IterImpl>> = const { Cell::new(None) };
    /// Реализованные асинхронные итерации (`install::<D>`).
    static ASYNC: Cell<Option<AsyncImpl>> = const { Cell::new(None) };
    /// Платформа статуса признаков изолята (`install`). На потоке один изолят за раз
    /// (`untra-js`), поэтому — на поток; повторная установка в тот же изолят сверяется.
    static PLATFORM: Cell<Option<Platform>> = const { Cell::new(None) };
    /// Включён ли признак Blink `GlobalPrivacyControl` ([`set_global_privacy_control`]).
    static GPC: Cell<bool> = const { Cell::new(false) };
    /// Вид глобального объекта изолята (`GlobalKind::index`, `install`): так же на поток.
    static GLOBAL_KIND: Cell<Option<usize>> = const { Cell::new(None) };
    /// Журнал «вызвано, но не реализовано» изолята (ADR 035): включён ли.
    static UNIMPL_ON: Cell<bool> = const { Cell::new(false) };
    /// Журнал: номер в `STUBS` → число срабатываний (пуст, пока выключен).
    static UNIMPL: RefCell<BTreeMap<u32, u32>> = const { RefCell::new(BTreeMap::new()) };
}

/// Платформа статуса признаков `runtime_enabled_features.json5` (порядок —
/// `features::PLATFORMS` генератора): параметр установки изолята (ADR 018 п. 5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Android,
    Win,
    ChromeOS,
    Mac,
    Linux,
    Ios,
    Fuchsia,
}

/// Платформы, для которых в сборке есть полевое состояние признаков (ADR 023:
/// `reference/<каталог платформы>/chrome-<версия>/features.json`). Форма на другой
/// платформе — по одним исходникам, у Chrome такой нет.
pub const FIELD_PLATFORMS: &[Platform] = include!(concat!(env!("OUT_DIR"), "/field_platforms.rs"));

impl Platform {
    /// Платформа хоста (`target_os`): для установки без профиля и для ворот
    /// признаков (`FEATURE_GATES`), которые генератор строит для хоста. Хост macOS —
    /// `Win`: профиля macOS нет, Mac ведёт себя как `windows-x64` (ADR 148).
    /// `UNTRA_GATE_PLATFORM=<каталог эталона>` при сборке — платформа эталона,
    /// как у генератора (ADR 044).
    pub fn host() -> Platform {
        if let Some(dir) = option_env!("UNTRA_GATE_PLATFORM") {
            return Platform::of_reference_dir(dir)
                .unwrap_or_else(|| panic!("UNTRA_GATE_PLATFORM={dir}: не каталог эталона"));
        }
        if cfg!(target_os = "android") {
            Platform::Android
        } else if cfg!(any(target_os = "windows", target_os = "macos")) {
            Platform::Win
        } else if cfg!(target_os = "ios") {
            Platform::Ios
        } else if cfg!(target_os = "fuchsia") {
            Platform::Fuchsia
        } else {
            Platform::Linux
        }
    }

    /// Платформа каталога эталона (`reference/<каталог>`), как `gen/gates.rs::platform_of_dir`.
    /// Неверное значение `UNTRA_GATE_PLATFORM` отклоняет ещё `build.rs`.
    fn of_reference_dir(dir: &str) -> Option<Platform> {
        [("macos-", Platform::Mac), ("linux-", Platform::Linux), ("windows-", Platform::Win)]
            .into_iter()
            .find(|(p, _)| dir.starts_with(p))
            .map(|(_, n)| n)
    }

    pub(crate) fn bit(self) -> u8 {
        1 << self as u8
    }
}

/// Параметры контекста (`glue::expose`): то, что решает выставленность на контекст.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContextInfo {
    /// HTML «secure context»: выставлены члены и интерфейсы `[SecureContext]`.
    pub secure: bool,
}

/// Строка таблиц генератора: отрезок общего пула `STR_POOL` (смещение — старшие
/// 22 бита, длина — младшие 10). Пул без повторов: равные строки — равные `S`.
/// Таблицы держат `S` вместо `&'static str` — чистые данные без перемещений.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct S(u32);

/// Бит длины в [`S`].
const S_LEN_BITS: u32 = 10;

impl S {
    /// Строка пула `STR_POOL[off..off + len]` (выражение генератора; вне границ
    /// кодирования — ошибка компиляции таблицы).
    pub(crate) const fn new(off: u32, len: u32) -> S {
        assert!(len < 1 << S_LEN_BITS && off < 1 << (32 - S_LEN_BITS), "строка вне пула");
        S(off << S_LEN_BITS | len)
    }

    #[inline]
    fn range(self) -> std::ops::Range<usize> {
        let off = (self.0 >> S_LEN_BITS) as usize;
        off..off + (self.0 & ((1 << S_LEN_BITS) - 1)) as usize
    }

    #[inline]
    pub(crate) fn get(self) -> &'static str {
        &crate::STR_POOL[self.range()]
    }

    /// Байты строки: для сравнений на горячем пути (`find`, `inherits`) — без
    /// проверки границ символов, которую делает срез `str`.
    #[inline]
    pub(crate) fn bytes(self) -> &'static [u8] {
        &crate::STR_POOL.as_bytes()[self.range()]
    }
}

/// Отрезок `start..end` общего массива таблиц (`MEMBERS`, `NAMES`, `VALUES`).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Span(pub u32, pub u32);

impl Span {
    #[inline]
    pub(crate) fn of<T>(self, all: &'static [T]) -> &'static [T] {
        &all[self.0 as usize..self.1 as usize]
    }
}

/// Условие выставленности: маски платформ по видам глобального (строка `CONDS`)
/// и `[SecureContext]`.
#[derive(Clone, Copy)]
pub(crate) struct Cond {
    pub id: u16,
    /// Строка `CONDS` контекста с обнаружением касания ([`enable_touch_detection`]).
    pub touch: u16,
    /// Строка `CONDS` изолята с Global Privacy Control ([`set_global_privacy_control`]).
    pub gpc: u16,
    pub secure: bool,
}

#[derive(Clone, Copy)]
pub(crate) enum Cb {
    /// Заглушка: номер в `STUBS` (данные общего колбэка `stub_call`).
    Stub(u32),
    /// Реализованный член: номер в таблице `install::<D>` и данные шаблона.
    Impl(u16, u32),
}

#[derive(Clone, Copy)]
pub(crate) enum Kind {
    Num(f64),
    Attr(Cb, Option<Cb>),
    Op(Cb, i32),
    /// Та же функция, что у члена с этим именем на том же объекте.
    Alias(S),
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Place {
    Proto,
    Inst,
    /// Объект интерфейса (статические члены) или объект пространства имён.
    Iface,
    /// Константа: объект интерфейса и прототип.
    Const,
}

pub(crate) struct Member {
    pub name: S,
    pub kind: Kind,
    pub place: Place,
    /// Биты `PropertyAttribute`: 1 — READ_ONLY, 2 — DONT_ENUM, 4 — DONT_DELETE.
    pub attr: u8,
    pub sig: bool,
    pub cond: Cond,
    /// Группа контекста: ставится на готовый объект после `constructor`.
    pub late: bool,
    /// `[CrossOrigin]` (HTML «CrossOriginProperties»): 1 — геттер атрибута или
    /// операция, 2 — сеттер атрибута доступны другому происхождению.
    pub cross: u8,
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum IKind {
    Interface,
    Callback,
    Namespace,
}

/// Интерфейс в `IFACES` (по имени; номер — `index`). Ссылок нет: строки — [`S`],
/// списки — отрезки общих массивов, родитель — номер.
pub(crate) struct Iface {
    pub name: S,
    /// Номер в `IFACES` (константа генератора) — ключ отметок доводки.
    pub index: u32,
    pub kind: IKind,
    /// Номер родителя в `IFACES` (константа генератора): обход цепочки без
    /// поиска по имени.
    pub parent: Option<u32>,
    pub ctor: Cb,
    pub length: i32,
    /// Члены — отрезок `MEMBERS`.
    pub members: Span,
    /// Итератор из `Array.prototype`: 1 — только `@@iterator` (индексный геттер и
    /// `length`), 2 — значение-итератор (`iterable<V>` с индексным геттером).
    pub iter: u8,
    /// `@@unscopables` — отрезок `NAMES`.
    pub unscopables: Span,
    /// Номер прямого обхода дерева наследования `IFACES`; потомки — номера
    /// `pre + 1 .. end` ([`inherits`]).
    pub pre: u32,
    pub end: u32,
    /// `[LegacyNoInterfaceObject]`: нет объекта интерфейса и `constructor` у прототипа.
    pub no_object: bool,
    /// `[[Prototype]]` прототипа — `%Error.prototype%` (WebIDL §3.14.1, `DOMException`).
    pub error_proto: bool,
    /// Экземпляр с неизменяемым [[Prototype]] (`[Global]`, `Location`).
    pub immutable_inst: bool,
    /// Экземпляр — [[IsHTMLDDA]] с `legacycaller` (HTML, `HTMLAllCollection`).
    pub undetectable: bool,
    /// Прототип с неизменяемым [[Prototype]] (`[Global]`, его предки, `Location`;
    /// WebIDL `#platform-object-setprototypeof`).
    pub immutable_proto: bool,
    /// Ключ реестра для шаблона проверки получателя (`This::Probe`).
    pub probe: S,
    /// Собственные свойства экземпляра вне IDL (`instance_values` манифеста):
    /// только чтение, неперечислимые, неконфигурируемые, перед членами IDL;
    /// отрезок `VALUES`.
    pub values: Span,
    /// Коллекция реализованного интерфейса (WebIDL §3.9): номер установщика
    /// перехватчиков шаблона экземпляра.
    pub collection: Option<u16>,
    /// Коллекция — объект именованных свойств глобального (WebIDL §3.7.4,
    /// `WindowProperties`): перехватчики на шаблоне прототипа (как у Blink).
    pub named_props: bool,
    /// Объект-итератор `entries`/`keys`/`values` (WebIDL §3.7.10; `maplike`,
    /// `setlike`, `async iterable` — как Blink).
    pub iter_proto: Option<IterProto>,
}

impl Iface {
    #[inline]
    pub(crate) fn name(&self) -> &'static str {
        self.name.get()
    }

    fn members(&self) -> &'static [Member] {
        self.members.of(&crate::MEMBERS)
    }
}

/// Прототип объекта-итератора интерфейса: `%<I>IteratorPrototype%` с `next` и
/// `@@toStringTag` «<I> Iterator» (асинхронный — «<I> AsyncIterator», ещё
/// `return` при `[HasAsyncIteratorReturnAlgorithm]`); `[[Prototype]]` — `parent`
/// (`%IteratorPrototype%`; у `maplike`/`setlike` — `%MapIteratorPrototype%`/
/// `%SetIteratorPrototype%`, у асинхронного — `%AsyncIteratorPrototype%`; как Chrome).
#[derive(Clone, Copy)]
pub(crate) struct IterProto {
    /// Имя класса и `@@toStringTag`; ключ шаблона в реестре.
    pub tag: S,
    /// Ключ реестра проверочной функции асинхронного итератора.
    pub probe: S,
    pub parent: v8::Intrinsic,
    pub is_async: bool,
    pub ret: bool,
    /// Номер реализованной итерации (`iterable = true` манифеста): синхронной —
    /// в `ITER`, асинхронной — в `ASYNC`; нет — заглушка (пар нет, промисы ждут).
    pub imp: Option<u16>,
}

/// Значение собственного свойства экземпляра вне IDL.
#[derive(Clone, Copy)]
pub(crate) enum Value {
    Undefined,
    Intrinsic(v8::Intrinsic),
}

/// Шаг порядка свойств глобального объекта (`GLOBAL_PLAN`, `expose`).
#[derive(Clone, Copy)]
pub(crate) enum Step {
    /// Строка `GLOBALS`: ленивое свойство.
    Lazy(u16),
    /// Член глобального интерфейса (номер в его отрезке `MEMBERS`).
    Member(u16),
}

/// Порядок свойств, которые `expose` ставит на глобальный объект вида изолята:
/// пусто — члены глобального интерфейса на шаблоне экземпляра, объекты
/// интерфейсов — `expose`.
fn plan() -> &'static [Step] {
    let g = GLOBAL_KIND.get().expect("вид глобального до install");
    crate::GLOBAL_PLAN[g]
}

/// Строки `GLOBALS` — ленивые свойства шаблона экземпляра глобального интерфейса
/// вида изолята, в порядке вызовов (ADR 118).
fn template_rows() -> &'static [u16] {
    let g = GLOBAL_KIND.get().expect("вид глобального до install");
    crate::GLOBAL_TEMPLATE[g]
}

/// Что лежит на глобальном объекте после членов `Window`.
pub(crate) enum OnGlobal {
    Iface(S),
    Alias(S, S),
    /// `[LegacyFactoryFunction]`: имя, интерфейс, `length`, колбэк (реализация из
    /// манифеста — `factory имя` — или заглушка `StubKind::Ctor(Some(интерфейс))`).
    Factory(S, S, i32, Cb),
}

#[derive(Clone, Copy)]
pub(crate) enum StubKind {
    Op,
    Get,
    Set,
    /// Сеттер `[Replaceable]` (WebIDL §3.7.6): собственное свойство данных получателя.
    Replace,
    /// Сеттер `[PutForwards=x]` (WebIDL §3.7.6): присваивание свойству `x` значения атрибута.
    Forward(S),
    Static,
    /// Конструктор; `Some(iface)` — фабричная функция `[LegacyFactoryFunction]`:
    /// пустой экземпляр шаблона `iface`, а не объект самой функции.
    Ctor(Option<S>),
    /// Нет конструктора в IDL.
    Illegal,
    /// `[HTMLConstructor]` (HTML §3.2.3): шаги — [`html_constructor`].
    Html,
    Callback,
    /// `entries` (0), `keys` (1), `values` (2) интерфейса с объектом-итератором.
    Iter(u8),
    /// `forEach` синхронной итерации (WebIDL §3.7.9.3).
    ForEach,
    /// Геттер атрибута с типом «не-nullable интерфейс без реализации» (уточнение
    /// ADR 018 п. 1–2): пустой экземпляр `iface`, один на получатель — запомнен
    /// под закрытым ключом `key` (`glue::cached`); `per_context` (статический атрибут
    /// и атрибут пространства имён) — на глобальном объекте контекста. `cond` —
    /// выставленность `iface` на платформе; не выставлен — `undefined`.
    Object { iface: S, key: S, cond: Cond, per_context: bool },
}

/// Кто проверяет получатель заглушки.
#[derive(Clone, Copy)]
pub(crate) enum This {
    /// `Signature` V8 до вызова (или проверки нет: статические члены).
    V8,
    /// Член `[Global]` (без `Signature`): получатель — экземпляр интерфейса,
    /// проверка — как у `Probe` (глобальный прокси — через глобальный объект).
    Wrapper,
    /// Член с типом `Promise<T>`: без `Signature`, ошибка — отклонённым промисом;
    /// проверка — вызов функции с `Signature` интерфейса (`Iface::probe`).
    Probe,
    /// Атрибут `[LegacyLenientThis]`: без `Signature`; получатель, не реализующий
    /// интерфейс (та же проверка, что у `Probe`), — `undefined` до остальных проверок
    /// (WebIDL §3.7.6, «validThis»).
    #[cfg(any(test, lenient_this))]
    Lenient,
}

pub(crate) struct Stub {
    pub iface: S,
    pub member: S,
    pub kind: StubKind,
    pub this: This,
    pub required: u8,
    /// Тип возврата `Promise<T>`: исход — промис.
    pub promise: bool,
    /// Операция `Promise<T>`, перегруженная в IDL: число аргументов проверяет
    /// диспетчер перегрузок — до получателя (как в Blink).
    pub overloaded_promise: bool,
}

impl Stub {
    fn iface(&self) -> &'static str {
        self.iface.get()
    }

    fn member(&self) -> &'static str {
        self.member.get()
    }
}

fn on_platform(c: Cond) -> bool {
    row_on(c.id) || gpc_on(c)
}

/// Выставлено ли изоляту со включённым Global Privacy Control.
fn gpc_on(c: Cond) -> bool {
    GPC.get() && row_on(c.gpc)
}

fn row_on(id: u16) -> bool {
    let p = PLATFORM.get().expect("платформа: выставленность до install");
    let g = GLOBAL_KIND.get().expect("вид глобального: выставленность до install");
    crate::CONDS[usize::from(id)][g] & p.bit() != 0
}

/// Глобальный интерфейс вида изолята (`install`).
fn global_iface() -> Option<S> {
    GLOBAL_KIND.get().and_then(|g| crate::GLOBAL_IFACES[g])
}

/// Выставленность без `[SecureContext]` (члены шаблонов и словарей: генератор не
/// допускает `[SecureContext]` у членов словарей).
pub(crate) fn on(c: Cond) -> bool {
    debug_assert!(!c.secure, "[SecureContext] вне контекста");
    on_platform(c)
}

/// Условия контекста: безопасность и обнаружение касания.
#[derive(Clone, Copy)]
struct In {
    secure: bool,
    touch: bool,
}

impl In {
    /// Условия текущего контекста для доводки интерфейса `d`: один раз на контекст и
    /// интерфейс, см. `insecure_key`.
    fn of(scope: &mut PinScope<'_, '_>, d: &'static Iface) -> In {
        let i = index(d);
        In {
            secure: !glue::context_mark(scope, insecure_key(i)),
            touch: glue::context_mark(scope, touch_key(i)),
        }
    }
}

/// Выставленность в контексте с условиями `cx`.
fn on_in(c: Cond, cx: In) -> bool {
    (row_on(if cx.touch { c.touch } else { c.id }) || gpc_on(c)) && (!c.secure || cx.secure)
}

/// Член шаблона (общего на изолят): выставлен на платформе и не зависит от
/// контекста. Члены `[SecureContext]` — только в группе контекста (`finish`) и у
/// экземпляра глобального интерфейса (`expose`).
fn in_template(d: &Iface, m: &Member) -> bool {
    if m.cond.secure {
        assert!(
            m.place == Place::Inst && global_iface() == Some(d.name),
            "{}.{}: член [SecureContext] вне группы контекста",
            d.name(),
            m.name.get()
        );
        return false;
    }
    on(m.cond)
}

/// Отметка `glue::context_mark` «контекст небезопасен» для доводки интерфейса
/// номер `i`: ставится `expose` у небезопасного контекста на все интерфейсы и
/// читается `finish` один раз на контекст (чтение отметки её ставит, поэтому
/// ключ — свой у каждого интерфейса). Номера доводки — `0..IFACES.len()`.
fn insecure_key(i: u32) -> u32 {
    let n = u32::try_from(crate::IFACES.len()).expect("интерфейсов меньше 2^31");
    n + i
}

/// Отметка `glue::context_mark` «обнаружение касания включено»: как `insecure_key`, после
/// `iter_key`; номер `IFACES.len()` — для `expose`.
fn touch_key(i: u32) -> u32 {
    let n = u32::try_from(crate::IFACES.len()).expect("интерфейсов меньше 2^30");
    3 * n + i
}

/// Включает в текущем контексте `TouchEventFeatureDetection` — до [`expose`].
pub(crate) fn enable_touch_detection(scope: &mut PinScope<'_, '_>) {
    for i in 0..=crate::IFACES.len() {
        let i = u32::try_from(i).expect("интерфейсов меньше 2^30");
        glue::context_mark(scope, touch_key(i));
    }
}

fn attrs(bits: u8) -> A {
    let mut a = A::NONE;
    if bits & 1 != 0 {
        a = a | A::READ_ONLY;
    }
    if bits & 2 != 0 {
        a = a | A::DONT_ENUM;
    }
    if bits & 4 != 0 {
        a = a | A::DONT_DELETE;
    }
    a
}

fn key<'s>(scope: &PinScope<'s, '_, ()>, name: &str) -> Local<'s, v8::Name> {
    match name {
        "@@iterator" => v8::Symbol::get_iterator(scope).into(),
        "@@asyncIterator" => v8::Symbol::get_async_iterator(scope).into(),
        "@@toStringTag" => v8::Symbol::get_to_string_tag(scope).into(),
        "@@toPrimitive" => v8::Symbol::get_to_primitive(scope).into(),
        _ => conv::name(scope, name).into(),
    }
}

/// Хеш имени интерфейса для `IFACE_INDEX` (та же формула — в генераторе,
/// `gen/emit.rs`): первые и последние 8 байт и длина, умножение Фибоначчи.
#[inline]
fn name_hash(name: &[u8]) -> u32 {
    let n = name.len();
    let (head, tail) = if n >= 8 {
        let w = |b: &[u8]| u64::from_le_bytes(<[u8; 8]>::try_from(b).unwrap_or_default());
        (w(&name[..8]), w(&name[n - 8..]))
    } else {
        (name.iter().rev().fold(0, |a, &b| a << 8 | u64::from(b)), 0)
    };
    let x = head ^ tail.rotate_left(29) ^ n as u64;
    (x.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 32) as u32
}

/// Интерфейс по имени: хеш-указатель `IFACE_INDEX` (в нём всегда есть пустая
/// ячейка; проверка — `tables_are_consistent`).
fn find(name: &str) -> Option<&'static Iface> {
    let t = &crate::IFACE_INDEX;
    let mask = t.len() - 1;
    let mut h = name_hash(name.as_bytes()) as usize & mask;
    loop {
        let d = crate::IFACES.get(usize::from(t[h]).checked_sub(1)?)?;
        if d.name.bytes() == name.as_bytes() {
            return Some(d);
        }
        h = (h + 1) & mask;
    }
}

/// Интерфейс `name` — интерфейс номер `iface` в `IFACES` или его потомок: имя
/// ищется один раз, потомок — номер обхода внутри отрезка предка (без имён).
pub(crate) fn inherits(name: &str, iface: u32) -> bool {
    let t = &crate::IFACES[iface as usize];
    if t.name.bytes() == name.as_bytes() {
        return true;
    }
    find(name).is_some_and(|d| t.pre < d.pre && d.pre < t.end)
}

/// Номер интерфейса `name` в `IFACES`.
pub(crate) fn iface_no(name: &str) -> Option<u32> {
    find(name).map(|d| d.index)
}

/// Родитель `d` по номеру из таблиц генератора.
fn parent_of(d: &'static Iface) -> Option<&'static Iface> {
    d.parent.map(|i| &crate::IFACES[i as usize])
}

/// Интерфейс HTML-элемента с локальным именем `local` (ADR 028; Blink
/// `HTMLElementFactory`): тег из `html_tag_names.json5`, признак которого включён на
/// платформе изолята, — его интерфейс JS; иначе `None` — тега в фабрике нет (HTML
/// «element interface»: пользовательский элемент или `HTML_FALLBACK_INTERFACE`).
/// Имя сравнивается точно (регистр — забота вызывающего). До `install` — паника.
pub fn html_element_interface(local: &str) -> Option<&'static str> {
    tag_interface(&crate::HTML_TAGS, local)
}

/// Интерфейс SVG-элемента с локальным именем `local` (ADR 028; Blink `SVGElementFactory`):
/// тег из `svg_tag_names.json5` с включённым признаком — его интерфейс JS, иначе
/// запасной `SVGElement` (`fallbackJSInterfaceName`: класс `SVGUnknownElement` без своего
/// IDL). Имя сравнивается точно (у SVG регистр значим). До `install` — паника.
pub fn svg_element_interface(local: &str) -> &'static str {
    tag_interface(&crate::SVG_TAGS, local).unwrap_or(crate::SVG_FALLBACK)
}

/// Интерфейс MathML-элемента с локальным именем `local` (ADR 028; Blink
/// `MathMLElementFactory`): как у `svg_element_interface`, по `mathml_tag_names.json5`,
/// запасной — `MathMLElement`.
pub fn mathml_element_interface(local: &str) -> &'static str {
    tag_interface(&crate::MATHML_TAGS, local).unwrap_or(crate::MATHML_FALLBACK)
}

/// Интерфейс тега `local` таблицы генератора (по имени), если его признак включён на
/// платформе изолята.
fn tag_interface(tags: &'static [(S, S, Cond)], local: &str) -> Option<&'static str> {
    let i = tags.binary_search_by(|t| t.0.bytes().cmp(local.as_bytes())).ok()?;
    let (_, iface, c) = tags[i];
    on(c).then(|| iface.get())
}

/// Имя ключа кэша `[CachedAccessor=kWindowDocument]` (геттер `Window.document`):
/// ключ — `glue::cached_accessor_key(scope, CACHED_WINDOW_DOCUMENT)`, значение —
/// обёртку документа окна — пишет `untra-page` (`glue::set_cached_value`) после
/// `bind_global` и при каждой смене документа, до первого скрипта.
pub const CACHED_WINDOW_DOCUMENT: &str = "untra.cached.WindowDocument";

/// Запасной интерфейс HTML-элемента (`fallbackInterfaceName`: `HTMLUnknownElement`).
pub const HTML_FALLBACK_INTERFACE: &str = crate::HTML_FALLBACK;

/// Номер интерфейса в `IFACES` — ключ отметки `glue::context_mark` «доведён»
/// (константа генератора, без поиска по имени).
fn index(d: &'static Iface) -> u32 {
    d.index
}

/// Шаблон интерфейса: из реестра или построенный сейчас вместе с недостроенными
/// предками (ADR 018 п. 7). Реестр общий на изолят; доводка — `ensure`.
fn template<'s>(scope: &mut PinScope<'s, '_, ()>, name: &str) -> Local<'s, v8::FunctionTemplate> {
    if let Some(t) = glue::interface_template(scope, name) {
        return t;
    }
    let d = find(name).unwrap_or_else(|| panic!("интерфейс {name} не сгенерирован"));
    build(scope, d)
}

/// Доводка (`finish`) интерфейса `d` и его предков в текущем контексте — один раз
/// на контекст каждого (отметка `glue::context_mark`), предки раньше потомков.
fn ensure(scope: &mut PinScope<'_, '_>, d: &'static Iface) {
    if glue::context_mark(scope, index(d)) {
        return;
    }
    let mut chain = Vec::new();
    let mut p = parent_of(d);
    while let Some(x) = p {
        chain.push(x);
        p = parent_of(x);
    }
    for x in chain.into_iter().rev() {
        if !glue::context_mark(scope, index(x)) {
            finish(scope, x);
        }
    }
    finish(scope, d);
}

/// `ensure` по имени интерфейса обёртки (`Wrappable::interface_name`).
pub(crate) fn ensure_named(scope: &mut PinScope<'_, '_>, name: &str) {
    if let Some(d) = find(name) {
        ensure(scope, d);
    }
}

/// Поставщик шаблонов изолята (`glue::set_interface_provider`): шаблон интерфейса
/// при первой обёртке его объекта и доводка цепочки в контексте обёртки.
/// Неизвестное имя — паника (у ядра — `untra internal error`).
fn provide<'s>(scope: &mut PinScope<'s, '_>, name: &'static str) -> Fallible<()> {
    template(scope, name);
    ensure_named(scope, name);
    Ok(())
}

/// Шаблон функции члена: заглушки — один колбэк с номером в данных.
fn fn_template<'s>(
    scope: &mut PinScope<'s, '_, ()>,
    cb: Cb,
    len: i32,
    sig: Option<Local<'s, v8::Signature>>,
) -> Local<'s, v8::FunctionTemplate> {
    match cb {
        Cb::Stub(id) => glue::function_template_with_data(scope, stub_call, id, len, sig),
        Cb::Impl(i, data) => {
            let imp = IMPL.get().expect("реализованный член до install");
            imp(i)(scope, data, len, sig)
        }
    }
}

fn ft<'s>(
    scope: &mut PinScope<'s, '_, ()>,
    cb: Cb,
    len: i32,
    sig: Option<Local<'s, v8::Signature>>,
    class: &str,
) -> Local<'s, v8::FunctionTemplate> {
    let t = fn_template(scope, cb, len, sig);
    t.set_class_name(conv::name(scope, class));
    t.remove_prototype();
    t
}

/// Шаблон функции члена объекта (не статического): получатель с проверкой доступа
/// (`WindowProxy`, `Location` другого происхождения) V8 проверяет до колбэка, кроме
/// частей, доступных другому происхождению (`cross`; Blink `IDLMemberInstaller`,
/// `FlagCrossOriginCheck`).
fn member_ft<'s>(
    scope: &mut PinScope<'s, '_, ()>,
    cb: Cb,
    len: i32,
    sig: Option<Local<'s, v8::Signature>>,
    class: &str,
    cross: bool,
) -> Local<'s, v8::FunctionTemplate> {
    let t = ft(scope, cb, len, sig, class);
    glue::set_accept_any_receiver(t, cross);
    t
}

/// Ставится на готовый объект после `constructor` (группа контекста).
fn is_late(m: &Member) -> bool {
    m.late && m.place != Place::Inst
}

const ITERATORS: [(&str, v8::Intrinsic); 4] = [
    ("entries", v8::Intrinsic::ArrayProtoEntries),
    ("keys", v8::Intrinsic::ArrayProtoKeys),
    ("values", v8::Intrinsic::ArrayProtoValues),
    ("forEach", v8::Intrinsic::ArrayProtoForEach),
];

fn build<'s>(scope: &mut PinScope<'s, '_, ()>, d: &'static Iface) -> Local<'s, v8::FunctionTemplate> {
    let parent = parent_of(d).map(|p| template(scope, p.name()));
    let t = fn_template(scope, d.ctor, d.length, None);
    t.set_class_name(conv::name(scope, d.name()));
    if d.kind == IKind::Callback {
        t.remove_prototype();
    } else {
        t.read_only_prototype();
    }
    if let Some(p) = parent {
        t.inherit(p);
    } else if d.error_proto {
        // WebIDL §3.14.1: [[Prototype]] прототипа DOMException — %Error.prototype%.
        // Как в Blink: предок-шаблон, у функции которого `prototype` — интринсик.
        let e = fn_template(scope, d.ctor, 0, None);
        e.remove_prototype();
        let pk = conv::name(scope, "prototype");
        e.set_intrinsic_data_property(pk.into(), v8::Intrinsic::ErrorPrototype, A::NONE);
        t.inherit(e);
    }
    let proto = t.prototype_template(scope);
    let inst = t.instance_template(scope);
    if d.immutable_proto {
        proto.set_immutable_proto();
    }
    if d.immutable_inst {
        inst.set_immutable_proto();
    }
    // Как Blink `interface.py`: `SetCallAsFunctionHandler(ItemOperationCallback)` и
    // `MarkAsUndetectable` шаблона экземпляра.
    if d.undetectable {
        DDA.get().expect("HTMLAllCollection до install")(scope, inst);
    }
    let sig = v8::Signature::new(scope, t);
    // WebIDL §3.7.9: значение-итератор с индексным геттером берёт функции
    // `%Array.prototype%` — свойства прототипа, первыми.
    if d.iter == 2 {
        for (n, i) in ITERATORS {
            let k = conv::name(scope, n);
            proto.set_intrinsic_data_property(k.into(), i, A::NONE);
        }
    }
    if d.kind == IKind::Interface {
        let tag = v8::Symbol::get_to_string_tag(scope);
        proto.set_with_attr(
            tag.into(),
            conv::name(scope, d.name()).into(),
            A::READ_ONLY | A::DONT_ENUM,
        );
    }
    if d.iter > 0 {
        let it = v8::Symbol::get_iterator(scope);
        proto.set_intrinsic_data_property(it.into(), v8::Intrinsic::ArrayProtoValues, A::DONT_ENUM);
    }
    // WebIDL §3.9: индексные и именованные свойства реализованной коллекции.
    let mut indexed = None;
    if let Some(c) = d.collection {
        let coll = COLL.get().expect("коллекция до install");
        let x = coll(c)(scope, if d.named_props { proto } else { inst });
        indexed = x.filter(|_| !d.named_props);
    }
    // Как в Chrome — первыми среди собственных свойств экземпляра.
    for &(name, v) in d.values.of(&crate::VALUES) {
        let k = key(scope, name.get());
        let a = A::READ_ONLY | A::DONT_ENUM | A::DONT_DELETE;
        match v {
            Value::Undefined => inst.set_with_attr(k, v8::undefined(scope).into(), a),
            Value::Intrinsic(i) => inst.set_intrinsic_data_property(k, i, a),
        }
    }
    let mut made: Vec<(S, Local<v8::FunctionTemplate>)> = Vec::new();
    let global = global_iface() == Some(d.name);
    let mut repeat = Repeat::new(global);
    // Члены экземпляра глобального интерфейса из групп контекста и признаков ставит
    // `expose` по порядку свойств (`plan`).
    let planned = |m: &Member| global && m.place == Place::Inst && m.late && !plan().is_empty();
    // Безусловные объекты интерфейсов — ленивые свойства шаблона экземпляра (Blink
    // `InstallExposedConstructs`); V8 ставит их раньше прочих свойств шаблона.
    if global {
        for &i in template_rows() {
            template_global_prop(scope, inst, usize::from(i));
        }
    }
    for m in d.members().iter().filter(|m| !is_late(m) && !planned(m) && in_template(d, m)) {
        let k = key(scope, m.name.get());
        let a = attrs(m.attr);
        let s = if m.sig { Some(sig) } else { None };
        match m.kind {
            Kind::Num(n) => {
                let v: Local<v8::Data> = v8::Number::new(scope, n).into();
                if d.kind == IKind::Interface {
                    proto.set_with_attr(k, v, attrs(m.attr));
                }
                t.set_with_attr(k, v, a);
            }
            Kind::Attr(g, st) => {
                let (gt, stt) = accessors(scope, m, g, st, s);
                match m.place {
                    Place::Proto => proto.set_accessor_property(k, Some(gt), stt, a),
                    Place::Inst => {
                        inst.set_accessor_property(k, Some(gt), stt, a);
                        repeat.added(inst, k, gt, stt, m.attr);
                    }
                    Place::Iface | Place::Const => t.set_accessor_property(k, Some(gt), stt, a),
                }
            }
            Kind::Op(cb, len) => {
                let f = match m.place {
                    Place::Proto | Place::Inst => member_ft(scope, cb, len, s, m.name.get(), m.cross & 1 != 0),
                    Place::Iface | Place::Const => ft(scope, cb, len, s, m.name.get()),
                };
                made.push((m.name, f));
                set_on(t, proto, inst, m.place, k, f.into(), a);
            }
            Kind::Alias(target) => {
                let f = made
                    .iter()
                    .rev()
                    .find(|(n, _)| *n == target)
                    .map(|(_, f)| *f)
                    .unwrap_or_else(|| panic!("{}.{}: нет {}", d.name(), m.name.get(), target.get()));
                set_on(t, proto, inst, m.place, k, f.into(), a);
            }
        }
    }
    // WebIDL §3.8 (internally create a new object implementing the interface):
    // члены экземпляра (`[LegacyUnforgeable]`) всех предков — тоже на экземпляре,
    // после своих. Шаблон экземпляра V8 берёт у предков только `property_accessors`.
    let mut anc = parent_of(d);
    while let Some(p) = anc {
        let pt = template(scope, p.name());
        let psig = v8::Signature::new(scope, pt);
        let mut made: Vec<(S, Local<v8::FunctionTemplate>)> = Vec::new();
        for m in p.members().iter().filter(|m| m.place == Place::Inst && in_template(p, m)) {
            let k = key(scope, m.name.get());
            let a = attrs(m.attr);
            let s = if m.sig { Some(psig) } else { None };
            match m.kind {
                Kind::Attr(g, st) => {
                    let (gt, stt) = accessors(scope, m, g, st, s);
                    inst.set_accessor_property(k, Some(gt), stt, a);
                    repeat.added(inst, k, gt, stt, m.attr);
                }
                Kind::Op(cb, len) => {
                    let f = member_ft(scope, cb, len, s, m.name.get(), m.cross & 1 != 0);
                    made.push((m.name, f));
                    inst.set_with_attr(k, f.into(), a);
                }
                Kind::Alias(target) => {
                    if let Some((_, f)) = made.iter().rev().find(|(n, _)| *n == target) {
                        inst.set_with_attr(k, (*f).into(), a);
                    }
                }
                Kind::Num(_) => {}
            }
        }
        anc = parent_of(p);
    }
    cross_origin(scope, d, inst, sig, indexed);
    glue::register_interface(scope, d.name(), t);
    t
}

/// Шаблоны геттера и сеттера атрибута `m` (статический — без проверки получателя).
fn accessors<'s>(
    scope: &mut PinScope<'s, '_, ()>,
    m: &Member,
    g: Cb,
    st: Option<Cb>,
    s: Option<Local<'s, v8::Signature>>,
) -> (Local<'s, v8::FunctionTemplate>, Option<Local<'s, v8::FunctionTemplate>>) {
    let (gn, sn) = (format!("get {}", m.name.get()), format!("set {}", m.name.get()));
    if matches!(m.place, Place::Iface | Place::Const) {
        return (ft(scope, g, 0, s, &gn), st.map(|c| ft(scope, c, 1, s, &sn)));
    }
    let gt = member_ft(scope, g, 0, s, &gn, m.cross & 1 != 0);
    let stt = st.map(|c| member_ft(scope, c, 1, s, &sn, m.cross & 2 != 0));
    (gt, stt)
}

/// HTML «CrossOriginProperties» интерфейса с членами `[CrossOrigin]` (`Window`,
/// `Location`): проверка доступа и перехватчики на шаблоне экземпляра (ADR 058;
/// Blink `make_cross_origin_property_callbacks_and_install_node`). Функции — из своих
/// шаблонов (как `GetCrossOriginFunction` Blink: имя, длина, подпись члена), не тех,
/// что на объекте; индексные свойства — кадры коллекции окна.
fn cross_origin<'s>(
    scope: &mut PinScope<'s, '_, ()>,
    d: &'static Iface,
    inst: Local<'s, v8::ObjectTemplate>,
    sig: Local<'s, v8::Signature>,
    indexed: Option<glue::CrossIndexed>,
) {
    let ms = || d.members().iter().filter(|m| m.cross != 0 && m.place != Place::Iface && in_template(d, m));
    if ms().next().is_none() {
        return;
    }
    let mut spec = glue::CrossOrigin { interface: d.name(), attributes: Vec::new(), operations: Vec::new(), indexed };
    for m in ms() {
        let s = if m.sig { Some(sig) } else { None };
        let name = m.name.get();
        match m.kind {
            Kind::Attr(g, st) => {
                let get = (m.cross & 1 != 0).then(|| ft(scope, g, 0, s, &format!("get {name}")));
                let set = st.filter(|_| m.cross & 2 != 0).map(|c| ft(scope, c, 1, s, &format!("set {name}")));
                spec.attributes.push((name, get, set));
            }
            Kind::Op(cb, len) => spec.operations.push((name, ft(scope, cb, len, s, name))),
            Kind::Num(_) | Kind::Alias(_) => {}
        }
    }
    glue::set_cross_origin(scope, inst, spec);
}

/// Повтор первого аксессора шаблона глобального объекта сразу после второго.
/// Свойства этого шаблона V8 ставит при каждом создании контекста
/// (`Genesis::ConfigureGlobalObject`) на временный объект в быстром режиме, по
/// одному: каждое копирует массив дескрипторов, а переходы карт при загрузке
/// контекста не запоминаются — O(n²) на контекст. Повторное определение
/// аксессора, добавленного не последним, переводит временный объект в словарный
/// режим (`Map::TransitionToAccessorProperty`, `AccessorsOverwritingNonLast`), и
/// остальные свойства ставятся за O(1). Шаблоны функций и атрибуты те же: пара
/// аксессора не меняется, ключ остаётся на своём месте — глобальный объект тот же.
struct Repeat<'s> {
    on: bool,
    first: Option<FirstAccessor<'s>>,
}

type FirstAccessor<'s> =
    (Local<'s, v8::Name>, Local<'s, v8::FunctionTemplate>, Option<Local<'s, v8::FunctionTemplate>>, u8);

impl<'s> Repeat<'s> {
    /// `global` — шаблон экземпляра станет шаблоном глобального объекта.
    fn new(global: bool) -> Self {
        Repeat { on: global, first: None }
    }

    /// Аксессор `k` только что поставлен на `inst`.
    fn added(
        &mut self,
        inst: Local<'s, v8::ObjectTemplate>,
        k: Local<'s, v8::Name>,
        g: Local<'s, v8::FunctionTemplate>,
        s: Option<Local<'s, v8::FunctionTemplate>>,
        attr: u8,
    ) {
        if !self.on {
            return;
        }
        match self.first.take() {
            None => self.first = Some((k, g, s, attr)),
            Some((fk, fg, fs, fa)) => {
                inst.set_accessor_property(fk, Some(fg), fs, attrs(fa));
                self.on = false;
            }
        }
    }
}

fn set_on<'s>(
    t: Local<'s, v8::FunctionTemplate>,
    proto: Local<'s, v8::ObjectTemplate>,
    inst: Local<'s, v8::ObjectTemplate>,
    place: Place,
    k: Local<'s, v8::Name>,
    v: Local<'s, v8::Data>,
    a: A,
) {
    match place {
        Place::Proto => proto.set_with_attr(k, v, a),
        Place::Inst => inst.set_with_attr(k, v, a),
        Place::Iface | Place::Const => t.set_with_attr(k, v, a),
    }
}

/// Шаблоны жадного набора вида глобального `kind` (`GlobalKind::index`;
/// реализованные члены — через `imp`) и поставщик остальных для обёрток
/// (`glue::set_interface_provider`). Исход — имя глобального интерфейса вида.
pub(crate) fn install_eager<'s>(
    scope: &mut PinScope<'s, '_, ()>,
    kind: usize,
    tables: Tables,
    platform: Platform,
) -> Result<&'static str, String> {
    let Tables { imp, coll, iter, asy, dda, html, empty } = tables;
    let Some(global) = crate::GLOBAL_IFACES[kind] else {
        return Err(format!("global interface of kind {kind} is not in the slice"));
    };
    // Установлен ли изолят и каким видом: шаблон глобального интерфейса строится
    // только установкой его вида.
    let prev = crate::GLOBAL_IFACES
        .iter()
        .position(|g| g.is_some_and(|g| glue::interface_template(scope, g.get()).is_some()));
    if let Some(p) = prev
        && (p != kind || PLATFORM.get() != Some(platform))
    {
        return Err(format!(
            "изолят установлен для {} на платформе {:?}, повторная установка — {} на {platform:?}",
            crate::GLOBAL_IFACES[p].map_or("?", |g| g.get()),
            PLATFORM.get(),
            global.get()
        ));
    }
    let installed = prev.is_some();
    if !installed {
        // Новый изолят на потоке: журнал прежнего ему не достаётся (ADR 035).
        UNIMPL.take();
    }
    PLATFORM.set(Some(platform));
    GLOBAL_KIND.set(Some(kind));
    IMPL.set(Some(imp));
    COLL.set(Some(coll));
    DDA.set(Some(dda));
    HTML.set(html);
    EMPTY.set(Some(empty));
    ITER.set(Some(iter));
    ASYNC.set(Some(asy));
    glue::set_interface_provider(scope, provide);
    for (n, _) in crate::EAGER.iter().filter(|(_, m)| m & 1 << kind != 0) {
        template(scope, n.get());
    }
    Ok(global.get())
}

/// Объект пространства имён в текущем контексте.
fn namespace<'s>(
    scope: &mut PinScope<'s, '_>,
    d: &'static Iface,
    cx: In,
) -> Local<'s, v8::Value> {
    let ot = v8::ObjectTemplate::new(scope);
    let mut made: Vec<(S, Local<v8::FunctionTemplate>)> = Vec::new();
    for m in d.members().iter().filter(|m| on_in(m.cond, cx)) {
        let k = key(scope, m.name.get());
        let a = attrs(m.attr);
        match m.kind {
            Kind::Num(n) => {
                let v = v8::Number::new(scope, n);
                ot.set_with_attr(k, v.into(), a);
            }
            Kind::Attr(g, st) => {
                let gt = ft(scope, g, 0, None, &format!("get {}", m.name.get()));
                let stt = st.map(|c| ft(scope, c, 1, None, &format!("set {}", m.name.get())));
                ot.set_accessor_property(k, Some(gt), stt, a);
            }
            Kind::Op(cb, len) => {
                let f = ft(scope, cb, len, None, m.name.get());
                made.push((m.name, f));
                ot.set_with_attr(k, f.into(), a);
            }
            Kind::Alias(target) => {
                if let Some((_, f)) = made.iter().find(|(n, _)| *n == target) {
                    ot.set_with_attr(k, (*f).into(), a);
                }
            }
        }
    }
    let tag = v8::Symbol::get_to_string_tag(scope);
    ot.set_with_attr(
        tag.into(),
        conv::name(scope, d.name()).into(),
        A::READ_ONLY | A::DONT_ENUM,
    );
    ot.new_instance(scope).expect("пространство имён").into()
}

/// Значение глобального свойства интерфейса `d` в текущем контексте: шаблон с
/// предками и доводка цепочки в этом контексте (`ensure`).
fn interface_value<'s>(scope: &mut PinScope<'s, '_>, d: &'static Iface) -> Local<'s, v8::Value> {
    if d.kind == IKind::Namespace {
        // Значение глобального свойства строится один раз на контекст, см. `insecure_key`.
        let cx = In::of(scope, d);
        return namespace(scope, d, cx);
    }
    let t = template(scope, d.name());
    ensure(scope, d);
    t.get_function(scope).expect("объект интерфейса").into()
}

fn object_prop<'s>(
    scope: &mut PinScope<'s, '_>,
    o: Local<'s, v8::Object>,
    name: &str,
) -> Option<Local<'s, v8::Object>> {
    let k = conv::name(scope, name);
    o.get(scope, k.into())
        .and_then(|v| Local::<v8::Object>::try_from(v).ok())
}

/// Что шаблоном не задать — на готовые объект интерфейса и прототип (один раз на
/// контекст, `ensure`): `__proto__` объекта интерфейса
/// (объект родителя), члены группы контекста после `constructor`, `@@unscopables`
/// (объект без прототипа), у `[LegacyNoInterfaceObject]` — без `constructor`.
fn finish<'s>(scope: &mut PinScope<'s, '_>, d: &'static Iface) {
    let t = template(scope, d.name());
    let Some(f) = t.get_function(scope) else {
        return;
    };
    // Ближайший предок с объектом интерфейса (`[LegacyNoInterfaceObject]` пропускается).
    let mut parent = parent_of(d);
    while let Some(p) = parent.filter(|p| p.no_object) {
        parent = parent_of(p);
    }
    if let Some(p) = parent {
        let pt = template(scope, p.name());
        if let Some(pf) = pt.get_function(scope) {
            f.set_prototype(scope, pf.into());
        }
    }
    let Some(proto) = object_prop(scope, f.into(), "prototype") else {
        return;
    };
    // Один раз на контекст и интерфейс (`ensure`), см. `insecure_key`.
    let cx = In::of(scope, d);
    let sig = v8::Signature::new(scope, t);
    for m in d.members().iter().filter(|m| is_late(m) && on_in(m.cond, cx)) {
        let s = if m.sig { Some(sig) } else { None };
        let targets: Vec<Local<v8::Object>> = match m.place {
            Place::Proto => vec![proto],
            Place::Iface => vec![f.into()],
            _ => vec![f.into(), proto],
        };
        for o in targets {
            define_member(scope, o, m, s);
        }
    }
    let unsc = v8::Symbol::get_unscopables(scope);
    let unscopables = d.unscopables.of(&crate::NAMES);
    if !unscopables.is_empty() && proto.has_own_property(scope, unsc.into()) != Some(true) {
        let names: Vec<Local<v8::Name>> =
            unscopables.iter().map(|n| conv::name(scope, n.get()).into()).collect();
        let t = v8::Boolean::new(scope, true);
        let values: Vec<Local<v8::Value>> = names.iter().map(|_| t.into()).collect();
        let null = v8::null(scope);
        let o = v8::Object::with_prototype_and_properties(scope, null.into(), &names, &values);
        proto.define_own_property(scope, unsc.into(), o.into(), A::READ_ONLY | A::DONT_ENUM);
    }
    // WebIDL #LegacyNoInterfaceObject: у прототипа такого интерфейса нет `constructor`.
    if d.no_object {
        let ck = conv::name(scope, "constructor");
        proto.delete(scope, ck.into());
    }
}

/// Член на готовый объект `o` (группа контекста, члены `[SecureContext]`
/// глобального объекта), если своего свойства с этим ключом ещё нет.
fn define_member<'s>(
    scope: &mut PinScope<'s, '_>,
    o: Local<'s, v8::Object>,
    m: &Member,
    s: Option<Local<'s, v8::Signature>>,
) {
    let k = key(scope, m.name.get());
    if o.has_own_property(scope, k) == Some(true) {
        return;
    }
    let v: Local<v8::Value> = match m.kind {
        Kind::Num(n) => v8::Number::new(scope, n).into(),
        Kind::Op(cb, len) => {
            let ft = match m.place {
                Place::Proto | Place::Inst => member_ft(scope, cb, len, s, m.name.get(), m.cross & 1 != 0),
                Place::Iface | Place::Const => ft(scope, cb, len, s, m.name.get()),
            };
            match ft.get_function(scope) {
                Some(x) => x.into(),
                None => return,
            }
        }
        Kind::Alias(target) => {
            let tk = conv::name(scope, target.get());
            match o.get(scope, tk.into()) {
                Some(x) => x,
                None => return,
            }
        }
        Kind::Attr(g, st) => {
            let (gt, stt) = accessors(scope, m, g, st, s);
            let gf = gt.get_function(scope);
            let sf = stt.and_then(|t| t.get_function(scope));
            glue::define_accessor(scope, o, k, gf, sf, attrs(m.attr));
            return;
        }
    };
    o.define_own_property(scope, k, v, attrs(m.attr));
}

/// Значение глобального свойства `GLOBALS[data]` (тело ленивого свойства).
fn global_value<'s>(
    scope: &mut PinScope<'s, '_>,
    _name: Local<'s, v8::Name>,
    data: u32,
) -> Fallible<Option<Local<'s, v8::Value>>> {
    let (g, _) = &crate::GLOBALS[data as usize];
    let iface = |n: S| find(n.get()).unwrap_or_else(|| panic!("интерфейс {} не сгенерирован", n.get()));
    let v = match g {
        OnGlobal::Iface(n) | OnGlobal::Alias(_, n) => interface_value(scope, iface(*n)),
        OnGlobal::Factory(n, target, len, cb) => {
            let t = fn_template(scope, *cb, *len, None);
            t.set_class_name(conv::name(scope, n.get()));
            let f = t.get_function(scope).ok_or(Error::Thrown)?;
            let target = interface_value(scope, iface(*target));
            let pk = conv::name(scope, "prototype");
            if let Some(p) = Local::<v8::Object>::try_from(target)
                .ok()
                .and_then(|o| o.get(scope, pk.into()))
            {
                f.define_own_property(
                    scope,
                    pk.into(),
                    p,
                    A::READ_ONLY | A::DONT_ENUM | A::DONT_DELETE,
                );
            }
            f.into()
        }
    };
    Ok(Some(v))
}

/// Объекты интерфейсов, псевдонимы и фабричные функции на глобальном объекте —
/// ленивые свойства данных (ADR 007 п. 2, ADR 018 п. 7); жадный набор уже
/// построен `install` и доводится здесь: его экземпляры (глобальный объект,
/// обёртки `untra-dom`) появляются и без чтения глобального свойства. С планом
/// (`plan` вида изолята, ADR 118) безусловные объекты и члены уже на шаблоне, а
/// здесь по плану — группы контекста и признаков. Без плана члены уже на шаблоне,
/// затем объекты интерфейсов, затем члены `[SecureContext]` экземпляра
/// глобального интерфейса (как `InstallContextDependentProperties` Blink: после
/// свойств шаблона).
pub(crate) fn expose<'s>(scope: &mut PinScope<'s, '_>, global: Local<'s, v8::Object>, info: ContextInfo) {
    if !info.secure {
        for i in 0..crate::IFACES.len() {
            let i = u32::try_from(i).expect("интерфейсов меньше 2^31");
            glue::context_mark(scope, insecure_key(i));
        }
    }
    let kind = GLOBAL_KIND.get().expect("вид глобального: expose до install");
    for (n, _) in crate::EAGER.iter().filter(|(_, m)| m & 1 << kind != 0) {
        ensure(scope, find(n.get()).expect("интерфейс жадного набора"));
    }
    let d = global_iface().and_then(|g| find(g.get()));
    let touch = u32::try_from(crate::IFACES.len()).expect("интерфейсов меньше 2^30");
    let cx = In { secure: info.secure, touch: glue::context_mark(scope, touch_key(touch)) };
    let steps = plan();
    if steps.is_empty() {
        for i in 0..crate::GLOBALS.len() {
            global_prop(scope, global, i, cx);
        }
        if let Some(d) = d {
            // Чего нет на шаблоне экземпляра (`in_template`).
            for m in d.members().iter().filter(|m| m.place == Place::Inst && (m.cond.secure || !on_platform(m.cond))) {
                if on_in(m.cond, cx) {
                    define_member(scope, global, m, None);
                }
            }
        }
        return;
    }
    let d = d.expect("план глобального без интерфейса");
    let t = template(scope, d.name());
    let sig = v8::Signature::new(scope, t);
    for &step in steps {
        match step {
            Step::Lazy(i) => global_prop(scope, global, usize::from(i), cx),
            Step::Member(j) => {
                let m = &d.members()[usize::from(j)];
                if on_in(m.cond, cx) {
                    define_member(scope, global, m, m.sig.then_some(sig));
                }
            }
        }
    }
}

/// Ленивое свойство `GLOBALS[i]` на глобальном объекте, если выставлено.
fn global_prop<'s>(scope: &mut PinScope<'s, '_>, global: Local<'s, v8::Object>, i: usize, cx: In) {
    let (g, c) = &crate::GLOBALS[i];
    if !on_in(*c, cx) {
        return;
    }
    let name = match g {
        OnGlobal::Iface(n) | OnGlobal::Alias(n, _) | OnGlobal::Factory(n, ..) => *n,
    };
    let k = conv::name(scope, name.get());
    let i = u32::try_from(i).expect("глобальных свойств меньше 2^32");
    glue::lazy_data_property(scope, global, k.into(), global_value, i, A::DONT_ENUM);
}

/// Ленивое свойство `GLOBALS[i]` на шаблоне экземпляра глобального интерфейса
/// (Blink `IDLMemberInstaller::InstallExposedConstructs`: `SetLazyDataProperty`
/// шаблона), если выставлено на платформе; строки шаблона — без `[SecureContext]`
/// (генератор).
fn template_global_prop<'s>(scope: &mut PinScope<'s, '_, ()>, inst: Local<'s, v8::ObjectTemplate>, i: usize) {
    let (g, c) = &crate::GLOBALS[i];
    if !on(*c) {
        return;
    }
    let name = match g {
        OnGlobal::Iface(n) | OnGlobal::Alias(n, _) | OnGlobal::Factory(n, ..) => *n,
    };
    let k = conv::name(scope, name.get());
    let i = u32::try_from(i).expect("глобальных свойств меньше 2^32");
    glue::template_lazy_data_property(scope, inst, k.into(), global_value, i, A::DONT_ENUM);
}

/// Тело проверочной функции (`This::Probe`): получатель уже проверен `Signature`.
fn probe<'s>(
    _scope: &mut PinScope<'s, '_>,
    _args: v8::FunctionCallbackArguments<'s>,
    _id: u32,
) -> Fallible<Option<Local<'s, v8::Value>>> {
    Ok(None)
}

/// Проверка получателя той же `Signature` V8, что у членов интерфейса `s.iface()`
/// (`FunctionTemplate::HasInstance` крейт `v8` 152.2.0 не связывает).
fn receiver_ok<'s>(
    scope: &mut PinScope<'s, '_>,
    s: &Stub,
    this: Local<'s, v8::Object>,
) -> Fallible<bool> {
    implements(scope, s.iface(), this)
}

/// Получатель реализует интерфейс `iface` (проверка `Signature` его шаблона).
/// Нужна там, где `Signature` у члена нет: `Promise<T>`, `[LegacyLenientThis]`.
pub(crate) fn implements<'s>(
    scope: &mut PinScope<'s, '_>,
    iface: &str,
    this: Local<'s, v8::Object>,
) -> Fallible<bool> {
    let d = find(iface).expect("интерфейс получателя");
    let p = match glue::interface_template(scope, d.probe.get()) {
        Some(p) => p,
        None => {
            let t = template(scope, d.name());
            let sig = v8::Signature::new(scope, t);
            let p = glue::function_template_with_data(scope, probe, 0, 0, Some(sig));
            glue::register_interface(scope, d.probe.get(), p);
            p
        }
    };
    let f = p.get_function(scope).ok_or(Error::Thrown)?;
    v8::tc_scope!(let tc, scope);
    let r = f.call(tc, this.into(), &[]);
    if r.is_none() && tc.has_terminated() {
        tc.rethrow();
        return Err(Error::Thrown);
    }
    Ok(r.is_some())
}

/// Проверки заглушки члена в порядке Chrome: получатель, число аргументов
/// (у перегруженной операции `Promise<T>` — наоборот).
fn check<'s>(
    scope: &mut PinScope<'s, '_>,
    s: &Stub,
    args: &v8::FunctionCallbackArguments<'s>,
) -> Fallible<()> {
    if s.overloaded_promise {
        let ctx = Ctx::op(s.iface(), s.member());
        conv::require_args(&ctx, args.length(), usize::from(s.required))?;
    }
    let ok = match s.this {
        This::V8 => true,
        #[cfg(any(test, lenient_this))]
        This::Lenient => true,
        // Член `[Global]` без `Signature`: получатель — экземпляр интерфейса
        // (глобальный прокси — через его глобальный объект, как `Signature` V8),
        // а не любой объект платформы (`alert.call(document)` — `Illegal invocation`).
        This::Wrapper => receiver_ok(scope, s, args.this())?,
        This::Probe => receiver_ok(scope, s, args.this())?,
    };
    let required = usize::from(s.required);
    match s.kind {
        StubKind::Get | StubKind::Set | StubKind::Replace | StubKind::Forward(_) if !ok && s.promise => {
            Err(Ctx::get(s.iface(), s.member()).wrap(conv::illegal_invocation()))
        }
        _ if !ok && s.promise => Err(Ctx::op(s.iface(), s.member()).wrap(conv::illegal_invocation())),
        _ if !ok => Err(conv::illegal_invocation()),
        StubKind::Get => Ok(()),
        // `required` сеттера — 0 или 1, как Blink (`setter_requires_arg` генератора).
        StubKind::Set | StubKind::Replace | StubKind::Forward(_) => {
            conv::require_args(&Ctx::set(s.iface(), s.member()), args.length(), required)
        }
        _ => conv::require_args(&Ctx::op(s.iface(), s.member()), args.length(), required),
    }
}

/// Общий колбэк заглушек; `id` — номер в `STUBS` (ADR 018 п. 1–3).
pub(crate) fn stub_call<'s>(
    scope: &mut PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    id: u32,
) -> Fallible<Option<Local<'s, v8::Value>>> {
    let s = &crate::STUBS[id as usize];
    let hit = || {
        crate::HITS[id as usize].fetch_add(1, Ordering::Relaxed);
        if UNIMPL_ON.get() {
            UNIMPL.with_borrow_mut(|t| {
                let n = t.entry(id).or_default();
                *n = n.saturating_add(1);
            });
        }
    };
    #[cfg(any(test, lenient_this))]
    if s.this.lenient() && !receiver_ok(scope, s, args.this())? {
        return Ok(None);
    }
    match s.kind {
        StubKind::Op | StubKind::Static | StubKind::Get | StubKind::Set => {}
        StubKind::Replace => {
            check(scope, s, &args)?;
            // Как в Blink: `CreateDataProperty`, исход `false` не бросает.
            let k = conv::name(scope, s.member());
            args.this()
                .create_data_property(scope, k.into(), args.get(0))
                .ok_or(Error::Thrown)?;
            return Ok(None);
        }
        StubKind::Forward(target) => {
            check(scope, s, &args)?;
            // WebIDL §3.7.6: Q = ? Get(this, имя); не объект — TypeError (текст Blink);
            // ? Set(Q, x, V). Поведение, а не заглушка: в `stub_hits()` не считается.
            let k = conv::name(scope, s.member());
            let q = args.this().get(scope, k.into()).ok_or(Error::Thrown)?;
            let Ok(q) = Local::<v8::Object>::try_from(q) else {
                let e = Error::Type("The attribute value is not an object".into());
                return Err(Ctx::set(s.iface(), s.member()).wrap(e));
            };
            let fk = conv::name(scope, target.get());
            q.set(scope, fk.into(), args.get(0)).ok_or(Error::Thrown)?;
            return Ok(None);
        }
        StubKind::Ctor(factory) => {
            let ctx = Ctx::construct(s.member());
            if !args.is_construct_call() {
                return Err(ctx.not_new());
            }
            conv::require_args(&ctx, args.length(), usize::from(s.required))?;
            hit();
            if let Some(iface) = factory {
                let t = template(scope, iface.get());
                let o = t
                    .instance_template(scope)
                    .new_instance(scope)
                    .ok_or(Error::Thrown)?;
                attach_empty(scope, o, iface.get());
                return Ok(Some(o.into()));
            }
            attach_empty(scope, args.this(), s.iface());
            return Ok(Some(args.this().into()));
        }
        StubKind::Illegal => {
            let illegal = Error::Type("Illegal constructor".into());
            if !args.is_construct_call() {
                return Err(illegal);
            }
            return Err(Ctx::construct(s.member()).wrap(illegal));
        }
        StubKind::Html => {
            let ctx = Ctx::construct(s.member());
            if !args.is_construct_call() {
                return Err(ctx.not_new());
            }
            // Ошибки шагов — с префиксом места, как у Blink `ExceptionPropagationCallback`.
            return Ok(Some(html_constructor(scope, &args, s.iface()).map_err(|e| ctx.wrap(e))?.into()));
        }
        StubKind::Callback => return Err(Error::Type("Illegal constructor".into())),
        StubKind::Iter(kind) => {
            check(scope, s, &args)?;
            let d = find(s.iface()).expect("интерфейс итератора");
            let p = d.iter_proto.expect("итератор интерфейса");
            if p.imp.is_none() {
                hit();
            }
            return Ok(Some(new_iterator(scope, d, p, args.this(), kind)?.into()));
        }
        StubKind::Object { iface, key, cond, per_context } => {
            check(scope, s, &args)?;
            hit();
            if !on_platform(cond) {
                return Ok(None);
            }
            let holder = if per_context {
                scope.get_current_context().global(scope)
            } else {
                args.this()
            };
            // Новый экземпляр — в realm получателя (ADR 039; у статического — текущий).
            return Ok(Some(conv::in_realm(scope, holder, |s| empty_instance(s, holder, iface.get(), key.get()))?.into()));
        }
        StubKind::ForEach => {
            check(scope, s, &args)?;
            // WebIDL §3.7.9.3 (как Chrome): колбэк проверяется и без реализации.
            let Ok(cb) = Local::<v8::Function>::try_from(args.get(0)) else {
                let e = Error::Type("parameter 1 is not of type 'Function'.".into());
                return Err(Ctx::op(s.iface(), s.member()).wrap(e));
            };
            let d = find(s.iface()).expect("интерфейс итератора");
            match d.iter_proto.and_then(|p| p.imp) {
                Some(i) => for_each(scope, cb, &args, i)?,
                None => {
                    hit();
                }
            }
            return Ok(None);
        }
    }
    let checked = check(scope, s, &args);
    if !s.promise || matches!(checked, Err(Error::Thrown)) {
        checked?;
        hit();
        return Ok(None);
    }
    // WebIDL (#dfn-create-operation-function, #dfn-attribute-getter): у члена с
    // типом `Promise<T>` исключение — отклонённый промис; без поведения промис
    // остаётся в ожидании. Промис нестатического — в realm получателя (ADR 039).
    let r = match s.kind {
        StubKind::Static => v8::PromiseResolver::new(scope),
        _ => conv::in_realm(scope, args.this(), |s| v8::PromiseResolver::new(s)),
    }
    .ok_or(Error::Thrown)?;
    match checked {
        Ok(()) => {
            hit();
        }
        Err(e) => {
            let v = conv::error_value(scope, e);
            r.reject(scope, v);
        }
    }
    Ok(Some(r.get_promise(scope).into()))
}

/// Пустой экземпляр интерфейса `iface` (обёртка без объекта Rust, как у конструктора
/// без реализации — ADR 018 п. 2), запомненный на `holder` под ключом `key`:
/// создаётся при первом чтении в текущем контексте, дальше — тот же объект. Ссылка —
/// свойство в куче V8 (`holder` → экземпляр), живёт с `holder`.
fn empty_instance<'s>(
    scope: &mut PinScope<'s, '_>,
    holder: Local<'s, v8::Object>,
    iface: &'static str,
    key: &'static str,
) -> Fallible<Local<'s, v8::Object>> {
    if let Some(o) = glue::cached(scope, holder, key).and_then(|v| Local::<v8::Object>::try_from(v).ok()) {
        return Ok(o);
    }
    let d = find(iface).expect("интерфейс пустого экземпляра");
    let t = template(scope, iface);
    ensure(scope, d);
    let o = t.instance_template(scope).new_instance(scope).ok_or(Error::Thrown)?;
    attach_empty(scope, o, iface);
    // Как `conv::keep`: закрытое свойство ставится и на замороженный объект.
    glue::set_cached(scope, holder, key, o.into());
    Ok(o)
}

/// Объект Rust нового пустого экземпляра `o` интерфейса `iface` (`Tables::empty`).
fn attach_empty<'s>(scope: &mut PinScope<'s, '_>, o: Local<'s, v8::Object>, iface: &'static str) {
    if let Some(f) = EMPTY.get() {
        f(scope, o, iface);
    }
}

/// `[HTMLConstructor]` интерфейса `iface` (HTML §3.2.3 «HTML element constructors»),
/// перенос Blink `V8HTMLConstructor::HtmlConstructor` (`v8_html_constructor.cc`);
/// вызов с `new` уже проверен. Тексты ошибок — Blink (без префикса места: его добавляет
/// вызывающий, как V8 `ExceptionPropagationCallback` у исключения из обратного вызова API).
fn html_constructor<'s>(
    scope: &mut PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    iface: &'static str,
) -> Fallible<Local<'s, v8::Object>> {
    let illegal = || Error::Type("Illegal constructor".into());
    let Some(h) = HTML.get() else { return Err(illegal()) };
    if !untra_js::current_world(glue::cx(scope)).is_main() {
        return Err(illegal());
    }
    // 2. NewTarget — сама активная функция.
    let new_target = args.new_target();
    let active = template(scope, iface).get_function(scope).ok_or(Error::Thrown)?;
    if new_target.strict_equals(active.into()) {
        return Err(illegal());
    }
    let Ok(new_target) = Local::<v8::Object>::try_from(new_target) else { return Err(illegal()) };
    // 3–5.
    (h.check)(scope, iface, new_target)?;
    // 6. prototype = ? Get(NewTarget, "prototype").
    let key = conv::name(scope, "prototype");
    let mut proto = new_target.get(scope, key.into()).ok_or(Error::Thrown)?;
    // 7. Не объект — прототип интерфейса в realm NewTarget.
    if !proto.is_object() {
        proto = conv::in_realm(scope, new_target, |s| {
            let f = template(s, iface).get_function(s)?;
            let key = conv::name(s, "prototype");
            f.get(s, key.into())
        })
        .ok_or(Error::Thrown)?;
    }
    // 8–10.
    let obj = (h.element)(scope, args.this(), new_target)?;
    // 11. element.[[SetPrototypeOf]](prototype).
    match obj.set_prototype(scope, proto) {
        None => Err(Error::Thrown),
        Some(false) => Err(Error::Type("Unable to call SetPrototype on this element".into())),
        Some(true) => Ok(obj),
    }
}

/// Срабатывания заглушек: `(интерфейс, член, число)` для ненулевых.
pub fn stub_hits() -> Vec<(&'static str, &'static str, u32)> {
    crate::STUBS
        .iter()
        .zip(crate::HITS.iter())
        .filter_map(|(s, h)| {
            let n = h.load(Ordering::Relaxed);
            (n > 0).then_some((s.iface(), s.member(), n))
        })
        .collect()
}

/// Включает (`true`) или выключает журнал «вызвано, но не реализовано» изолята
/// текущего потока (ADR 035; на потоке один изолят — `untra-js`). По умолчанию
/// выключен; флаг — потока, записи — изолята (установка нового их стирает).
/// Выключение записи не стирает: это делает `take_unimplemented`.
pub fn set_unimplemented_log(on: bool) {
    UNIMPL_ON.set(on);
}

/// Включает (`true`) или выключает признак Blink `GlobalPrivacyControl` изолята текущего потока: член
/// `globalPrivacyControl` у `Navigator` и `WorkerNavigator`. По умолчанию выключен, как у Chrome. Флаг — потока; ставится
/// до установки привязок: шаблоны общие на изолят.
pub fn set_global_privacy_control(on: bool) {
    GPC.set(on);
}

/// Журнал изолята текущего потока: `("Интерфейс.член", число)` по убыванию числа
/// (при равенстве — по имени); журнал очищается. Конструктор — `Интерфейс.constructor`;
/// геттер и сеттер атрибута, статический член и член прототипа с одним именем —
/// одна запись.
pub fn take_unimplemented() -> Vec<(String, u32)> {
    let mut names = BTreeMap::<String, u32>::new();
    for (id, n) in UNIMPL.take() {
        let s = &crate::STUBS[id as usize];
        let member = if matches!(s.kind, StubKind::Ctor(_)) { "constructor" } else { s.member() };
        let e = names.entry(format!("{}.{member}", s.iface())).or_default();
        *e = e.saturating_add(n);
    }
    let mut v: Vec<_> = names.into_iter().collect();
    v.sort_by_key(|e| std::cmp::Reverse(e.1));
    v
}

/// Ключи состояния объекта-итератора (закрытые символы V8, `glue::cached`):
/// цель и «индекс * 4 + вид» (вид: 0 — пары, 1 — ключи, 2 — значения).
const ITER_TARGET: &str = "untra.iterator.target";
const ITER_STATE: &str = "untra.iterator.state";

/// Ключи асинхронного объекта-итератора реализованной итерации (WebIDL §3.7.10.1):
/// состояние реализации (`async_iter_init`), «ongoing promise» и «номер
/// интерфейса * 2 + is finished».
const ITER_SOURCE: &str = "untra.iterator.source";
const ITER_ONGOING: &str = "untra.iterator.ongoing";
const ITER_ASYNC: &str = "untra.iterator.async";

/// Отметка `glue::context_mark` «прототип итератора интерфейса `i` доведён».
fn iter_key(i: u32) -> u32 {
    let n = u32::try_from(crate::IFACES.len()).expect("интерфейсов меньше 2^31");
    2 * n + i
}

/// Шаблон объекта-итератора интерфейса `d` (реестр, ключ — `tag`): прототип с
/// `next` (и `return`), `@@toStringTag`; предок-шаблон с интринсиком `prototype`
/// даёт `[[Prototype]]` прототипа (как `DOMException` — `%Error.prototype%`).
fn iter_template<'s>(
    scope: &mut PinScope<'s, '_, ()>,
    d: &'static Iface,
    p: IterProto,
) -> Local<'s, v8::FunctionTemplate> {
    if let Some(t) = glue::interface_template(scope, p.tag.get()) {
        return t;
    }
    let t = glue::function_template_with_data(scope, probe, 0, 0, None);
    t.set_class_name(conv::name(scope, p.tag.get()));
    let e = glue::function_template_with_data(scope, probe, 0, 0, None);
    e.remove_prototype();
    let pk = conv::name(scope, "prototype");
    e.set_intrinsic_data_property(pk.into(), p.parent, A::NONE);
    t.inherit(e);
    let proto = t.prototype_template(scope);
    // Асинхронный: ошибка получателя — отклонённый промис, без `Signature`.
    let sig = if p.is_async { None } else { Some(v8::Signature::new(scope, t)) };
    let next = glue::function_template_with_data(scope, iter_next, index(d), 0, sig);
    let ret = p.ret.then(|| glue::function_template_with_data(scope, iter_return, index(d), 0, sig));
    for (name, ft) in [("next", Some(next)), ("return", ret)] {
        let Some(ft) = ft else { continue };
        ft.set_class_name(conv::name(scope, name));
        ft.remove_prototype();
        proto.set_with_attr(conv::name(scope, name).into(), ft.into(), A::NONE);
    }
    let tag = v8::Symbol::get_to_string_tag(scope);
    proto.set_with_attr(tag.into(), conv::name(scope, p.tag.get()).into(), A::READ_ONLY | A::DONT_ENUM);
    glue::register_interface(scope, p.tag.get(), t);
    if p.is_async {
        let sig = v8::Signature::new(scope, t);
        let pr = glue::function_template_with_data(scope, probe, 0, 0, Some(sig));
        glue::register_interface(scope, p.probe.get(), pr);
    }
    t
}

/// Объект-итератор (WebIDL «default iterator object»): цель `target`, вид `kind`,
/// индекс 0, в realm цели (ADR 039: исход члена цели). У прототипа в контексте нет
/// `constructor` (как Chrome).
fn new_iterator<'s>(
    scope: &mut PinScope<'s, '_>,
    d: &'static Iface,
    p: IterProto,
    target: Local<'s, v8::Object>,
    kind: u8,
) -> Fallible<Local<'s, v8::Object>> {
    conv::in_realm(scope, target, |s| new_iterator_here(s, d, p, target, kind))
}

fn new_iterator_here<'s>(
    scope: &mut PinScope<'s, '_>,
    d: &'static Iface,
    p: IterProto,
    target: Local<'s, v8::Object>,
    kind: u8,
) -> Fallible<Local<'s, v8::Object>> {
    let t = iter_template(scope, d, p);
    let f = t.get_function(scope).ok_or(Error::Thrown)?;
    if !glue::context_mark(scope, iter_key(index(d)))
        && let Some(proto) = object_prop(scope, f.into(), "prototype")
    {
        let ck = conv::name(scope, "constructor");
        proto.delete(scope, ck.into());
    }
    let o = t.instance_template(scope).new_instance(scope).ok_or(Error::Thrown)?;
    let state = v8::Number::new(scope, f64::from(kind));
    if !glue::set_cached(scope, o, ITER_TARGET, target.into())
        || !glue::set_cached(scope, o, ITER_STATE, state.into())
    {
        return Err(Error::Thrown);
    }
    Ok(o)
}

/// Состояние объекта-итератора: цель, индекс, вид; не итератор — `None`.
fn iter_state<'s>(
    scope: &mut PinScope<'s, '_>,
    o: Local<'s, v8::Object>,
) -> Option<(Local<'s, v8::Object>, f64, u8)> {
    let target = glue::cached(scope, o, ITER_TARGET)?;
    let target = Local::<v8::Object>::try_from(target).ok()?;
    let state = glue::cached(scope, o, ITER_STATE)?.number_value(scope)?;
    let kind = (state % 4.0) as u8;
    Some((target, (state - f64::from(kind)) / 4.0, kind))
}

/// WebIDL «CreateIterResultObject»: ключи `done`, затем `value` (как Chrome).
fn iter_result<'s>(
    scope: &mut PinScope<'s, '_>,
    value: Local<'s, v8::Value>,
    done: bool,
) -> Fallible<Local<'s, v8::Value>> {
    let o = v8::Object::new(scope);
    let dk = conv::name(scope, "done");
    let dv = v8::Boolean::new(scope, done);
    o.create_data_property(scope, dk.into(), dv.into()).ok_or(Error::Thrown)?;
    let vk = conv::name(scope, "value");
    o.create_data_property(scope, vk.into(), value).ok_or(Error::Thrown)?;
    Ok(o.into())
}

/// `%<I>IteratorPrototype%.next` (WebIDL §3.7.10.2): получатель проверен
/// `Signature` (`Illegal invocation`, как Chrome); пара номер «индекс» текущего
/// списка (итератор живой), за концом — `{done: true}`. Без реализации пар нет.
/// Асинхронный — промис: чужой получатель — отклонённый, иначе в ожидании
/// (заглушка, ADR 018).
fn iter_next<'s>(
    scope: &mut PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    id: u32,
) -> Fallible<Option<Local<'s, v8::Value>>> {
    let d = &crate::IFACES[id as usize];
    let p = d.iter_proto.expect("итератор интерфейса");
    if p.is_async {
        return async_method(scope, &args, d, p, "next");
    }
    // Результат и пара — в realm итератора (ADR 039).
    conv::in_realm(scope, args.this(), |s| sync_next(s, &args, p))
}

fn sync_next<'s>(
    scope: &mut PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    p: IterProto,
) -> Fallible<Option<Local<'s, v8::Value>>> {
    let o = args.this();
    let (target, idx, kind) = iter_state(scope, o).ok_or_else(conv::illegal_invocation)?;
    let Some(i) = p.imp else {
        let u = v8::undefined(scope).into();
        return iter_result(scope, u, true).map(Some);
    };
    let imp = ITER.get().expect("итерация до install");
    let pair = imp(i)(scope, target, idx as u32)?;
    let Some((k, v)) = pair else {
        let u = v8::undefined(scope).into();
        return iter_result(scope, u, true).map(Some);
    };
    let state = v8::Number::new(scope, (idx + 1.0) * 4.0 + f64::from(kind));
    glue::set_cached(scope, o, ITER_STATE, state.into());
    let value: Local<v8::Value> = match kind {
        0 => v8::Array::new_with_elements(scope, &[k, v]).into(),
        1 => k,
        _ => v,
    };
    iter_result(scope, value, false).map(Some)
}

/// `return` асинхронного итератора (`[HasAsyncIteratorReturnAlgorithm]`).
fn iter_return<'s>(
    scope: &mut PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
    id: u32,
) -> Fallible<Option<Local<'s, v8::Value>>> {
    let d = &crate::IFACES[id as usize];
    let p = d.iter_proto.expect("итератор интерфейса");
    async_method(scope, &args, d, p, "return")
}

/// Метод асинхронного итератора (`next`, `return`; WebIDL §3.7.10.2): всегда
/// промис. Получатель не итератор этого интерфейса — отклонённый `TypeError` с
/// префиксом `Failed to execute 'next' on 'AsyncIterator_<I>'` (как Chrome 157).
/// Без реализации — в ожидании (заглушка, ADR 018); с ней — шаг через «ongoing
/// promise» (как `AsyncIterationSourceBase` Blink).
/// Промисы и шаги — в realm получателя (ADR 039).
fn async_method<'s>(
    scope: &mut PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    d: &'static Iface,
    p: IterProto,
    name: &str,
) -> Fallible<Option<Local<'s, v8::Value>>> {
    conv::in_realm(scope, args.this(), |s| async_method_here(s, args, d, p, name))
}

fn async_method_here<'s>(
    scope: &mut PinScope<'s, '_>,
    args: &v8::FunctionCallbackArguments<'s>,
    d: &'static Iface,
    p: IterProto,
    name: &str,
) -> Fallible<Option<Local<'s, v8::Value>>> {
    iter_template(scope, d, p);
    let ok = match glue::interface_template(scope, p.probe.get()) {
        Some(pr) => {
            let f = pr.get_function(scope).ok_or(Error::Thrown)?;
            v8::tc_scope!(let tc, scope);
            let r = f.call(tc, args.this().into(), &[]);
            if r.is_none() && tc.has_terminated() {
                tc.rethrow();
                return Err(Error::Thrown);
            }
            r.is_some()
        }
        None => false,
    };
    let r = v8::PromiseResolver::new(scope).ok_or(Error::Thrown)?;
    if !ok {
        // Имя класса итератора у Blink — `AsyncIterator_<I>` (текст Chrome 157).
        let iface = format!("AsyncIterator_{}", d.name());
        let ctx = Ctx::op(&iface, name);
        let v = conv::error_value(scope, ctx.wrap(conv::illegal_invocation()));
        r.reject(scope, v);
        return Ok(Some(r.get_promise(scope).into()));
    }
    if p.imp.is_none() {
        return Ok(Some(r.get_promise(scope).into()));
    }
    let (o, value) = (args.this(), args.get(0));
    match rejecting(scope, |s| if name == "next" { async_next(s, o) } else { async_return(s, o, value) })? {
        Ok(promise) => Ok(Some(promise.into())),
        Err(e) => {
            r.reject(scope, e);
            Ok(Some(r.get_promise(scope).into()))
        }
    }
}

/// Тело операции, возвращающей промис, под `ExceptionToRejectPromiseScope` Blink:
/// исключение (страницы, например брошенное её `@@species`, или ошибка
/// привязок) — `Err(значение)` для отклонения; прерывание — наружу.
fn rejecting<'s, T>(
    scope: &mut PinScope<'s, '_>,
    body: impl FnOnce(&mut PinScope<'s, '_>) -> Fallible<T>,
) -> Fallible<Result<T, Local<'s, v8::Value>>> {
    v8::tc_scope!(let tc, scope);
    match body(tc) {
        Ok(v) => Ok(Ok(v)),
        Err(Error::Thrown) => match tc.exception() {
            Some(e) if tc.can_continue() => Ok(Err(e)),
            None if !tc.has_terminated() => {
                let e = Error::Error("untra internal error: Thrown without an exception".into());
                Ok(Err(conv::error_value(tc, e)))
            }
            _ => {
                tc.rethrow();
                Err(Error::Thrown)
            }
        },
        Err(e) => Ok(Err(conv::error_value(tc, e))),
    }
}

/// Асинхронный объект-итератор реализованной итерации интерфейса `iface` (WebIDL
/// §3.7.10.1 «default asynchronous iterator object»): цель `target`, вид `kind`,
/// состояние реализации `source`; «ongoing promise» нет, не закончен. Вызывает
/// только колбэк реализованного `async iterable`: нужен ли он, решает манифест.
#[allow(dead_code)]
pub(crate) fn new_async_iterator<'s>(
    scope: &mut PinScope<'s, '_>,
    iface: &str,
    target: Local<'s, v8::Object>,
    kind: u8,
    source: Local<'s, v8::Value>,
) -> Fallible<Local<'s, v8::Value>> {
    let d = find(iface).expect("интерфейс итератора");
    let p = d.iter_proto.expect("итератор интерфейса");
    let o = new_iterator(scope, d, p, target, kind)?;
    let state = v8::Number::new(scope, f64::from(index(d)) * 2.0);
    if !glue::set_cached(scope, o, ITER_SOURCE, source) || !glue::set_cached(scope, o, ITER_ASYNC, state.into()) {
        return Err(Error::Thrown);
    }
    Ok(o.into())
}

/// Интерфейс и «is finished» асинхронного итератора `o`.
fn async_state<'s>(scope: &mut PinScope<'s, '_>, o: Local<'s, v8::Object>) -> Fallible<(&'static Iface, bool)> {
    let n = glue::cached(scope, o, ITER_ASYNC)
        .and_then(|v| v.uint32_value(scope))
        .ok_or_else(conv::illegal_invocation)?;
    let d = crate::IFACES.get((n / 2) as usize).ok_or_else(conv::illegal_invocation)?;
    Ok((d, n % 2 == 1))
}

/// «Set object's is finished to true».
fn set_finished<'s>(scope: &mut PinScope<'s, '_>, o: Local<'s, v8::Object>, d: &'static Iface) -> Fallible<()> {
    let state = v8::Number::new(scope, f64::from(index(d)) * 2.0 + 1.0);
    glue::set_cached(scope, o, ITER_ASYNC, state.into()).then_some(()).ok_or(Error::Thrown)
}

/// «Ongoing promise» итератора `o` (нет — `None`).
fn ongoing<'s>(scope: &mut PinScope<'s, '_>, o: Local<'s, v8::Object>) -> Option<Local<'s, v8::Promise>> {
    glue::cached(scope, o, ITER_ONGOING).and_then(|v| Local::<v8::Promise>::try_from(v).ok())
}

/// Новое «ongoing promise» (`undefined` — null).
fn set_ongoing<'s>(scope: &mut PinScope<'s, '_>, o: Local<'s, v8::Object>, v: Local<'s, v8::Value>) -> Fallible<()> {
    glue::set_cached(scope, o, ITER_ONGOING, v).then_some(()).ok_or(Error::Thrown)
}

/// Реакция промиса над значением `data` (`args.data()` в теле `f`).
fn reaction<'s, F: glue::Callback>(
    scope: &mut PinScope<'s, '_>,
    f: F,
    data: Local<'s, v8::Value>,
) -> Fallible<Local<'s, v8::Function>> {
    glue::function_with_value(scope, f, data, 1).ok_or(Error::Thrown)
}

/// Итератор из `data` реакции.
fn data_iterator<'s>(args: &v8::FunctionCallbackArguments<'s>) -> Fallible<Local<'s, v8::Object>> {
    Local::<v8::Object>::try_from(args.data()).map_err(|_| Error::Error("untra internal error: reaction data".into()))
}

/// Исполненный промис значения `v`.
fn resolved<'s>(scope: &mut PinScope<'s, '_>, v: Local<'s, v8::Value>) -> Fallible<Local<'s, v8::Promise>> {
    let r = v8::PromiseResolver::new(scope).ok_or(Error::Thrown)?;
    r.resolve(scope, v).ok_or(Error::Thrown)?;
    Ok(r.get_promise(scope))
}

/// `%AsyncIteratorPrototype%`-метод `next` (WebIDL §3.7.10.2 шаги 8–12): есть
/// «ongoing promise» — шаги после его исхода (`then`), иначе сразу; итог —
/// новое «ongoing promise»; не вышло (например, `then` бросил) — его нет (как Blink).
fn async_next<'s>(scope: &mut PinScope<'s, '_>, o: Local<'s, v8::Object>) -> Fallible<Local<'s, v8::Promise>> {
    let next = match ongoing(scope, o) {
        Some(ong) => reaction(scope, on_next_steps, o.into()).and_then(|f| ong.then2(scope, f, f).ok_or(Error::Thrown)),
        None => next_steps(scope, o),
    };
    replace_ongoing(scope, o, next)
}

/// Итог шага как новое «ongoing promise» итератора `o`; ошибка шага — его нет.
fn replace_ongoing<'s>(
    scope: &mut PinScope<'s, '_>,
    o: Local<'s, v8::Object>,
    next: Fallible<Local<'s, v8::Promise>>,
) -> Fallible<Local<'s, v8::Promise>> {
    let v = match &next {
        Ok(p) => (*p).into(),
        Err(_) => v8::undefined(scope).into(),
    };
    set_ongoing(scope, o, v)?;
    next
}

/// «nextSteps»: закончен — `{done: true}`; иначе следующий итог реализации
/// (`async_iter_next`) с реакциями «fulfillSteps»/«rejectSteps».
fn next_steps<'s>(scope: &mut PinScope<'s, '_>, o: Local<'s, v8::Object>) -> Fallible<Local<'s, v8::Promise>> {
    let (d, finished) = async_state(scope, o)?;
    if finished {
        let u = v8::undefined(scope).into();
        let r = iter_result(scope, u, true)?;
        return resolved(scope, r);
    }
    let pr = async_call(scope, o, d, None)?;
    let f = reaction(scope, on_fulfill, o.into())?;
    let r = reaction(scope, on_reject, o.into())?;
    pr.then2(scope, f, r).ok_or(Error::Thrown)
}

fn on_next_steps<'s>(
    scope: &mut PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
) -> Fallible<Option<Local<'s, v8::Value>>> {
    let o = data_iterator(&args)?;
    next_steps(scope, o).map(|p| Some(p.into()))
}

/// «fulfillSteps»: «ongoing promise» — null; `undefined` (конец итерации) —
/// закончен и `{done: true}`; иначе итог реализации как есть.
fn on_fulfill<'s>(
    scope: &mut PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
) -> Fallible<Option<Local<'s, v8::Value>>> {
    let o = data_iterator(&args)?;
    let u: Local<v8::Value> = v8::undefined(scope).into();
    set_ongoing(scope, o, u)?;
    let next = args.get(0);
    if !next.is_undefined() {
        return Ok(Some(next));
    }
    let (d, _) = async_state(scope, o)?;
    set_finished(scope, o, d)?;
    iter_result(scope, u, true).map(Some)
}

/// «rejectSteps»: «ongoing promise» — null, закончен, причина — дальше.
fn on_reject<'s>(
    scope: &mut PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
) -> Fallible<Option<Local<'s, v8::Value>>> {
    let o = data_iterator(&args)?;
    let u = v8::undefined(scope).into();
    set_ongoing(scope, o, u)?;
    let (d, _) = async_state(scope, o)?;
    set_finished(scope, o, d)?;
    scope.throw_exception(args.get(0));
    Err(Error::Thrown)
}

/// `%AsyncIteratorPrototype%`-метод `return` (WebIDL §3.7.10.2): «returnSteps»
/// после «ongoing promise» (или сразу), оно — новое «ongoing promise»; итог —
/// `{done: true, value}` после него.
fn async_return<'s>(
    scope: &mut PinScope<'s, '_>,
    o: Local<'s, v8::Object>,
    value: Local<'s, v8::Value>,
) -> Fallible<Local<'s, v8::Promise>> {
    let next = match ongoing(scope, o) {
        Some(ong) => {
            let data = v8::Array::new_with_elements(scope, &[o.into(), value]);
            reaction(scope, on_return_steps, data.into()).and_then(|f| ong.then2(scope, f, f).ok_or(Error::Thrown))
        }
        None => return_steps(scope, o, value),
    };
    let next = replace_ongoing(scope, o, next)?;
    // Не вышел последний `then` — «ongoing promise» остаётся (как Blink).
    let f = reaction(scope, on_return_fulfill, value)?;
    next.then(scope, f).ok_or(Error::Thrown)
}

/// «returnSteps»: закончен — `{done: true, value}`; иначе закончен и промис
/// реализации (`async_iter_return`).
fn return_steps<'s>(
    scope: &mut PinScope<'s, '_>,
    o: Local<'s, v8::Object>,
    value: Local<'s, v8::Value>,
) -> Fallible<Local<'s, v8::Promise>> {
    let (d, finished) = async_state(scope, o)?;
    if finished {
        let r = iter_result(scope, value, true)?;
        return resolved(scope, r);
    }
    set_finished(scope, o, d)?;
    async_call(scope, o, d, Some(value))
}

fn on_return_steps<'s>(
    scope: &mut PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
) -> Fallible<Option<Local<'s, v8::Value>>> {
    let bad = || Error::Error("untra internal error: reaction data".into());
    let a = Local::<v8::Array>::try_from(args.data()).map_err(|_| bad())?;
    let o = a.get_index(scope, 0).and_then(|v| Local::<v8::Object>::try_from(v).ok()).ok_or_else(bad)?;
    let value = a.get_index(scope, 1).ok_or_else(bad)?;
    return_steps(scope, o, value).map(|p| Some(p.into()))
}

/// «fulfillSteps» `return`: `{done: true, value}` (исход реализации не нужен).
fn on_return_fulfill<'s>(
    scope: &mut PinScope<'s, '_>,
    args: v8::FunctionCallbackArguments<'s>,
) -> Fallible<Option<Local<'s, v8::Value>>> {
    iter_result(scope, args.data(), true).map(Some)
}

/// Шаг реализации (`ASYNC`) итератора `o` интерфейса `d`: промис реализации;
/// ошибка реализации — отклонённый промис (прерывание — наружу).
fn async_call<'s>(
    scope: &mut PinScope<'s, '_>,
    o: Local<'s, v8::Object>,
    d: &'static Iface,
    ret: Option<Local<'s, v8::Value>>,
) -> Fallible<Local<'s, v8::Promise>> {
    let i = d.iter_proto.and_then(|p| p.imp).ok_or_else(conv::illegal_invocation)?;
    let target = glue::cached(scope, o, ITER_TARGET)
        .and_then(|t| Local::<v8::Object>::try_from(t).ok())
        .ok_or_else(conv::illegal_invocation)?;
    let source = glue::cached(scope, o, ITER_SOURCE).unwrap_or_else(|| v8::undefined(scope).into());
    let imp = ASYNC.get().expect("итерация до install");
    match rejecting(scope, |s| imp(i)(s, target, source, ret))? {
        Ok(v) => Local::<v8::Promise>::try_from(v)
            .map_err(|_| Error::Error("untra internal error: iteration step is not a promise".into())),
        Err(e) => {
            let r = v8::PromiseResolver::new(scope).ok_or(Error::Thrown)?;
            r.reject(scope, e);
            Ok(r.get_promise(scope))
        }
    }
}

/// WebIDL «CreateIterResultObject» шага асинхронной итерации значений:
/// `{done: false, value}` (исполнение промиса `async_iter_next`; конец итерации —
/// `undefined`).
pub fn async_iter_value<'s>(cx: &mut untra_js::Scope<'s, '_>, value: untra_js::JsValue<'s>) -> Fallible<untra_js::JsValue<'s>> {
    let scope = glue::pin(cx);
    iter_result(scope, glue::value_local(value), false).map(glue::js_value)
}

/// Итог шага асинхронной итерации пар вида `kind` (Blink `MakeIterationResult`):
/// значение — ключ, значение или массив `[key, value]`.
pub fn async_iter_pair<'s>(
    cx: &mut untra_js::Scope<'s, '_>,
    kind: IterKind,
    key: untra_js::JsValue<'s>,
    value: untra_js::JsValue<'s>,
) -> Fallible<untra_js::JsValue<'s>> {
    let scope = glue::pin(cx);
    let (k, v) = (glue::value_local(key), glue::value_local(value));
    let item: Local<v8::Value> = match kind {
        IterKind::KeyValue => v8::Array::new_with_elements(scope, &[k, v]).into(),
        IterKind::Key => k,
        IterKind::Value => v,
    };
    iter_result(scope, item, false).map(glue::js_value)
}

/// WebIDL §3.7.9.3 `forEach` (колбэк проверен в `stub_call`); пары — по одной из
/// текущего списка (добавленные во время обхода видны), вызов `(value, key, this)`
/// с `thisArg`; исключение колбэка — наружу.
fn for_each<'s>(
    scope: &mut PinScope<'s, '_>,
    cb: Local<'s, v8::Function>,
    args: &v8::FunctionCallbackArguments<'s>,
    imp_no: u16,
) -> Fallible<()> {
    let this_arg = args.get(1);
    let target = args.this();
    let imp = ITER.get().expect("итерация до install");
    let mut i = 0u32;
    while let Some((k, v)) = imp(imp_no)(scope, target, i)? {
        cb.call(scope, this_arg, &[v, k, target.into()]).ok_or(Error::Thrown)?;
        i += 1;
    }
    Ok(())
}

#[cfg(any(test, lenient_this))]
impl This {
    /// Получатель, не реализующий интерфейс, даёт `undefined` (`[LegacyLenientThis]`).
    const fn lenient(self) -> bool {
        matches!(self, This::Lenient)
    }
}

#[cfg(test)]
mod tables {
    use super::*;

    #[test]
    fn lenient_this_variant() {
        assert!(This::Lenient.lenient());
        assert!(!This::V8.lenient());
    }

    /// Таблицы генератора согласованы: номер интерфейса — его место, имена строго
    /// по возрастанию, `find` находит каждую строку по `IFACE_INDEX` и не находит
    /// чужих имён, родитель, отрезки и условия (`CONDS`) — в границах, теги HTML
    /// отсортированы (`html_element_interface`), глобальные интерфейсы видов — в таблицах.
    #[test]
    fn tables_are_consistent() {
        let ifaces = &crate::IFACES;
        // `inherits` по номерам обхода — то же, что обход цепочки родителей.
        for a in ifaces {
            for b in ifaces {
                let mut cur = Some(a);
                let mut chain = false;
                while let Some(d) = cur {
                    chain |= d.index == b.index;
                    cur = parent_of(d);
                }
                assert_eq!(inherits(a.name(), b.index), chain, "{} ⊂ {}", a.name(), b.name());
            }
        }
        for (i, d) in ifaces.iter().enumerate() {
            assert_eq!(d.index as usize, i, "{}: номер не равен месту", d.name());
            if let Some(p) = d.parent {
                assert!((p as usize) < ifaces.len(), "{}: родитель вне таблицы", d.name());
            }
            for (sp, len) in [
                (d.members, crate::MEMBERS.len()),
                (d.unscopables, crate::NAMES.len()),
                (d.values, crate::VALUES.len()),
            ] {
                assert!(sp.0 <= sp.1 && sp.1 as usize <= len, "{}: отрезок {sp:?} вне таблицы", d.name());
            }
        }
        for w in ifaces.windows(2) {
            assert!(w[0].name() < w[1].name(), "IFACES не по имени: {} ≥ {}", w[0].name(), w[1].name());
        }
        let tags = [&crate::HTML_TAGS[..], &crate::SVG_TAGS[..], &crate::MATHML_TAGS[..]];
        for w in tags.iter().flat_map(|t| t.windows(2)) {
            assert!(w[0].0.get() < w[1].0.get(), "таблица тегов не по имени: {}", w[1].0.get());
        }
        let conds = crate::MEMBERS.iter().map(|m| m.cond);
        let conds = conds.chain(crate::GLOBALS.iter().map(|g| g.1)).chain(tags.iter().flat_map(|t| t.iter().map(|x| x.2)));
        for c in conds {
            let last = c.id.max(c.touch).max(c.gpc);
            assert!(usize::from(last) < crate::CONDS.len(), "условие {last} вне CONDS");
        }
        for g in crate::GLOBAL_IFACES.iter().flatten() {
            assert!(find(g.get()).is_some(), "{}: глобальный интерфейс без таблиц", g.get());
        }
        let index = &crate::IFACE_INDEX;
        assert!(index.len().is_power_of_two() && index.len() >= 2 * ifaces.len(), "IFACE_INDEX: размер");
        assert_eq!(index.iter().filter(|k| **k != 0).count(), ifaces.len(), "IFACE_INDEX: число записей");
        for d in ifaces {
            assert!(find(d.name()).is_some_and(|f| std::ptr::eq(f, d)), "{}: find", d.name());
            for miss in [format!("{}X", d.name()), d.name()[1..].to_string()] {
                assert!(find(&miss).is_none_or(|f| f.name() == miss), "{miss}: find чужого имени");
            }
        }
    }
}
