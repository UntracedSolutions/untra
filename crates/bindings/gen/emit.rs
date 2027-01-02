//! Выдача `bindings.rs`: трейты реализованных членов, их колбэки, таблицы формы
//! всех интерфейсов (`crate::shape`) и клей установки.

use super::idl::{Arg, DefKind, DefVal, Ext, ExtVal, MemberKind, Special, Type};
use super::model::{Cond, Group, Iface, Mem, Model};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;

/// Пул строк таблиц (`STR_POOL`) и общий массив списков строк (`NAMES`): таблицы
/// держат `shape::S` (смещение и длина в пуле) и `shape::Span` (отрезок массива)
/// вместо `&'static str` и срезов — чистые данные без перемещений.
#[derive(Default)]
struct Pool {
    text: String,
    /// Строка → смещение в `text`: равные строки — одно место.
    at: HashMap<String, u32>,
    /// Выражения `shape::S` массива `NAMES`.
    names: Vec<String>,
    /// Самая длинная строка пула.
    max_len: usize,
}

/// Граница кодирования `shape::S` (`S_LEN_BITS` = 10): длина < 2^10, смещение < 2^22.
const S_MAX_LEN: usize = 1 << 10;
const S_MAX_OFF: usize = 1 << 22;

/// Правило отражения атрибута без `[Reflect]` в IDL Blink (`reflect_as` манифеста):
/// HTML «reflect» с тем, чего IDL Blink не выражает (Blink пишет такие атрибуты
/// руками): значения по умолчанию, ограничения чисел, ключевые слова.
#[derive(Clone, Debug, Default)]
pub struct ReflectRule {
    /// Перечисляемый («limited to only known values»): ключевые слова и значения по
    /// умолчанию для отсутствующего, недопустимого и пустого (как `[ReflectOnly]`,
    /// `[ReflectMissing]`, `[ReflectInvalid]`, `[ReflectEmpty]`).
    pub keywords: Option<Vec<String>>,
    pub missing: Option<String>,
    pub invalid: Option<String>,
    pub empty: Option<String>,
    /// Значение по умолчанию числа.
    pub default: Option<f64>,
    /// `non-negative` (`long`), `positive` (`unsigned long`, `double`),
    /// `positive-fallback` (`unsigned long`).
    pub limit: Option<String>,
    /// «clamped to the range» (`unsigned long`).
    pub clamp: Option<(u32, u32)>,
    /// Запись `long` не меньше (`not_below`) или не больше (`not_above`) значения
    /// другого атрибута содержимого с тем же правилом (Blink: `maxLength`/`minLength`).
    pub not_below: Option<String>,
    pub not_above: Option<String>,
    /// Имя атрибута содержимого, если оно не имя IDL в нижнем регистре (Blink
    /// `html_names::k…Attr`: `ariaControlsElements` — `aria-controls`).
    pub content: Option<String>,
}

/// Вид строки IDL.
#[derive(Clone, Copy, Debug)]
pub enum StrKind {
    /// `DOMString`, `USVString` (и объединение, где после отбора остался один строковый член).
    Plain,
    /// `ByteString`.
    Byte,
    /// `[LegacyNullToEmptyString] DOMString`.
    NullEmpty,
    /// Строка в объединении с типами Trusted Types из среза (`(DOMString or TrustedHTML)`):
    /// объект такого типа — его строка (Blink `TrustedTypesCheckFor…` без CSP
    /// `require-trusted-types-for`), иное — строка как у `Plain`/`NullEmpty`. Маска
    /// [`TRUSTED`] и `[LegacyNullToEmptyString]`.
    Trusted(u8, bool),
}

/// Интерфейсы Trusted Types: бит маски [`StrKind::Trusted`] — номер в списке.
const TRUSTED: [&str; 3] = ["TrustedHTML", "TrustedScript", "TrustedScriptURL"];

#[derive(Clone, Debug)]
pub enum Ty {
    Str(StrKind),
    Bool,
    Undefined,
    /// Целое: тип Rust и режим (`conv::INT`, `ENFORCE_RANGE`, `CLAMP`).
    Int(&'static str, u8),
    /// `float`/`double`: тип Rust и «ограниченный» (не `unrestricted`).
    Float(&'static str, bool),
    Any,
    Object,
    /// Интерфейс или колбэк-интерфейс.
    Named(String),
    /// Функция-колбэк; `true` — с `[LegacyTreatNonObjectAsNull]`.
    Callback(bool),
    /// Объединение (WebIDL §3.2.24) — сгенерированное перечисление Rust.
    Union(Union),
    /// Словарь (WebIDL §3.2.17) — сгенерированная структура Rust.
    Dict(String),
    Enum(String),
    /// `sequence<T>` (`false`) и `FrozenArray<T>` (`true`).
    Seq(Box<Ty>, bool),
    Promise(Box<Ty>),
    Nullable(Box<Ty>),
    /// Буферный тип (WebIDL §3.2.25–§3.2.27): запись в IDL (`ArrayBufferView`,
    /// `Uint8Array`, `(ArrayBuffer or ArrayBufferView)`), `[AllowShared]` и
    /// `[PassAsSpan]` (Blink: свой путь преобразования и свои тексты ошибок).
    Buffer(String, bool, bool),
    /// `record<K, V>` (WebIDL §3.2.23): ключ — строковый тип.
    Record(Box<Ty>, Box<Ty>),
    Unsupported(String),
}

/// Объединение: имя перечисления Rust (имена членов по алфавиту через `Or`,
/// как `V8Union…` Blink), запись в IDL (текст ошибки) и члены — вариант и тип —
/// в порядке имён.
#[derive(Clone, Debug)]
pub struct Union {
    pub name: String,
    pub idl: String,
    pub members: Vec<(String, Ty)>,
}

/// Целые типы IDL → Rust.
const INTS: &[(&str, &str)] = &[
    ("byte", "i8"),
    ("octet", "u8"),
    ("short", "i16"),
    ("unsigned short", "u16"),
    ("long", "i32"),
    ("unsigned long", "u32"),
    ("long long", "i64"),
    ("unsigned long long", "u64"),
];

/// WebIDL §3.14 (`DOMException`): интерфейс, названный спецификацией по имени —
/// `[[Prototype]]` прототипа `%Error.prototype%` (§3.14.1) и исключения платформы
/// (§3.14.3, построитель ядра `glue::set_exception_hook`).
const EXCEPTION: &str = "DOMException";

/// HTML §2.6.2.1 (`HTMLAllCollection`): объекты интерфейса, названного спецификацией
/// по имени, имеют [[IsHTMLDDA]] (`typeof` — `"undefined"`): шаблон экземпляра
/// помечает `glue::mark_as_undetectable`.
const HTML_DDA: &str = "HTMLAllCollection";

/// HTML §7.2.4 (`Location`): объект и прототип интерфейса, названного спецификацией
/// по имени, — с неизменяемым [[Prototype]] (#location-setprototypeof; Blink —
/// `SetImmutableProto` шаблонов экземпляра и прототипа).
const LOCATION: &str = "Location";

fn nullable(t: Ty, q: bool) -> Ty {
    if q { Ty::Nullable(Box::new(t)) } else { t }
}

/// `T?` без двойного `?`.
fn nullable_ty(t: Ty, q: bool) -> Ty {
    match t {
        Ty::Nullable(_) => t,
        t => nullable(t, q),
    }
}

/// Тип в записи IDL (тексты ошибок Chrome): `(AddEventListenerOptions or boolean)`.
fn idl_text(t: &Type) -> String {
    let base = if t.name == "or" {
        format!("({})", t.args.iter().map(idl_text).collect::<Vec<_>>().join(" or "))
    } else if t.args.is_empty() {
        t.name.clone()
    } else {
        format!("{}<{}>", t.name, t.args.iter().map(idl_text).collect::<Vec<_>>().join(", "))
    };
    if t.nullable { format!("{base}?") } else { base }
}

/// Запись объединения в тексте ошибки, как у Blink (Chrome 157: `select.add(5)` —
/// `(HTMLOptGroupElement or HTMLOptionElement)`, `new Headers(5)` —
/// `(record<ByteString, ByteString> or sequence<sequence<ByteString>>)`): члены
/// плоские (`typedef` и вложенные объединения раскрыты), по имени; `[AllowShared]`
/// члена — перед ним (`([AllowShared] ArrayBuffer or [AllowShared] ArrayBufferView)`).
fn union_text(members: &[Type]) -> String {
    let mut v: Vec<(String, String)> = members
        .iter()
        .map(|m| {
            let t = idl_text(m);
            let shown = if m.ext.has("AllowShared") { format!("[AllowShared] {t}") } else { t.clone() };
            (t, shown)
        })
        .collect();
    v.sort();
    format!("({})", v.into_iter().map(|(_, s)| s).collect::<Vec<_>>().join(" or "))
}

/// Исход члена-заглушки.
#[derive(Clone, Copy)]
enum Ret {
    Value,
    /// `Promise<T>`.
    Promise,
    /// Операция `Promise<T>`, перегруженная в IDL.
    OverloadedPromise,
}

/// Выбранная перегрузка операции: исход, аргументы, `[RaisesException]`.
type OpPlan = (Ty, Vec<(Arg, Ty)>, bool);

/// Геттер коллекции (WebIDL §3.9): метод трейта и тип значения из IDL.
#[derive(Clone, Debug)]
struct Getter {
    /// Метод трейта: операция-геттер из `members` (`item`, `named_item`) или, у
    /// безымянного геттера, `indexed_get`/`named_get`.
    method: String,
    ty: Ty,
    /// Безымянный геттер: метод трейта возвращает `Option<T>`.
    anonymous: bool,
    /// `[RaisesException]` (или `raises` манифеста у операции): метод трейта —
    /// `Fallible<…>`, ошибка — с префиксом чтения именованного/индексного свойства.
    raises: bool,
    /// Интерфейс, в трейте которого метод: сам или предок.
    owner: String,
    /// `[NotEnumerable]` у геттера: у именованного — имена не перечисляются.
    not_enumerable: bool,
}

/// Сеттер или удалитель коллекции (WebIDL §3.9.2–§3.9.4): метод трейта —
/// операция из `members` или, у безымянной, `indexed_set`/`named_set`/`named_delete`.
#[derive(Clone, Debug)]
struct NamedOp {
    method: String,
    /// Сеттер — тип значения; удалитель — тип исхода (`undefined` или `boolean`).
    ty: Ty,
    raises: bool,
    anonymous: bool,
    /// `[CEReactions]`: тело перехватчика — в области реакций.
    ce: bool,
    /// Интерфейс, в трейте которого метод: сам или предок.
    owner: String,
}

/// Коллекция реализованного интерфейса («legacy platform object», WebIDL §3.9):
/// перехватчики ядра (`glue::collection`) с телом по геттерам из IDL.
#[derive(Clone, Debug)]
struct CollPlan {
    indexed: Option<Getter>,
    named: Option<Getter>,
    indexed_setter: Option<NamedOp>,
    setter: Option<NamedOp>,
    deleter: Option<NamedOp>,
    /// Интерфейс ближайшего `length` (при индексном геттере).
    length_owner: Option<String>,
    /// Этот `length` — `long` (`HTMLFormElement`), а не `unsigned long`.
    length_signed: bool,
    /// Нет `[LegacyUnenumerableNamedProperties]`.
    enumerable: bool,
    /// `[LegacyOverrideBuiltIns]`.
    override_builtins: bool,
    /// Объект именованных свойств глобального (WebIDL §3.7.4, `WindowProperties`):
    /// перехватчики — на шаблоне прототипа, имена — от глобального объекта realm.
    props_object: bool,
    /// Коллекция глобального или его объекта именованных свойств: у методов трейта
    /// тела по умолчанию (свойств нет — `None`, имён нет); у `Window` их
    /// замещает `untra-dom`.
    defaults: bool,
}

/// Значение атрибута, запомненное на обёртке получателя под закрытым символом V8
/// `I.member` (Blink bind_gen `make_return_value_cache_return_early`/
/// `make_return_value_cache_update_value`: `V8PrivateProperty` получателя). Без
/// расширенного атрибута — значение реализации при каждом чтении, как у Blink.
#[derive(Clone, Debug)]
enum Keep {
    /// `[SaveSameObject]`: первое значение (кроме `undefined`) — навсегда.
    Same,
    /// `[CachedAttribute=P]`: запомненное, пока предикат реализации `P` (метод
    /// трейта `snake(P)`) — `false`; иначе значение реализации запоминается заново.
    Dirty(String),
}

#[derive(Clone, Debug)]
enum Implemented {
    Attr {
        name: String,
        ty: Ty,
        readonly: bool,
        raises_get: bool,
        raises_set: bool,
        /// `[LegacyLenientThis]`: чужой получатель — `undefined` без ошибки.
        lenient: bool,
        /// `optional` манифеста: геттер — `Option<T>`, `None` — поведение заглушки.
        optional: bool,
        /// `pending` манифеста (атрибут `Promise<T>`): геттер реализации возвращает
        /// свой промис (`untra_js::JsPromise`, в том числе ожидающий).
        pending: bool,
        /// `[CheckSecurity=ReturnValue]`: недоступный вызывающему исход — `null`.
        check: bool,
        /// `[CachedAccessor]`: путь константы имени ключа — `kWindowProxy` —
        /// `glue::CACHED_WINDOW_PROXY` (значение пишет js-core), `kWindowDocument` —
        /// `shape::CACHED_WINDOW_DOCUMENT` (пишет untra-page). Прочие виды — ошибка.
        cached: Option<&'static str>,
        /// Значение на обёртке получателя (`[SaveSameObject]`, `[CachedAttribute]`).
        keep: Option<Keep>,
        /// Сеттер проверяет число аргументов (`Emitter::setter_requires_arg`).
        set_required: bool,
        /// Статический атрибут: метод трейта без `this`.
        is_static: bool,
    },
    Op {
        name: String,
        args: Vec<(Arg, Ty)>,
        ret: Ty,
        raises: bool,
        /// `pending` манифеста: `Promise<T>` исполняет реализация позже —
        /// метод трейта возвращает `untra_js::JsPromise` (ошибка — отклонённый).
        pending: bool,
        /// Статическая операция: метод трейта без `this`.
        is_static: bool,
        /// Метод трейта: `snake_case` имени, у статической при реализованной обычной
        /// с тем же именем — с приставкой `static_`.
        method: String,
        /// `[CheckSecurity=ReturnValue]`: недоступный вызывающему исход — `null`.
        check: bool,
    },
    Ctor {
        args: Vec<(Arg, Ty)>,
    },
    /// Атрибут `ObservableArray<T>` (WebIDL §3.10.24; Blink `ObservableArrayExoticObject`):
    /// геттер — один прокси массива на получателя (`observable::create`), сеттер —
    /// `sequence<T>` с заменой списка; список-основа — у реализации (`{name}_len`,
    /// `_item`, `_set`, `_pop`), `T` — интерфейс среза.
    Observable {
        name: String,
        elem: String,
    },
    /// Конструктор из `overloads` манифеста: все перегрузки, у каждой свой
    /// метод трейта (`constructor`, `constructor_2`, …); выбор — WebIDL §3.6.
    CtorOverloads {
        list: Vec<Overload>,
        required: usize,
        maxarg: usize,
        pick: Vec<(usize, String)>,
    },
    /// `[LegacyFactoryFunction=name(args)]` (элемент манифеста `factory name`):
    /// метод трейта `factory_{name}`, колбэк — функция на глобальном объекте.
    Factory {
        name: String,
        args: Vec<(Arg, Ty)>,
    },
    /// Операция из `overloads` манифеста: все перегрузки, у каждой свой метод
    /// трейта; выбор — разрешение перегрузок WebIDL §3.6.
    Overloads {
        name: String,
        list: Vec<Overload>,
        /// Наименьшее число обязательных аргументов перегрузок (текст Chrome).
        required: usize,
        /// Наибольшая длина списка типов («maxarg» §3.6).
        maxarg: usize,
        /// Число аргументов («argcount») → выражение номера перегрузки в `list`;
        /// числа без записей — `Overload resolution failed.`
        pick: Vec<(usize, String)>,
        /// `pending` манифеста (исход перегрузок — `Promise<T>`): метод трейта
        /// возвращает промис реализации.
        pending: bool,
        /// Статическая операция (и операция пространства имён): без получателя.
        is_static: bool,
    },
    /// `toString` от `stringifier` (WebIDL §3.7.8 «stringifier»): `via` — метод
    /// трейта атрибута или операции-stringifier из `members`, `None` — свой метод
    /// `to_string` (безымянный `stringifier;`).
    Stringifier {
        via: Option<String>,
        ty: Ty,
        raises: bool,
    },
}

/// Перегрузка операции из `overloads`: метод трейта (первая — имя операции,
/// `k`-я по порядку IDL — с суффиксом `_k`), аргументы, исход, `[RaisesException]`.
#[derive(Clone, Debug)]
struct Overload {
    method: String,
    args: Vec<(Arg, Ty)>,
    ret: Ty,
    raises: bool,
}

/// Член-stringifier интерфейса (WebIDL §2.5.5): атрибут, операция или `stringifier;`.
fn stringifier_of(i: &Iface) -> Option<&Mem> {
    i.members.iter().find(|m| match &m.m.kind {
        MemberKind::Attr { stringifier, .. } => *stringifier,
        MemberKind::Op { specials, .. } => specials.iter().any(|s| matches!(s, Special::Stringifier)),
        MemberKind::Stringifier => true,
        _ => false,
    })
}
/// Таблица тегов пространства: (локальное имя, интерфейс JS, условие); запасной интерфейс.
type TagTable = (Vec<(String, String, Cond)>, String);


pub struct Gen<'a> {
    pub m: &'a Model,
    pub slice: &'a BTreeMap<String, BTreeSet<String>>,
    /// Интерфейсы среза с `eager = true` в манифесте (ADR 018 п. 7).
    eager: &'a BTreeSet<String>,
    /// Интерфейсы среза с `event_handlers = true`: все их атрибуты-обработчики
    /// событий реализованы двумя методами трейта.
    handlers: &'a BTreeSet<String>,
    /// Интерфейсы среза с `polymorphic = true`: реализуют несколько типов Rust
    /// (`EventTarget` — узлы и окно), значение — `untra_js::AnyGc`.
    poly: &'a BTreeSet<String>,
    /// `instance_values` манифеста: собственные свойства экземпляра вне IDL
    /// (интерфейс → `(ключ, выражение Rust для `shape::Value`)`).
    values: BTreeMap<String, Vec<(String, String)>>,
    /// `optional` манифеста: интерфейс → атрибуты, значения которых может не быть
    /// (нет источника): геттер реализации — `Option<T>`, `None` — поведение заглушки.
    optional: BTreeMap<String, BTreeSet<String>>,
    /// `pending` манифеста: интерфейс → операции `Promise<T>`, которые реализация
    /// исполняет позже (задачей цикла).
    pending: BTreeMap<String, BTreeSet<String>>,
    /// `frozen_same` манифеста: интерфейс → атрибуты `FrozenArray<T>`, массив которых
    /// реализация держит одним объектом всё время жизни получателя.
    frozen_same: BTreeMap<String, BTreeSet<String>>,
    /// `raises` манифеста: операции, которые бросают по спецификации, а в IDL Blink
    /// без `[RaisesException]` (бросают через `[CallWith=Isolate]`): `Fallible`.
    raises: BTreeMap<String, BTreeSet<String>>,
    /// `null_ret` манифеста: операции и readonly-атрибуты с исходом необнуляемого типа,
    /// который Blink отдаёт `nullptr` (V8 — `null`): метод трейта — `Option<T>`.
    null_ret: BTreeMap<String, BTreeSet<String>>,
    /// `overloads` манифеста: операции, у которых реализованы все перегрузки
    /// (разрешение перегрузок WebIDL §3.6), а не первая поддержанная.
    overloads: BTreeMap<String, BTreeSet<String>>,
    /// Имена атрибутов-обработчиков (`HANDLER_NAMES`): номер — данные колбэка.
    handler_names: Vec<String>,
    /// Колбэки обработчиков событий интерфейса: (геттер, сеттер).
    hslots: BTreeMap<String, (u16, u16)>,
    order: Vec<String>,
    out: String,
    stubs: Vec<String>,
    /// Колбэки реализованных членов: имя и «с данными шаблона».
    impls: Vec<(String, bool)>,
    /// Реализованные геттеры `[CachedAccessor]`: номер в `impls` → константа ключа
    /// `untra_js_core::glue` (`glue::function_template_with_cache`).
    cached_impls: BTreeMap<usize, &'static str>,
    /// Ключи `[CachedAccessor]` → интерфейсы с такими членами: `install` регистрирует
    /// их до первого контекста (члены групп окна ставятся на глобальный объект после
    /// него, ADR 118).
    cached_keys: BTreeMap<&'static str, BTreeSet<String>>,
    /// Коллекции реализованных интерфейсов (WebIDL §3.9).
    colls: BTreeMap<String, CollPlan>,
    /// Установщики перехватчиков коллекций: тип тела по номеру.
    coll_impls: Vec<String>,
    /// Тело `legacycaller` `HTMLAllCollection` (HTML: операция `item`, как
    /// `ItemOperationCallback` Blink) — колбэк реализации или заглушки.
    /// `true` — тело обобщено по `DomTypes` (реализованная `item`).
    dda_call: Option<(String, bool)>,
    /// Интерфейсы, номер которых нужен клею (`crate::iface_no`).
    iface_used: std::cell::RefCell<BTreeSet<String>>,
    /// `polymorphic`-интерфейсы среди исходов: [`Self::emit_poly_to_js`].
    poly_used: RefCell<BTreeSet<String>>,
    /// `iterable = true` манифеста: итерация реализована (`iter_pair`/`iter_value`).
    iters: BTreeSet<String>,
    /// Функции пар реализованной итерации по номеру (`shape::IterFn`).
    iter_impls: Vec<String>,
    /// Реализованные `async iterable` (`iterable = true`): план по интерфейсу.
    asyncs: BTreeMap<String, AsyncPlan>,
    /// Шаги реализованной асинхронной итерации по номеру (`shape::AsyncFn`).
    async_impls: Vec<String>,
    /// `reflect = true` манифеста: отражённые атрибуты (`[Reflect]`) интерфейса
    /// реализует генератор через хук `ContentAttributes` (ADR 026).
    reflect: BTreeSet<String>,
    /// `reflect_as` манифеста: интерфейс → атрибут без `[Reflect]` → правило.
    reflect_as: BTreeMap<String, BTreeMap<String, ReflectRule>>,
    /// `collection = true` манифеста: специальные операции интерфейса (коллекция
    /// WebIDL §3.9) реализованы; без ключа перехватчиков нет, как у заглушки.
    colls_on: BTreeSet<String>,
    /// Отражённые атрибуты интерфейса (без перечисленных в `members`).
    rplans: BTreeMap<String, Vec<Reflect>>,
    /// Границы строк членов окна (`rows`): конец безусловных, атрибутов и констант
    /// групп контекста, групп контекста, атрибутов и констант групп признаков, всех.
    window_bounds: Option<([usize; 5], Vec<bool>)>,
    /// Строки таблицы `REFLECTED` (выражения `crate::reflect::Reflected`).
    reflected: Vec<String>,
    /// (интерфейс, атрибут) → номер в `REFLECTED` (данные колбэков).
    reflect_ids: BTreeMap<(String, String), u32>,
    /// Колбэки отражённых атрибутов интерфейса: (геттер, сеттер).
    rslots: BTreeMap<String, (u16, Option<u16>)>,
    /// Таблицы тегов по пространствам (`HTML`, `SVG`, `MathML`; ADR 028): локальное имя,
    /// интерфейс JS, условие тега; запасной интерфейс JS.
    tags: BTreeMap<String, TagTable>,
    /// Пул строк и списков таблиц (`STR_POOL`, `NAMES`).
    pool: RefCell<Pool>,
    /// Маски условий по глобальным (`CONDS`): номер — в порядке первого появления.
    conds: RefCell<Vec<u128>>,
}

/// Отражённый атрибут (HTML «reflect», `[Reflect]` Blink): имя IDL, имя атрибута
/// содержимого, вид (`crate::reflect::Kind`), только для чтения.
#[derive(Clone, Debug)]
struct Reflect {
    name: String,
    content: String,
    kind: String,
    readonly: bool,
    /// Сеттер проверяет число аргументов (`Emitter::setter_requires_arg`).
    set_required: bool,
    /// Значение — элементы (`Element?`, `FrozenArray<Element>?`): колбэки интерфейса
    /// идут через `reflect::get_el`/`convert_el`/`apply_el` с `D::Element`.
    element: bool,
}

/// Строки таблицы членов, вид итератора `%Array.prototype%`, `[Unscopable]`,
/// объект-итератор.
type Rows = (Vec<Row>, u8, Vec<String>, Option<IterSpec>);

/// Объект-итератор интерфейса (как Blink): `[[Prototype]]` его прототипа — интринсик
/// `parent`; асинхронный — с `return` при `[HasAsyncIteratorReturnAlgorithm]`.
struct IterSpec {
    parent: &'static str,
    is_async: bool,
    ret: bool,
}

/// Реализованный `async iterable<…>(…)` (WebIDL §3.7.10): пары ли, аргументы
/// `values`/`entries`/`keys`, `[HasAsyncIteratorReturnAlgorithm]`.
#[derive(Clone)]
struct AsyncPlan {
    pair: bool,
    args: Vec<(Arg, Ty)>,
    ret: bool,
}

fn snake(s: &str) -> String {
    let mut out = String::new();
    let chars: Vec<char> = s.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        if c.is_ascii_uppercase() {
            let prev_lower = i > 0 && !chars[i - 1].is_ascii_uppercase();
            let next_lower = chars.get(i + 1).is_some_and(|n| n.is_ascii_lowercase());
            if i > 0 && chars[i - 1] != '_' && (prev_lower || next_lower) {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(*c);
        }
    }
    ident(out)
}

/// Ключевые слова Rust (строгие, резервные, слабые с ролью ключевого слова в
/// выражениях) в нижнем регистре: такое имя из IDL — с суффиксом `_`.
const RUST_KEYWORDS: &[&str] = &[
    "abstract", "as", "async", "await", "become", "box", "break", "const", "continue", "crate", "do", "dyn",
    "else", "enum", "extern", "false", "final", "fn", "for", "gen", "if", "impl", "in", "let", "loop", "macro",
    "match", "mod", "move", "mut", "override", "priv", "pub", "ref", "return", "self", "static", "struct",
    "super", "trait", "true", "try", "type", "typeof", "union", "unsafe", "unsized", "use", "virtual", "where",
    "while", "yield",
];

/// Токены, запрещённые в клее (`./x lint` (д)): копия `GLUE_BANNED` из
/// `harness/src/tiers.rs` — сверять при его изменении. Сгенерированный код
/// проверяется тем же линтом, поэтому имя из IDL, совпавшее с таким токеном
/// (`set_data` у атрибута `data`, `get_data` у операции `getData`), — с суффиксом `_`.
const GLUE_BANNED: &[&str] = &[
    "ContextOptions", "microtask_queue", "MicrotaskQueue", "Global", "Weak", "ReturnValue", "Isolate",
    "OwnedIsolate", "cppgc", "TracedReference", "External", "set_data", "get_data", "set_slot", "get_slot",
    "get_slot_mut", "clear_all_slots", "remove_slot", "set_accessor", "set_accessor_with_configuration",
    "set_accessor_with_setter", "set_lazy_data_property", "set_lazy_data_property_with_data",
    "set_named_property_handler", "set_indexed_property_handler", "set_call_as_function_handler",
    "set_aligned_pointer_in_internal_field", "set_aligned_pointer_in_embedder_data", "set_embedder_data",
    "get_cpp_heap", "set_default_context", "add_context", "add_isolate_data", "add_context_data", "create_blob",
    "get_isolate_data_from_snapshot_once", "get_context_data_from_snapshot_once",
];

/// Идентификатор Rust из имени IDL: ключевое слово Rust или токен, запрещённый
/// в клее, — с суффиксом `_` (`type_`, `where_`, `set_data_`, `Global_`).
fn ident(s: String) -> String {
    if RUST_KEYWORDS.contains(&s.as_str()) || GLUE_BANNED.contains(&s.as_str()) {
        s + "_"
    } else {
        s
    }
}

/// Имя сеттера атрибута в трейте: `set_` и имя геттера без суффикса `_`, по [`ident`].
fn setter_name(name: &str) -> String {
    ident(format!("set_{}", snake(name).trim_end_matches('_')))
}

fn header(sc: &str) -> String {
    format!(
        "({sc}: &mut untra_js_core::v8::PinScope<'s, '_>, args: untra_js_core::v8::FunctionCallbackArguments<'s>) -> untra_js::Fallible<Option<untra_js_core::v8::Local<'s, untra_js_core::v8::Value>>>"
    )
}

/// Бит данных колбэка обработчика события: атрибут с `[LegacyLenientThis]`.
const LENIENT: u32 = 1 << 31;

/// Начало тела колбэка атрибута `[LegacyLenientThis]` интерфейса `n`: получатель
/// не реализует интерфейс — `undefined` (у такого члена нет `Signature`).
fn lenient_this(n: &str) -> String {
    format!("        if {} {{ return Ok(None); }}\n", lenient_cond(n))
}

/// Порог clippy `large_enum_variant` (`enum-variant-size-threshold`): разница
/// размеров самого большого и следующего варианта, байт.
const LARGE_VARIANT: usize = 200;

/// Условие «получатель не реализует интерфейс `n`».
fn lenient_cond(n: &str) -> String {
    format!("!crate::shape::implements(scope, \"{n}\", args.this())?")
}

/// Заголовок колбэка с данными шаблона (`glue::function_template_with_data`).
fn header_data(sc: &str) -> String {
    format!(
        "({sc}: &mut untra_js_core::v8::PinScope<'s, '_>, args: untra_js_core::v8::FunctionCallbackArguments<'s>, id: u32) -> untra_js::Fallible<Option<untra_js_core::v8::Local<'s, untra_js_core::v8::Value>>>"
    )
}

/// Хуки `[CEReactions]` в `DomTypes` (HTML «custom element reactions stack»).
const CE_REACTIONS: &str = "    /// Вход в член с `[CEReactions]` (Blink `CEReactionsScope`): новая очередь
    /// элементов на стеке реакций. Зовётся до проверки получателя и аргументов.
    /// По умолчанию — ничего.
    fn ce_push(cx: &mut untra_js::Scope<'_, '_>) {
        let _ = cx;
    }
    /// Выход из члена с `[CEReactions]` (в том числе с ошибкой, до её броска):
    /// очередь снимается со стека, её реакции исполняются. По умолчанию — ничего.
    fn ce_pop(cx: &mut untra_js::Scope<'_, '_>) {
        let _ = cx;
    }
    /// Тело члена с `[CEReactions]` прервано (прерывание исполнения, паника) — вместо `ce_pop`:
    /// очередь снимается, её реакции отбрасываются, JS не исполняется. По умолчанию — ничего.
    fn ce_abort(cx: &mut untra_js::Scope<'_, '_>) {
        let _ = cx;
    }";

/// Хуки `[HTMLConstructor]` в `DomTypes` (есть `HTMLElement` в срезе).
const HTML_CONSTRUCTOR: &str = "    /// `[HTMLConstructor]` интерфейса `iface`, шаги 3–5 (HTML §3.2.3, Blink
    /// `V8HTMLConstructor::HtmlConstructor`): определение реестра окна текущего realm
    /// с конструктором `new_target` и его совместимость с `iface`. Шаги 1–2 и 6–11
    /// делает клей. По умолчанию — `Illegal constructor`.
    fn html_constructor_check<'s>(
        cx: &mut untra_js::Scope<'s, '_>,
        iface: &'static str,
        new_target: untra_js::JsObject<'s>,
    ) -> untra_js::Fallible<()> {
        let _ = (cx, iface, new_target);
        Err(untra_js::Error::Type(\"Illegal constructor\".into()))
    }
    /// Шаг 8 `[HTMLConstructor]`: элемент определения с конструктором `new_target` —
    /// новый (стек конструирования пуст) или верхний стека (место в стеке занимает
    /// метка «уже сконструирован»). По умолчанию — `Illegal constructor`.
    fn html_constructor_element<'s>(
        cx: &mut untra_js::Scope<'s, '_>,
        new_target: untra_js::JsObject<'s>,
    ) -> untra_js::Fallible<untra_js::Gc<'s, Self::HTMLElement>> {
        let _ = (cx, new_target);
        Err(untra_js::Error::Type(\"Illegal constructor\".into()))
    }";

/// Хук пустых экземпляров наследников `EventTarget` в `DomTypes`.
const EVENT_TARGET: &str = "    /// Цель событий пустого экземпляра интерфейса `iface` — наследника `EventTarget`
    /// без объекта реализации (уточнение ADR 018 п. 2): привязывается к обёртке при её
    /// создании, члены `EventTarget` работают. `None` — экземпляр без объекта Rust.
    fn event_target<'s>(cx: &mut untra_js::Scope<'s, '_>, iface: &'static str) -> Option<untra_js::Gc<'s, Self::EventTarget>> {
        let _ = (cx, iface);
        None
    }";

/// Хук `[CheckSecurity=ReturnValue]` в `DomTypes` (SPEC.md, «Realm»).
const ALLOW_ACCESS: &str = "    /// `[CheckSecurity=ReturnValue]` (Blink `BindingSecurity::ShouldAllowAccessTo`):
    /// доступен ли объект исхода `target` окну `accessing` (глобальный объект текущего
    /// контекста, `untra_js::current_global`; `None` — не привязан). Решает реализация по
    /// происхождению окна самого объекта (документа узла); отсоединённый — отказ.
    /// Вызывается до обёртки; `false` — исход `null`. По умолчанию — отказ.
    fn allow_access<'s>(
        cx: &mut untra_js::Scope<'s, '_>,
        accessing: Option<untra_js::AnyGc<'s>>,
        target: untra_js::AnyGc<'s>,
    ) -> bool {
        let _ = (cx, accessing, target);
        false
    }
    /// Текст `SecurityError` отказа доступа другого происхождения (Blink
    /// `DOMWindow::SanitizedCrossDomainAccessErrorMessage`): окно вызывающего
    /// `accessing` и объект доступа `target` (`WindowProxy`, `Location`; `None` — не
    /// обёртка). По умолчанию — пустой.
    fn access_denied_message<'s>(
        cx: &mut untra_js::Scope<'s, '_>,
        accessing: Option<untra_js::AnyGc<'s>>,
        target: Option<untra_js::AnyGc<'s>>,
    ) -> String {
        let _ = (cx, accessing, target);
        String::new()
    }";

const MK_SIG: &str = "(s: &mut untra_js_core::v8::PinScope<'s, 'i, ()>, d: u32, l: i32, g: Option<untra_js_core::v8::Local<'s, untra_js_core::v8::Signature>>) -> untra_js_core::v8::Local<'s, untra_js_core::v8::FunctionTemplate>";

/// `[CheckSecurity=ReturnValue]` члена с исходом `ret` (Blink: исход, недоступный
/// окну вызывающего, — `null`). Поддержан исход `T?` интерфейса (все такие члены
/// Blink: `contentDocument`, `frameElement`, `getSVGDocument()`); иное — ошибка.
fn check_security(m: &Mem, ret: &Ty) -> Result<bool, String> {
    match m.m.ext.get("CheckSecurity") {
        None => Ok(false),
        Some(ExtVal::Ident(v)) if v == "ReturnValue" && matches!(ret, Ty::Nullable(t) if matches!(**t, Ty::Named(_))) => {
            Ok(true)
        }
        Some(v) => Err(format!("{}: [CheckSecurity={v:?}] с исходом {ret:?} не поддержан", m.m.name)),
    }
}

/// Исход члена с `[CheckSecurity=ReturnValue]`: объект реализации `r`
/// (`Option<Gc>`) до обёртки проверяет хук `DomTypes::allow_access` (`conv::checked`);
/// отказ — `null`, обёртка не создаётся.
fn secured(ret: &str) -> String {
    format!("{{ let r = crate::conv::checked(scope, r, D::allow_access); {ret} }}")
}

/// `[CrossOrigin]` члена (Blink `_make_property_entry_cross_origin_check`): у атрибута
/// без значения — геттер (1), `Getter`/`Setter` — по списку (1, 2); у операции — 1.
/// Иное значение — ошибка.
fn cross_origin(m: &Mem) -> Result<u8, String> {
    let part = |v: &str| match v {
        "Getter" => Ok(1),
        "Setter" => Ok(2),
        _ => Err(format!("{}: непонятный [CrossOrigin={v}]", m.m.name)),
    };
    match m.m.ext.get("CrossOrigin") {
        None => Ok(0),
        Some(ExtVal::None) => Ok(1),
        Some(ExtVal::Ident(v)) if matches!(m.m.kind, MemberKind::Attr { .. }) => part(v),
        Some(ExtVal::List(vs)) if matches!(m.m.kind, MemberKind::Attr { .. }) => {
            vs.iter().try_fold(0, |a, v| Ok(a | part(v)?))
        }
        Some(v) => Err(format!("{}: непонятный [CrossOrigin] {v:?}", m.m.name)),
    }
}

fn raises(m: &Mem, part: &str) -> bool {
    match m.m.ext.get("RaisesException") {
        Some(ExtVal::None) => true,
        Some(ExtVal::Ident(p)) => p == part,
        _ => false,
    }
}

/// Аргументы `[LegacyFactoryFunction=f(…)]` интерфейса `i`.
fn factory_args<'a>(i: &'a Iface, f: &str) -> Option<&'a [Arg]> {
    i.ext.all("LegacyFactoryFunction").find_map(|v| match v {
        ExtVal::Named(x, args) if x == f => Some(args.as_slice()),
        _ => None,
    })
}

fn required(args: &[Arg]) -> usize {
    args.iter().filter(|a| !a.optional).count()
}

/// Хеш имени интерфейса для `IFACE_INDEX` — та же формула, что `shape::name_hash`:
/// первые и последние 8 байт и длина, умножение Фибоначчи.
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

/// Таблица `IFACE_INDEX`: степень двойки не меньше удвоенного числа интерфейсов
/// (всегда есть пустая ячейка — поиск чужого имени кончается), номера плюс один.
fn iface_index(at: &HashMap<&str, usize>) -> Result<Vec<u16>, String> {
    if at.len() >= usize::from(u16::MAX) {
        return Err(format!("IFACE_INDEX: {} интерфейсов не помещаются в u16", at.len()));
    }
    let size = (2 * at.len()).next_power_of_two().max(2);
    let mut t = vec![0u16; size];
    // По номеру: таблица не зависит от порядка обхода `HashMap`.
    let mut names: Vec<(&str, usize)> = at.iter().map(|(n, k)| (*n, *k)).collect();
    names.sort_by_key(|(_, k)| *k);
    for (n, k) in names {
        let mut h = name_hash(n.as_bytes()) as usize & (size - 1);
        while t[h] != 0 {
            h = (h + 1) & (size - 1);
        }
        t[h] = u16::try_from(k + 1).map_err(|_| format!("IFACE_INDEX: номер {k}"))?;
    }
    Ok(t)
}

fn lit(s: &str) -> String {
    format!("{s:?}")
}

/// Число константы IDL.
fn const_value(v: &str) -> Result<String, String> {
    let (neg, body) = match v.strip_prefix('-') {
        Some(b) => (true, b),
        None => (false, v),
    };
    let n: f64 = if let Some(h) = body.strip_prefix("0x").or_else(|| body.strip_prefix("0X")) {
        u64::from_str_radix(h, 16).map_err(|e| format!("{v}: {e}"))? as f64
    } else if body == "Infinity" {
        f64::INFINITY
    } else if body == "NaN" {
        f64::NAN
    } else if body.len() > 1 && body.starts_with('0') && body.bytes().all(|c| c.is_ascii_digit()) {
        u64::from_str_radix(&body[1..], 8).map_err(|e| format!("{v}: {e}"))? as f64
    } else {
        body.parse().map_err(|e| format!("{v}: {e}"))?
    };
    let n = if neg { -n } else { n };
    Ok(if n.is_nan() {
        "f64::NAN".into()
    } else if n.is_infinite() {
        if n > 0.0 { "f64::INFINITY".into() } else { "f64::NEG_INFINITY".into() }
    } else {
        format!("{n:?}")
    })
}

/// Целое IDL (`-1`, `0x7FFFFFFFFFFFFFFF`, `0777`) точно, без `f64` (WebIDL §2.5.1:
/// `integer` — десятичное, шестнадцатеричное, восьмеричное).
fn int_value(v: &str) -> Result<i128, String> {
    let (neg, body) = match v.strip_prefix('-') {
        Some(b) => (true, b),
        None => (false, v),
    };
    let n = if let Some(h) = body.strip_prefix("0x").or_else(|| body.strip_prefix("0X")) {
        i128::from_str_radix(h, 16)
    } else if body.len() > 1 && body.starts_with('0') && body.bytes().all(|c| c.is_ascii_digit()) {
        i128::from_str_radix(&body[1..], 8)
    } else {
        body.parse::<i128>()
    }
    .map_err(|_| format!("{v}: не целое"))?;
    Ok(if neg { -n } else { n })
}

/// Значение по умолчанию целого типа Rust `r`: литерал в границах типа (наименьшее
/// знакового — `r::MIN`: у литерала `-…` модуль вне типа); вне границ — ошибка.
fn int_literal(v: &str, r: &str) -> Result<String, String> {
    let n = int_value(v)?;
    let (min, max): (i128, i128) = match r {
        "i8" => (i8::MIN.into(), i8::MAX.into()),
        "u8" => (0, u8::MAX.into()),
        "i16" => (i16::MIN.into(), i16::MAX.into()),
        "u16" => (0, u16::MAX.into()),
        "i32" => (i32::MIN.into(), i32::MAX.into()),
        "u32" => (0, u32::MAX.into()),
        "i64" => (i64::MIN.into(), i64::MAX.into()),
        "u64" => (0, u64::MAX.into()),
        _ => return Err(format!("{r}: не целый тип")),
    };
    if n < min || n > max {
        return Err(format!("{v} вне границ {r}"));
    }
    Ok(if n == min && min < 0 { format!("{r}::MIN") } else { format!("{n}{r}") })
}

/// Типы реализованных членов, для которых выдаются определения Rust.
#[derive(Default)]
struct Used {
    enums: BTreeSet<String>,
    unions: BTreeMap<String, Union>,
    /// Объединения аргументов и значений сеттеров: преобразование из JS
    /// (`union_…`). Объединение только исходов его не получает.
    unions_in: BTreeSet<String>,
    /// Словари аргументов и значений сеттеров: структура и преобразование из JS.
    dicts: BTreeSet<String>,
    /// Словари исходов: структура и преобразование в JS.
    ret_dicts: BTreeSet<String>,
}

/// Заголовок функции преобразования (`union_…`, `dict_…`): общие параметры.
const PIN: &str = "scope: &mut untra_js_core::v8::PinScope<'s, '_>";

/// Строка таблицы члена.
struct Row {
    name: String,
    kind: String,
    place: &'static str,
    attr: u8,
    sig: bool,
    cond: Cond,
    /// Ставится на готовый объект после `constructor` (группа контекста).
    late: bool,
    /// Доступ другого происхождения (`[CrossOrigin]`, HTML «CrossOriginProperties»):
    /// 1 — геттер атрибута или операция, 2 — сеттер атрибута.
    cross: u8,
}

impl<'a> Gen<'a> {
    /// `instance_values` манифеста (`[[ключ, значение], …]` у интерфейса среза):
    /// значение — `undefined` или интринсик (`%Object.prototype.valueOf%`); ключ —
    /// имя или `@@toPrimitive`, не член IDL интерфейса.
    pub fn instance_values(mut self, v: &BTreeMap<String, Vec<(String, String)>>) -> Result<Self, String> {
        for (n, list) in v {
            if !self.slice.contains_key(n) {
                return Err(format!("{n}: instance_values только у интерфейса среза"));
            }
            let i = &self.m.ifaces[n];
            let mut out = Vec::new();
            for (k, val) in list {
                if i.members.iter().any(|x| x.m.name == *k) {
                    return Err(format!("{n}.{k}: instance_values — член IDL"));
                }
                if k.starts_with("@@") && k != "@@toPrimitive" {
                    return Err(format!("{n}.{k}: неизвестный символ"));
                }
                let e = match val.as_str() {
                    "undefined" => "crate::shape::Value::Undefined",
                    "%Object.prototype.valueOf%" => {
                        "crate::shape::Value::Intrinsic(untra_js_core::v8::Intrinsic::ObjProtoValueOf)"
                    }
                    x => return Err(format!("{n}.{k}: неизвестное значение {x}")),
                };
                out.push((k.clone(), e.to_string()));
            }
            self.values.insert(n.clone(), out);
        }
        Ok(self)
    }

    /// `optional` манифеста (`[член, …]` у интерфейса среза): реализованные
    /// атрибуты только для чтения, значения которых может не быть (нет источника,
    /// например профиля); проверка вида члена — в плане.
    pub fn optional(mut self, v: &BTreeMap<String, BTreeSet<String>>) -> Result<Self, String> {
        for (n, list) in v {
            let Some(members) = self.slice.get(n) else {
                return Err(format!("{n}: optional только у интерфейса среза"));
            };
            if let Some(x) = list.iter().find(|x| !members.contains(*x)) {
                return Err(format!("{n}.{x}: optional — не реализованный член (нет в members)"));
            }
        }
        self.optional = v.clone();
        Ok(self)
    }

    /// `pending` манифеста (`[операция, …]` у интерфейса среза): реализованные
    /// операции `Promise<T>`, промис которых возвращает и исполняет реализация;
    /// проверка вида члена — в плане.
    pub fn pending(mut self, v: &BTreeMap<String, BTreeSet<String>>) -> Result<Self, String> {
        for (n, list) in v {
            let Some(members) = self.slice.get(n) else {
                return Err(format!("{n}: pending только у интерфейса среза"));
            };
            if let Some(x) = list.iter().find(|x| !members.contains(*x)) {
                return Err(format!("{n}.{x}: pending — не реализованный член (нет в members)"));
            }
        }
        self.pending = v.clone();
        Ok(self)
    }

    /// `frozen_same = [атрибут, …]`: атрибут `readonly` типа `FrozenArray<T>` (и `T?`),
    /// массив которого у Blink — один объект `FrozenArray<T>` получателя, созданный раз
    /// (`Member<FrozenArray<T>>`, например `ResizeObserverEntry.contentBoxSize`): его обёртка
    /// кэшируется в `DOMDataStore` (`FrozenArrayBase::Wrap`), повторное чтение — тот же
    /// замороженный массив. Генератор запоминает массив на обёртке получателя, как у
    /// `[SaveSameObject]`, без сброса. Атрибуты из вектора (`brands`, `thresholds`) — без
    /// этого ключа: новый массив при каждом чтении.
    pub fn frozen_same(mut self, v: &BTreeMap<String, BTreeSet<String>>) -> Result<Self, String> {
        for (n, list) in v {
            let Some(members) = self.slice.get(n) else {
                return Err(format!("{n}: frozen_same только у интерфейса среза"));
            };
            if let Some(x) = list.iter().find(|x| !members.contains(*x)) {
                return Err(format!("{n}.{x}: frozen_same — не реализованный член (нет в members)"));
            }
        }
        self.frozen_same = v.clone();
        Ok(self)
    }

    /// `iterable = true`: интерфейс среза с синхронным `iterable<K, V>` или
    /// `iterable<V>` без индексного геттера (у него — итераторы `%Array.prototype%`)
    /// либо с `async iterable<…>(…)` (WebIDL §3.7.10).
    pub fn iterables(mut self, v: &BTreeSet<String>) -> Result<Self, String> {
        for n in v {
            if !self.slice.contains_key(n) {
                return Err(format!("{n}: iterable только у интерфейса среза"));
            }
            if let Some((pair, args, ret)) = self.async_iterable(n) {
                let sync = self.m.ifaces[n.as_str()]
                    .members
                    .iter()
                    .any(|m| matches!(m.m.kind, MemberKind::Iterable { is_async: false, .. }));
                if sync {
                    return Err(format!("{n}: и iterable, и async iterable — iterable = true неоднозначен"));
                }
                let all = args.len();
                let args = self.kept(&format!("{n}.values"), &args)?;
                if args.len() < all {
                    return Err(format!("{n}: аргумент async iterable не поддержан"));
                }
                self.asyncs.insert(n.clone(), AsyncPlan { pair, args, ret });
                continue;
            }
            if self.iterable_types(n).is_none() {
                return Err(format!("{n}: iterable = true без iterable<…> (или с индексным геттером)"));
            }
            self.iters.insert(n.clone());
        }
        Ok(self)
    }

    /// Собственный `async iterable<…>(…)` интерфейса: пары ли, аргументы,
    /// `[HasAsyncIteratorReturnAlgorithm]`.
    fn async_iterable(&self, n: &str) -> Option<(bool, Vec<Arg>, bool)> {
        self.m.ifaces.get(n)?.members.iter().find_map(|m| match &m.m.kind {
            MemberKind::Iterable { is_async: true, pair, args, .. } => {
                Some((*pair, args.clone(), m.m.ext.has("HasAsyncIteratorReturnAlgorithm")))
            }
            _ => None,
        })
    }

    /// Типы синхронного `iterable<…>` интерфейса без индексного геттера.
    fn iterable_types(&self, n: &str) -> Option<Vec<Type>> {
        let i = self.m.ifaces.get(n)?;
        let indexed = i.members.iter().any(|m| {
            matches!(&m.m.kind, MemberKind::Op { specials, args, .. }
                if specials.iter().any(|s| matches!(s, Special::Getter))
                    && args.first().is_some_and(|a| a.ty.name.contains("long")))
        });
        i.members.iter().find_map(|m| match &m.m.kind {
            MemberKind::Iterable { is_async: false, types, .. } if types.len() == 2 || !indexed => Some(types.clone()),
            MemberKind::Setlike { value, .. } => Some(vec![value.clone()]),
            _ => None,
        })
    }

    /// Собственный `setlike<V>` интерфейса: `readonly` и тип значения.
    fn setlike(&self, n: &str) -> Option<(bool, Type)> {
        setlike_of(self.m.ifaces.get(n)?)
    }

    /// Член `setlike<V>` (WebIDL §3.7.12) `name`, реализованный по `members` манифеста:
    /// `size` — атрибут `unsigned long`, `has`/`delete` — `boolean (V value)`, `add` — сам набор,
    /// `clear` — без аргументов (у `readonly setlike` — только `size` и `has`).
    fn plan_setlike(&self, n: &str, name: &str) -> Result<Option<Implemented>, String> {
        let Some((readonly, value)) = self.setlike(n) else { return Ok(None) };
        if !setlike_member(readonly, name) {
            return Ok(None);
        }
        let named = |t: &str| Type { name: t.to_string(), args: Vec::new(), nullable: false, ext: Ext::default() };
        if name == "size" {
            let ty = self.ty(&named("unsigned long"));
            return Ok(Some(Implemented::Attr {
                name: name.to_string(),
                ty,
                readonly: true,
                raises_get: false,
                raises_set: false,
                lenient: false,
                optional: false,
                pending: false,
                check: false,
                cached: None,
                keep: None,
                set_required: false,
                is_static: false,
            }));
        }
        let arg = Arg { name: "value".into(), ty: value, optional: false, variadic: false, default: None };
        let args = if name == "clear" { Vec::new() } else { self.kept(&format!("{n}.{name}"), &[arg])? };
        let ret = match name {
            "add" => self.ty(&named(n)),
            "clear" => Ty::Undefined,
            _ => Ty::Bool,
        };
        Ok(Some(Implemented::Op { name: name.to_string(), args, ret, raises: false, pending: false, is_static: false, method: snake(name), check: false }))
    }

    /// Функция пар реализованной итерации интерфейса `n` (`shape::IterFn`):
    /// пара по индексу из `iter_pair` (`iter_value`: ключ — индекс), значения — в JS.
    fn emit_iter(&mut self, n: &str) -> Result<u16, String> {
        let types = self.iterable_types(n).expect("проверено в iterables");
        let setlike = self.setlike(n).is_some();
        let tys: Vec<Ty> = types.iter().map(|t| self.ty(t)).collect();
        if let Some(t) = tys.iter().find(|t| !self.supported_ret(t)) {
            return Err(format!("{n}: тип итерации {t:?} не поддержан"));
        }
        let local = "untra_js_core::v8::Local<'s, untra_js_core::v8::Value>";
        let f = format!("iter_{}", snake(n));
        let mut w = format!(
            "fn {f}<'s, 'i, D: DomTypes>(scope: &mut untra_js_core::v8::PinScope<'s, 'i>, target: untra_js_core::v8::Local<'s, untra_js_core::v8::Object>, index: u32) -> untra_js::Fallible<Option<({local}, {local})>> {{\n"
        );
        w.push_str("    let Some(this_any) = untra_js_core::glue::unwrap_any(scope, target) else { return Ok(None) };\n");
        for d in self.descendants(n) {
            writeln!(w, "    if let Some(this) = this_any.downcast::<D::{d}>() {{").unwrap();
            if tys.len() == 2 {
                writeln!(w, "        let Some((k, v)) = <D::{d} as {n}Methods<D>>::iter_pair(this, untra_js_core::glue::cx(scope), index) else {{ return Ok(None) }};").unwrap();
                writeln!(w, "        let k: {local} = {};", self.ret_in(&tys[0], "k", "target")).unwrap();
                writeln!(w, "        let v: {local} = {};", self.ret_in(&tys[1], "v", "target")).unwrap();
            } else {
                writeln!(w, "        let Some(v) = <D::{d} as {n}Methods<D>>::iter_value(this, untra_js_core::glue::cx(scope), index) else {{ return Ok(None) }};").unwrap();
                writeln!(w, "        let v: {local} = {};", self.ret_in(&tys[0], "v", "target")).unwrap();
                if setlike {
                    // WebIDL §3.7.12: у `setlike` ключ пары — само значение.
                    writeln!(w, "        let k: {local} = v;").unwrap();
                } else {
                    writeln!(w, "        let k: {local} = crate::conv::num_to_js(scope, f64::from(index));").unwrap();
                }
            }
            w.push_str("        return Ok(Some((k, v)));\n    }\n");
        }
        w.push_str("    Ok(None)\n}\n\n");
        self.out.push_str(&w);
        self.iter_impls.push(f);
        Ok(u16::try_from(self.iter_impls.len() - 1).expect("итераций меньше 2^16"))
    }

    /// Реализованный `async iterable` интерфейса `n` (WebIDL §3.7.10): колбэки
    /// `values` (и `entries`/`keys` у пар) в `slots` — проверка получателя,
    /// аргументы, `async_iter_init`, объект-итератор; шаг `async_<n>`
    /// (`shape::AsyncFn`: `next` — `async_iter_next`, `return` — `async_iter_return`).
    /// Номер шага — в `IterProto::imp`.
    fn emit_async(&mut self, n: &str, a: &AsyncPlan, slots: &mut BTreeMap<String, (u16, Option<u16>)>) -> u16 {
        let desc = self.descendants(n);
        let kinds: &[(&str, u8, &str)] =
            if a.pair { &[("entries", 0, "KeyValue"), ("keys", 1, "Key"), ("values", 2, "Value")] } else { &[("values", 2, "")] };
        let req = a.args.iter().filter(|(x, _)| !x.optional).count();
        let (body, names) = self.conv_args(&a.args);
        for (m, k, ik) in kinds {
            let f = Self::fname("async", n, m);
            let mut w = format!("fn {f}<'s, D: DomTypes>{} {{\n", header("scope"));
            writeln!(w, "        let ctx = crate::conv::Ctx::op(\"{n}\", \"{m}\");").unwrap();
            writeln!(w, "        let this_any = crate::conv::this(scope, &args)?;").unwrap();
            if req > 0 {
                writeln!(w, "        crate::conv::require_args(&ctx, args.length(), {req})?;").unwrap();
            }
            w.push_str(&body);
            let kind = if a.pair { format!(", crate::shape::IterKind::{ik}") } else { String::new() };
            w.push_str(&self.dispatch(
                &desc,
                &|d| format!("<D::{d} as {n}Methods<D>>::async_iter_init(this, untra_js_core::glue::cx(scope){kind}{names}).map_err(|e| ctx.wrap(e))?"),
                true,
                &format!("Some(crate::shape::new_async_iterator(scope, \"{n}\", args.this(), {k}, untra_js_core::glue::value_local(r))?)"),
                false,
            ));
            w.push_str("}\n\n");
            self.out.push_str(&w);
            let s = self.impl_slot(f);
            slots.insert((*m).to_string(), (s, None));
        }
        let f = format!("async_{}", snake(n));
        let local = "untra_js_core::v8::Local<'s, untra_js_core::v8::Value>";
        let mut w = format!(
            "fn {f}<'s, 'i, D: DomTypes>(scope: &mut untra_js_core::v8::PinScope<'s, 'i>, target: untra_js_core::v8::Local<'s, untra_js_core::v8::Object>, source: {local}, ret: Option<{local}>) -> untra_js::Fallible<{local}> {{\n"
        );
        w.push_str("    let this_any = untra_js_core::glue::unwrap_any(scope, target).ok_or_else(crate::conv::illegal_invocation)?;\n");
        if !a.ret {
            w.push_str("    let _ = ret;\n");
        }
        for d in &desc {
            writeln!(w, "    if let Some(this) = this_any.downcast::<D::{d}>() {{").unwrap();
            w.push_str("        let source = untra_js_core::glue::js_value(source);\n");
            if a.ret {
                writeln!(w, "        let p = match ret {{\n            Some(v) => <D::{d} as {n}Methods<D>>::async_iter_return(this, untra_js_core::glue::cx(scope), source, untra_js_core::glue::js_value(v))?,\n            None => <D::{d} as {n}Methods<D>>::async_iter_next(this, untra_js_core::glue::cx(scope), source)?,\n        }};").unwrap();
            } else {
                writeln!(w, "        let p = <D::{d} as {n}Methods<D>>::async_iter_next(this, untra_js_core::glue::cx(scope), source)?;").unwrap();
            }
            w.push_str("        return Ok(untra_js_core::glue::promise_local(scope, p));\n    }\n");
        }
        w.push_str("    Err(crate::conv::illegal_invocation())\n}\n\n");
        self.out.push_str(&w);
        self.async_impls.push(f);
        u16::try_from(self.async_impls.len() - 1).expect("итераций меньше 2^16")
    }

    pub fn collections(mut self, v: &BTreeSet<String>) -> Result<Self, String> {
        if let Some(n) = v.iter().find(|n| !self.slice.contains_key(*n)) {
            return Err(format!("{n}: collection только у интерфейса среза"));
        }
        self.colls_on = v.clone();
        Ok(self)
    }

    /// `reflect = true`: отражённые атрибуты интерфейса среза реализует генератор
    /// (хук `ContentAttributes` у типов интерфейса и потомков, ADR 026).
    pub fn reflect(mut self, v: &BTreeSet<String>) -> Result<Self, String> {
        if let Some(n) = v.iter().find(|n| !self.slice.contains_key(*n)) {
            return Err(format!("{n}: reflect только у интерфейса среза"));
        }
        self.reflect = v.clone();
        Ok(self)
    }

    /// `reflect_as`: атрибуты без `[Reflect]`, которые отражает генератор по
    /// правилу манифеста; только у интерфейса с `reflect = true`.
    pub fn reflect_as(mut self, v: &BTreeMap<String, BTreeMap<String, ReflectRule>>) -> Result<Self, String> {
        if let Some(n) = v.keys().find(|n| !self.reflect.contains(*n)) {
            return Err(format!("{n}: reflect_as без reflect = true"));
        }
        self.reflect_as = v.clone();
        Ok(self)
    }

    /// Нужен ли типу интерфейса `n` хук `ContentAttributes`: `reflect = true` у него
    /// или у предка из среза (получатель отражённого атрибута предка — и потомок).
    fn needs_reflect_hook(&self, n: &str) -> bool {
        self.reflect.contains(n) || self.ancestors(n).iter().any(|a| self.reflect.contains(a))
    }

    /// Отражённые атрибуты интерфейса `n` (`reflect = true`): `[Reflect]` и
    /// `reflect_as` манифеста, не статические, выставленные, не из `members` (их
    /// реализует `dom`); тип — строка, `boolean`, `long`, `unsigned long`, `double`,
    /// `Element?` и `FrozenArray<Element>?` (при `Element` в срезе; иначе — заглушки).
    fn reflect_plan(&self, n: &str) -> Result<Vec<Reflect>, String> {
        let mut out: Vec<Reflect> = Vec::new();
        let rules = self.reflect_as.get(n);
        let mut used: BTreeSet<&str> = BTreeSet::new();
        for m in &self.m.ifaces[n].members {
            let MemberKind::Attr { readonly, is_static: false, .. } = &m.m.kind else {
                continue;
            };
            let name = &m.m.name;
            let reflect = m.m.ext.get("Reflect");
            let rule = rules.and_then(|r| r.get(name));
            if rule.is_some() {
                used.insert(name);
            }
            match (reflect, rule) {
                (None, None) => continue,
                (Some(_), Some(_)) => return Err(format!("{n}.{name}: reflect_as у атрибута с [Reflect]")),
                (None, Some(_)) if self.slice[n].contains(name) => {
                    return Err(format!("{n}.{name}: reflect_as у члена из members"));
                }
                _ => {}
            }
            if m.cond.never() || self.slice[n].contains(name) || out.iter().any(|r| r.name == *name) {
                continue;
            }
            // `[RaisesException]` правила — его ошибки (`IndexSizeError`) и Trusted Types
            // (без политики — значение как есть).
            for k in ["LegacyLenientThis", "Replaceable", "PutForwards", "LegacyLenientSetter", "RaisesException"] {
                if m.m.ext.has(k) && !(rule.is_some() && k == "RaisesException") {
                    return Err(format!("{n}.{name}: [{k}] у отражённого атрибута не поддержан"));
                }
            }
            // Имя атрибута содержимого: `[Reflect=x]` или имя IDL в нижнем регистре
            // (Blink: `html_names::k…Attr`; `_` значения — `-`: `http_equiv`, `aria_sort`).
            let content = match (reflect, rule.and_then(|r| r.content.as_deref())) {
                (_, Some(c)) => c.to_string(),
                (None | Some(ExtVal::None), None) => name.to_ascii_lowercase(),
                (Some(ExtVal::Ident(x)), None) => x.replace('_', "-"),
                (Some(v), None) => return Err(format!("{n}.{name}: непонятный [Reflect] {v:?}")),
            };
            let mut t = m.m.ty.clone();
            for k in ["EnforceRange", "Clamp", "LegacyNullToEmptyString"] {
                if let Some(v) = m.m.ext.get(k) {
                    t.ext.0.push((k.to_string(), v.clone()));
                }
            }
            let ty = self.ty(&t);
            let (inner, nullable) = match &ty {
                Ty::Nullable(i) => (&**i, true),
                t => (t, false),
            };
            let text = match inner {
                // Отражённый атрибут с Trusted Types — строкой (`ToString`); долг SPEC.
                Ty::Str(StrKind::Plain | StrKind::Trusted(_, false)) => Some("Plain"),
                Ty::Str(StrKind::NullEmpty | StrKind::Trusted(_, true)) => Some("NullEmpty"),
                Ty::Str(StrKind::Byte) => Some("Byte"),
                _ => None,
            };
            let only = m.m.ext.get("ReflectOnly").is_some() || rule.is_some_and(|r| r.keywords.is_some());
            let defaults = ["ReflectMissing", "ReflectInvalid", "ReflectEmpty"];
            let rule_defaults = rule.is_some_and(|r| r.missing.is_some() || r.invalid.is_some() || r.empty.is_some());
            if !only && (rule_defaults || defaults.iter().any(|k| m.m.ext.has(k))) {
                return Err(format!("{n}.{name}: [ReflectMissing]/[ReflectInvalid]/[ReflectEmpty] без [ReflectOnly]"));
            }
            if (only || m.m.ext.has("URL")) && text.is_none() {
                return Err(format!("{n}.{name}: [ReflectOnly]/[URL] у нестрокового типа {ty:?}"));
            }
            let r = rule.cloned().unwrap_or_default();
            let numeric = r.default.is_some() || r.limit.is_some() || r.clamp.is_some() || r.not_below.is_some() || r.not_above.is_some();
            if numeric && text.is_some() {
                return Err(format!("{n}.{name}: правило чисел у строки"));
            }
            // HTML «reflect» `Element?`/`FrozenArray<Element>?` (Blink bind_gen
            // `GetElementAttribute`/`SetElementAttribute`; массивы — C++ `element.cc`).
            let element = match inner {
                Ty::Named(e) if nullable && e == "Element" => Some(false),
                Ty::Seq(e, true) if nullable && matches!(&**e, Ty::Named(e) if e == "Element") => Some(true),
                _ => None,
            };
            if let Some(array) = element {
                if numeric || r.keywords.is_some() || r.missing.is_some() || r.invalid.is_some() || r.empty.is_some() {
                    return Err(format!("{n}.{name}: правило значений у отражённого элемента"));
                }
                if !self.in_slice("Element") {
                    continue;
                }
                let iface = self.iface_no("Element");
                let kind = if array {
                    format!(
                        "crate::reflect::Kind::Elements {{ iface: {iface}, key: {}, elem: {} }}",
                        self.s(&format!("{n}.{name}")),
                        Self::blink_elem(&Ty::Named("Element".into()))
                    )
                } else {
                    format!("crate::reflect::Kind::Element {{ iface: {iface} }}")
                };
                let set_required = self.setter_requires_arg(n, m);
                out.push(Reflect { name: name.clone(), content, kind, readonly: *readonly, set_required, element: true });
                continue;
            }
            let kind = match (text, inner) {
                (Some(t), _) if only => {
                    let (keywords, missing, invalid, empty) = match &r.keywords {
                        Some(k) => (
                            self.names(k.iter().map(String::as_str)),
                            self.s_opt(r.missing.as_deref()),
                            self.s_opt(r.invalid.as_deref()),
                            self.s_opt(r.empty.as_deref()),
                        ),
                        None => {
                            let d = |k: &str| match m.m.ext.get(k) {
                                Some(ExtVal::Ident(v)) => Ok(self.s_opt(Some(v))),
                                None => Ok("None".to_string()),
                                Some(v) => Err(format!("{n}.{name}: непонятный [{k}] {v:?}")),
                            };
                            (
                                self.names(m.m.ext.list("ReflectOnly").iter().map(String::as_str)),
                                d("ReflectMissing")?,
                                d("ReflectInvalid")?,
                                d("ReflectEmpty")?,
                            )
                        }
                    };
                    format!(
                        "crate::reflect::Kind::Enum {{ text: crate::reflect::Text::{t}, nullable: {nullable}, keywords: {keywords}, missing: {missing}, invalid: {invalid}, empty: {empty} }}"
                    )
                }
                (Some(_), _) if m.m.ext.has("URL") && nullable => {
                    return Err(format!("{n}.{name}: [URL] у nullable не поддержан"));
                }
                (Some(t), _) if m.m.ext.has("URL") => format!("crate::reflect::Kind::Url {{ text: crate::reflect::Text::{t} }}"),
                (Some(t), _) => format!("crate::reflect::Kind::Str {{ text: crate::reflect::Text::{t}, nullable: {nullable} }}"),
                (None, _) if nullable && rule.is_some() => return Err(format!("{n}.{name}: reflect_as у nullable {ty:?}")),
                (None, _) if nullable => continue,
                (None, Ty::Bool) if numeric => return Err(format!("{n}.{name}: правило чисел у boolean")),
                (None, Ty::Bool) => "crate::reflect::Kind::Bool".to_string(),
                (None, Ty::Int("i32", mode)) => self.reflect_long(n, name, *mode, &r)?,
                (None, Ty::Int("u32", mode)) => self.reflect_ulong(n, name, *mode, &r)?,
                (None, Ty::Float("f64", restricted)) => {
                    if r.clamp.is_some() || r.not_below.is_some() || r.not_above.is_some() {
                        return Err(format!("{n}.{name}: clamp/not_below/not_above у double"));
                    }
                    let positive = match r.limit.as_deref() {
                        None => false,
                        Some("positive") => true,
                        Some(l) => return Err(format!("{n}.{name}: limit = {l:?} у double")),
                    };
                    let default = r.default.unwrap_or(0.0);
                    format!("crate::reflect::Kind::Double {{ restricted: {restricted}, default: {default:?}, positive: {positive} }}")
                }
                (None, _) if rule.is_some() => return Err(format!("{n}.{name}: reflect_as у типа {ty:?}")),
                (None, _) => continue,
            };
            out.push(Reflect {
                name: name.clone(),
                content,
                kind,
                readonly: *readonly,
                set_required: self.setter_requires_arg(n, m),
                element: false,
            });
        }
        if let Some(x) = rules.and_then(|r| r.keys().find(|k| !used.contains(k.as_str()))) {
            return Err(format!("{n}.{x}: reflect_as — нет такого атрибута интерфейса"));
        }
        Ok(out)
    }

    /// Значение по умолчанию целого правила: целое в пределах типа.
    fn rule_int<T: TryFrom<i64>>(n: &str, name: &str, d: Option<f64>, or: T) -> Result<T, String> {
        let Some(d) = d else { return Ok(or) };
        // Целое ли значение — проверка точного обратного преобразования.
        #[allow(clippy::cast_possible_truncation)]
        let i = d as i64;
        #[allow(clippy::cast_precision_loss)]
        let exact = i as f64 == d;
        T::try_from(i).ok().filter(|_| exact).ok_or_else(|| format!("{n}.{name}: default = {d} вне типа"))
    }

    /// `long`: значение по умолчанию, `limit = "non-negative"` (по умолчанию −1),
    /// `not_below`/`not_above` — только с ним.
    fn reflect_long(&self, n: &str, name: &str, mode: u8, r: &ReflectRule) -> Result<String, String> {
        let non_negative = match r.limit.as_deref() {
            None => false,
            Some("non-negative") => true,
            Some(l) => return Err(format!("{n}.{name}: limit = {l:?} у long")),
        };
        if r.clamp.is_some() {
            return Err(format!("{n}.{name}: clamp у long"));
        }
        let default = Self::rule_int::<i32>(n, name, r.default, if non_negative { -1 } else { 0 })?;
        let bound = match (&r.not_below, &r.not_above) {
            (Some(_), Some(_)) => return Err(format!("{n}.{name}: not_below вместе с not_above")),
            (None, None) => "None".to_string(),
            _ if !non_negative => return Err(format!("{n}.{name}: not_below/not_above без limit = \"non-negative\"")),
            (Some(a), None) => format!("Some(crate::reflect::Bound {{ content: {}, upper: false }})", self.s(a)),
            (None, Some(a)) => format!("Some(crate::reflect::Bound {{ content: {}, upper: true }})", self.s(a)),
        };
        Ok(format!("crate::reflect::Kind::Long {{ mode: {mode}, default: {default}, non_negative: {non_negative}, bound: {bound} }}"))
    }

    /// `unsigned long`: значение по умолчанию, `limit` (`positive`,
    /// `positive-fallback`; по умолчанию 1) или `clamp`.
    fn reflect_ulong(&self, n: &str, name: &str, mode: u8, r: &ReflectRule) -> Result<String, String> {
        if r.not_below.is_some() || r.not_above.is_some() {
            return Err(format!("{n}.{name}: not_below/not_above у unsigned long"));
        }
        let (limit, or) = match (r.limit.as_deref(), r.clamp) {
            (None, None) => ("crate::reflect::ULimit::None".to_string(), 0),
            (Some("positive"), None) => ("crate::reflect::ULimit::Positive".to_string(), 1),
            (Some("positive-fallback"), None) => ("crate::reflect::ULimit::PositiveFallback".to_string(), 1),
            (None, Some((lo, hi))) if lo <= hi => (format!("crate::reflect::ULimit::Clamp({lo}, {hi})"), lo),
            (None, Some(_)) => return Err(format!("{n}.{name}: clamp — пустой отрезок")),
            (Some(l), None) => return Err(format!("{n}.{name}: limit = {l:?} у unsigned long")),
            (Some(_), Some(_)) => return Err(format!("{n}.{name}: limit вместе с clamp")),
        };
        let default = Self::rule_int::<u32>(n, name, r.default, or)?;
        if default > 0x7FFF_FFFF {
            return Err(format!("{n}.{name}: default больше 2147483647"));
        }
        Ok(format!("crate::reflect::Kind::ULong {{ mode: {mode}, default: {default}, limit: {limit} }}"))
    }

    /// Колбэки отражённых атрибутов интерфейса `n` (данные — номер в `REFLECTED`):
    /// геттер и сеттер на все атрибуты; порядок проверок — как у реализованного
    /// атрибута (получатель, число аргументов, значение).
    fn emit_reflect(&mut self, n: &str, desc: &[String]) {
        let list = self.rplans[n].clone();
        let mut any_setter = false;
        // Отражённые элементы: колбэки интерфейса — с типом `D::Element`.
        let el = list.iter().any(|r| r.element);
        for r in &list {
            let id = u32::try_from(self.reflected.len()).expect("отражённых меньше 2^32");
            let row = format!(
                "crate::reflect::Reflected {{ iface: {}, attr: {}, content: {}, kind: {}, set_required: {}, ce: {} }}",
                self.s(n),
                self.s(&r.name),
                self.s(&r.content),
                r.kind,
                r.set_required,
                !r.readonly && self.ce_reactions(n, &r.name, true)
            );
            self.reflected.push(row);
            self.reflect_ids.insert((n.to_string(), r.name.clone()), id);
            any_setter |= !r.readonly;
        }
        let base = snake(n);
        let base = base.trim_end_matches('_');
        let f = format!("rget_{base}");
        let mut w = format!("fn {f}<'s, D: DomTypes>{} {{\n", header_data("scope"));
        writeln!(w, "        let r = &REFLECTED[id as usize];").unwrap();
        writeln!(w, "        let this_any = crate::conv::this(scope, &args)?;").unwrap();
        let get = if el {
            "crate::reflect::get_el::<_, D::Element>(scope, this, r, args.this())?"
        } else {
            "crate::reflect::get(scope, this, r)?"
        };
        w.push_str(&self.dispatch(desc, &|_| get.to_string(), true, "Some(r)", false));
        w.push_str("}\n\n");
        self.out.push_str(&w);
        let g = self.impl_slot_data(f);
        let mut s = None;
        if any_setter {
            let f = format!("rset_{base}");
            let mut w = format!("fn {f}<'s, D: DomTypes>{} {{\n", header_data("scope"));
            writeln!(w, "        let r = &REFLECTED[id as usize];").unwrap();
            writeln!(w, "        let ctx = crate::conv::Ctx::set(r.iface.get(), r.attr.get());").unwrap();
            writeln!(w, "        let this_any = crate::conv::this(scope, &args)?;").unwrap();
            writeln!(w, "        if r.set_required {{ crate::conv::require_args(&ctx, args.length(), 1)?; }}").unwrap();
            let (convert, apply) = if el {
                ("convert_el::<D::Element>", "apply_el")
            } else {
                ("convert", "apply")
            };
            writeln!(w, "        let value = crate::reflect::{convert}(scope, args.get(0), &ctx, &r.kind)?;").unwrap();
            w.push_str(&self.dispatch(
                desc,
                &|_| format!("crate::reflect::{apply}(scope, this, r, value, &ctx)?"),
                false,
                "None",
                false,
            ));
            w.push_str("}\n\n");
            // Область `[CEReactions]` — у отражённых атрибутов с ним (`Reflected::ce`).
            let g = format!("ce_{f}");
            writeln!(w, "fn {g}<'s, D: DomTypes>{} {{", header_data("scope")).unwrap();
            writeln!(w, "    if !REFLECTED[id as usize].ce {{\n        return {f}::<D>(scope, args, id);\n    }}").unwrap();
            writeln!(w, "    crate::conv::ce_scope::<D, _>(scope, |scope| {f}::<D>(scope, args, id))\n}}\n").unwrap();
            self.out.push_str(&w);
            s = Some(self.impl_slot_data(g));
        }
        self.rslots.insert(n.to_string(), (g, s));
    }

    /// `raises = [операция, …]`: реализованные операции, которые бросают (метод
    /// трейта — `Fallible`), хотя у Blink в IDL нет `[RaisesException]`.
    pub fn raises(mut self, v: &BTreeMap<String, BTreeSet<String>>) -> Result<Self, String> {
        for (n, list) in v {
            let Some(members) = self.slice.get(n) else {
                return Err(format!("{n}: raises только у интерфейса среза"));
            };
            if let Some(x) = list.iter().find(|x| !members.contains(*x)) {
                return Err(format!("{n}.{x}: raises — не реализованный член (нет в members)"));
            }
        }
        self.raises = v.clone();
        Ok(self)
    }

    /// `null_ret = [член, …]`: реализованные операции и readonly-атрибуты, у которых исход
    /// необнуляемого интерфейса Blink отдаёт `nullptr` (V8 — `null`; `LocalDOMWindow::matchMedia`
    /// снятого документа, `HTMLElement::labels` не «labelable» элемента): метод трейта —
    /// `Option<T>`, `None` — `null`. Вид члена — в плане.
    pub fn null_ret(mut self, v: &BTreeMap<String, BTreeSet<String>>) -> Result<Self, String> {
        for (n, list) in v {
            let Some(members) = self.slice.get(n) else {
                return Err(format!("{n}: null_ret только у интерфейса среза"));
            };
            if let Some(x) = list.iter().find(|x| !members.contains(*x)) {
                return Err(format!("{n}.{x}: null_ret — не реализованный член (нет в members)"));
            }
        }
        self.null_ret = v.clone();
        Ok(self)
    }

    /// `overloads = [операция, …]`: реализованные операции, у которых в трейте все
    /// перегрузки IDL (WebIDL §3.6), а не первая поддержанная.
    pub fn overloads(mut self, v: &BTreeMap<String, BTreeSet<String>>) -> Result<Self, String> {
        for (n, list) in v {
            let Some(members) = self.slice.get(n) else {
                return Err(format!("{n}: overloads только у интерфейса среза"));
            };
            if let Some(x) = list.iter().find(|x| !members.contains(*x)) {
                return Err(format!("{n}.{x}: overloads — не реализованный член (нет в members)"));
            }
        }
        self.overloads = v.clone();
        Ok(self)
    }

    pub fn new(
        m: &'a Model,
        slice: &'a BTreeMap<String, BTreeSet<String>>,
        eager: &'a BTreeSet<String>,
        handlers: &'a BTreeSet<String>,
        poly: &'a BTreeSet<String>,
    ) -> Result<Self, String> {
        if let Some(n) = eager.iter().find(|n| !slice.contains_key(*n)) {
            return Err(format!("{n}: eager только у интерфейса среза"));
        }
        if let Some(n) = handlers.iter().find(|n| !slice.contains_key(*n)) {
            return Err(format!("{n}: event_handlers только у интерфейса среза"));
        }
        if let Some(n) = poly.iter().find(|n| !slice.contains_key(*n)) {
            return Err(format!("{n}: polymorphic только у интерфейса среза"));
        }
        // HTML «serializable objects»: шаги (де)сериализации — методы трейта `D::I`.
        if let Some(n) = poly.iter().find(|n| m.ifaces.get(*n).is_some_and(|i| i.ext.has("Serializable"))) {
            return Err(format!("{n}: [Serializable] у polymorphic не поддержан"));
        }
        // Имена типов Rust — имена IDL как есть (`D::I`, `IMethods`): совпадение с
        // ключевым словом или токеном клея (`GLUE_BANNED`) — ошибка, а не переименование.
        if let Some(k) = slice.keys().find(|k| ident((*k).clone()) != **k) {
            return Err(format!("{k}: имя интерфейса совпадает с ключевым словом Rust или токеном GLUE_BANNED"));
        }
        for (k, members) in slice {
            let i = m
                .ifaces
                .get(k)
                .ok_or_else(|| format!("интерфейс {k} из манифеста не найден в IDL"))?;
            for n in members {
                if n == "constructor" {
                    continue;
                }
                if let Some(f) = n.strip_prefix("factory ") {
                    if factory_args(i, f).is_none() {
                        return Err(format!("{k}: [LegacyFactoryFunction={f}] из манифеста не найден в IDL"));
                    }
                    continue;
                }
                let n = &n.strip_prefix("static ").map_or_else(|| n.clone(), String::from);
                // `toString` от `stringifier` — член, хотя в IDL его имени нет.
                let found = i.members.iter().any(|x| x.m.name == *n)
                    || (n == "toString" && stringifier_of(i).is_some())
                    || setlike_of(i).is_some_and(|(readonly, _)| setlike_member(readonly, n));
                if !found {
                    return Err(format!("{k}.{n} из манифеста не найден в IDL"));
                }
            }
        }
        // Родители раньше потомков.
        let mut order: Vec<String> = Vec::new();
        while order.len() < slice.len() {
            let before = order.len();
            for n in slice.keys() {
                if order.contains(n) {
                    continue;
                }
                let p = m.ifaces[n].parent.clone();
                if p.as_ref()
                    .is_none_or(|p| !slice.contains_key(p) || order.contains(p))
                {
                    order.push(n.clone());
                }
            }
            if order.len() == before {
                return Err("цикл наследования".into());
            }
        }
        Ok(Gen {
            m,
            slice,
            eager,
            handlers,
            poly,
            values: BTreeMap::new(),
            optional: BTreeMap::new(),
            pending: BTreeMap::new(),
            frozen_same: BTreeMap::new(),
            raises: BTreeMap::new(),
            null_ret: BTreeMap::new(),
            overloads: BTreeMap::new(),
            handler_names: Vec::new(),
            hslots: BTreeMap::new(),
            order,
            out: String::new(),
            stubs: Vec::new(),
            impls: Vec::new(),
            cached_impls: BTreeMap::new(),
            cached_keys: BTreeMap::new(),
            colls: BTreeMap::new(),
            coll_impls: Vec::new(),
            dda_call: None,
            iface_used: std::cell::RefCell::new(BTreeSet::new()),
            poly_used: RefCell::new(BTreeSet::new()),
            iters: BTreeSet::new(),
            asyncs: BTreeMap::new(),
            async_impls: Vec::new(),
            iter_impls: Vec::new(),
            reflect: BTreeSet::new(),
            reflect_as: BTreeMap::new(),
            rplans: BTreeMap::new(),
            window_bounds: None,
            reflected: Vec::new(),
            reflect_ids: BTreeMap::new(),
            rslots: BTreeMap::new(),
            tags: BTreeMap::new(),
            colls_on: BTreeSet::new(),
            pool: RefCell::new(Pool::default()),
            conds: RefCell::new(Vec::new()),
        })
    }

    /// Условие таблиц: выражение `crate::shape::Cond` (маски по глобальным — номер
    /// строки `CONDS`, равные маски — одна строка).
    fn cond_lit(&self, c: Cond) -> String {
        let g = self.m.globals.ifaces.len();
        let mut v = self.conds.borrow_mut();
        let mut row = |mask: u128| {
            let mask = if g == 0 { 0 } else { mask & (u128::MAX >> (128 - 8 * g)) };
            v.iter().position(|x| *x == mask).unwrap_or_else(|| {
                v.push(mask);
                v.len() - 1
            })
        };
        format!("crate::shape::Cond {{ id: {}, touch: {}, gpc: {}, secure: {} }}", row(c.mask), row(c.touch), row(c.gpc), c.secure)
    }

    /// Строка пула таблиц: выражение `crate::shape::S` (равные строки — одно место).
    fn s(&self, v: &str) -> String {
        let mut p = self.pool.borrow_mut();
        let off = match p.at.get(v) {
            Some(o) => *o,
            None => {
                let o = u32::try_from(p.text.len()).unwrap_or(u32::MAX);
                p.text.push_str(v);
                p.at.insert(v.to_string(), o);
                p.max_len = p.max_len.max(v.len());
                o
            }
        };
        format!("crate::shape::S::new({off}, {})", v.len())
    }

    /// `Option<&str>` таблицы как `Option<crate::shape::S>`.
    fn s_opt(&self, v: Option<&str>) -> String {
        v.map_or_else(|| "None".to_string(), |v| format!("Some({})", self.s(v)))
    }

    /// Список строк таблицы: отрезок `NAMES` (выражение `crate::shape::Span`).
    fn names<'v>(&self, list: impl IntoIterator<Item = &'v str>) -> String {
        let items: Vec<String> = list.into_iter().map(|v| self.s(v)).collect();
        let mut p = self.pool.borrow_mut();
        let start = p.names.len();
        p.names.extend(items);
        format!("crate::shape::Span({start}, {})", p.names.len())
    }

    /// Пул строк (`STR_POOL`) и `NAMES`; пул вне границ кодирования `S` — ошибка.
    fn emit_pool(&mut self) -> Result<(), String> {
        let p = self.pool.take();
        if p.text.len() >= S_MAX_OFF || p.max_len >= S_MAX_LEN {
            return Err(format!(
                "пул строк таблиц: {} байт, самая длинная строка — {} (предел {S_MAX_OFF} и {S_MAX_LEN})",
                p.text.len(),
                p.max_len
            ));
        }
        self.w("/// Пул строк таблиц (`shape::S`): каждая строка — один раз.");
        self.w(&format!("pub(crate) static STR_POOL: &str = {};", lit(&p.text)));
        self.w("/// Списки строк таблиц (`shape::Span`): `@@unscopables`, ключевые слова отражения.");
        self.w(&format!("pub(crate) static NAMES: [crate::shape::S; {}] = [", p.names.len()));
        for n in &p.names {
            self.w(&format!("    {n},"));
        }
        self.w("];\n");
        let g = self.m.globals.ifaces.len();
        self.w("/// Маски платформ условий таблиц по видам глобального (`shape::Cond::id`).");
        let conds: Vec<String> = self
            .conds
            .borrow()
            .iter()
            .map(|m| format!("    [{}],", (0..g).map(|k| format!("{:#04x}", (m >> (8 * k)) as u8)).collect::<Vec<_>>().join(", ")))
            .collect();
        self.w(&format!("pub(crate) static CONDS: [[u8; {g}]; {}] = [", conds.len()));
        for c in &conds {
            self.w(c);
        }
        self.w("];\n");
        Ok(())
    }

    /// Таблицы «тег → интерфейс» пространств `HTML`, `SVG`, `MathML` (ADR 028). Интерфейс
    /// JS без IDL (класс Blink без своего `WrapperTypeInfo`: HTML `search`, MathML
    /// `MathMLRowElement`) — базовый `<namespace>Element`: обёртка предка; имя, выведенное
    /// по умолчанию, обязано быть в IDL (проверка правила). `features` — маски признаков
    /// по платформам.
    pub fn tag_tables(mut self, tables: &[(&str, &super::tags::Tags)], features: &BTreeMap<String, u8>) -> Result<Self, String> {
        let known = |n: &str| self.m.ifaces.get(n).is_some_and(|i| !i.testing());
        for (file, t) in tables {
            if !Self::TAG_NAMESPACES.contains(&t.namespace.as_str()) {
                return Err(format!("{file}: пространство {} вне {:?}", t.namespace, Self::TAG_NAMESPACES));
            }
            let base = format!("{}Element", t.namespace);
            for n in [&base, &t.fallback] {
                if !known(n) {
                    return Err(format!("{file}: интерфейс {n} не найден в IDL"));
                }
            }
            let mut out = Vec::new();
            for tag in &t.tags {
                let mask = match &tag.feature {
                    None => Cond::ALWAYS.mask,
                    Some(f) => Cond::uniform(
                        *features.get(f).ok_or_else(|| format!("{file}: {}: признак {f} не найден", tag.name))?,
                    ),
                };
                let js = if known(&tag.js) {
                    tag.js.clone()
                } else if tag.derived {
                    return Err(format!("{file}: {}: выведенный интерфейс {} не найден в IDL", tag.name, tag.js));
                } else {
                    base.clone()
                };
                out.push((tag.name.clone(), js, Cond { mask, touch: mask, gpc: mask, secure: false }));
            }
            self.tags.insert(t.namespace.clone(), (out, t.fallback.clone()));
        }
        Ok(self)
    }

    /// Пространства таблиц тегов: имена констант `<NS>_TAGS`, `<NS>_FALLBACK` (верхний
    /// регистр) есть всегда, у среза без таблиц — пустые.
    const TAG_NAMESPACES: [&'static str; 3] = ["HTML", "SVG", "MathML"];

    /// Имя константы номера интерфейса среза (`crate::iface_no`).
    fn iface_const_name(n: &str) -> String {
        n.to_ascii_uppercase()
    }

    /// Выражение номера интерфейса среза `n` в `IFACES` (константа `crate::iface_no`).
    fn iface_no(&self, n: &str) -> String {
        self.iface_used.borrow_mut().insert(n.to_string());
        format!("crate::iface_no::{}", Self::iface_const_name(n))
    }

    fn in_slice(&self, n: &str) -> bool {
        self.slice.contains_key(n)
    }

    /// Интерфейс, пустой экземпляр которого отдаёт атрибут-заглушка с типом `ty`
    /// (уточнение ADR 018 п. 1–2): тип (после `typedef`) — не-nullable интерфейс,
    /// выставленный в окне. Иначе — `None` (nullable, примитив, объединение,
    /// словарь, `Promise`, `any`, `object`, колбэк-интерфейс). Интерфейс среза —
    /// тоже пустой экземпляр (`TransformStream.readable` при реализованном
    /// `ReadableStream`): верные тип, прототип и идентичность, как у Chrome, а
    /// реализованные члены на нём — `Illegal invocation` (объекта реализации нет);
    /// `undefined` виден одним `typeof`. Интерфейс `[Global]` — `None`: его экземпляр
    /// бывает только глобальным объектом контекста (Blink отдаёт `WindowProxy`,
    /// обычного объекта из шаблона экземпляра нет), а у такого объекта геттеры
    /// `[CachedAccessor]` без значения кэша — `CHECK` V8 при чтении (`window`,
    /// `self`, `document` пустого `documentPictureInPicture.window`).
    fn object_target(&self, ty: &Type) -> Option<&'a Iface> {
        let mut t = ty;
        loop {
            if t.nullable || !t.args.is_empty() {
                return None;
            }
            match self.m.typedefs.get(&t.name) {
                Some(d) => t = d,
                None => break,
            }
        }
        let i = self.m.ifaces.get(&t.name)?;
        // Выставлен в окне (в том числе `[LegacyNoInterfaceObject]`: объекта на
        // глобальном нет, а экземпляры есть).
        (i.kind == DefKind::Interface
            && !i.cond.never()
            && !i.testing()
            && !i.ext.has("Global"))
            .then_some(i)
    }

    /// Интерфейс пустого экземпляра атрибута-заглушки `m` интерфейса `i`
    /// ([`Self::object_target`]): `[SecureContext]`-интерфейс у атрибута без него
    /// в небезопасном контексте не выставлен — тогда, как и без правила, `None`.
    fn attr_target(&self, i: &Iface, m: &Mem) -> Option<&'a Iface> {
        self.object_target(&m.m.ty).filter(|t| !t.cond.secure || i.cond.secure || m.cond.secure)
    }

    /// Вид заглушки геттера атрибута `m` интерфейса `i` (`shape::StubKind`): не-nullable
    /// интерфейс — пустой экземпляр, один на получатель (`per_context` — на контекст:
    /// статический и атрибут пространства имён; уточнение ADR 018 п. 1–2), иначе `Get`.
    fn attr_stub_kind(&self, i: &Iface, m: &Mem, per_context: bool) -> String {
        match self.attr_target(i, m) {
            Some(t) => format!(
                "Object {{ iface: {}, key: {}, cond: {}, per_context: {per_context} }}",
                self.s(&t.name),
                self.s(&format!("{}.{}", i.name, m.m.name)),
                self.cond_lit(Cond { secure: false, ..t.cond }),
            ),
            None => "Get".to_string(),
        }
    }

    fn is_callback(&self, n: &str) -> bool {
        self.m.callback_ifaces.contains(n)
    }

    /// Получатель реализованного члена `[Global]`-интерфейса (у таких членов нет
    /// `Signature`, WebIDL §3.7.6 шаг «this»): объект реализации интерфейса — до
    /// числа аргументов и их преобразования (`atob.call(document.body, x)` —
    /// `Illegal invocation` без `ToString(x)`). У прочих интерфейсов — пусто
    /// (получатель проверяет `Signature`).
    fn global_this(&self, n: &str, desc: &[String], wrap: bool) -> String {
        if !self.m.ifaces[n].ext.has("Global") || desc.is_empty() {
            return String::new();
        }
        // Тип Rust может быть общим у многих интерфейсов: ещё и `interface_name`.
        let ok: Vec<String> =
            desc.iter().map(|d| format!("crate::conv::as_interface::<D::{d}>(this_any, {}).is_some()", self.iface_no(n))).collect();
        let err = if wrap { "ctx.wrap(crate::conv::illegal_invocation())" } else { "crate::conv::illegal_invocation()" };
        format!("        if !({}) {{ return Err({err}); }}\n", ok.join(" || "))
    }

    /// Сеттер атрибута `m` интерфейса `n` проверяет число аргументов (`1 argument
    /// required`) — как Blink (`interface.py` `make_check_argument_length`): тип
    /// включает nullable или словарь, `any`, `[LegacyTreatNonObjectAsNull]`, у
    /// атрибута `[PutForwards]`, `[Replaceable]`; иначе `undefined` преобразуется
    /// как значение. Плюс общий путь `[CEReactions, Reflect]` элемента без иных
    /// атрибутов с побочным действием (`optimize_element_cereactions_reflect`,
    /// `PerformAttributeSetCEReactionsReflect`): `boolean`, `DOMString`,
    /// `[LegacyNullToEmptyString] DOMString`. Неподдержанный тип — с проверкой.
    fn setter_requires_arg(&self, n: &str, m: &Mem) -> bool {
        fn nullable_or_dict(e: &Gen<'_>, t: &Ty, idl: &Type) -> bool {
            match t {
                Ty::Nullable(_) | Ty::Dict(_) | Ty::Any | Ty::Callback(true) => true,
                Ty::Union(u) => u.members.iter().any(|(_, t)| nullable_or_dict(e, t, idl)),
                // Тип без варианта Rust — по IDL, как Blink.
                Ty::Unsupported(_) => e.idl_nullable_or_dict(idl, true),
                _ => false,
            }
        }
        let ext = &m.m.ext;
        if ext.has("PutForwards") || ext.has("Replaceable") || nullable_or_dict(self, &self.ty(&m.m.ty), &m.m.ty) {
            return true;
        }
        // Blink `optimize_element_cereactions_reflect`: атрибуты без побочного действия.
        const QUIET: &[&str] = &[
            "CEReactions", "Reflect", "Affects", "CrossOriginIsolated", "DeprecateAs", "Exposed",
            "InjectionMitigated", "IsolatedContext", "LogActivity", "LogAllWorlds", "Measure",
            "MeasureAs", "ReflectEmpty", "ReflectInvalid", "ReflectMissing", "ReflectOnly",
            "RuntimeCallStatsCounter", "RuntimeEnabled", "SecureContext", "URL", "Unscopable",
        ];
        if !(ext.has("CEReactions") && ext.has("Reflect")) || ext.0.iter().any(|(k, _)| !QUIET.contains(&k.as_str())) {
            return false;
        }
        let mut cur = Some(n.to_string());
        let mut element = false;
        for _ in 0..64 {
            let Some(c) = cur else { break };
            if c == "Element" {
                element = true;
                break;
            }
            cur = self.m.ifaces.get(&c).and_then(|i| i.parent.clone());
        }
        let t = self.resolve(&m.m.ty);
        let plain = t.ext.0.iter().all(|(k, _)| k == "LegacyNullToEmptyString");
        element && plain && !t.nullable && matches!(t.name.as_str(), "boolean" | "DOMString")
    }

    /// Blink `make_check_argument_length` по типу IDL: `does_include_nullable_or_dict`
    /// (nullable, словарь, объединение с таким членом; `typedef` раскрыт), а у
    /// самого типа (`top`, `unwrap()`) — ещё `any` и `[LegacyTreatNonObjectAsNull]`.
    fn idl_nullable_or_dict(&self, t: &Type, top: bool) -> bool {
        let t = self.resolve(t);
        t.nullable
            || self.m.dicts.contains_key(&t.name)
            || (t.name == "or" && t.args.iter().any(|a| self.idl_nullable_or_dict(a, false)))
            || (top && (t.name == "any" || t.ext.has("LegacyTreatNonObjectAsNull")))
    }

    /// Атрибут-обработчик события: не статический, не `readonly`, тип —
    /// `F?` с `[LegacyTreatNonObjectAsNull]` (HTML «event handler IDL attribute»).
    fn is_handler(&self, m: &Mem) -> bool {
        matches!(m.m.kind, MemberKind::Attr { readonly: false, is_static: false, .. })
            && matches!(self.ty(&m.m.ty), Ty::Nullable(t) if matches!(*t, Ty::Callback(true)))
    }

    /// Номер имени атрибута-обработчика в `HANDLER_NAMES`.
    fn handler_name_id(&mut self, name: &str) -> u32 {
        let i = match self.handler_names.iter().position(|n| n == name) {
            Some(i) => i,
            None => {
                self.handler_names.push(name.to_string());
                self.handler_names.len() - 1
            }
        };
        u32::try_from(i).expect("имён обработчиков меньше 2^32")
    }

    fn ty(&self, t: &Type) -> Ty {
        self.ty_depth(t, 0)
    }

    fn ty_depth(&self, t: &Type, depth: u32) -> Ty {
        let q = t.nullable;
        let n = t.name.as_str();
        if let Some((_, r)) = INTS.iter().find(|(i, _)| *i == n) {
            let mode = if t.ext.has("EnforceRange") {
                1
            } else if t.ext.has("Clamp") {
                2
            } else {
                0
            };
            return nullable(Ty::Int(r, mode), q);
        }
        let inner = |i: usize| self.ty_depth(&t.args[i], depth + 1);
        let base = match n {
            "DOMString" | "USVString" if t.ext.has("LegacyNullToEmptyString") => {
                Ty::Str(StrKind::NullEmpty)
            }
            "DOMString" | "USVString" => Ty::Str(StrKind::Plain),
            "ByteString" => Ty::Str(StrKind::Byte),
            "boolean" => Ty::Bool,
            "undefined" | "void" => return Ty::Undefined,
            "any" => return Ty::Any,
            "object" => Ty::Object,
            "float" | "double" => Ty::Float(if n == "float" { "f32" } else { "f64" }, true),
            "unrestricted float" => Ty::Float("f32", false),
            "unrestricted double" => Ty::Float("f64", false),
            "sequence" | "FrozenArray" if t.args.len() == 1 => {
                Ty::Seq(Box::new(inner(0)), n == "FrozenArray")
            }
            "Promise" if t.args.len() == 1 => return Ty::Promise(Box::new(inner(0))),
            "record" if t.args.len() == 2 => match inner(0) {
                k @ Ty::Str(_) => Ty::Record(Box::new(k), Box::new(inner(1))),
                _ => Ty::Unsupported("record с нестроковым ключом".into()),
            },
            _ if t.args.is_empty() && is_buffer_name(n) => {
                Ty::Buffer(n.to_string(), t.ext.has("AllowShared"), t.ext.has("PassAsSpan"))
            }
            "or" => return self.union_ty(t, depth),
            _ if !t.args.is_empty() => Ty::Unsupported(n.to_string()),
            _ if self.m.ifaces.contains_key(n) => Ty::Named(n.to_string()),
            _ if self.m.enums.contains_key(n) => Ty::Enum(n.to_string()),
            _ if self.m.dicts.contains_key(n) => Ty::Dict(n.to_string()),
            _ => match (self.m.callbacks.get(n), self.m.typedefs.get(n)) {
                (Some(legacy), _) => Ty::Callback(*legacy),
                (None, Some(td)) if depth < 8 => {
                    // Атрибуты типа в месте использования дополняют typedef.
                    let mut td = td.clone();
                    td.ext.0.extend(t.ext.0.iter().cloned());
                    let resolved = self.ty_depth(&td, depth + 1);
                    if matches!(resolved, Ty::Nullable(_)) {
                        return resolved;
                    }
                    resolved
                }
                _ => Ty::Unsupported(n.to_string()),
            },
        };
        nullable(base, q)
    }

    /// `typedef` раскрыт (атрибуты типа в месте использования дополняют его,
    /// `?` — от любого из двух).
    fn resolve(&self, t: &Type) -> Type {
        let mut t = t.clone();
        for _ in 0..8 {
            let Some(td) = self.m.typedefs.get(&t.name) else { break };
            let mut r = td.clone();
            r.ext.0.extend(t.ext.0.iter().cloned());
            r.nullable |= t.nullable;
            t = r;
        }
        t
    }

    /// Объединение (WebIDL §3.2.24): плоские члены (`typedef` и вложенные
    /// объединения раскрыты), `?` члена — объединение `?`. Интерфейсы вне среза
    /// не различаются (их платформенных объектов страница получить не может) и
    /// выпадают; один оставшийся член — сам этот тип. Член без варианта Rust —
    /// объединение не поддержано.
    fn union_ty(&self, t: &Type, depth: u32) -> Ty {
        fn flat(g: &Gen, t: &Type, out: &mut Vec<Type>, nullable: &mut bool) {
            for a in &t.args {
                let a = g.resolve(a);
                *nullable |= a.nullable;
                if a.name == "or" {
                    flat(g, &a, out, nullable);
                } else {
                    out.push(Type { nullable: false, ..a });
                }
            }
        }
        let mut members = Vec::new();
        let mut nullable = t.nullable;
        flat(self, t, &mut members, &mut nullable);
        // `BufferSource`: `ArrayBuffer` или представление — один буферный тип.
        let mut names: Vec<&str> = members.iter().map(|m| m.name.as_str()).collect();
        names.sort_unstable();
        let idl = union_text(&members);
        if names == ["ArrayBuffer", "ArrayBufferView"] {
            let shared = t.ext.has("AllowShared") || members.iter().all(|m| m.ext.has("AllowShared"));
            return nullable_ty(Ty::Buffer(idl, shared, t.ext.has("PassAsSpan")), nullable);
        }
        let mut out: Vec<(String, Ty)> = Vec::new();
        // Trusted Types из среза рядом со строкой — часть строкового члена (`StrKind::Trusted`).
        let has_str = members.iter().any(|m| matches!(self.ty_depth(m, depth + 1), Ty::Str(_)));
        let mut trusted = 0u8;
        for m in &members {
            let ty = self.ty_depth(m, depth + 1);
            if matches!(&ty, Ty::Named(n) if !self.in_slice(n) && !self.is_callback(n)) {
                continue;
            }
            if let Some(bit) = TRUSTED.iter().position(|t| *t == m.name).filter(|_| has_str) {
                trusted |= 1 << bit;
                continue;
            }
            let Some(name) = self.member_name(&ty, m) else {
                return Ty::Unsupported(format!("объединение с {}", m.name));
            };
            if out.iter().any(|(n, _)| *n == name) {
                return Ty::Unsupported(format!("объединение: два члена {name}"));
            }
            out.push((name, ty));
        }
        if trusted != 0 {
            for (_, ty) in &mut out {
                match ty {
                    Ty::Str(StrKind::Plain) => *ty = Ty::Str(StrKind::Trusted(trusted, false)),
                    Ty::Str(StrKind::NullEmpty) => *ty = Ty::Str(StrKind::Trusted(trusted, true)),
                    _ => {}
                }
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        let base = match out.len() {
            0 => return Ty::Unsupported("объединение без членов".into()),
            1 => out.pop().expect("один член").1,
            _ => {
                // WebIDL: не больше одного члена вида «последовательность» и одного из
                // «словарь, запись, колбэк-интерфейс» (иначе неразличимы).
                let count = |f: &dyn Fn(&Ty) -> bool| out.iter().filter(|(_, t)| f(t)).count();
                // Перечисление — строковый тип: другого строкового члена (и второго
                // перечисления) быть не может (WebIDL §2.13.24 «distinguishable»).
                if count(&|t| matches!(t, Ty::Str(_) | Ty::Enum(_))) > 1 && count(&|t| matches!(t, Ty::Enum(_))) > 0 {
                    return Ty::Unsupported(format!("объединение {idl}: перечисление и другой строковый тип неразличимы"));
                }
                // `ArrayBufferView` неразличим с `DataView` и типизированными массивами.
                let view = |t: &Ty| matches!(t, Ty::Buffer(n, ..) if n != "ArrayBuffer");
                let any_view = |t: &Ty| matches!(t, Ty::Buffer(n, ..) if n == "ArrayBufferView");
                if count(&|t| matches!(t, Ty::Seq(..))) > 1
                    || count(&|t| matches!(t, Ty::Dict(_) | Ty::Record(..)) || matches!(t, Ty::Named(n) if self.is_callback(n))) > 1
                    || (count(&any_view) > 0 && count(&view) > 1)
                {
                    return Ty::Unsupported(format!("объединение {idl}: неразличимые члены"));
                }
                Ty::Union(Union {
                    name: out.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>().join("Or"),
                    idl,
                    members: out,
                })
            }
        };
        nullable_ty(base, nullable)
    }

    /// Имя варианта члена объединения (часть имени перечисления Rust, как
    /// `V8Union…` Blink): интерфейс, словарь, колбэк — имя IDL; строки — `String`;
    /// `boolean` — `Boolean`; `undefined` (только в исходе) — `Undefined`; числа — `Long`, `UnrestrictedDouble`…; `object` —
    /// `Object`; `sequence<T>` — `Sequence` + имя `T`, `FrozenArray<T>` —
    /// `FrozenArray` + имя `T`, `record<K, V>` — `Record` + имена `K`, `V`.
    /// Иное — `None` (не поддержано).
    fn member_name(&self, ty: &Ty, m: &Type) -> Option<String> {
        let arg = |i: usize| self.resolve(&m.args[i]);
        Some(match ty {
            Ty::Named(n) | Ty::Dict(n) | Ty::Enum(n) => n.clone(),
            Ty::Callback(_) => m.name.clone(),
            Ty::Str(_) => "String".into(),
            Ty::Bool => "Boolean".into(),
            Ty::Undefined => "Undefined".into(),
            Ty::Object => "Object".into(),
            Ty::Int(..) | Ty::Float(..) => m
                .name
                .split(' ')
                .map(|w| {
                    let mut c = w.chars();
                    c.next().map(|f| f.to_ascii_uppercase().to_string() + c.as_str()).unwrap_or_default()
                })
                .collect(),
            Ty::Seq(t, frozen) => {
                let kind = if *frozen { "FrozenArray" } else { "Sequence" };
                format!("{kind}{}", self.member_name(t, &arg(0))?)
            }
            Ty::Record(k, v) => format!("Record{}{}", self.member_name(k, &arg(0))?, self.member_name(v, &arg(1))?),
            // Член-буфер — один тип (`BufferSource` раскрыт в `ArrayBuffer`, `ArrayBufferView`).
            Ty::Buffer(n, ..) if is_buffer_name(n) => n.clone(),
            _ => return None,
        })
    }

    /// Тип поддержан для аргумента и значения атрибута (`Promise<T>` — только
    /// исход члена, см. [`Self::supported_ret`]).
    fn supported(&self, t: &Ty) -> bool {
        self.supported_in(t, &mut Vec::new())
    }

    /// [`Self::supported`] с цепочкой словарей, которые уже проверяются
    /// (словарь, содержащий сам себя, не поддержан).
    fn supported_in(&self, t: &Ty, seen: &mut Vec<String>) -> bool {
        match t {
            Ty::Str(_)
            | Ty::Bool
            | Ty::Undefined
            | Ty::Int(..)
            | Ty::Float(..)
            | Ty::Any
            | Ty::Object
            | Ty::Callback(..)
            | Ty::Buffer(..)
            | Ty::Enum(_) => true,
            Ty::Named(n) => self.in_slice(n) || self.is_callback(n),
            Ty::Union(u) => u.members.iter().all(|(_, t)| self.supported_in(t, seen)),
            Ty::Dict(n) => {
                if seen.contains(n) {
                    return false;
                }
                seen.push(n.clone());
                let ok = self.dict_chain(n).iter().all(|d| {
                    self.dict_members(d).all(|m| {
                        let t = self.ty(&m.ty);
                        self.supported_field(&t, seen)
                    })
                });
                seen.pop();
                ok
            }
            // `Gc<…>` прямо в `Vec<…>` ловит `./x lint` (ADR 001): последовательность
            // объектов интерфейсов не поддержана. Объединение с интерфейсом — можно:
            // `Gc` — точно укоренённый хендл области (ADR 014 п. 1, SPEC `untra-js`).
            Ty::Seq(t, _) => {
                let union = matches!(&**t, Ty::Union(_)) || matches!(&**t, Ty::Nullable(u) if matches!(**u, Ty::Union(_)));
                !matches!(**t, Ty::Undefined)
                    && (union || self.erased(t) || !self.holds_gc(t))
                    && self.supported_in(t, seen)
            }
            Ty::Record(_, t) => !matches!(**t, Ty::Undefined) && !self.holds_gc(t) && self.supported_in(t, seen),
            Ty::Nullable(t) => self.supported_in(t, seen),
            Ty::Promise(_) | Ty::Unsupported(_) => false,
        }
    }

    /// Тип члена словаря: как аргумент, а ещё `Promise<T>` (промис JS) и
    /// интерфейс вне среза (объект, проверенный по шаблону интерфейса).
    fn supported_field(&self, t: &Ty, seen: &mut Vec<String>) -> bool {
        match t {
            Ty::Promise(_) => true,
            Ty::Nullable(t) => self.supported_field(t, seen),
            // Последовательность интерфейса вне среза — объекты, проверенные по шаблону.
            Ty::Seq(e, _) if self.foreign(e).is_some() => true,
            t if self.foreign(t).is_some() => true,
            t => self.supported_in(t, seen),
        }
    }

    /// Интерфейс вне среза, у которого есть шаблон (выставлен в окне).
    fn foreign<'t>(&self, t: &'t Ty) -> Option<&'t str> {
        match t {
            Ty::Named(n)
                if !self.in_slice(n)
                    && !self.is_callback(n)
                    && self.m.ifaces.get(n).is_some_and(|i| !i.cond.never()) =>
            {
                Some(n)
            }
            _ => None,
        }
    }

    /// Члены словаря `n` (свои), выставленные хоть на одной платформе. Член с
    /// условием «никогда» (выключенный признак) в словаре отсутствует: не
    /// читается из объекта, не ставится в исход, поля нет — как в Blink, где
    /// `[RuntimeEnabled]` выключенного признака снимает член целиком.
    fn dict_members(&self, n: &str) -> impl Iterator<Item = &'a super::model::DictMember> + use<'a> {
        self.m.dicts[n].members.iter().filter(|x| !x.cond.never())
    }

    /// Оценка сверху размера типа Rust (64 бита; `Option` — плюс слово, хотя
    /// часто без него): детерминированно, без раскладки rustc.
    fn est_size(&self, t: &Ty, depth: u32) -> usize {
        match t {
            Ty::Bool | Ty::Undefined | Ty::Enum(_) => 1,
            Ty::Int(..) | Ty::Float(..) => 8,
            Ty::Str(_) | Ty::Seq(..) | Ty::Record(..) => 24,
            Ty::Buffer(..) => 32,
            Ty::Nullable(i) => self.est_size(i, depth) + 8,
            Ty::Union(u) => 8 + u.members.iter().map(|(_, m)| self.est_size(m, depth)).max().unwrap_or(0),
            Ty::Dict(_) if depth > 8 => 8,
            Ty::Dict(n) => self
                .dict_chain(n)
                .iter()
                .filter_map(|d| self.m.dicts.get(d))
                .flat_map(|d| d.members.iter())
                .map(|m| self.est_size(&self.ty(&m.ty), depth + 1) + if m.required || m.default.is_some() { 0 } else { 8 })
                .sum(),
            _ => 16,
        }
    }

    /// Вариант-словарь объединения `u` в `Box`: он больше всех остальных вариантов
    /// на порог clippy `large_enum_variant` или больше (оценка [`Self::est_size`]).
    fn boxed(&self, u: &Union, v: &str) -> bool {
        let Some((_, t)) = u.members.iter().find(|(x, _)| x == v) else {
            return false;
        };
        if !matches!(t, Ty::Dict(_)) {
            return false;
        }
        let own = self.est_size(t, 0);
        let rest = u
            .members
            .iter()
            .filter(|(x, _)| x != v)
            .map(|(_, m)| self.est_size(m, 0))
            .max()
            .unwrap_or(0);
        own >= rest + LARGE_VARIANT
    }

    /// У словаря или предка есть член `required` (Blink `has_required_member`: все
    /// члены, в том числе с условием) — `null`/`undefined` не годятся.
    fn dict_required(&self, n: &str) -> bool {
        self.dict_chain(n).iter().filter_map(|d| self.m.dicts.get(d)).any(|d| d.members.iter().any(|m| m.required))
    }

    /// Словарь и его предки, от самого базового.
    fn dict_chain(&self, n: &str) -> Vec<String> {
        let mut v = vec![n.to_string()];
        let mut cur = self.m.dicts.get(n).and_then(|d| d.parent.clone());
        while let Some(p) = cur {
            if v.contains(&p) || v.len() > 16 {
                break;
            }
            cur = self.m.dicts.get(&p).and_then(|d| d.parent.clone());
            v.push(p);
        }
        v.reverse();
        v
    }

    /// Значение типа содержит `Gc` (объект интерфейса среза; у
    /// `polymorphic` — укоренённый `AnyGc`, не `Gc`).
    fn holds_gc(&self, t: &Ty) -> bool {
        match t {
            Ty::Named(n) => !self.is_callback(n) && !self.poly.contains(n),
            Ty::Seq(e, _) if self.erased(e) => false,
            Ty::Seq(t, _) | Ty::Record(_, t) | Ty::Nullable(t) | Ty::Promise(t) => self.holds_gc(t),
            Ty::Union(u) => u.members.iter().any(|(_, t)| self.holds_gc(t)),
            Ty::Dict(n) => self.needs_d(&Ty::Dict(n.clone())),
            _ => false,
        }
    }

    /// Элемент последовательности — объект интерфейса среза (не `polymorphic`):
    /// значение — `untra_js::AnyGc` (тип `D::I` проверен), а не `Gc` в `Vec`.
    fn erased(&self, t: &Ty) -> bool {
        matches!(t, Ty::Named(n) if self.in_slice(n) && !self.is_callback(n) && !self.poly.contains(n))
    }

    /// Тип Rust значения зависит от `D` (объект интерфейса среза).
    fn needs_d(&self, t: &Ty) -> bool {
        match t {
            Ty::Seq(e, _) if self.erased(e) => false,
            Ty::Named(n) => self.in_slice(n) && !self.is_callback(n) && !self.poly.contains(n),
            Ty::Seq(t, _) | Ty::Record(_, t) | Ty::Nullable(t) | Ty::Promise(t) => self.needs_d(t),
            Ty::Union(u) => u.members.iter().any(|(_, t)| self.needs_d(t)),
            Ty::Dict(n) => self.dict_chain(n).iter().any(|d| {
                self.dict_members(d).any(|m| {
                    let t = self.ty(&m.ty);
                    !self.opaque_field(&t) && self.needs_d(&t)
                })
            }),
            _ => false,
        }
    }

    /// Преобразование значения обращается к `D` (интерфейс среза, в том числе
    /// `polymorphic`).
    fn uses_d(&self, t: &Ty) -> bool {
        match t {
            Ty::Named(n) => self.in_slice(n) && !self.is_callback(n),
            // Строка Trusted Types распознаёт объекты `D::Trusted*`.
            Ty::Str(StrKind::Trusted(mask, _)) => *mask != 0,
            Ty::Seq(t, _) | Ty::Record(_, t) | Ty::Nullable(t) | Ty::Promise(t) => self.uses_d(t),
            Ty::Union(u) => u.members.iter().any(|(_, t)| self.uses_d(t)),
            Ty::Dict(n) => self.dict_chain(n).iter().any(|d| {
                self.dict_members(d).any(|m| {
                    let t = self.ty(&m.ty);
                    !self.opaque_field(&t) && self.uses_d(&t)
                })
            }),
            _ => false,
        }
    }

    /// Имя функции преобразования словаря или объединения с `::<D>`, если нужно.
    fn conv_fn(&self, t: &Ty) -> String {
        let name = match t {
            Ty::Dict(n) => format!("dict_{}", snake(n)),
            Ty::Union(u) => format!("union_{}", snake(&u.name)),
            _ => unreachable!("conv_fn: {t:?}"),
        };
        if self.uses_d(t) { format!("{name}::<D>") } else { name }
    }

    /// Параметры обобщения функции преобразования.
    fn fn_generics(&self, t: &Ty) -> &'static str {
        if self.uses_d(t) { "<'s, D: DomTypes>" } else { "<'s>" }
    }

    /// Тип Rust значения держит хендл области (`'s`).
    fn needs_s(&self, t: &Ty) -> bool {
        match t {
            Ty::Any | Ty::Object | Ty::Callback(_) | Ty::Named(_) | Ty::Promise(_) | Ty::Buffer(..) => true,
            Ty::Seq(t, _) | Ty::Record(_, t) | Ty::Nullable(t) => self.needs_s(t),
            Ty::Union(u) => u.members.iter().any(|(_, t)| self.needs_s(t)),
            Ty::Dict(n) => self.dict_chain(n).iter().any(|d| {
                self.dict_members(d).any(|m| self.needs_s(&self.ty(&m.ty)))
            }),
            _ => false,
        }
    }

    /// Параметры обобщения сгенерированного типа: `""`, `<'s>` или `<'s, D>`.
    fn generics(&self, t: &Ty) -> &'static str {
        match (self.needs_s(t), self.needs_d(t)) {
            (_, true) => "<'s, D>",
            (true, false) => "<'s>",
            (false, false) => "",
        }
    }

    /// Тип поддержан как исход члена (`FrozenArray<T>` — замороженный массив,
    /// `glue::frozen_array`; в том числе в члене словаря-исхода; последовательность
    /// объектов интерфейса среза — `Vec<untra_js::AnyGc>`, как аргументом).
    fn supported_ret(&self, t: &Ty) -> bool {
        let t = match t {
            Ty::Promise(t) => t,
            t => t,
        };
        self.supported(t)
    }

    /// `sequence<I>`, где `I` — интерфейс вне среза: исход операции (не перегрузок, не
    /// атрибута) — `Vec<untra_js::JsObject>`, как член словаря ([`Self::field_rust_ty`]).
    fn foreign_seq(&self, t: &Ty) -> bool {
        matches!(t, Ty::Seq(e, false) if self.foreign(e).is_some())
    }

    /// Есть ли у интерфейса или его предков выставленный член с признаком `f`.
    fn chain_has(&self, i: &Iface, f: impl Fn(&Mem) -> bool) -> bool {
        let mut cur = Some(i);
        while let Some(x) = cur {
            if x.members.iter().any(|m| !m.cond.never() && f(m)) {
                return true;
            }
            cur = x.parent.as_deref().and_then(|p| self.m.ifaces.get(p));
        }
        false
    }

    fn ancestors(&self, n: &str) -> Vec<String> {
        let mut v = Vec::new();
        let mut cur = self.m.ifaces.get(n).and_then(|i| i.parent.clone());
        while let Some(p) = cur {
            if !self.in_slice(&p) {
                break;
            }
            cur = self.m.ifaces.get(&p).and_then(|i| i.parent.clone());
            v.push(p);
        }
        v
    }

    fn descendants(&self, n: &str) -> Vec<String> {
        let mut v = vec![n.to_string()];
        for o in &self.order {
            if o != n && self.ancestors(o).iter().any(|a| a == n) {
                v.push(o.clone());
            }
        }
        v
    }

    fn rust_ty(&self, t: &Ty) -> String {
        match t {
            Ty::Str(_) => "String".into(),
            Ty::Bool => "bool".into(),
            Ty::Undefined => "()".into(),
            Ty::Int(r, _) | Ty::Float(r, _) => (*r).into(),
            Ty::Any => "untra_js::JsValue<'s>".into(),
            Ty::Object | Ty::Callback(true) => "untra_js::JsObject<'s>".into(),
            Ty::Callback(false) => "untra_js::JsFunction<'s>".into(),
            Ty::Union(u) => format!("{}{}", u.name, self.generics(t)),
            Ty::Dict(n) => format!("{n}{}", self.generics(t)),
            Ty::Named(n) if self.is_callback(n) => "untra_js::JsObject<'s>".into(),
            Ty::Named(n) if self.poly.contains(n) => "untra_js::AnyGc<'s>".into(),
            // Интерфейс вне среза (аргумент перегрузки, см. `kept_in`) — объект заглушки формы.
            t if self.foreign(t).is_some() => "untra_js::JsObject<'s>".into(),
            Ty::Named(n) => format!("untra_js::Gc<'s, D::{n}>"),
            Ty::Enum(n) => n.clone(),
            Ty::Buffer(..) => "untra_js::JsBuffer<'s>".into(),
            Ty::Seq(t, _) if self.erased(t) => "Vec<untra_js::AnyGc<'s>>".into(),
            t if self.foreign_seq(t) => "Vec<untra_js::JsObject<'s>>".into(),
            Ty::Seq(t, _) => format!("Vec<{}>", self.rust_ty(t)),
            Ty::Record(k, v) => format!("Vec<({}, {})>", self.rust_ty(k), self.rust_ty(v)),
            Ty::Promise(t) => format!("untra_js::Fallible<{}>", self.rust_ty(t)),
            Ty::Nullable(t) => format!("Option<{}>", self.rust_ty(t)),
            Ty::Unsupported(u) => panic!("неподдерживаемый тип {u}"),
        }
    }

    /// Член словаря — `JsObject` без `D` ([`Self::field_rust_ty`]): `Promise<T>` (в том числе
    /// `Promise<T>?`) и интерфейс вне среза.
    fn opaque_field(&self, t: &Ty) -> bool {
        match t {
            Ty::Promise(_) => true,
            Ty::Nullable(i) => matches!(**i, Ty::Promise(_)),
            t => self.foreign(t).is_some(),
        }
    }

    /// Тип Rust члена словаря: `Promise<T>` и интерфейс вне среза — `JsObject`.
    fn field_rust_ty(&self, t: &Ty) -> String {
        match t {
            Ty::Promise(_) => "untra_js::JsObject<'s>".into(),
            Ty::Nullable(i) if matches!(**i, Ty::Promise(_)) || self.foreign(i).is_some() => {
                "Option<untra_js::JsObject<'s>>".into()
            }
            t if self.foreign(t).is_some() => "untra_js::JsObject<'s>".into(),
            Ty::Seq(e, _) if self.foreign(e).is_some() => "Vec<untra_js::JsObject<'s>>".into(),
            t => self.rust_ty(t),
        }
    }

    /// Преобразование значения члена словаря `v` (см. [`Self::conv_arg`]).
    fn field_conv(&self, t: &Ty, v: &str) -> String {
        match t {
            Ty::Promise(_) => format!("crate::conv::promise_arg(scope, {v})?"),
            Ty::Nullable(i) if matches!(**i, Ty::Promise(_)) || self.foreign(i).is_some() => format!(
                "if {v}.is_null_or_undefined() {{ None }} else {{ Some({}) }}",
                self.field_conv(i, v)
            ),
            t if self.foreign(t).is_some() => {
                let n = self.foreign(t).expect("интерфейс вне среза");
                format!("crate::conv::foreign(scope, {v}, &ctx, \"{n}\")?")
            }
            Ty::Seq(e, _) if self.foreign(e).is_some() => {
                let n = self.foreign(e).expect("интерфейс вне среза");
                format!("crate::conv::sequence(scope, {v}, &ctx, {}, |scope, e| {{ let x = crate::conv::foreign(scope, e, &ctx, \"{n}\")?; Ok(x) }})?", Self::blink_elem(t))
            }
            t => {
                // Член-интерфейс: текст Blink `Failed to convert value to 'I'.` (Chrome 157).
                let inner = match t {
                    Ty::Nullable(i) => &**i,
                    t => t,
                };
                let iface = matches!(inner, Ty::Named(n) if !self.is_callback(n));
                self.conv_arg(t, v, if iface { "crate::conv::ELEMENT" } else { "0" }, false, 0)
            }
        }
    }

    /// Проверка «`AnyGc` `a` — объект интерфейса `n` или потомка из среза».
    fn poly_check(&self, n: &str, a: &str) -> String {
        self.descendants(n)
            .iter()
            .map(|d| format!("{a}.downcast::<D::{d}>().is_some()"))
            .collect::<Vec<_>>()
            .join(" || ")
    }

    /// Выражение: значение `v` (выражение `Local<Value>`, без побочных эффектов)
    /// как IDL-тип `t`. `index` — выражение номера аргумента (0 — значение
    /// сеттера); `setter` — значение атрибута (неверное значение перечисления
    /// игнорируется — `return`, WebIDL §3.7.6). Ошибка — `?` с текстом Chrome.
    fn conv_arg(&self, t: &Ty, v: &str, index: &str, setter: bool, depth: u32) -> String {
        self.conv_arg_in(t, v, index, setter, depth, "&ctx")
    }

    /// [`Self::conv_arg`] с выражением `&Ctx` ошибки `cx`.
    fn conv_arg_in(&self, t: &Ty, v: &str, index: &str, setter: bool, depth: u32, cx: &str) -> String {
        let d = depth;
        match t {
            Ty::Str(StrKind::Plain) => format!("crate::conv::string(scope, {v}, {cx})?"),
            Ty::Str(StrKind::NullEmpty) => format!("crate::conv::string_null_empty(scope, {v}, {cx})?"),
            Ty::Str(StrKind::Byte) => format!("crate::conv::byte_string(scope, {v}, {cx})?"),
            Ty::Str(StrKind::Trusted(mask, null_empty)) => {
                // Объект Trusted Types — его строка (без кода страницы), иное — `ToString`.
                let mut pick = String::new();
                for (bit, i) in TRUSTED.iter().enumerate() {
                    if mask & (1 << bit) == 0 {
                        continue;
                    }
                    write!(
                        pick,
                        "if t{d}.is_none() && let Some(a{d}) = a{d} && let Some(t) = crate::conv::as_interface::<D::{i}>(a{d}, {}) {{ t{d} = Some(<D::{i} as {i}Methods<D>>::to_string(t, untra_js_core::glue::cx(scope))); }} ",
                        self.iface_no(i)
                    )
                    .unwrap();
                }
                let plain = if *null_empty { "string_null_empty" } else { "string" };
                format!(
                    "{{ let mut t{d}: Option<String> = None; let a{d} = untra_js_core::v8::Local::<untra_js_core::v8::Object>::try_from({v}).ok().and_then(|o| untra_js_core::glue::unwrap_any(scope, o)); {pick}match t{d} {{ Some(s) => s, None => crate::conv::{plain}(scope, {v}, {cx})? }} }}"
                )
            }
            Ty::Bool => format!("{v}.boolean_value(scope)"),
            Ty::Int(r, mode) => format!("crate::conv::int::<{r}>(scope, {v}, {cx}, {mode})?"),
            Ty::Float(r, restricted) => {
                let f = if *r == "f32" { "float" } else { "double" };
                format!("crate::conv::{f}(scope, {v}, {cx}, {restricted})?")
            }
            Ty::Any => format!("untra_js_core::glue::js_value({v})"),
            Ty::Object => format!("crate::conv::object({v}, {cx}, {index})?"),
            Ty::Buffer(idl, shared, span) => {
                format!("crate::conv::buffer(scope, {v}, {cx}, {index}, {}, {shared}, {span})?", lit(idl))
            }
            Ty::Callback(false) => format!("crate::conv::function({v}, {cx}, {index})?"),
            // WebIDL §3.2.20 и Blink: с `[LegacyTreatNonObjectAsNull]` — любой объект.
            Ty::Callback(true) => format!("crate::conv::callback_object({v}, {cx}, {index})?"),
            Ty::Union(_) => format!("{}(scope, {v}, {cx}, {index})?", self.conv_fn(t)),
            Ty::Dict(n) => format!(
                "{{ let o{d} = crate::conv::dict_object({v}, {cx}, \"{n}\", {})?; {}(scope, o{d}, {cx})? }}",
                self.dict_required(n),
                self.conv_fn(t)
            ),
            Ty::Named(n) if self.is_callback(n) => {
                format!("crate::conv::callback(scope, {v}, {cx}, {index}, \"{n}\")?")
            }
            Ty::Named(n) if self.poly.contains(n) => format!(
                "crate::conv::interface_any(scope, {v}, {cx}, {index}, \"{n}\", |a{d}| {})?",
                self.poly_check(n, &format!("a{d}"))
            ),
            Ty::Named(n) if self.foreign(t).is_some() => {
                format!("crate::conv::foreign_arg(scope, {v}, {cx}, {index}, \"{n}\")?")
            }
            Ty::Named(n) => {
                format!("crate::conv::interface::<D::{n}>(scope, {v}, {cx}, {index}, {})?", self.iface_no(n))
            }
            Ty::Enum(n) if setter => format!(
                "match crate::conv::enum_try(scope, {v}, {cx}, {n}::from_idl)? {{ Some(e) => e, None => return Ok(None) }}"
            ),
            Ty::Enum(n) => format!(
                "crate::conv::enum_value(scope, {v}, {cx}, \"{n}\", {n}::from_idl)?"
            ),
            // Объекты интерфейса среза в последовательности — `AnyGc` (без `Gc` в `Vec`).
            Ty::Seq(t, _) if self.erased(t) => format!(
                "crate::conv::sequence(scope, {v}, {cx}, {}, |scope, v{d}| {{ let x: untra_js::AnyGc<'_> = {}.into(); Ok(x) }})?",
                Self::blink_elem(t),
                self.conv_arg_in(t, &format!("v{d}"), "crate::conv::ELEMENT", false, d + 1, cx)
            ),
            Ty::Seq(t, _) => format!(
                "crate::conv::sequence(scope, {v}, {cx}, {}, {})?",
                Self::blink_elem(t),
                self.each(t, index, d, cx)
            ),
            Ty::Record(k, t) => format!(
                "crate::conv::record(scope, {v}, {cx}, {}, {})?",
                self.each(k, index, d, cx),
                self.each(t, index, d + 1, cx)
            ),
            Ty::Nullable(inner) => match &**inner {
                // Сеттер и аргумент: не объект — `null`, любой объект — значение.
                Ty::Callback(true) => format!("crate::conv::handler({v})"),
                _ => format!(
                    "if {v}.is_null_or_undefined() {{ None }} else {{ Some({}) }}",
                    self.conv_arg_in(inner, v, index, setter, d, cx)
                ),
            },
            Ty::Undefined | Ty::Promise(_) | Ty::Unsupported(_) => {
                panic!("нет преобразования для {t:?}")
            }
        }
    }

    /// Замыкание преобразования элемента последовательности или ключа/значения
    /// записи: `|scope, vD| { … }`.
    fn each(&self, t: &Ty, index: &str, d: u32, cx: &str) -> String {
        // Элемент-интерфейс и `object`: текст Blink без номера аргумента (`ELEMENT`;
        // Chrome 157: `AbortSignal.any([1])`, `port.postMessage(1, [1])`).
        let element = matches!(t, Ty::Named(n) if !self.is_callback(n))
            || matches!(t, Ty::Object)
            || matches!(t, Ty::Nullable(i) if matches!(**i, Ty::Object));
        let index = if element { "crate::conv::ELEMENT" } else { index };
        // `object`, `any`, колбэки область не спрашивают (`sequence<object> transfer`).
        let scope = if Self::conv_uses_scope(t) { "scope" } else { "_" };
        format!(
            "|{scope}, v{d}| {{ let x = {}; Ok(x) }}",
            self.conv_arg_in(t, &format!("v{d}"), index, false, d + 1, cx)
        )
    }

    /// Размер элемента вектора Blink (`ImplType` `IDLSequence<T>`, 64 бита) для
    /// предела `conv::sequence` (`Vector::MaxCapacity()`): числа и `boolean` — свой
    /// размер, строка — `String` (указатель), `Member<T>` (интерфейс, словарь,
    /// объединение, колбэк, буфер; Oilpan со сжатием указателей) — 4,
    /// `std::optional<T>` — вдвое, остальное (`ScriptValue`, `Vector`, перечисление
    /// `V8Enum`, промис) — 16. По памяти о раскладке Blink: предел наблюдаем только у
    /// длин, при которых Chrome резервирует гигабайты.
    fn blink_elem(t: &Ty) -> usize {
        match t {
            Ty::Bool => 1,
            Ty::Int(r, _) | Ty::Float(r, _) => r[1..].parse::<usize>().map_or(8, |b| b / 8),
            Ty::Str(_) => 8,
            Ty::Named(_) | Ty::Dict(_) | Ty::Union(_) | Ty::Callback(_) | Ty::Buffer(..) => 4,
            Ty::Nullable(i) => match **i {
                Ty::Bool | Ty::Int(..) | Ty::Float(..) => 2 * Self::blink_elem(i),
                _ => Self::blink_elem(i),
            },
            _ => 16,
        }
    }

    /// Нужна ли преобразованию [`Self::conv_arg_in`] типа `t` область `scope`.
    fn conv_uses_scope(t: &Ty) -> bool {
        match t {
            Ty::Any | Ty::Object | Ty::Callback(_) => false,
            Ty::Nullable(inner) => !matches!(**inner, Ty::Callback(true)) && Self::conv_uses_scope(inner),
            _ => true,
        }
    }

    /// Выражение `Local<'s, Value>` из значения Rust `r` (имя переменной).
    fn ret_expr(&self, t: &Ty, r: &str, depth: u32) -> String {
        self.ret_rx(t, r, depth, None)
    }

    /// Исход нестатического члена с получателем `recv` (выражение `Local<Object>`):
    /// новые объекты исхода — в realm получателя (ADR 039; Blink
    /// `ScriptState::ForRelevantRealm` на весь `ToV8`). Обёртка интерфейса —
    /// `conv::wrap_to_js_in` (готовая — без поиска контекста), массив, запись и
    /// словарь — целиком в `conv::in_realm`.
    fn ret_in(&self, t: &Ty, r: &str, recv: &str) -> String {
        self.ret_rx(t, r, 0, Some(recv))
    }

    fn ret_rx(&self, t: &Ty, r: &str, depth: u32, recv: Option<&str>) -> String {
        let d = depth;
        let local = "untra_js_core::v8::Local<'s, untra_js_core::v8::Value>";
        let wrap = |g: &str| match recv {
            Some(o) => format!("crate::conv::wrap_to_js_in(scope, {g}, {o})?"),
            None => format!("crate::conv::wrap_to_js(scope, {g})?"),
        };
        if let Some(o) = recv
            && matches!(t, Ty::Dict(_) | Ty::Seq(..) | Ty::Record(..))
        {
            let inner = self.ret_rx(t, r, d, None);
            let body = match inner.strip_suffix('?') {
                Some(e) if !e.ends_with('}') => e.to_string(),
                _ => format!("Ok({inner})"),
            };
            return format!(
                "crate::conv::in_realm(scope, {o}, |scope| -> untra_js::Fallible<{local}> {{ {body} }})?"
            );
        }
        match t {
            Ty::Str(_) => format!("crate::conv::str_to_js(scope, &{r})?"),
            Ty::Bool => format!("untra_js_core::v8::Boolean::new(scope, {r}).into()"),
            Ty::Undefined => "untra_js_core::v8::undefined(scope).into()".into(),
            Ty::Int(..) => format!("crate::conv::num_to_js(scope, crate::conv::Int::to_f64({r}))"),
            Ty::Float("f32", _) => format!("crate::conv::num_to_js(scope, f64::from({r}))"),
            Ty::Float(..) => format!("crate::conv::num_to_js(scope, {r})"),
            Ty::Any => format!("untra_js_core::glue::value_local({r})"),
            Ty::Object | Ty::Callback(true) => {
                format!("untra_js_core::glue::object_local({r}).into()")
            }
            Ty::Callback(false) => format!("untra_js_core::glue::function_local({r}).into()"),
            Ty::Buffer(..) => format!("untra_js_core::glue::buffer_local({r}).into()"),
            Ty::Union(u) => {
                let arms: Vec<String> = u
                    .members
                    .iter()
                    .map(|(v, t)| {
                        let bound = if matches!(t, Ty::Undefined) { "()".to_string() } else { format!("u{d}") };
                        format!(
                            "{}::{v}({bound}) => {{ let e{d}: {local} = {}; e{d} }}",
                            u.name,
                            self.ret_rx(t, &if self.boxed(u, v) { format!("*u{d}") } else { format!("u{d}") }, d + 1, recv)
                        )
                    })
                    .collect();
                format!("match {r} {{ {} }}", arms.join(", "))
            }
            Ty::Named(n) if self.is_callback(n) => {
                format!("untra_js_core::glue::object_local({r}).into()")
            }
            Ty::Named(n) if self.poly.contains(n) => {
                // Перевод — одна общая функция на интерфейс ([`Self::emit_poly_to_js`]):
                // цепочка проверок по всем потомкам в каждой ветви получателя — мегабайт кода.
                self.poly_used.borrow_mut().insert(n.clone());
                let recv = recv.map_or_else(|| "None".to_string(), |o| format!("Some({o})"));
                format!("poly_to_js_{}::<D>(scope, {r}, {recv})?", snake(n))
            }
            Ty::Named(_) => wrap(r),
            Ty::Enum(_) => format!("crate::conv::str_to_js(scope, {r}.as_str())?"),
            Ty::Dict(n) => {
                let g = if self.uses_d(t) { "::<D>" } else { "" };
                format!("dict_to_js_{}{g}(scope, {r})?", snake(n))
            }
            Ty::Seq(t, frozen) => {
                // Элемент — объект интерфейса среза (не `polymorphic`): `AnyGc` (не `Gc`
                // в `Vec`, ADR 001), тип `D::I` общий у потомков (инвариант SPEC);
                // чужой тип — ошибка реализации: `Error::internal`, имя типа Rust — только
                // в stderr (в отладочной сборке — ещё и `debug_assert`).
                let elem = match &**t {
                    Ty::Named(n) if self.erased(t) => format!(
                        "match x{d}.downcast::<D::{n}>() {{ Some(g{d}) => crate::conv::wrap_to_js(scope, g{d})?, None => {{ let m{d} = format!(\"{n}: object {{}} does not implement the interface\", x{d}.type_name()); debug_assert!(false, \"{{m{d}}}\"); Err(untra_js::Error::internal(&m{d}))? }} }}"
                    ),
                    // Интерфейс вне среза — объект JS как есть (см. [`Self::foreign_seq`]).
                    t if self.foreign(t).is_some() => format!("untra_js_core::glue::object_local(x{d}).into()"),
                    t => self.ret_expr(t, &format!("x{d}"), d + 1),
                };
                format!(
                    "{{ let mut out{d}: Vec<{local}> = Vec::with_capacity({r}.len()); for x{d} in {r} {{ let e{d}: {local} = {elem}; out{d}.push(e{d}); }} crate::conv::{}(scope, &out{d}){} }}",
                    if *frozen { "frozen_array" } else { "array" },
                    if *frozen { "?" } else { "" }
                )
            }
            Ty::Record(_, t) => format!(
                "{{ let mut out{d}: Vec<(String, {local})> = Vec::with_capacity({r}.len()); for (k{d}, x{d}) in {r} {{ let e{d}: {local} = {}; out{d}.push((k{d}, e{d})); }} let refs{d}: Vec<(&str, {local})> = out{d}.iter().map(|(k, e)| (k.as_str(), *e)).collect(); crate::conv::record_to_js(scope, &refs{d})? }}",
                self.ret_expr(t, &format!("x{d}"), d + 1)
            ),
            Ty::Nullable(t) => format!(
                "match {r} {{ Some(x{d}) => {}, None => untra_js_core::v8::null(scope).into() }}",
                self.ret_rx(t, &format!("x{d}"), d + 1, recv)
            ),
            Ty::Promise(_) | Ty::Unsupported(_) => panic!("нет возврата для {t:?}"),
        }
    }

    /// Исходы `polymorphic`-интерфейсов (`AnyGc` → обёртка по типу Rust): по одной
    /// невстраиваемой функции на интерфейс, который есть среди исходов. `recv` —
    /// получатель нестатического члена (realm новой обёртки, см. [`Self::ret_in`]).
    fn emit_poly_to_js(&mut self) {
        let value = "untra_js_core::v8::Local<'s, untra_js_core::v8::Value>";
        for n in self.poly_used.take() {
            let mut w = String::from("#[inline(never)]\n");
            writeln!(
                w,
                "fn poly_to_js_{}<'s, D: DomTypes>({PIN}, a: untra_js::AnyGc<'s>, recv: Option<untra_js_core::v8::Local<'s, untra_js_core::v8::Object>>) -> untra_js::Fallible<{value}> {{",
                snake(&n)
            )
            .unwrap();
            for x in self.descendants(&n) {
                writeln!(w, "        if let Some(g) = a.downcast::<D::{x}>() {{ return untra_js_core::glue::try_to_js_value(scope, g, recv); }}").unwrap();
            }
            // Объект не того типа Rust — ошибка реализации: `Error::internal` (в отладочной
            // сборке — ещё `debug_assert`), как у элемента `Vec<AnyGc>`, без паники.
            writeln!(w, "        let m = format!(\"{n}: object {{}} does not implement the interface\", a.type_name());").unwrap();
            writeln!(w, "        debug_assert!(false, \"{{m}}\");").unwrap();
            writeln!(w, "        Err(untra_js::Error::internal(&m))\n}}\n").unwrap();
            self.out.push_str(&w);
        }
    }

    /// Выражение значения члена словаря-исхода `r` (см. [`Self::field_rust_ty`]):
    /// `Promise<T>` и интерфейс вне среза — объект как есть.
    fn field_ret(&self, t: &Ty, r: &str, depth: u32) -> String {
        match t {
            Ty::Promise(_) => format!("untra_js_core::glue::object_local({r}).into()"),
            t if self.foreign(t).is_some() => format!("untra_js_core::glue::object_local({r}).into()"),
            Ty::Nullable(i) if matches!(**i, Ty::Promise(_)) || self.foreign(i).is_some() => format!(
                "match {r} {{ Some(x{depth}) => untra_js_core::glue::object_local(x{depth}).into(), None => untra_js_core::v8::null(scope).into() }}"
            ),
            t => self.ret_expr(t, r, depth),
        }
    }

    /// Значение по умолчанию необязательного аргумента или члена словаря как
    /// выражение Rust (в теле колбэка или словаря: есть `scope` и `ctx`).
    fn default_expr(&self, t: &Ty, d: &DefVal) -> Result<String, String> {
        Ok(match (t, d) {
            (Ty::Nullable(_), DefVal::Null) => "None".into(),
            (Ty::Any, DefVal::Null) => {
                "untra_js_core::glue::js_value(untra_js_core::v8::null(scope).into())".into()
            }
            (Ty::Nullable(t), d) => format!("Some({})", self.default_expr(t, d)?),
            (Ty::Bool, DefVal::Bool(b)) => b.to_string(),
            (Ty::Int(r, _), DefVal::Num(n)) => int_literal(n, r)?,
            (Ty::Float(r, _), DefVal::Num(n)) => {
                let v = const_value(n)?;
                match v.strip_prefix("f64::") {
                    Some(c) => format!("{r}::{c}"),
                    None => format!("{v}_{r}"),
                }
            }
            (Ty::Str(_), DefVal::Str(s)) => format!("String::from({})", lit(s)),
            (Ty::Enum(n), DefVal::Str(s)) => {
                if !self.m.enums[n].contains(s) {
                    return Err(format!("{s:?} не значение перечисления {n}"));
                }
                format!("{n}::{}", variant(s))
            }
            (Ty::Seq(..), DefVal::EmptySeq) => "Vec::new()".into(),
            // WebIDL: `{}` — словарь из `undefined` (все значения по умолчанию).
            (Ty::Dict(_), DefVal::EmptyDict) => format!("{}(scope, None, &ctx)?", self.conv_fn(t)),
            // WebIDL §2.5.1 (значение по умолчанию объединения) — значение того члена,
            // к которому оно относится: `{}` и `null` — словарь (§3.2.24: `null` у
            // объединения со словарём — этот словарь), `true`/`false` — `boolean`,
            // число — числовой член, строка — строковый или перечисление с этим
            // значением, `[]` — последовательность. Подходящих нет или их больше
            // одного — ошибка генератора.
            (Ty::Union(u), d) => {
                let fits = |m: &Ty| match d {
                    DefVal::EmptyDict | DefVal::Null => matches!(m, Ty::Dict(_)),
                    DefVal::Bool(_) => matches!(m, Ty::Bool),
                    DefVal::Num(_) => matches!(m, Ty::Int(..) | Ty::Float(..)),
                    DefVal::Str(x) => {
                        matches!(m, Ty::Str(_)) || matches!(m, Ty::Enum(e) if self.m.enums[e].contains(x))
                    }
                    DefVal::EmptySeq => matches!(m, Ty::Seq(..)),
                    DefVal::Undefined => false,
                };
                let found: Vec<&(String, Ty)> = u.members.iter().filter(|(_, m)| fits(m)).collect();
                let [(v, m)] = found.as_slice() else {
                    return Err(format!("значение по умолчанию {d:?} для объединения {}: подходящих членов {}", u.name, found.len()));
                };
                let d = if matches!(d, DefVal::Null) { &DefVal::EmptyDict } else { d };
                let e = self.default_expr(m, d)?;
                if self.boxed(u, v) { format!("{}::{v}(Box::new({e}))", u.name) } else { format!("{}::{v}({e})", u.name) }
            }
            (t, d) => return Err(format!("значение по умолчанию {d:?} для {t:?} не поддержано")),
        })
    }

    /// Значение по умолчанию аргумента (`= undefined` — как без него).
    fn default_of(a: &Arg) -> Option<&DefVal> {
        a.default.as_ref().filter(|d| !matches!(d, DefVal::Undefined))
    }

    fn typed(&self, args: &[Arg]) -> Vec<(Arg, Ty)> {
        args.iter().map(|a| (a.clone(), self.ty(&a.ty))).collect()
    }

    /// Аргументы реализации: необязательные с первого неподдержанного
    /// отбрасываются (номера остальных не сдвигаются); ошибка — если не
    /// поддержан обязательный или значение по умолчанию.
    fn kept(&self, what: &str, args: &[Arg]) -> Result<Vec<(Arg, Ty)>, String> {
        self.kept_in(what, args, false)
    }

    /// [`Self::kept`]; `foreign` — ещё и обязательный необнуляемый интерфейс вне среза (у
    /// перегрузок из `overloads`: объект его заглушки формы — `JsObject`, выбор перегрузки —
    /// по шаблону интерфейса, как у Blink `V8T::HasInstance`).
    fn kept_in(&self, what: &str, args: &[Arg], foreign: bool) -> Result<Vec<(Arg, Ty)>, String> {
        let mut out = Vec::new();
        for (a, t) in self.typed(args) {
            if !(self.supported(&t) || (foreign && !a.optional && self.foreign(&t).is_some())) {
                if a.optional {
                    break;
                }
                return Err(format!("{what}: тип {t:?} не поддержан"));
            }
            if let Some(d) = Self::default_of(&a) {
                self.default_expr(&t, d).map_err(|e| format!("{what}: {}: {e}", a.name))?;
            }
            out.push((a, t));
        }
        Ok(out)
    }

    /// Две перегрузки, которые различаются одним аргументом — функция-колбэк в
    /// одной и строка (или объединение со строкой) в другой, — как одна операция
    /// с аргументом `FunctionOrString`: разрешение перегрузок WebIDL §3.7.5 по
    /// этому аргументу — вызываемый объект выбирает функцию, остальное —
    /// строку. Исход и прочие аргументы совпадают; `[RaisesException]` — если у
    /// любой. Иначе — `None`.
    fn merge_str_fn(&self, what: &str, found: &[&Mem]) -> Result<Option<OpPlan>, String> {
        let [a, b] = found else { return Ok(None) };
        let (MemberKind::Op { args: aa, .. }, MemberKind::Op { args: ba, .. }) = (&a.m.kind, &b.m.kind) else {
            return Ok(None);
        };
        let (ra, rb) = (self.ty(&a.m.ty), self.ty(&b.m.ty));
        if aa.len() != ba.len() || format!("{ra:?}") != format!("{rb:?}") || !self.supported_ret(&ra) {
            return Ok(None);
        }
        let mut at = None;
        for (i, (x, y)) in aa.iter().zip(ba).enumerate() {
            let (tx, ty) = (self.ty(&x.ty), self.ty(&y.ty));
            if x.optional != y.optional || x.variadic != y.variadic {
                return Ok(None);
            }
            let fn_str = |p: &Ty, q: &Ty| {
                matches!((p, q), (Ty::Callback(false), Ty::Str(StrKind::Plain | StrKind::Trusted(_, false))))
            };
            if fn_str(&tx, &ty) || fn_str(&ty, &tx) {
                if at.is_some() || x.optional {
                    return Ok(None);
                }
                let (f, s) = if fn_str(&tx, &ty) { (&x.ty, ty) } else { (&y.ty, tx) };
                let f = self.resolve(f).name;
                at = Some((i, f, s));
            } else if format!("{tx:?}") != format!("{ty:?}") {
                return Ok(None);
            }
        }
        let Some((at, f, s)) = at else { return Ok(None) };
        let mut kept = self.kept(what, aa)?;
        // Как объединение «функция или строка» (общий механизм §3.2.24); строковый член —
        // со своим видом (`(DOMString or TrustedScript)` — `StrKind::Trusted`).
        let mut members = vec![(f.clone(), Ty::Callback(false)), ("String".to_string(), s)];
        members.sort_by(|a, b| a.0.cmp(&b.0));
        kept[at].1 = Ty::Union(Union {
            name: members.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>().join("Or"),
            idl: format!("({f} or DOMString)"),
            members,
        });
        let raises = a.m.ext.has("RaisesException") || b.m.ext.has("RaisesException");
        Ok(Some((ra, kept, raises)))
    }

    /// Реализованные члены интерфейса среза в порядке манифеста.
    fn plan(&self, n: &str) -> Result<Vec<Implemented>, String> {
        let iface = &self.m.ifaces[n];
        let mut planned = Vec::new();
        for name in &self.slice[n] {
            if name == "constructor" && self.overloads.get(n).is_some_and(|s| s.contains(name)) {
                planned.push(self.plan_ctor_overloads(n)?);
                continue;
            }
            if name == "constructor" {
                let ctors: Vec<&Vec<Arg>> = iface
                    .members
                    .iter()
                    .filter_map(|m| match &m.m.kind {
                        MemberKind::Ctor { args } => Some(args),
                        _ => None,
                    })
                    .collect();
                let first = ctors.first().ok_or(format!("{n}: конструктора нет в IDL"))?;
                let args = self.kept(&format!("{n}.constructor"), first)?;
                planned.push(Implemented::Ctor { args });
                continue;
            }
            if let Some(f) = name.strip_prefix("factory ") {
                let a = factory_args(iface, f).expect("проверено при чтении манифеста");
                let args = self.kept(&format!("{n}.factory {f}"), a)?;
                planned.push(Implemented::Factory { name: f.to_string(), args });
                continue;
            }
            // `static x` — статический член `x` (у интерфейса может быть и обычный
            // `x`: `Response.json` и `Body.json`).
            let entry = name;
            let explicit_static = name.strip_prefix("static ");
            let name = &explicit_static.map_or_else(|| name.clone(), String::from);
            let found: Vec<&Mem> = iface
                .members
                .iter()
                .filter(|m| {
                    m.m.name == *name && matches!(m.m.kind, MemberKind::Attr { .. } | MemberKind::Op { .. })
                })
                .collect();
            // Статический и обычный член с одним именем — разные. `static x` —
            // статическая; `x` при `static x` в members — обычная; иначе — того же вида,
            // что первое определение в IDL.
            let op_static =
                |m: &Mem| matches!(m.m.kind, MemberKind::Op { is_static: true, .. } | MemberKind::Attr { is_static: true, .. });
            let both = self.slice[n].contains(&format!("static {name}"));
            let found: Vec<&Mem> = match found.first() {
                _ if explicit_static.is_some() => found.iter().copied().filter(|m| op_static(m)).collect(),
                Some(_) if both => found.iter().copied().filter(|m| !op_static(m)).collect(),
                Some(f) => {
                    let st = op_static(f);
                    found.iter().copied().filter(|m| op_static(m) == st).collect()
                }
                None => found,
            };
            if explicit_static.is_some() && found.is_empty() {
                return Err(format!("{n}.static {name}: статического члена нет в IDL"));
            }
            if found.is_empty() && name == "toString" {
                planned.push(self.plan_stringifier(n)?);
                continue;
            }
            if found.is_empty()
                && let Some(p) = self.plan_setlike(n, name)?
            {
                planned.push(p);
                continue;
            }
            let first = found.first().ok_or(format!("{n}.{name} из манифеста не найден в IDL"))?;
            match &first.m.kind {
                MemberKind::Attr { readonly, is_static, .. } => {
                    // Атрибуты типа перед `attribute` (`[EnforceRange] attribute long x`).
                    let mut t = first.m.ty.clone();
                    for k in ["EnforceRange", "Clamp", "LegacyNullToEmptyString"] {
                        if let Some(v) = first.m.ext.get(k) {
                            t.ext.0.push((k.to_string(), v.clone()));
                        }
                    }
                    if t.name == "ObservableArray" {
                        let elem = match t.args.as_slice() {
                            [a] => self.ty(a),
                            _ => Ty::Unsupported("ObservableArray".into()),
                        };
                        let elem = match elem {
                            Ty::Named(e) if !t.nullable && !self.poly.contains(&e) && !self.is_callback(&e) => e,
                            e => return Err(format!("{n}.{name}: ObservableArray<{e:?}> не поддержан")),
                        };
                        let ext = &first.m.ext;
                        let special = ["SaveSameObject", "CachedAttribute", "CachedAccessor", "LegacyLenientThis", "CheckSecurity", "PutForwards", "Replaceable"];
                        if *readonly
                            || self.optional.get(n).is_some_and(|s| s.contains(name))
                            || self.pending.get(n).is_some_and(|s| s.contains(entry))
                            || self.null_ret.get(n).is_some_and(|s| s.contains(entry))
                            || special.iter().any(|k| ext.has(k))
                        {
                            return Err(format!("{n}.{name}: ObservableArray<T> — только изменяемый атрибут без optional/pending/null_ret и {special:?}"));
                        }
                        planned.push(Implemented::Observable { name: name.clone(), elem });
                        continue;
                    }
                    let ty = self.ty(&t);
                    let ok = self.supported_ret(&ty) && (*readonly || self.supported(&ty));
                    if !ok {
                        return Err(format!("{n}.{name}: тип {ty:?} не поддержан"));
                    }
                    let ty = match ty {
                        Ty::Named(_) if *readonly && self.null_ret.get(n).is_some_and(|s| s.contains(entry)) => {
                            Ty::Nullable(Box::new(ty))
                        }
                        _ if self.null_ret.get(n).is_some_and(|s| s.contains(entry)) => {
                            return Err(format!("{n}.{name}: null_ret — только операция или readonly-атрибут необнуляемого интерфейса"));
                        }
                        t => t,
                    };
                    let optional = self.optional.get(n).is_some_and(|s| s.contains(name));
                    if optional && (!readonly || matches!(ty, Ty::Promise(_))) {
                        return Err(format!("{n}.{name}: optional — только атрибут readonly не Promise<T>"));
                    }
                    let pending = self.pending.get(n).is_some_and(|s| s.contains(entry));
                    if pending && !matches!(ty, Ty::Promise(_)) {
                        return Err(format!("{n}.{name}: pending — только член Promise<T>"));
                    }
                    // Значение кэша V8 ядро держит только на глобальном объекте.
                    if first.m.ext.has("CachedAccessor") && !iface.ext.has("Global") {
                        return Err(format!("{n}.{name}: [CachedAccessor] только у глобального интерфейса"));
                    }
                    let check = check_security(first, &ty)?;
                    if check && (optional || pending) {
                        return Err(format!("{n}.{name}: [CheckSecurity] с optional/pending не поддержан"));
                    }
                    let frozen_same = self.frozen_same.get(n).is_some_and(|s| s.contains(name));
                    if frozen_same {
                        let frozen = match &ty {
                            Ty::Nullable(t) => matches!(**t, Ty::Seq(_, true)),
                            t => matches!(t, Ty::Seq(_, true)),
                        };
                        let plain = matches!(first.m.kind, MemberKind::Attr { readonly: true, is_static: false, .. });
                        let ext = first.m.ext.has("SaveSameObject") || first.m.ext.has("CachedAttribute");
                        if !frozen || !plain || ext || optional || check {
                            return Err(format!(
                                "{n}.{name}: frozen_same — только атрибут readonly FrozenArray<T> без [SaveSameObject]/[CachedAttribute], optional и [CheckSecurity]"
                            ));
                        }
                    }
                    let keep = match (first.m.ext.has("SaveSameObject"), first.m.ext.get("CachedAttribute")) {
                        _ if frozen_same => Some(Keep::Same),
                        (false, None) => None,
                        (true, None) => Some(Keep::Same),
                        (false, Some(ExtVal::Ident(p))) => Some(Keep::Dirty(snake(p))),
                        (_, Some(v)) => return Err(format!("{n}.{name}: [CachedAttribute={v:?}] не поддержан")),
                    };
                    if keep.is_some() && (!*readonly || check || pending || matches!(ty, Ty::Promise(_))) {
                        return Err(format!(
                            "{n}.{name}: [SaveSameObject]/[CachedAttribute] — только атрибут readonly не Promise<T> без [CheckSecurity]"
                        ));
                    }
                    // У статического получателя нет: поддержан только простой геттер.
                    let special = ["CachedAttribute", "CachedAccessor", "LegacyLenientThis", "CheckSecurity"];
                    if *is_static
                        && (!*readonly
                            || optional
                            || pending
                            || matches!(ty, Ty::Promise(_) | Ty::Nullable(_))
                            || explicit_static.is_some() && self.slice[n].contains(name)
                            || special.iter().any(|k| first.m.ext.has(k)))
                    {
                        return Err(format!(
                            "{n}.{name}: статический атрибут — только readonly не T? и не Promise<T>, без optional/pending, обычного члена с тем же именем и {special:?}"
                        ));
                    }
                    planned.push(Implemented::Attr {
                        name: name.clone(),
                        ty,
                        readonly: *readonly,
                        raises_get: raises(first, "Getter"),
                        raises_set: raises(first, "Setter"),
                        lenient: first.m.ext.has("LegacyLenientThis"),
                        optional,
                        pending,
                        check,
                        cached: match first.m.ext.get("CachedAccessor") {
                            Some(ExtVal::Ident(k)) if k == "kWindowProxy" => Some("untra_js_core::glue::CACHED_WINDOW_PROXY"),
                            Some(ExtVal::Ident(k)) if k == "kWindowDocument" => Some("crate::shape::CACHED_WINDOW_DOCUMENT"),
                            Some(v) => return Err(format!("{n}.{name}: [CachedAccessor={v:?}] не поддержан")),
                            None => None,
                        },
                        keep,
                        set_required: self.setter_requires_arg(n, first),
                        is_static: *is_static,
                    });
                }
                MemberKind::Op { .. } => {
                    if self.optional.get(n).is_some_and(|s| s.contains(name)) {
                        return Err(format!("{n}.{name}: optional — только у атрибута"));
                    }
                    let pending = self.pending.get(n).is_some_and(|s| s.contains(entry));
                    let null_ret = self.null_ret.get(n).is_some_and(|s| s.contains(entry));
                    if self.overloads.get(n).is_some_and(|s| s.contains(entry)) {
                        planned.push(self.plan_overloads(n, name, &found, pending, null_ret)?);
                        continue;
                    }
                    let mut chosen = self.merge_str_fn(&format!("{n}.{name}"), &found)?;
                    for m in found.iter().filter(|_| chosen.is_none()) {
                        let MemberKind::Op { args, .. } = &m.m.kind else {
                            continue;
                        };
                        let ret = self.ty(&m.m.ty);
                        // `pending`: значение промису даёт реализация, `T` может быть вне среза.
                        let settled = pending && matches!(&ret, Ty::Promise(t) if self.foreign(t).is_some());
                        if !self.supported_ret(&ret) && !self.foreign_seq(&ret) && !settled {
                            continue;
                        }
                        if let Ok(kept) = self.kept(&format!("{n}.{name}"), args) {
                            chosen = Some((ret, kept, m.m.ext.has("RaisesException")));
                            break;
                        }
                    }
                    let (ret, args, raises) =
                        chosen.ok_or(format!("{n}.{name}: нет поддержанной перегрузки"))?;
                    let ret = match ret {
                        Ty::Named(_) if null_ret => Ty::Nullable(Box::new(ret)),
                        _ if null_ret => {
                            return Err(format!("{n}.{name}: null_ret — только исход необнуляемого интерфейса"));
                        }
                        r => r,
                    };
                    if pending && !matches!(ret, Ty::Promise(_)) {
                        return Err(format!("{n}.{name}: pending — только член Promise<T>"));
                    }
                    let raises = raises || self.raises.get(n).is_some_and(|s| s.contains(entry));
                    let is_static = op_static(first);
                    let method = if is_static && both {
                        ident(format!("static_{}", snake(name).trim_end_matches('_')))
                    } else {
                        snake(name)
                    };
                    let check = check_security(first, &ret)?;
                    if check && is_static {
                        return Err(format!("{n}.{name}: [CheckSecurity] у статической операции не поддержан"));
                    }
                    planned.push(Implemented::Op {
                        name: name.clone(),
                        args,
                        ret,
                        raises,
                        pending,
                        is_static,
                        method,
                        check,
                    });
                }
                _ => unreachable!(),
            }
        }
        Ok(planned)
    }

    /// Операция `n.name` из `overloads`: все выставленные перегрузки (условие у
    /// всех одно), каждая поддержана целиком; не статическая, без вариативных
    /// аргументов; `Promise<T>` — у всех перегрузок или ни у одной (WebIDL §2.5.3),
    /// `pending` — только с ним (иначе ошибка генератора). `null_ret` — у каждой
    /// перегрузки: исход необнуляемого интерфейса становится `Option<T>`.
    fn plan_overloads(&self, n: &str, name: &str, found: &[&Mem], pending: bool, null_ret: bool) -> Result<Implemented, String> {
        let what = format!("{n}.{name}");
        // Условия сравниваются там, где выставлен интерфейс.
        let on = self.m.ifaces.get(n).map(|i| i.cond).filter(|c| !c.never()).map_or(u128::MAX, |c| c.mask);
        let trim = |m: &Mem| (m.cond.mask & on, m.cond.secure);
        let exposed: Vec<&Mem> = found.iter().copied().filter(|m| trim(m).0 != 0).collect();
        if exposed.len() < 2 {
            return Err(format!("{what}: overloads — в IDL одна перегрузка"));
        }
        if exposed.iter().any(|m| trim(m) != trim(exposed[0])) {
            return Err(format!("{what}: overloads — перегрузки с разными условиями не поддержаны"));
        }
        let promise = exposed.iter().filter(|m| is_promise(&m.m.ty)).count();
        if promise != 0 && promise != exposed.len() {
            return Err(format!("{what}: overloads — Promise<T> не у всех перегрузок"));
        }
        let promise = promise != 0;
        if pending && !promise {
            return Err(format!("{what}: pending — только член Promise<T>"));
        }
        let base = snake(name).trim_end_matches('_').to_string();
        let exposed_static = matches!(exposed[0].m.kind, MemberKind::Op { is_static: true, .. });
        let mut list = Vec::new();
        for (k, m) in exposed.iter().enumerate() {
            let MemberKind::Op { args, is_static, .. } = &m.m.kind else {
                return Err(format!("{what}: overloads — не операция"));
            };
            if *is_static != exposed_static {
                return Err(format!("{what}: overloads — статические и обычные перегрузки вместе"));
            }
            if *is_static && promise {
                return Err(format!("{what}: overloads — статическая Promise<T> не поддержана"));
            }
            if m.m.ext.has("CheckSecurity") {
                return Err(format!("{what}: overloads — [CheckSecurity] не поддержан"));
            }
            let ret = self.ty(&m.m.ty);
            if !self.supported_ret(&ret) {
                return Err(format!("{what}: overloads — исход {ret:?} не поддержан"));
            }
            let ret = match ret {
                Ty::Named(_) if null_ret => Ty::Nullable(Box::new(ret)),
                _ if null_ret => {
                    return Err(format!("{what}: null_ret — только исход необнуляемого интерфейса"));
                }
                r => r,
            };
            if args.iter().any(|a| a.variadic) {
                return Err(format!("{what}: overloads — вариативный аргумент не поддержан"));
            }
            let kept = self.kept_in(&what, args, true)?;
            if kept.len() != args.len() {
                return Err(format!("{what}: overloads — перегрузка {} поддержана не целиком", k + 1));
            }
            let method = if k == 0 { snake(name) } else { ident(format!("{base}_{}", k + 1)) };
            let raises = m.m.ext.has("RaisesException") || self.raises.get(n).is_some_and(|s| s.contains(name));
            list.push(Overload { method, args: kept, ret, raises });
        }
        let (required, maxarg, pick) = self.overload_table(&what, &list)?;
        Ok(Implemented::Overloads { name: name.to_string(), list, required, maxarg, pick, pending, is_static: exposed_static })
    }

    /// Конструктор из `overloads` (`overloads = ["constructor"]`): все выставленные
    /// перегрузки конструктора (условие у всех одно), каждая поддержана целиком, без
    /// вариативных аргументов; методы трейта `constructor`, `constructor_2`, … по
    /// порядку IDL; выбор — разрешение перегрузок WebIDL §3.6 (иначе ошибка генератора).
    fn plan_ctor_overloads(&self, n: &str) -> Result<Implemented, String> {
        let what = format!("{n}.constructor");
        let iface = &self.m.ifaces[n];
        let on = Some(iface.cond).filter(|c| !c.never()).map_or(u128::MAX, |c| c.mask);
        let trim = |m: &Mem| (m.cond.mask & on, m.cond.secure);
        let exposed: Vec<&Mem> = iface
            .members
            .iter()
            .filter(|m| matches!(m.m.kind, MemberKind::Ctor { .. }) && trim(m).0 != 0)
            .collect();
        if exposed.len() < 2 {
            return Err(format!("{what}: overloads — в IDL одна перегрузка"));
        }
        if exposed.iter().any(|m| trim(m) != trim(exposed[0])) {
            return Err(format!("{what}: overloads — перегрузки с разными условиями не поддержаны"));
        }
        let mut list = Vec::new();
        for (k, m) in exposed.iter().enumerate() {
            let MemberKind::Ctor { args } = &m.m.kind else { unreachable!("отобраны конструкторы") };
            if m.m.ext.has("HTMLConstructor") {
                return Err(format!("{what}: overloads — [HTMLConstructor] не поддержан"));
            }
            if args.iter().any(|a| a.variadic) {
                return Err(format!("{what}: overloads — вариативный аргумент не поддержан"));
            }
            let kept = self.kept(&what, args)?;
            if kept.len() != args.len() {
                return Err(format!("{what}: overloads — перегрузка {} поддержана не целиком", k + 1));
            }
            let method = if k == 0 { "constructor".to_string() } else { format!("constructor_{}", k + 1) };
            list.push(Overload { method, args: kept, ret: Ty::Undefined, raises: true });
        }
        let (required, maxarg, pick) = self.overload_table(&what, &list)?;
        Ok(Implemented::CtorOverloads { list, required, maxarg, pick })
    }

    /// Эффективный набор перегрузок `list` (WebIDL §3.6): наименьшее число
    /// обязательных аргументов, «maxarg» и выбор перегрузки по числу аргументов.
    #[allow(clippy::type_complexity)]
    fn overload_table(&self, what: &str, list: &[Overload]) -> Result<(usize, usize, Vec<(usize, String)>), String> {
        // Эффективный набор перегрузок (§3.6): у каждой — полный список типов и его
        // начала, обрезанные по необязательным аргументам с конца.
        let mut entries: Vec<(usize, usize)> = Vec::new();
        for (k, o) in list.iter().enumerate() {
            entries.push((k, o.args.len()));
            for i in (0..o.args.len()).rev() {
                if !o.args[i].0.optional {
                    break;
                }
                entries.push((k, i));
            }
        }
        let maxarg = entries.iter().map(|e| e.1).max().unwrap_or(0);
        let required = list.iter().map(|o| o.args.iter().filter(|(a, _)| !a.optional).count()).min().unwrap_or(0);
        let mut pick = Vec::new();
        for c in required..=maxarg {
            let s: Vec<usize> = entries.iter().filter(|e| e.1 == c).map(|e| e.0).collect();
            match s.as_slice() {
                [] => {}
                [k] => pick.push((c, k.to_string())),
                _ => {
                    // Различающий аргумент: первый, где типы записей расходятся.
                    let d = (0..c)
                        .find(|&i| s.iter().any(|&k| format!("{:?}", list[k].args[i].1) != format!("{:?}", list[s[0]].args[i].1)))
                        .ok_or_else(|| format!("{what}: перегрузки с {c} аргументами неразличимы"))?;
                    let at: Vec<(usize, Ty, bool)> =
                        s.iter().map(|&k| (k, list[k].args[d].1.clone(), list[k].args[d].0.optional)).collect();
                    let expr = self.overload_pick(&at).map_err(|e| format!("{what}: {e}"))?;
                    pick.push((c, format!("{{ let v = args.get({d}); {expr} }}")));
                }
            }
        }
        Ok((required, maxarg, pick))
    }

    /// Выбор записи эффективного набора по значению `v` различающего аргумента
    /// (WebIDL §3.6, шаг 12; как диспетчер Blink — до преобразования аргументов,
    /// наблюдаема только проверка `@@iterator`): `(номер перегрузки, тип, необязательный)`
    /// → выражение номера; нет подходящей — `Overload resolution failed.` (Chrome 157).
    fn overload_pick(&self, at: &[(usize, Ty, bool)]) -> Result<String, String> {
        fn flat(t: &Ty) -> Vec<&Ty> {
            match t {
                Ty::Nullable(i) => flat(i),
                Ty::Union(u) => u.members.iter().map(|(_, t)| t).collect(),
                t => vec![t],
            }
        }
        let one = |what: &str, f: &dyn Fn(&Ty, bool) -> bool| -> Result<Option<usize>, String> {
            let hits: Vec<usize> = at.iter().filter(|(_, t, o)| f(t, *o)).map(|(k, ..)| *k).collect();
            match hits.as_slice() {
                [] => Ok(None),
                [k] => Ok(Some(*k)),
                _ => Err(format!("перегрузки неразличимы ({what})")),
            }
        };
        fn has(t: &Ty, f: &dyn Fn(&Ty) -> bool) -> bool {
            flat(t).into_iter().any(f)
        }
        let mut arms: Vec<(String, usize, bool)> = Vec::new();
        // 1. `undefined` и необязательный аргумент.
        if let Some(k) = one("undefined", &|_, o| o)? {
            arms.push(("v.is_undefined()".into(), k, false));
        }
        // 2. `null`/`undefined`: nullable, словарь.
        let nullish = |t: &Ty, _: bool| matches!(t, Ty::Nullable(_)) || flat(t).iter().any(|m| matches!(m, Ty::Dict(_)));
        if let Some(k) = one("null", &nullish)? {
            arms.push(("v.is_null_or_undefined()".into(), k, false));
        }
        // 3. Платформенный объект интерфейса.
        let mut ifaces: Vec<String> = Vec::new();
        for (_, t, _) in at {
            for m in flat(t) {
                if let Ty::Named(i) = m
                    && !self.is_callback(i)
                    && !ifaces.contains(i)
                {
                    ifaces.push(i.clone());
                }
            }
        }
        for i in &ifaces {
            let k = one(i, &|t, _| has(t, &|m| matches!(m, Ty::Named(x) if x == i)))?.expect("есть");
            if !self.in_slice(i) {
                arms.push((format!("crate::conv::is_foreign(scope, v, \"{i}\")"), k, false));
                continue;
            }
            let check = if self.poly.contains(i) { self.poly_check(i, "a") } else { format!("crate::conv::as_interface::<D::{i}>(a, {}).is_some()", self.iface_no(i)) };
            arms.push((format!("crate::conv::platform(scope, v).is_some_and(|a| {check})"), k, false));
        }
        // 4–6. Буферы.
        let mut bufs: Vec<String> = Vec::new();
        for (_, t, _) in at {
            for m in flat(t) {
                if let Ty::Buffer(b, ..) = m
                    && !bufs.contains(b)
                {
                    bufs.push(b.clone());
                }
            }
        }
        for b in &bufs {
            if !is_buffer_name(b) {
                return Err(format!("буфер {b} в различающем аргументе не поддержан"));
            }
            let k = one(b, &|t, _| has(t, &|m| matches!(m, Ty::Buffer(x, ..) if x == b)))?.expect("есть");
            arms.push((format!("crate::conv::is_buffer(v, {})", lit(b)), k, false));
        }
        // 7. Вызываемое — функция-колбэк.
        if let Some(k) = one("функция", &|t, _| has(t, &|m| matches!(m, Ty::Callback(_))))? {
            arms.push(("v.is_function()".into(), k, false));
        }
        // 9. Объект с `@@iterator` — последовательность (`GetMethod` наблюдаем: его
        // исключение пробрасывается, как в Blink).
        if let Some(k) = one("последовательность", &|t, _| has(t, &|m| matches!(m, Ty::Seq(..))))? {
            arms.push(("crate::conv::is_iterable(scope, v, &ctx)?".into(), k, true));
        }
        // 10. Объект: словарь, запись, колбэк-интерфейс, `object`.
        let objectish = |m: &Ty| {
            matches!(m, Ty::Dict(_) | Ty::Record(..) | Ty::Object) || matches!(m, Ty::Named(i) if self.is_callback(i))
        };
        if let Some(k) = one("объект", &|t, _| has(t, &objectish))? {
            arms.push(("v.is_object()".into(), k, false));
        }
        // 11–12. `boolean`, число.
        let boolean = one("boolean", &|t, _| has(t, &|m| matches!(m, Ty::Bool)))?;
        let number = one("число", &|t, _| has(t, &|m| matches!(m, Ty::Int(..) | Ty::Float(..))))?;
        if let Some(k) = boolean {
            arms.push(("v.is_boolean()".into(), k, false));
        }
        if let Some(k) = number {
            arms.push(("v.is_number()".into(), k, false));
        }
        // 14–18. Строка, затем число, `boolean`, `any`; иначе ошибка.
        let string = one("строка", &|t, _| has(t, &|m| matches!(m, Ty::Str(_) | Ty::Enum(_))))?;
        let any = one("any", &|t, _| has(t, &|m| matches!(m, Ty::Any)))?;
        let last = string.or(number).or(boolean).or(any);
        let fallback = match last {
            Some(k) => k.to_string(),
            None => "return Err(ctx.type_error(\"Overload resolution failed.\"))".into(),
        };
        // Соседние проверки одной перегрузки — одним условием, проверки перед выбором
        // по умолчанию той же перегрузки — не нужны (`clippy::if_same_then_else`), но
        // наблюдаемые (чтение `@@iterator`) остаются вычислениями перед ним, по порядку.
        let mut merged: Vec<(String, usize, bool)> = Vec::new();
        for (cond, k, seen) in arms {
            match merged.last_mut() {
                Some((c, pk, ps)) if *pk == k => {
                    *c = format!("{c} || {cond}");
                    *ps |= seen;
                }
                _ => merged.push((cond, k, seen)),
            }
        }
        let mut pre = String::new();
        while let Some((c, k, seen)) = merged.last()
            && Some(*k) == last
        {
            if *seen {
                pre = format!("let _ = {c}; {pre}");
            }
            merged.pop();
        }
        let mut s = String::new();
        for (cond, k, _) in &merged {
            write!(s, "if {cond} {{ {k} }} else ").unwrap();
        }
        write!(s, "{{ {pre}{fallback} }}").unwrap();
        Ok(s)
    }

    /// `toString` от `stringifier` интерфейса `n` (WebIDL §3.7.8): у атрибута и
    /// именованной операции — их метод трейта (член обязан быть в `members`), у
    /// безымянного — свой метод `to_string`.
    fn plan_stringifier(&self, n: &str) -> Result<Implemented, String> {
        let iface = &self.m.ifaces[n];
        let m = stringifier_of(iface).ok_or(format!("{n}.toString: нет stringifier"))?;
        let need = |name: &str| {
            if self.slice[n].contains(name) {
                Ok(())
            } else {
                Err(format!("{n}.toString: stringifier {name} — нужен в members"))
            }
        };
        Ok(match &m.m.kind {
            MemberKind::Attr { .. } => {
                need(&m.m.name)?;
                let mut t = m.m.ty.clone();
                if let Some(v) = m.m.ext.get("LegacyNullToEmptyString") {
                    t.ext.0.push(("LegacyNullToEmptyString".into(), v.clone()));
                }
                let raises = raises(m, "Getter");
                let optional = self.optional.get(n).is_some_and(|s| s.contains(&m.m.name));
                if optional {
                    return Err(format!("{n}.toString: stringifier {} — optional", m.m.name));
                }
                Implemented::Stringifier { via: Some(snake(&m.m.name)), ty: self.ty(&t), raises }
            }
            MemberKind::Op { .. } if !m.m.name.is_empty() => {
                need(&m.m.name)?;
                Implemented::Stringifier {
                    via: Some(snake(&m.m.name)),
                    ty: self.ty(&m.m.ty),
                    raises: m.m.ext.has("RaisesException") || self.raises.get(n).is_some_and(|s| s.contains(&m.m.name)),
                }
            }
            MemberKind::Op { .. } => Implemented::Stringifier {
                via: None,
                ty: self.ty(&m.m.ty),
                raises: m.m.ext.has("RaisesException"),
            },
            _ => Implemented::Stringifier { via: None, ty: Ty::Str(StrKind::Plain), raises: m.m.ext.has("RaisesException") },
        })
    }

    fn w(&mut self, s: &str) {
        self.out.push_str(s);
        self.out.push('\n');
    }

    /// Интерфейс — предок глобального (`WindowProperties`): его именованные
    /// свойства — объект именованных свойств глобального (WebIDL §3.7.4), не §3.9.
    fn global_ancestor(&self, n: &str) -> bool {
        self.m.ifaces.values().any(|i| {
            i.ext.has("Global") && {
                let mut cur = i.parent.as_deref();
                let mut hit = false;
                for _ in 0..64 {
                    let Some(p) = cur else { break };
                    if p == n {
                        hit = true;
                        break;
                    }
                    cur = self.m.ifaces.get(p).and_then(|x| x.parent.as_deref());
                }
                hit
            }
        })
    }

    /// Коллекция реализованного интерфейса `n` (WebIDL §3.9): индексный и
    /// именованный геттеры, сеттеры и удалитель — свои или ближайшего предка из
    /// среза (специальные операции наследуются; потомок переопределяет). Операция
    /// с именем обязана быть в `members` своего интерфейса (её метод — тело
    /// перехватчика), у индексного геттера — и ближайший `length` (поддержанные
    /// индексы — `0..length`, как в Blink). Именованные сеттер и удалитель — при
    /// именованном геттере, индексный сеттер — при индексном; индексный
    /// удалитель — ошибка генератора (в WebIDL их нет).
    ///
    /// Глобальный (`Window`): только свои специальные операции (индексный геттер
    /// `window[0]`) — именованные свойства у его объекта именованных свойств.
    /// Предок глобального (`WindowProperties`) — объект именованных свойств
    /// (WebIDL §3.7.4): только именованный геттер, имена не перечислимы
    /// (`[NotEnumerable]` геттера или `[LegacyUnenumerableNamedProperties]`
    /// глобального), не затеняют свойства глобального и его прототипов.
    fn coll_plan(&self, n: &str) -> Result<Option<CollPlan>, String> {
        let i = &self.m.ifaces[n];
        let global = i.ext.has("Global");
        let props_object = !global && self.global_ancestor(n);
        if !self.colls_on.contains(n) {
            // Специальные операции не реализованы: перехватчиков нет (как у заглушки);
            // именованный геттер в `members` без ключа — ошибка, а не тихий пропуск.
            let named_getter = i.members.iter().filter(|m| !m.cond.never()).find(|m| {
                matches!(&m.m.kind, MemberKind::Op { specials, is_static: false, .. }
                    if specials.iter().any(|s| matches!(s, Special::Getter)))
                    && self.slice[n].contains(&m.m.name)
            });
            if let Some(m) = named_getter {
                return Err(format!("{n}.{}: геттер коллекции в members — нужен collection = true", m.m.name));
            }
            return Ok(None);
        }
        let chain: Vec<String> = std::iter::once(n.to_string())
            .chain(self.ancestors(n).into_iter().filter(|a| !global || !self.global_ancestor(a)))
            .collect();
        let mut c = CollPlan {
            indexed: None,
            named: None,
            indexed_setter: None,
            setter: None,
            deleter: None,
            length_owner: None,
            length_signed: false,
            enumerable: !chain.iter().any(|a| self.m.ifaces[a].ext.has("LegacyUnenumerableNamedProperties")),
            override_builtins: chain.iter().any(|a| self.m.ifaces[a].ext.has("LegacyOverrideBuiltIns")),
            props_object,
            defaults: global || props_object,
        };
        for owner in &chain {
            // Ближайший интерфейс цепочки с операцией данного вида — её владелец.
            let own = self.coll_specials(owner)?;
            c.indexed = c.indexed.or(own.indexed);
            c.named = c.named.or(own.named);
            c.indexed_setter = c.indexed_setter.or(own.indexed_setter);
            c.setter = c.setter.or(own.setter);
            c.deleter = c.deleter.or(own.deleter);
        }
        if c.indexed.is_none() && c.named.is_none() {
            return Err(format!("{n}: collection = true без индексного или именованного геттера"));
        }
        if props_object {
            let Some(g) = &c.named else {
                return Err(format!("{n}: объект именованных свойств без именованного геттера"));
            };
            if c.indexed.is_some() || c.indexed_setter.is_some() || c.setter.is_some() || c.deleter.is_some() {
                return Err(format!("{n}: у объекта именованных свойств — только именованный геттер"));
            }
            let unenum = self.m.ifaces.iter().any(|(k, x)| {
                x.ext.has("Global")
                    && std::iter::once(k.clone()).chain(self.ancestors(k)).any(|a| {
                        self.m.ifaces.get(&a).is_some_and(|y| y.ext.has("LegacyUnenumerableNamedProperties"))
                    })
            });
            c.enumerable = c.enumerable && !g.not_enumerable && !unenum;
            c.override_builtins = false;
        }
        if c.named.is_none() && (c.setter.is_some() || c.deleter.is_some()) {
            return Err(format!("{n}: именованный сеттер или удалитель без именованного геттера"));
        }
        if c.indexed.is_none() && c.indexed_setter.is_some() {
            return Err(format!("{n}: индексный сеттер без индексного геттера"));
        }
        if c.indexed.is_some() {
            // Ближайший `length` цепочки; сеттер может бросать (`HTMLOptionsCollection`).
            let len = chain.iter().find_map(|a| {
                self.m.ifaces[a]
                    .members
                    .iter()
                    .find(|m| m.m.name == "length" && matches!(m.m.kind, MemberKind::Attr { is_static: false, .. }))
                    .map(|m| (a, m))
            });
            match len {
                Some((a, m)) if self.slice[a].contains("length")
                    && matches!(self.ty(&m.m.ty), Ty::Int("u32" | "i32", _))
                    && !raises(m, "Getter") =>
                {
                    c.length_owner = Some(a.clone());
                    c.length_signed = matches!(self.ty(&m.m.ty), Ty::Int("i32", _));
                }
                _ => return Err(format!("{n}: индексный геттер — атрибут `unsigned long length` или `long length` в members (свой или предка)")),
            }
        }
        Ok(Some(c))
    }

    /// Специальные операции из собственных членов интерфейса `owner` (без предков).
    fn coll_specials(&self, owner: &str) -> Result<CollPlan, String> {
        let i = &self.m.ifaces[owner];
        let mut c = CollPlan {
            indexed: None,
            named: None,
            indexed_setter: None,
            setter: None,
            deleter: None,
            length_owner: None,
            length_signed: false,
            enumerable: true,
            override_builtins: false,
            props_object: false,
            defaults: false,
        };
        for m in i.members.iter().filter(|m| !m.cond.never()) {
            let MemberKind::Op { specials, args, is_static: false } = &m.m.kind else {
                continue;
            };
            let anonymous = m.m.name.is_empty();
            // Бросает: `[RaisesException]` или `raises` манифеста (как у обычной операции).
            let raises = m.m.ext.has("RaisesException")
                || (!anonymous && self.raises.get(owner).is_some_and(|s| s.contains(&m.m.name)));
            // Метод трейта: безымянный — `default`, иначе реализованный член `owner`.
            let method = |default: &str, what: &str| {
                if anonymous {
                    Ok(default.to_string())
                } else if self.slice[owner].contains(&m.m.name) {
                    Ok(snake(&m.m.name))
                } else {
                    Err(format!("{owner}.{}: {what} коллекции — реализованный член (members)", m.m.name))
                }
            };
            let ce = m.m.ext.has("CEReactions");
            let is_set = specials.iter().any(|s| matches!(s, Special::Setter));
            if is_set || specials.iter().any(|s| matches!(s, Special::Deleter)) {
                if specials.len() > 1 {
                    return Err(format!("{owner}: совмещённые специальные операции не поддержаны"));
                }
                let is_index = match args.first().map(|a| self.ty(&a.ty)) {
                    Some(Ty::Int("u32", 0)) => true,
                    Some(Ty::Str(StrKind::Plain)) => false,
                    t => return Err(format!("{owner}: ключ сеттера или удалителя коллекции {t:?} не поддержан")),
                };
                let ret = self.ty(&m.m.ty);
                if !is_set {
                    if is_index {
                        return Err(format!("{owner}: индексный удалитель не поддержан (в WebIDL его нет)"));
                    }
                    if args.len() != 1 || !matches!(ret, Ty::Undefined | Ty::Bool) {
                        return Err(format!("{owner}: именованный удалитель -> {ret:?} не поддержан"));
                    }
                    let method = method("named_delete", "удалитель")?;
                    c.deleter = Some(NamedOp { method, ty: ret, raises, anonymous, ce, owner: owner.into() });
                    continue;
                }
                let [_, v] = args.as_slice() else {
                    return Err(format!("{owner}: сеттер коллекции с двумя аргументами"));
                };
                let t = self.ty(&v.ty);
                if !self.supported(&t) || v.optional || !matches!(ret, Ty::Undefined) {
                    return Err(format!("{owner}: сеттер коллекции ({t:?}) -> {ret:?} не поддержан"));
                }
                let method = method(if is_index { "indexed_set" } else { "named_set" }, "сеттер")?;
                let op = Some(NamedOp { method, ty: t, raises, anonymous, ce, owner: owner.into() });
                if is_index { c.indexed_setter = op } else { c.setter = op }
                continue;
            }
            if !specials.iter().any(|s| matches!(s, Special::Getter)) {
                continue;
            }
            let [a] = args.as_slice() else {
                return Err(format!("{owner}: геттер коллекции с одним аргументом"));
            };
            let is_index = match self.ty(&a.ty) {
                Ty::Int("u32", 0) => true,
                Ty::Str(StrKind::Plain) => false,
                t => return Err(format!("{owner}: ключ геттера коллекции {t:?} не поддержан")),
            };
            let ty = self.ty(&m.m.ty);
            if !self.supported_ret(&ty) || matches!(ty, Ty::Promise(_) | Ty::Undefined) {
                return Err(format!("{owner}: значение геттера коллекции {ty:?} не поддержано"));
            }
            let method = method(if is_index { "indexed_get" } else { "named_get" }, "геттер")?;
            let not_enumerable = m.m.ext.has("NotEnumerable");
            let g = Some(Getter { method, ty, anonymous, raises, owner: owner.into(), not_enumerable });
            if is_index { c.indexed = g } else { c.named = g }
        }
        Ok(c)
    }

    /// Тело коллекции `n` (`glue::Collection`) и его установщик; возвращает номер.
    fn emit_collection(&mut self, n: &str, c: &CollPlan) -> u16 {
        let desc = self.descendants(n);
        let ty = format!("Coll{}", n.replace(['-', '_'], ""));
        let pin = "scope: &mut untra_js_core::v8::PinScope<'s, '_>, holder: untra_js_core::v8::Local<'s, untra_js_core::v8::Object>";
        let local = "untra_js::Fallible<Option<untra_js_core::v8::Local<'s, untra_js_core::v8::Value>>>";
        // Вызов по типу получателя; объект без данных Rust — `none`.
        // У объекта именованных свойств данных Rust нет: получатель — объект за
        // глобальным объектом его realm.
        let owner = if c.props_object {
            "crate::conv::global_of(scope, holder)"
        } else {
            "untra_js_core::glue::unwrap_any(scope, holder)"
        };
        let each = |call: &dyn Fn(&str) -> String, none: &str| {
            let mut w = format!("        let Some(this_any) = {owner} else {{ return Ok(");
            writeln!(w, "{none}) }};").unwrap();
            for d in &desc {
                writeln!(w, "        if let Some(this) = this_any.downcast::<D::{d}>() {{ {} }}", call(d)).unwrap();
            }
            writeln!(w, "        Ok({none})").unwrap();
            w
        };
        let value = |g: &Getter| -> String {
            let opt = |t: &Ty| format!("{{ let Some(x) = r else {{ return Ok(None) }}; Some({}) }}", self.ret_rx(t, "x", 1, Some("holder")));
            match (&g.ty, g.anonymous) {
                (Ty::Nullable(t), _) => opt(t),
                (t, true) => opt(t),
                (t, false) => format!("Some({})", self.ret_rx(t, "r", 1, Some("holder"))),
            }
        };
        let mut w = String::new();
        writeln!(w, "/// Коллекция `{n}` (WebIDL §3.9): тело перехватчиков ядра.").unwrap();
        writeln!(w, "struct {ty}<D>(std::marker::PhantomData<D>);\n").unwrap();
        writeln!(w, "impl<D: DomTypes> untra_js_core::glue::Collection for {ty}<D> {{").unwrap();
        writeln!(w, "    const INTERFACE: &'static str = {};", lit(n)).unwrap();
        writeln!(w, "    const INDEXED: bool = {};", c.indexed.is_some()).unwrap();
        writeln!(w, "    const NAMED: bool = {};", c.named.is_some()).unwrap();
        writeln!(w, "    const NAMED_ENUMERABLE: bool = {};", c.enumerable).unwrap();
        // `[NotEnumerable]` именованного геттера (свой или предка, ADR 032): у объекта
        // именованных свойств — неперечислимость через `NAMED_ENUMERABLE`.
        let not_enum = c.named.as_ref().is_some_and(|g| g.not_enumerable) && !c.props_object;
        writeln!(w, "    const NAMED_NOT_ENUMERABLE: bool = {not_enum};").unwrap();
        writeln!(w, "    const OVERRIDE_BUILTINS: bool = {};", c.override_builtins).unwrap();
        writeln!(w, "    const INDEXED_SETTER: bool = {};", c.indexed_setter.is_some()).unwrap();
        // Объект именованных свойств — режим ядра `NAMED_PROPERTIES_OBJECT` (как
        // `WindowProperties` Blink: только геттер, без запроса атрибутов и
        // перечислителя; имена `writable: true`, запись, определение и удаление на
        // самом объекте — отказ). Наличие имени V8 узнаёт геттером, а не перечнем имён.
        if c.props_object {
            writeln!(w, "    const NAMED_PROPERTIES_OBJECT: bool = true;").unwrap();
        }
        writeln!(w, "    const NAMED_SETTER: bool = {};", c.setter.is_some()).unwrap();
        writeln!(w, "    const NAMED_DELETER: bool = {};", c.deleter.is_some()).unwrap();
        if let Some(g) = &c.indexed {
            writeln!(w, "    fn length<'s>({pin}, _data: u32) -> untra_js::Fallible<u32> {{").unwrap();
            let lo = c.length_owner.as_deref().expect("length при индексном геттере");
            // `long length` (`HTMLFormElement`): отрицательной длины у коллекции нет.
            let cast = if c.length_signed { ".try_into().unwrap_or(0)" } else { "" };
            w.push_str(&each(&|d| format!("return Ok(<D::{d} as {lo}Methods<D>>::length(this, untra_js_core::glue::cx(scope)){cast});"), "0"));
            writeln!(w, "    }}").unwrap();
            writeln!(w, "    fn item<'s>({pin}, index: u32, _data: u32) -> {local} {{").unwrap();
            if g.raises {
                writeln!(w, "        let ctx = crate::conv::Ctx::get_indexed({}, index);", lit(n)).unwrap();
            }
            let v = value(g);
            let q = if g.raises { ".map_err(|e| ctx.wrap(e))?" } else { "" };
            w.push_str(&each(
                &|d| format!("let r = <D::{d} as {}Methods<D>>::{}(this, untra_js_core::glue::cx(scope), index){q}; return Ok({v});", g.owner, g.method),
                "None",
            ));
            writeln!(w, "    }}").unwrap();
        }
        if let Some(g) = &c.named {
            writeln!(w, "    fn names<'s>({pin}, _data: u32) -> untra_js::Fallible<Vec<String>> {{").unwrap();
            w.push_str(&each(&|d| format!("return Ok(<D::{d} as {}Methods<D>>::supported_names(this, untra_js_core::glue::cx(scope)));", g.owner), "Vec::new()"));
            writeln!(w, "    }}").unwrap();
            writeln!(w, "    fn has_name<'s>({pin}, name: &str, _data: u32) -> untra_js::Fallible<bool> {{").unwrap();
            w.push_str(&each(&|d| format!("return Ok(<D::{d} as {}Methods<D>>::has_name(this, untra_js_core::glue::cx(scope), name));", g.owner), "false"));
            writeln!(w, "    }}").unwrap();
            writeln!(w, "    fn named<'s>({pin}, name: &str, _data: u32) -> {local} {{").unwrap();
            if g.raises {
                writeln!(w, "        let ctx = crate::conv::Ctx::get_named({}, name);", lit(n)).unwrap();
            }
            let v = value(g);
            let q = if g.raises { ".map_err(|e| ctx.wrap(e))?" } else { "" };
            w.push_str(&each(
                &|d| format!("let r = <D::{d} as {}Methods<D>>::{}(this, untra_js_core::glue::cx(scope), name.to_string()){q}; return Ok({v});", g.owner, g.method),
                "None",
            ));
            writeln!(w, "    }}").unwrap();
        }
        let call = |o: &NamedOp, d: &str, args: &str| {
            let q = if o.raises { ".map_err(|e| ctx.wrap(e))?" } else { "" };
            format!("<D::{d} as {}Methods<D>>::{}(this, untra_js_core::glue::cx(scope), {args}){q}", o.owner, o.method)
        };
        // Перехватчик записи или удаления. `[CEReactions]` (Blink `make_steps_of_ce_reactions`) —
        // область вокруг всего тела, с преобразованием значения: закрыта на каждом выходе,
        // в том числе с ошибкой (до её броска) и `DidNotIntercept`.
        let method = |o: &NamedOp, f: &str, params: &str, args: &str, ret: &str, body: &str| {
            let head = format!("    fn {f}<'s>({pin}, {params}, _data: u32) -> {ret} {{\n");
            if !o.ce {
                return format!("{head}{body}    }}\n");
            }
            format!(
                "{head}        fn body<'s, D: DomTypes>({pin}, {params}) -> {ret} {{\n{body}        }}\n        \
                 crate::conv::ce_scope::<D, _>(scope, |scope| body::<D>(scope, holder, {args}))\n    }}\n"
            )
        };
        let value_arg = "value: untra_js_core::v8::Local<'s, untra_js_core::v8::Value>";
        if let Some(o) = &c.indexed_setter {
            // Значение — до объекта реализации, как у именованного сеттера; Blink
            // преобразует его как второй аргумент операции (`ArgumentValue(…, 1, …)`).
            let conv = self.conv_arg(&o.ty, "value", "2", false, 1);
            let mut b = String::new();
            if o.raises || conv.contains("ctx") {
                writeln!(b, "        let ctx = crate::conv::Ctx::set_indexed({}, index);", lit(n)).unwrap();
            }
            writeln!(b, "        let v = {conv};").unwrap();
            b.push_str(&each(&|d| format!("{}; return Ok(());", call(o, d, "index, v")), "()"));
            w.push_str(&method(o, "indexed_set", &format!("index: u32, {value_arg}"), "index, value", "untra_js::Fallible<()>", &b));
        }
        let intercepted = "untra_js_core::glue::Intercept::Intercepted";
        if let Some(o) = &c.setter {
            // Значение — до объекта реализации, как в Blink (получатель там не проверяется).
            let conv = self.conv_arg(&o.ty, "value", "0", false, 1);
            let mut b = String::new();
            if o.raises || conv.contains("ctx") {
                writeln!(b, "        let ctx = crate::conv::Ctx::set_named({}, name);", lit(n)).unwrap();
            }
            writeln!(b, "        let v = {conv};").unwrap();
            // Безымянный сеттер отвечает исходом перехвата (Blink `NamedPropertySetterResult`)
            // и может бросить без `[RaisesException]` (Blink — свой `ExceptionState`, без
            // префикса); именованная операция — всегда перехват.
            let ret = |d: &str| {
                if o.anonymous {
                    let q = if o.raises { ".map_err(|e| ctx.wrap(e))" } else { "" };
                    format!(
                        "return <D::{d} as {}Methods<D>>::{}(this, untra_js_core::glue::cx(scope), name.to_string(), v){q};",
                        o.owner, o.method
                    )
                } else {
                    format!("{}; return Ok({intercepted});", call(o, d, "name.to_string(), v"))
                }
            };
            b.push_str(&each(&ret, intercepted));
            let out = "untra_js::Fallible<untra_js_core::glue::Intercept>";
            w.push_str(&method(o, "named_set", &format!("name: &str, {value_arg}"), "name, value", out, &b));
        }
        if let Some(o) = &c.deleter {
            let mut b = String::new();
            if o.raises {
                writeln!(b, "        let ctx = crate::conv::Ctx::delete_named({}, name);", lit(n)).unwrap();
            }
            let ret = |d: &str| match o.ty {
                Ty::Bool => format!("return Ok({});", call(o, d, "name.to_string()")),
                _ => format!("{}; return Ok(true);", call(o, d, "name.to_string()")),
            };
            b.push_str(&each(&ret, "true"));
            w.push_str(&method(o, "named_delete", "name: &str", "name", "untra_js::Fallible<bool>", &b));
        }
        writeln!(w, "}}\n").unwrap();
        self.out.push_str(&w);
        self.coll_impls.push(ty);
        u16::try_from(self.coll_impls.len() - 1).expect("коллекций меньше 65536")
    }

    fn params(&self, args: &[(Arg, Ty)]) -> String {
        args.iter()
            .map(|(a, t)| {
                let t = self.rust_ty(t);
                let t = if a.variadic {
                    format!("Vec<{t}>")
                } else if a.optional && Self::default_of(a).is_none() {
                    format!("Option<{t}>")
                } else {
                    t
                };
                format!(", {}: {t}", snake(&a.name))
            })
            .collect()
    }

    fn fname(kind: &str, n: &str, m: &str) -> String {
        format!(
            "{kind}_{}_{}",
            snake(n).trim_end_matches('_'),
            snake(m).trim_end_matches('_')
        )
    }

    /// Регистрирует реализованный колбэк `f::<D>`; возвращает номер.
    /// `[CEReactions]` у члена `name` интерфейса `n`: у атрибута (`attr`) — сеттер,
    /// у операции — любая перегрузка.
    fn ce_reactions(&self, n: &str, name: &str, attr: bool) -> bool {
        self.m.ifaces.get(n).is_some_and(|i| {
            i.members.iter().any(|m| {
                m.m.name == name
                    && m.m.ext.has("CEReactions")
                    && matches!(m.m.kind, MemberKind::Attr { .. }) == attr
            })
        })
    }

    /// Колбэк `f` в области `[CEReactions]` (Blink `CEReactionsScope` — на весь
    /// колбэк, до проверки получателя и аргументов): имя обёртки.
    fn ce_wrap(&mut self, f: String) -> String {
        let g = format!("ce_{f}");
        let mut w = format!("fn {g}<'s, D: DomTypes>{} {{\n", header("scope"));
        writeln!(w, "    crate::conv::ce_scope::<D, _>(scope, |scope| {f}::<D>(scope, args))\n}}\n").unwrap();
        self.out.push_str(&w);
        g
    }

    fn impl_slot(&mut self, f: String) -> u16 {
        self.impls.push((f, false));
        u16::try_from(self.impls.len() - 1).expect("реализованных членов меньше 65536")
    }

    /// Регистрирует колбэк с данными шаблона (`f::<D>(scope, args, id)`).
    fn impl_slot_data(&mut self, f: String) -> u16 {
        self.impls.push((f, true));
        u16::try_from(self.impls.len() - 1).expect("реализованных членов меньше 65536")
    }

    /// Регистрирует заглушку (`this` — вариант `shape::This`); возвращает выражение `Cb`.
    fn stub(
        &mut self,
        iface: &str,
        member: &str,
        kind: &str,
        this: &str,
        required: usize,
        ret: Ret,
    ) -> String {
        let id = self.stubs.len();
        let promise = !matches!(ret, Ret::Value);
        let overloaded = matches!(ret, Ret::OverloadedPromise);
        let row = format!(
            "crate::shape::Stub {{ iface: {}, member: {}, kind: crate::shape::StubKind::{kind}, this: crate::shape::This::{this}, required: {required}, promise: {promise}, overloaded_promise: {overloaded} }}",
            self.s(iface),
            self.s(member)
        );
        self.stubs.push(row);
        format!("crate::shape::Cb::Stub({id})")
    }

    fn emit_traits(&mut self, plans: &BTreeMap<String, Vec<Implemented>>) {
        self.w("/// Типы реализации (untra-dom) для каждого интерфейса среза.");
        self.w("pub trait DomTypes: Sized + 'static {");
        for n in self.order.clone() {
            let mut bounds = vec!["untra_js::Wrappable".to_string(), format!("{n}Methods<Self>")];
            for a in self.ancestors(&n) {
                bounds.push(format!("{a}Methods<Self>"));
            }
            if self.needs_reflect_hook(&n) {
                bounds.push("crate::reflect::ContentAttributes".to_string());
            }
            let l = format!("    type {n}: {};", bounds.join(" + "));
            self.w(&l);
        }
        self.w(ALLOW_ACCESS);
        self.w(CE_REACTIONS);
        if self.in_slice("HTMLElement") {
            self.w(HTML_CONSTRUCTOR);
        }
        if self.in_slice("EventTarget") {
            self.w(EVENT_TARGET);
        }
        self.w("}\n");
        for n in self.order.clone() {
            self.w(&format!("/// Реализованные члены интерфейса `{n}`."));
            self.w(&format!(
                "pub trait {n}Methods<D: DomTypes>: untra_js::Trace + Sized + 'static {{"
            ));
            // Предикаты `[CachedAttribute]`: один метод на имя.
            let mut dirty = BTreeSet::new();
            for p in &plans[&n] {
                let line = match p {
                    // У `polymorphic` интерфейса трейт реализуют и типы потомков, а
                    // конструктор зовётся только у `D::{n}`: у прочих — тело по умолчанию.
                    Implemented::Ctor { args } if self.poly.contains(&n) => format!(
                        "    /// Конструктор (у `polymorphic` интерфейса зовётся только у `D::{n}`).\n{}    fn constructor<'s>(cx: &mut untra_js::Scope<'s, '_>{}) -> untra_js::Fallible<untra_js::Gc<'s, Self>> {{\n        let _ = {};\n        Err(untra_js::Error::Type(\"Illegal constructor\".into()))\n    }}",
                        many_args(1 + args.len()),
                        self.params(args),
                        if args.is_empty() {
                            "cx".to_string()
                        } else {
                            format!("(cx{})", args.iter().map(|(a, _)| format!(", {}", snake(&a.name))).collect::<String>())
                        }
                    ),
                    Implemented::Ctor { args } => format!(
                        "{}    fn constructor<'s>(cx: &mut untra_js::Scope<'s, '_>{}) -> untra_js::Fallible<untra_js::Gc<'s, Self>>;",
                        many_args(1 + args.len()),
                        self.params(args)
                    ),
                    Implemented::CtorOverloads { list, .. } => list
                        .iter()
                        .enumerate()
                        .map(|(k, o)| {
                            format!(
                                "    /// Перегрузка {} конструктора (WebIDL §3.6).\n{}    fn {}<'s>(cx: &mut untra_js::Scope<'s, '_>{}) -> untra_js::Fallible<untra_js::Gc<'s, Self>>;",
                                k + 1,
                                many_args(1 + o.args.len()),
                                o.method,
                                self.params(&o.args)
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("\n"),
                    Implemented::Factory { name, args } => format!(
                        "    /// `[LegacyFactoryFunction={name}]`: новый объект для `new {name}(…)`.\n{}    fn factory_{}<'s>(cx: &mut untra_js::Scope<'s, '_>{}) -> untra_js::Fallible<untra_js::Gc<'s, Self>>;",
                        many_args(1 + args.len()),
                        snake(name),
                        self.params(args)
                    ),
                    Implemented::Attr { name, ty, readonly, raises_get, raises_set, optional, pending, keep, is_static, .. } => {
                        let t = if *pending {
                            "untra_js::Fallible<untra_js::JsPromise<'s>>".to_string()
                        } else {
                            self.rust_ty(ty)
                        };
                        // `optional`: `None` — поведение заглушки.
                        let ot = if *optional { format!("Option<{t}>") } else { t.clone() };
                        // `Promise<T>` — уже `Fallible<T>`.
                        let rt = if *raises_get && !matches!(ty, Ty::Promise(_)) {
                            format!("untra_js::Fallible<{ot}>")
                        } else {
                            ot
                        };
                        let this = if *is_static { "" } else { "this: untra_js::Gc<'s, Self>, " };
                        let mut s = format!("    fn {}<'s>({this}cx: &mut untra_js::Scope<'s, '_>) -> {rt};", snake(name));
                        if !readonly {
                            let rt = if *raises_set { " -> untra_js::Fallible<()>" } else { "" };
                            write!(
                                s,
                                "\n    fn {}<'s>(this: untra_js::Gc<'s, Self>, cx: &mut untra_js::Scope<'s, '_>, value: {t}){rt};",
                                setter_name(name)
                            )
                            .unwrap();
                        }
                        if let Some(Keep::Dirty(pred)) = keep
                            && dirty.insert(pred.clone())
                        {
                            // Без умолчания: условие смены — у реализации (как предикат Blink).
                            write!(
                                s,
                                "\n    /// `[CachedAttribute]`: значение изменилось с прошлого чтения — запомненное на\n    /// обёртке не годится.\n    fn {pred}<'s>(this: untra_js::Gc<'s, Self>, cx: &mut untra_js::Scope<'s, '_>) -> bool;"
                            )
                            .unwrap();
                        }
                        s
                    }
                    Implemented::Observable { name, elem } => {
                        let sn = snake(name);
                        let e = self.rust_ty(&Ty::Named(elem.clone()));
                        format!(
                            "    /// `ObservableArray<{elem}> {name}`: размер списка-основы.\n    fn {sn}_len<'s>(this: untra_js::Gc<'s, Self>, cx: &mut untra_js::Scope<'s, '_>) -> u32;\n    /// Элемент `index` списка (за концом — `None`).\n    fn {sn}_item<'s>(this: untra_js::Gc<'s, Self>, cx: &mut untra_js::Scope<'s, '_>, index: u32) -> Option<{e}>;\n    /// WebIDL «set the indexed value» (`index <= len`): алгоритм удаления заменяемого,\n    /// алгоритм установки (ошибка — список без изменений), запись.\n    fn {sn}_set<'s>(this: untra_js::Gc<'s, Self>, cx: &mut untra_js::Scope<'s, '_>, index: u32, value: {e}) -> untra_js::Fallible<()>;\n    /// Алгоритм удаления последнего элемента и его снятие (список не пуст).\n    fn {sn}_pop<'s>(this: untra_js::Gc<'s, Self>, cx: &mut untra_js::Scope<'s, '_>) -> untra_js::Fallible<()>;"
                        )
                    }
                    Implemented::Overloads { name, list, pending, is_static, .. } => {
                        let this = if *is_static { "" } else { "this: untra_js::Gc<'s, Self>, " };
                        let mut s = String::new();
                        for (k, o) in list.iter().enumerate() {
                            // `Promise<T>` — уже `Fallible` (`pending` — промис реализации).
                            let t = if *pending {
                                "untra_js::Fallible<untra_js::JsPromise<'s>>".to_string()
                            } else {
                                self.rust_ty(&o.ret)
                            };
                            let rt = if matches!(o.ret, Ty::Promise(_)) {
                                format!(" -> {t}")
                            } else if o.raises {
                                format!(" -> untra_js::Fallible<{t}>")
                            } else if matches!(o.ret, Ty::Undefined) {
                                String::new()
                            } else {
                                format!(" -> {t}")
                            };
                            if k > 0 {
                                s.push('\n');
                            }
                            write!(
                                s,
                                "    /// Перегрузка {} операции `{name}` (WebIDL §3.6).\n{}    fn {}<'s>({this}cx: &mut untra_js::Scope<'s, '_>{}){rt};",
                                k + 1,
                                many_args(2 + o.args.len()),
                                o.method,
                                self.params(&o.args)
                            )
                            .unwrap();
                        }
                        s
                    }
                    Implemented::Stringifier { via: Some(_), .. } => continue,
                    Implemented::Stringifier { via: None, ty, raises } => {
                        let t = self.rust_ty(ty);
                        let rt = if *raises { format!("untra_js::Fallible<{t}>") } else { t };
                        format!("    /// `stringifier` (WebIDL §3.7.8): значение `toString()`.\n    fn to_string<'s>(this: untra_js::Gc<'s, Self>, cx: &mut untra_js::Scope<'s, '_>) -> {rt};")
                    }
                    Implemented::Op { args, ret, raises, pending, is_static, method, .. } => {
                        let t = if *pending {
                            "untra_js::Fallible<untra_js::JsPromise<'s>>".to_string()
                        } else {
                            self.rust_ty(ret)
                        };
                        let rt = if *raises && !matches!(ret, Ty::Promise(_)) {
                            format!(" -> untra_js::Fallible<{t}>")
                        } else if matches!(ret, Ty::Undefined) {
                            String::new()
                        } else {
                            format!(" -> {t}")
                        };
                        let this = if *is_static { "" } else { "this: untra_js::Gc<'s, Self>, " };
                        format!(
                            "{}    fn {}<'s>({this}cx: &mut untra_js::Scope<'s, '_>{}){rt};",
                            many_args(2 + args.len()),
                            method,
                            self.params(args)
                        )
                    }
                };
                self.w(&line);
            }
            // Безымянные специальные операции, владелец которых `n`, — у любой
            // коллекции (своей или потомка, наследующего их).
            // У коллекций глобального и его объекта именованных свойств — тела по
            // умолчанию (свойств и имён нет); у `Window` их замещает `untra-dom`.
            let (mut getters, mut sets, mut dels, mut names) = (BTreeMap::new(), BTreeMap::new(), BTreeMap::new(), None);
            for c in self.colls.values() {
                for (g, key) in [(&c.indexed, "index: u32"), (&c.named, "name: String")] {
                    if let Some(g) = g.as_ref().filter(|g| g.owner == n) {
                        if key.starts_with("name") {
                            names = Some(names.unwrap_or(true) && c.defaults);
                        }
                        if g.anonymous {
                            getters.insert(g.method.clone(), (g.clone(), key, c.defaults));
                        }
                    }
                }
                for (o, key) in [(&c.indexed_setter, "index: u32"), (&c.setter, "name: String")] {
                    if let Some(o) = o.as_ref().filter(|o| o.owner == n && o.anonymous) {
                        sets.insert(o.method.clone(), (o.clone(), key));
                    }
                }
                if let Some(o) = c.deleter.as_ref().filter(|o| o.owner == n && o.anonymous) {
                    dels.insert(o.method.clone(), o.clone());
                }
            }
            for (g, key, defaults) in getters.values() {
                let t = match &g.ty {
                    Ty::Nullable(t) => self.rust_ty(t),
                    t => self.rust_ty(t),
                };
                self.w("    /// Безымянный геттер коллекции (WebIDL §3.9): `None` — свойства нет.");
                let rt = if g.raises { format!("untra_js::Fallible<Option<{t}>>") } else { format!("Option<{t}>") };
                let arg = key.split(':').next().unwrap_or_default();
                let body = match (*defaults, g.raises) {
                    (false, _) => ";".to_string(),
                    (true, false) => format!(" {{\n        let _ = (this, cx, {arg});\n        None\n    }}"),
                    (true, true) => format!(" {{\n        let _ = (this, cx, {arg});\n        Ok(None)\n    }}"),
                };
                self.w(&format!(
                    "    fn {}<'s>(this: untra_js::Gc<'s, Self>, cx: &mut untra_js::Scope<'s, '_>, {key}) -> {rt}{body}",
                    g.method
                ));
            }
            for (o, key) in sets.values() {
                let t = self.rust_ty(&o.ty);
                let rt = match (key.starts_with("index"), o.raises) {
                    (true, false) => "",
                    (true, true) => " -> untra_js::Fallible<()>",
                    (false, _) => " -> untra_js::Fallible<crate::Intercept>",
                };
                if key.starts_with("index") {
                    self.w("    /// Безымянный индексный сеттер (WebIDL §3.9.2–§3.9.3): присваивание и");
                    self.w("    /// `defineProperty` с любым индексом, в том числе за `length`.");
                } else {
                    self.w("    /// Безымянный именованный сеттер (WebIDL §3.9.2–§3.9.3): присваивание и");
                    self.w("    /// `defineProperty` с любым строковым ключом, кроме затенённых свойств.");
                    self.w("    /// `Intercept::DidNotIntercept` — обычная запись (Blink `kDidNotIntercept`);");
                    self.w("    /// ошибка — исключение, без `[RaisesException]` — без префикса.");
                }
                self.w(&format!(
                    "    fn {}<'s>(this: untra_js::Gc<'s, Self>, cx: &mut untra_js::Scope<'s, '_>, {key}, value: {t}){rt};",
                    o.method
                ));
            }
            for o in dels.values() {
                let t = self.rust_ty(&o.ty);
                let rt = match (&o.ty, o.raises) {
                    (Ty::Undefined, false) => String::new(),
                    (Ty::Undefined, true) => " -> untra_js::Fallible<()>".to_string(),
                    (_, false) => format!(" -> {t}"),
                    (_, true) => format!(" -> untra_js::Fallible<{t}>"),
                };
                self.w("    /// Безымянный именованный удалитель (WebIDL §3.9.4): `delete` поддержанного имени.");
                self.w(&format!(
                    "    fn {}<'s>(this: untra_js::Gc<'s, Self>, cx: &mut untra_js::Scope<'s, '_>, name: String){rt};",
                    o.method
                ));
            }
            if let Some(defaults) = names {
                self.w("    /// Поддержанные имена (WebIDL «supported property names») в порядке спецификации");
                self.w("    /// интерфейса; именованный геттер даёт значение ровно для них.");
                let body = if defaults { " {\n        let _ = (this, cx);\n        Vec::new()\n    }" } else { ";" };
                self.w(&format!("    fn supported_names<'s>(this: untra_js::Gc<'s, Self>, cx: &mut untra_js::Scope<'s, '_>) -> Vec<String>{body}"));
                self.w("    /// Поддержано ли имя `name` (Blink `NamedPropertyQuery`): `in`, `hasOwnProperty`, отбор");
                self.w("    /// ключей `Object.keys`. По умолчанию — поиск в `supported_names`.");
                self.w("    fn has_name<'s>(this: untra_js::Gc<'s, Self>, cx: &mut untra_js::Scope<'s, '_>, name: &str) -> bool {");
                self.w("        Self::supported_names(this, cx).iter().any(|n| n == name)");
                self.w("    }");
            }
            if self.iters.contains(&n) {
                let types = self.iterable_types(&n).expect("проверено в iterables");
                let tys: Vec<String> = types.iter().map(|t| self.rust_ty(&self.ty(t))).collect();
                self.w("    /// WebIDL §3.7.10 «value pairs to iterate over»: пара номер `index` текущего");
                self.w("    /// списка (`None` — за концом). Итератор живой: спрашивает при каждом шаге.");
                if tys.len() == 2 {
                    self.w(&format!(
                        "    fn iter_pair<'s>(this: untra_js::Gc<'s, Self>, cx: &mut untra_js::Scope<'s, '_>, index: u32) -> Option<({}, {})>;",
                        tys[0], tys[1]
                    ));
                } else {
                    self.w(&format!(
                        "    fn iter_value<'s>(this: untra_js::Gc<'s, Self>, cx: &mut untra_js::Scope<'s, '_>, index: u32) -> Option<{}>;",
                        tys[0]
                    ));
                }
            }
            if let Some(a) = self.asyncs.get(&n).cloned() {
                let kind = if a.pair { ", kind: crate::shape::IterKind" } else { "" };
                self.w("    /// WebIDL §3.7.10 «asynchronous iterator initialization steps» (`values`,");
                self.w("    /// `entries`, `keys`): состояние итерации (непрозрачно для привязок).");
                self.w(&format!(
                    "    fn async_iter_init<'s>(this: untra_js::Gc<'s, Self>, cx: &mut untra_js::Scope<'s, '_>{kind}{}) -> untra_js::Fallible<untra_js::JsValue<'s>>;",
                    self.params(&a.args)
                ));
                self.w("    /// «get the next iteration result»: промис итога (`untra_bindings::async_iter_value`/");
                self.w("    /// `async_iter_pair`) или `undefined` — конец; отклонение заканчивает итерацию.");
                self.w("    fn async_iter_next<'s>(this: untra_js::Gc<'s, Self>, cx: &mut untra_js::Scope<'s, '_>, source: untra_js::JsValue<'s>) -> untra_js::Fallible<untra_js::JsPromise<'s>>;");
                if a.ret {
                    self.w("    /// «asynchronous iterator return» (`[HasAsyncIteratorReturnAlgorithm]`): промис");
                    self.w("    /// завершения; итог `return` — `{done: true, value}` после него.");
                    self.w("    fn async_iter_return<'s>(this: untra_js::Gc<'s, Self>, cx: &mut untra_js::Scope<'s, '_>, source: untra_js::JsValue<'s>, value: untra_js::JsValue<'s>) -> untra_js::Fallible<untra_js::JsPromise<'s>>;");
                }
            }
            if n == EXCEPTION {
                self.w("    /// WebIDL §3.14.3 «create»/«throw»: исключение платформы с именем `name` и");
                self.w("    /// сообщением `message` (имя из таблицы §3.14.1 или производного интерфейса).");
                self.w("    fn create<'s>(cx: &mut untra_js::Scope<'s, '_>, name: &'static str, message: String) -> untra_js::Gc<'s, Self>;");
            }
            if self.m.ifaces[&n].ext.has("Serializable") {
                self.w("    /// HTML «serialization steps» (`[Serializable]`): данные объекта для структурного");
                self.w("    /// клонирования (в процессе; формат — реализации).");
                self.w("    fn serialization_steps<'s>(this: untra_js::Gc<'s, Self>, cx: &mut untra_js::Scope<'s, '_>) -> Vec<u8>;");
                self.w("    /// HTML «deserialization steps»: новый объект из данных `serialization_steps`");
                self.w("    /// в текущем контексте; `None` — данные не те.");
                self.w("    fn deserialization_steps<'s>(cx: &mut untra_js::Scope<'s, '_>, data: &[u8]) -> Option<untra_js::Gc<'s, Self>>;");
            }
            if self.handlers.contains(&n) {
                self.w("    /// Текущее значение обработчика события `name` (атрибут `on…`; HTML «event handler IDL attributes»).");
                self.w("    fn event_handler<'s>(this: untra_js::Gc<'s, Self>, cx: &mut untra_js::Scope<'s, '_>, name: &'static str) -> Option<untra_js::JsObject<'s>>;");
                self.w("    /// Новое значение обработчика события `name`: не объект — `None`.");
                self.w("    fn set_event_handler<'s>(this: untra_js::Gc<'s, Self>, cx: &mut untra_js::Scope<'s, '_>, name: &'static str, value: Option<untra_js::JsObject<'s>>);");
            }
            self.w("}\n");
        }
    }

    /// Типы из реализованных членов (с членами словарей и предками): перечисления,
    /// объединения, словари; `ret` — значение идёт в JS (исход), иначе из JS.
    fn walk(&self, t: &Ty, out: &mut Used, ret: bool) {
        match t {
            Ty::Enum(n) => {
                out.enums.insert(n.clone());
            }
            Ty::Union(u) => {
                let new = out.unions.insert(u.name.clone(), u.clone()).is_none();
                let new_in = !ret && out.unions_in.insert(u.name.clone());
                if new || new_in {
                    u.members.iter().for_each(|(_, t)| self.walk(t, out, ret));
                }
            }
            Ty::Dict(n) => {
                for d in self.dict_chain(n) {
                    let set = if ret { &mut out.ret_dicts } else { &mut out.dicts };
                    if set.insert(d.clone()) {
                        for m in self.dict_members(&d) {
                            let t = self.ty(&m.ty);
                            self.walk(&t, out, ret);
                        }
                    }
                }
            }
            Ty::Seq(t, _) | Ty::Record(_, t) | Ty::Promise(t) | Ty::Nullable(t) => self.walk(t, out, ret),
            _ => {}
        }
    }

    /// Перечисление Rust объединения и его преобразование (WebIDL §3.2.24) для
    /// поддержанных видов членов: словарь, интерфейс среза, буфер, функция-колбэк,
    /// колбэк-интерфейс, `object`, `boolean`, числа, строка. `from_js` — объединение
    /// встречается на входе (аргумент, значение сеттера); только в исходах —
    /// перечисление без функции преобразования.
    fn emit_union(&mut self, u: &Union, from_js: bool) {
        let t = Ty::Union(u.clone());
        let g = self.generics(&t);
        let decl = match g {
            "<'s, D>" => "<'s, D: DomTypes>",
            g => g,
        };
        self.w(&format!("/// Объединение IDL `{}`.", u.idl));
        if !self.needs_d(&t) {
            self.w("#[derive(Clone)]");
        }
        self.w(&format!("pub enum {}{decl} {{", u.name));
        for (v, mt) in &u.members {
            if self.boxed(u, v) {
                self.w(&format!("    {v}(Box<{}>),", self.rust_ty(mt)));
            } else {
                self.w(&format!("    {v}({}),", self.rust_ty(mt)));
            }
        }
        self.w("}\n");
        if !from_js {
            return;
        }
        let has =|f: &dyn Fn(&Ty) -> bool| u.members.iter().find(|(_, t)| f(t)).map(|(v, t)| (v.clone(), t.clone()));
        let dict = has(&|t| matches!(t, Ty::Dict(_)));
        let func = has(&|t| matches!(t, Ty::Callback(_)));
        let cbi = has(&|t| matches!(t, Ty::Named(n) if self.is_callback(n)));
        let obj = has(&|t| matches!(t, Ty::Object));
        let boolean = has(&|t| matches!(t, Ty::Bool));
        let num = has(&|t| matches!(t, Ty::Int(..) | Ty::Float(..)));
        let string = has(&|t| matches!(t, Ty::Str(_) | Ty::Enum(_)));
        let seq = has(&|t| matches!(t, Ty::Seq(..)));
        let rec = has(&|t| matches!(t, Ty::Record(..)));
        let ifaces: Vec<(String, String)> = u
            .members
            .iter()
            .filter_map(|(v, t)| match t {
                Ty::Named(n) if !self.is_callback(n) => Some((v.clone(), n.clone())),
                _ => None,
            })
            .collect();
        let buffers: Vec<(String, String, bool)> = u
            .members
            .iter()
            .filter_map(|(v, t)| match t {
                Ty::Buffer(n, shared, _) => Some((v.clone(), n.clone(), *shared)),
                _ => None,
            })
            .collect();
        let n = &u.name;
        let mut w = String::new();
        writeln!(w, "fn union_{}{}({PIN}, v: untra_js_core::v8::Local<'s, untra_js_core::v8::Value>, ctx: &crate::conv::Ctx, index: usize) -> untra_js::Fallible<{}> {{", snake(n), self.fn_generics(&t), self.rust_ty(&t)).unwrap();
        writeln!(w, "        let _ = (ctx, index);").unwrap();
        let conv = |t: &Ty, v: &str| self.conv_arg_in(t, v, "index", false, 1, "ctx");
        // 1. `undefined` и такой же член.
        if let Some((var, _)) = has(&|t| matches!(t, Ty::Undefined)) {
            writeln!(w, "        if v.is_undefined() {{ return Ok({n}::{var}(())); }}").unwrap();
        }
        // 3. `null`/`undefined` и словарь — словарь.
        let dict_fn = |dt: &Ty| self.conv_fn(dt);
        if let Some((var, dt)) = &dict {
            let (bo, bc) = if self.boxed(u, var) { ("Box::new(", ")") } else { ("", "") };
            let Ty::Dict(dn) = dt else { unreachable!() };
            if self.dict_required(dn) {
                // Blink: у словаря с `required` `null`/`undefined` — не того типа.
                writeln!(w, "        if v.is_null_or_undefined() {{ crate::conv::dict_object(v, ctx, \"{dn}\", true)?; }}").unwrap();
            } else {
                writeln!(w, "        if v.is_null_or_undefined() {{ return Ok({n}::{var}({bo}{}(scope, None, ctx)?{bc})); }}", dict_fn(dt)).unwrap();
            }
        }
        let in_object = !ifaces.is_empty()
            || !buffers.is_empty()
            || func.is_some()
            || dict.is_some()
            || cbi.is_some()
            || obj.is_some()
            || seq.is_some()
            || rec.is_some();
        if in_object {
            writeln!(w, "        if let Ok(o) = untra_js_core::v8::Local::<untra_js_core::v8::Object>::try_from(v) {{").unwrap();
            // 4. Платформенный объект интерфейса из членов.
            if !ifaces.is_empty() {
                writeln!(w, "            let any = untra_js_core::glue::unwrap_any(scope, o);").unwrap();
                for (var, i) in &ifaces {
                    if self.poly.contains(i) {
                        writeln!(w, "            if let Some(a) = any.filter(|a| {}) {{ return Ok({n}::{var}(a)); }}", self.poly_check(i, "a")).unwrap();
                    } else {
                        writeln!(w, "            if let Some(x) = any.and_then(|a| crate::conv::as_interface::<D::{i}>(a, {})) {{ return Ok({n}::{var}(x)); }}", self.iface_no(i)).unwrap();
                    }
                }
            }
            // 5–7. `ArrayBuffer`, `DataView`, типизированный массив, `ArrayBufferView`:
            // член своего вида (общий и растущий буфер — ошибка, тексты Chrome 157).
            for (var, b, shared) in &buffers {
                writeln!(w, "            if let Some(b) = crate::conv::union_buffer(scope, v, ctx, {}, {shared})? {{ return Ok({n}::{var}(b)); }}", lit(b)).unwrap();
            }
            // 8. Вызываемое — функция-колбэк.
            if let Some((var, ft)) = &func {
                writeln!(w, "            if o.is_function() {{ return Ok({n}::{var}({})); }}", conv(ft, "v")).unwrap();
            }
            // 9. Объект: последовательность, если есть `@@iterator` (`GetMethod`; читается
            // один раз); массив — без `@@iterator`, по индексам (Blink `union.py`:
            // `IsArray()` раньше `ScriptIterator::FromIterable`, crbug.com/715122);
            // затем словарь, запись, колбэк-интерфейс, `object`.
            if let Some((var, Ty::Seq(et, _))) = &seq {
                writeln!(w, "            if o.is_array() {{").unwrap();
                writeln!(w, "                return Ok({n}::{var}(crate::conv::sequence(scope, v, ctx, {}, {})?));", Self::blink_elem(et), self.each(et, "index", 1, "ctx")).unwrap();
                writeln!(w, "            }}").unwrap();
                writeln!(w, "            if let Some(m) = crate::conv::iterator_method(scope, o, ctx)? {{").unwrap();
                writeln!(w, "                return Ok({n}::{var}(crate::conv::sequence_with(scope, o, m, ctx, {})?));", self.each(et, "index", 1, "ctx")).unwrap();
                writeln!(w, "            }}").unwrap();
            }
            if let Some((var, dt)) = &dict {
                let (bo, bc) = if self.boxed(u, var) { ("Box::new(", ")") } else { ("", "") };
                writeln!(w, "            return Ok({n}::{var}({bo}{}(scope, Some(o), ctx)?{bc}));", dict_fn(dt)).unwrap();
            } else if let Some((var, Ty::Record(kt, vt))) = &rec {
                writeln!(
                    w,
                    "            return Ok({n}::{var}(crate::conv::record_object(scope, o, {}, {})?));",
                    self.each(kt, "index", 1, "ctx"),
                    self.each(vt, "index", 2, "ctx")
                )
                .unwrap();
            } else if let Some((var, _)) = &cbi {
                writeln!(w, "            return Ok({n}::{var}(untra_js_core::glue::js_object(o)));").unwrap();
            } else if let Some((var, _)) = &obj {
                writeln!(w, "            return Ok({n}::{var}(untra_js_core::glue::js_object(o)));").unwrap();
            } else {
                writeln!(w, "            let _ = o;").unwrap();
            }
            writeln!(w, "        }}").unwrap();
        }
        // 7–8. Примитивы своего вида.
        if let Some((var, _)) = boolean.as_ref().filter(|_| string.is_some() || num.is_some()) {
            writeln!(w, "        if v.is_boolean() {{ return Ok({n}::{var}(v.boolean_value(scope))); }}").unwrap();
        }
        if let Some((var, nt)) = num.as_ref().filter(|_| string.is_some()) {
            writeln!(w, "        if v.is_number() {{ return Ok({n}::{var}({})); }}", conv(nt, "v")).unwrap();
        }
        // 10–12. Строка, число, `boolean` — преобразованием; иначе ошибка.
        if let Some((var, st)) = &string {
            writeln!(w, "        Ok({n}::{var}({}))", conv(st, "v")).unwrap();
        } else if let Some((var, nt)) = &num {
            writeln!(w, "        Ok({n}::{var}({}))", conv(nt, "v")).unwrap();
        } else if let Some((var, _)) = &boolean {
            writeln!(w, "        Ok({n}::{var}(v.boolean_value(scope)))").unwrap();
        } else {
            // Текст Blink (Chrome 157: `select.add(5)`, `new Headers(5)`): без номера аргумента.
            writeln!(w, "        Err(ctx.type_error(\"The provided value is not of type '{}'.\"))", u.idl).unwrap();
        }
        w.push_str("}\n\n");
        self.out.push_str(&w);
    }

    /// Структура Rust словаря и его преобразования (WebIDL §3.2.17): предок —
    /// полем `base`, свои члены — в лексикографическом порядке. `from_js` — из
    /// значения JS (аргумент), `to_js` — в объект JS (исход).
    fn emit_dict(&mut self, n: &str, from_js: bool, to_js: bool) -> Result<(), String> {
        let t = Ty::Dict(n.to_string());
        let g = self.generics(&t);
        let decl = match g {
            "<'s, D>" => "<'s, D: DomTypes>",
            g => g,
        };
        let d = &self.m.dicts[n];
        let mut members: Vec<&super::model::DictMember> = self.dict_members(n).collect();
        members.sort_by(|a, b| a.name.cmp(&b.name));
        // (поле, имя, тип, Rust, required, значение по умолчанию, условие)
        let mut fields = Vec::new();
        for m in members {
            let mt = self.ty(&m.ty);
            let default = m.default.as_ref().filter(|d| !matches!(d, DefVal::Undefined));
            let rt = self.field_rust_ty(&mt);
            let rt = if default.is_none() && !m.required { format!("Option<{rt}>") } else { rt };
            if m.required && !m.cond.always() {
                return Err(format!("{n}.{}: required у члена с условием", m.name));
            }
            let def = match default {
                Some(dv) => Some(self.default_expr(&mt, dv).map_err(|e| format!("{n}.{}: {e}", m.name))?),
                None => None,
            };
            let f = snake(&m.name);
            if f == "base" {
                return Err(format!("{n}.base: имя занято полем предка"));
            }
            fields.push((f, m.name.clone(), mt, rt, m.required, def, m.cond));
        }
        self.w(&format!("/// Словарь IDL `{n}`."));
        if !self.needs_d(&t) {
            self.w("#[derive(Clone)]");
        }
        self.w(&format!("pub struct {n}{decl} {{"));
        if let Some(p) = &d.parent {
            let pt = Ty::Dict(p.clone());
            self.w(&format!("    /// Члены `{p}`.\n    pub base: {},", self.rust_ty(&pt)));
        }
        for (f, name, _, rt, ..) in &fields {
            self.w(&format!("    /// `{name}`\n    pub {f}: {rt},"));
        }
        self.w("}\n");
        if to_js {
            self.emit_dict_to_js(n, &fields);
        }
        if !from_js {
            return Ok(());
        }
        let mut w = String::new();
        writeln!(w, "fn dict_{}{}({PIN}, obj: Option<untra_js_core::v8::Local<'s, untra_js_core::v8::Object>>, outer: &crate::conv::Ctx) -> untra_js::Fallible<{}> {{", snake(n), self.fn_generics(&t), self.rust_ty(&t)).unwrap();
        writeln!(w, "        let _ = (&scope, &obj, outer);").unwrap();
        let mut init = Vec::new();
        if let Some(p) = &d.parent {
            writeln!(w, "        let base = {}(scope, obj, outer)?;", self.conv_fn(&Ty::Dict(p.clone()))).unwrap();
            init.push("base".to_string());
        }
        for (i, (f, name, mt, _, required, def, cond)) in fields.iter().enumerate() {
            writeln!(w, "        let m{i} = {{").unwrap();
            writeln!(w, "            let ctx = outer.member({}, {});", lit(name), lit(n)).unwrap();
            writeln!(w, "            let _ = &ctx;").unwrap();
            let get = format!("crate::conv::member(scope, obj, {})?", lit(name));
            if cond.secure {
                return Err(format!("{n}.{name}: [SecureContext] у члена словаря не поддержан (проверка — на каждое чтение, а безопасность — признак контекста)"));
            }
            if cond.always() {
                writeln!(w, "            let v = {get};").unwrap();
            } else {
                writeln!(w, "            let v = if crate::shape::on({}) {{ {get} }} else {{ untra_js_core::v8::undefined(scope).into() }};", self.cond_lit(*cond)).unwrap();
            }
            let conv = self.field_conv(mt, "v");
            let missing = match (def, required) {
                (Some(e), _) => e.clone(),
                (None, true) => "return Err(ctx.type_error(\"Required member is undefined.\"))".into(),
                (None, false) => "None".into(),
            };
            let present = if def.is_none() && !required { format!("Some({conv})") } else { conv };
            writeln!(w, "            if v.is_undefined() {{ {missing} }} else {{ {present} }}").unwrap();
            writeln!(w, "        }};").unwrap();
            init.push(format!("{f}: m{i}"));
        }
        writeln!(w, "        Ok({n} {{ {} }})", init.join(", ")).unwrap();
        w.push_str("}\n\n");
        self.out.push_str(&w);
        Ok(())
    }

    /// Словарь → объект JS (WebIDL §3.2.17 «converting a dictionary to JS»):
    /// `OrdinaryObjectCreate(%Object.prototype%)`, члены от базового словаря к
    /// производному, внутри — по алфавиту, `CreateDataProperty` только у
    /// присутствующих (поле `Option` — `Some`; со значением по умолчанию или
    /// `required` — всегда). У словаря без хендлов и `D` — ещё публичный
    /// `to_object` для реализации (`object`-исход, который по спецификации — словарь).
    #[allow(clippy::type_complexity)]
    fn emit_dict_to_js(&mut self, n: &str, fields: &[(String, String, Ty, String, bool, Option<String>, Cond)]) {
        let t = Ty::Dict(n.to_string());
        let d = &self.m.dicts[n];
        let sn = snake(n);
        let rt = self.rust_ty(&t);
        let gens = self.fn_generics(&t);
        let obj = "untra_js_core::v8::Local<'s, untra_js_core::v8::Object>";
        let mut w = String::new();
        writeln!(w, "fn dict_fill_{sn}{gens}({PIN}, o: {obj}, d: {rt}) -> untra_js::Fallible<()> {{").unwrap();
        writeln!(w, "        let _ = (&scope, &o);").unwrap();
        if let Some(p) = &d.parent {
            let pt = Ty::Dict(p.clone());
            let g = if self.uses_d(&pt) { "::<D>" } else { "" };
            writeln!(w, "        dict_fill_{}{g}(scope, o, d.base)?;", snake(p)).unwrap();
        }
        for (f, name, mt, _, required, def, _) in fields {
            let v = self.field_ret(mt, "x", 1);
            if def.is_none() && !required {
                writeln!(w, "        if let Some(x) = d.{f} {{ let v: untra_js_core::v8::Local<'s, untra_js_core::v8::Value> = {v}; crate::conv::put(scope, o, {}, v)?; }}", lit(name)).unwrap();
            } else {
                writeln!(w, "        {{ let x = d.{f}; let v: untra_js_core::v8::Local<'s, untra_js_core::v8::Value> = {v}; crate::conv::put(scope, o, {}, v)?; }}", lit(name)).unwrap();
            }
        }
        writeln!(w, "        Ok(())\n}}\n").unwrap();
        let g = if self.uses_d(&t) { "::<D>" } else { "" };
        // Исход только через `to_object` (операция `pending`) — функция не вызывается.
        writeln!(w, "#[allow(dead_code)]").unwrap();
        writeln!(w, "fn dict_to_js_{sn}{gens}({PIN}, d: {rt}) -> untra_js::Fallible<untra_js_core::v8::Local<'s, untra_js_core::v8::Value>> {{").unwrap();
        writeln!(w, "        let o = untra_js_core::v8::Object::new(scope);").unwrap();
        writeln!(w, "        dict_fill_{sn}{g}(scope, o, d)?;").unwrap();
        writeln!(w, "        Ok(o.into())\n}}\n").unwrap();
        if self.generics(&t).is_empty() {
            writeln!(w, "impl {n} {{").unwrap();
            writeln!(w, "    /// Новый объект JS со значениями словаря (WebIDL «dictionary → JS»).").unwrap();
            writeln!(w, "    /// `CreateDataProperty` на новом обычном объекте не срывается, кроме прерывания").unwrap();
            writeln!(w, "    /// исполнения: тогда — объект как есть (значение уже никто не увидит).").unwrap();
            writeln!(w, "    pub fn to_object<'s>(self, cx: &mut untra_js::Scope<'s, '_>) -> untra_js::JsObject<'s> {{").unwrap();
            writeln!(w, "        let scope = untra_js_core::glue::pin(cx);").unwrap();
            writeln!(w, "        let o = untra_js_core::v8::Object::new(scope);").unwrap();
            writeln!(w, "        let _ = dict_fill_{sn}(scope, o, self);").unwrap();
            writeln!(w, "        untra_js_core::glue::js_object(o)\n    }}\n}}\n").unwrap();
        }
        self.out.push_str(&w);
    }

    /// Перечисления, объединения и словари, которые встречаются в реализованных
    /// членах: `enum` Rust со значениями IDL (`as_str`, `from_idl`), `enum`
    /// объединения и структура словаря с функциями преобразования.
    fn emit_enums(&mut self, plans: &BTreeMap<String, Vec<Implemented>>) -> Result<(), String> {
        let mut used = Used::default();
        for p in plans.values().flatten() {
            match p {
                Implemented::Ctor { args } | Implemented::Factory { args, .. } => {
                    args.iter().for_each(|(_, t)| self.walk(t, &mut used, false))
                }
                Implemented::Attr { ty, readonly, .. } => {
                    self.walk(ty, &mut used, true);
                    if !readonly {
                        self.walk(ty, &mut used, false);
                    }
                }
                Implemented::Op { args, ret, .. } => {
                    args.iter().for_each(|(_, t)| self.walk(t, &mut used, false));
                    self.walk(ret, &mut used, true);
                }
                Implemented::Overloads { list, .. } | Implemented::CtorOverloads { list, .. } => {
                    for o in list {
                        o.args.iter().for_each(|(_, t)| self.walk(t, &mut used, false));
                        self.walk(&o.ret, &mut used, true);
                    }
                }
                Implemented::Stringifier { ty, .. } => self.walk(ty, &mut used, true),
                Implemented::Observable { .. } => {}
            }
        }
        // Значения безымянных геттеров коллекций (геттеры-операции — уже в планах).
        for c in self.colls.values() {
            for g in [&c.indexed, &c.named].into_iter().flatten() {
                self.walk(&g.ty, &mut used, true);
            }
            for o in [&c.setter, &c.indexed_setter].into_iter().flatten() {
                self.walk(&o.ty, &mut used, false);
            }
        }
        // Пары реализованной итерации (`iter_pair`/`iter_value`) — исходы.
        for n in &self.iters {
            for t in self.iterable_types(n).expect("проверено в iterables") {
                self.walk(&self.ty(&t), &mut used, true);
            }
        }
        // Аргументы реализованной асинхронной итерации — входы.
        for a in self.asyncs.values() {
            for (_, t) in &a.args {
                self.walk(t, &mut used, false);
            }
        }
        // Имена типов Rust из IDL — как есть (см. `Gen::new`).
        let names = used.unions.keys().chain(&used.dicts).chain(&used.ret_dicts).chain(&used.enums);
        if let Some(t) = names.into_iter().find(|t| ident((*t).clone()) != **t) {
            return Err(format!("{t}: имя типа совпадает с ключевым словом Rust или токеном GLUE_BANNED"));
        }
        for u in used.unions.values() {
            self.emit_union(u, used.unions_in.contains(&u.name));
        }
        let all: BTreeSet<&String> = used.dicts.iter().chain(&used.ret_dicts).collect();
        for d in all {
            self.emit_dict(d, used.dicts.contains(d), used.ret_dicts.contains(d))?;
        }
        let used = used.enums;
        for n in used {
            let values = self.m.enums[&n].clone();
            let mut names: BTreeMap<String, &str> = BTreeMap::new();
            for v in &values {
                if let Some(prev) = names.insert(variant(v), v) {
                    return Err(format!("{n}: значения {prev:?} и {v:?} дают один вариант Rust"));
                }
            }
            self.w(&format!("/// Перечисление IDL `{n}`."));
            self.w("#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]");
            self.w(&format!("pub enum {n} {{"));
            for v in &values {
                self.w(&format!("    /// `{v:?}`\n    {},", variant(v)));
            }
            self.w("}\n");
            self.w(&format!("impl {n} {{"));
            self.w("    /// Значение в IDL.");
            self.w("    pub fn as_str(self) -> &'static str {\n        match self {");
            for v in &values {
                self.w(&format!("            Self::{} => {},", variant(v), lit(v)));
            }
            self.w("        }\n    }\n");
            self.w("    /// Вариант по значению IDL; не из набора — `None`.");
            self.w("    pub fn from_idl(s: &str) -> Option<Self> {\n        match s {");
            for v in &values {
                self.w(&format!("            {} => Some(Self::{}),", lit(v), variant(v)));
            }
            self.w("            _ => None,\n        }\n    }\n}\n");
        }
        Ok(())
    }

    /// Вызов реализации по типу получателя. `bind` — результат вызова в `r`;
    /// `ret` — выражение исхода; `promise` — тело `conv::promise` (исход —
    /// значение `Local`, ошибка получателя — с префиксом члена), иначе исход —
    /// `Option` колбэка.
    fn dispatch(&self, desc: &[String], call: &dyn Fn(&str) -> String, bind: bool, ret: &str, promise: bool) -> String {
        let illegal = if promise {
            "ctx.wrap(crate::conv::illegal_invocation())"
        } else {
            "crate::conv::illegal_invocation()"
        };
        let mut w = String::new();
        for d in desc {
            writeln!(w, "        if let Some(this) = this_any.downcast::<D::{d}>() {{").unwrap();
            if bind {
                writeln!(w, "            let r = {};", call(d)).unwrap();
            } else {
                writeln!(w, "            {};", call(d)).unwrap();
            }
            if promise {
                writeln!(w, "            let v: untra_js_core::v8::Local<'s, untra_js_core::v8::Value> = {ret};").unwrap();
                writeln!(w, "            return Ok(v);").unwrap();
            } else {
                writeln!(w, "            return Ok({ret});").unwrap();
            }
            writeln!(w, "        }}").unwrap();
        }
        writeln!(w, "        Err({illegal})").unwrap();
        w
    }

    /// Преобразование аргументов по порядку (WebIDL §3.7.6 шаг «convert»):
    /// необязательный без значения — `None` или значение по умолчанию,
    /// вариативный — все оставшиеся.
    fn conv_args(&self, args: &[(Arg, Ty)]) -> (String, String) {
        let mut body = String::new();
        let mut names = String::new();
        for (i, (a, t)) in args.iter().enumerate() {
            let v = format!("args.get({i})");
            let c = if a.variadic {
                let c = self.conv_arg(t, "v", "usize::try_from(k).unwrap_or(0) + 1", false, 0);
                format!(
                    "{{ let mut rest = Vec::new(); for k in {i}..args.length() {{ let v = args.get(k); rest.push({c}); }} rest }}"
                )
            } else {
                let c = self.conv_arg(t, &v, &(i + 1).to_string(), false, 0);
                match (a.optional, Self::default_of(a)) {
                    (false, _) => c,
                    (true, None) => format!("if {v}.is_undefined() {{ None }} else {{ Some({c}) }}"),
                    (true, Some(d)) => format!(
                        "if {v}.is_undefined() {{ {} }} else {{ {c} }}",
                        self.default_expr(t, d).expect("проверено в плане")
                    ),
                }
            };
            writeln!(body, "        let a{i} = {c};").unwrap();
            write!(names, ", a{i}").unwrap();
        }
        (body, names)
    }

    /// Колбэки реализованных членов; возвращает номера: имя члена → (get/op, set).
    fn emit_impl(&mut self, n: &str, plan: &[Implemented]) -> BTreeMap<String, (u16, Option<u16>)> {
        let desc = self.descendants(n);
        let mut slots = BTreeMap::new();
        for p in plan {
            match p {
                Implemented::Ctor { args } => {
                    let f = format!("ctor_{}", snake(n));
                    let mut w = format!("fn {f}<'s, D: DomTypes>{} {{\n", header("scope"));
                    writeln!(w, "        let ctx = crate::conv::Ctx::construct(\"{n}\");").unwrap();
                    writeln!(w, "        if !args.is_construct_call() {{ return Err(ctx.not_new()); }}").unwrap();
                    let req = args.iter().filter(|(a, _)| !a.optional).count();
                    if req > 0 {
                        writeln!(w, "        crate::conv::require_args(&ctx, args.length(), {req})?;").unwrap();
                    }
                    let (body, names) = self.conv_args(args);
                    w.push_str(&body);
                    // Ошибка реализации — с префиксом `Failed to construct 'I'` (Blink).
                    writeln!(w, "        let obj = <D::{n} as {n}Methods<D>>::constructor(untra_js_core::glue::cx(scope){names}).map_err(|e| ctx.wrap(e))?;").unwrap();
                    writeln!(w, "        untra_js_core::glue::wrap_this(scope, args.this(), obj)?;").unwrap();
                    writeln!(w, "        Ok(Some(args.this().into()))\n}}\n").unwrap();
                    self.out.push_str(&w);
                    let s = self.impl_slot(f);
                    slots.insert("constructor".to_string(), (s, None));
                }
                Implemented::CtorOverloads { list, required, maxarg, pick } => {
                    // Как `Ctor`, но перегрузка — по числу и виду аргументов (§3.6).
                    let f = format!("ctor_{}", snake(n));
                    let mut w = format!("fn {f}<'s, D: DomTypes>{} {{\n", header("scope"));
                    writeln!(w, "        let ctx = crate::conv::Ctx::construct(\"{n}\");").unwrap();
                    writeln!(w, "        if !args.is_construct_call() {{ return Err(ctx.not_new()); }}").unwrap();
                    if *required > 0 {
                        writeln!(w, "        crate::conv::require_args(&ctx, args.length(), {required})?;").unwrap();
                    }
                    writeln!(w, "        let argc = std::cmp::min({maxarg}, usize::try_from(args.length()).unwrap_or(0));").unwrap();
                    writeln!(w, "        let k: usize = match argc {{").unwrap();
                    for (c, e) in pick {
                        writeln!(w, "            {c} => {e},").unwrap();
                    }
                    writeln!(w, "            _ => return Err(ctx.type_error(\"Overload resolution failed.\")),").unwrap();
                    writeln!(w, "        }};").unwrap();
                    writeln!(w, "        let obj = match k {{").unwrap();
                    for (k, o) in list.iter().enumerate() {
                        let (body, names) = self.conv_args(&o.args);
                        writeln!(w, "        {k} => {{").unwrap();
                        w.push_str(&body);
                        writeln!(w, "        <D::{n} as {n}Methods<D>>::{}(untra_js_core::glue::cx(scope){names}).map_err(|e| ctx.wrap(e))?", o.method).unwrap();
                        writeln!(w, "        }}").unwrap();
                    }
                    writeln!(w, "        _ => unreachable!(\"номер перегрузки\"),\n        }};").unwrap();
                    writeln!(w, "        untra_js_core::glue::wrap_this(scope, args.this(), obj)?;").unwrap();
                    writeln!(w, "        Ok(Some(args.this().into()))\n}}\n").unwrap();
                    self.out.push_str(&w);
                    let s = self.impl_slot(f);
                    slots.insert("constructor".to_string(), (s, None));
                }
                Implemented::Factory { name, args } => {
                    // WebIDL §3.7.2: как конструктор, но объект — новый объект интерфейса
                    // (`this` вызова не используется), его прототип — `{n}.prototype`.
                    let f = format!("factory_{}_{}", snake(n), snake(name));
                    let mut w = format!("fn {f}<'s, D: DomTypes>{} {{\n", header("scope"));
                    writeln!(w, "        let ctx = crate::conv::Ctx::construct({});", lit(name)).unwrap();
                    writeln!(w, "        if !args.is_construct_call() {{ return Err(ctx.not_new()); }}").unwrap();
                    let req = args.iter().filter(|(a, _)| !a.optional).count();
                    if req > 0 {
                        writeln!(w, "        crate::conv::require_args(&ctx, args.length(), {req})?;").unwrap();
                    }
                    let (body, names) = self.conv_args(args);
                    w.push_str(&body);
                    writeln!(w, "        let obj = <D::{n} as {n}Methods<D>>::factory_{}(untra_js_core::glue::cx(scope){names}).map_err(|e| ctx.wrap(e))?;", snake(name)).unwrap();
                    writeln!(w, "        Ok(Some({}))\n}}\n", self.ret_expr(&Ty::Named(n.to_string()), "obj", 1)).unwrap();
                    self.out.push_str(&w);
                    let s = self.impl_slot(f);
                    slots.insert(format!("factory {name}"), (s, None));
                }
                Implemented::Attr { name, ty, raises_get, keep, is_static: true, .. } => {
                    // Статический: получателя-реализации нет. `[SaveSameObject]` — на объекте,
                    // у которого вызван геттер (Blink: закрытый символ на `info.This()`).
                    let f = Self::fname("get", n, &format!("static_{name}"));
                    let mut w = format!("fn {f}<'s, D: DomTypes>{} {{\n", header("scope"));
                    let key = lit(&format!("{n}.{name}"));
                    if keep.is_some() {
                        writeln!(w, "        if let Some(v) = crate::conv::kept(scope, args.this(), {key}) {{ return Ok(Some(v)); }}").unwrap();
                    } else {
                        writeln!(w, "        let _ = &args;").unwrap();
                    }
                    let q = if *raises_get { "?" } else { "" };
                    writeln!(w, "        let r = <D::{n} as {n}Methods<D>>::{}(untra_js_core::glue::cx(scope)){q};", snake(name)).unwrap();
                    writeln!(w, "        let v: untra_js_core::v8::Local<'s, untra_js_core::v8::Value> = {};", self.ret_expr(ty, "r", 0)).unwrap();
                    let v = if keep.is_some() { format!("crate::conv::keep(scope, args.this(), {key}, v)") } else { "v".into() };
                    writeln!(w, "        Ok(Some({v}))\n}}\n").unwrap();
                    self.out.push_str(&w);
                    let s = self.impl_slot(f);
                    slots.insert(format!("static {name}"), (s, None));
                }
                Implemented::Attr { name, ty, readonly, raises_get, raises_set, lenient, optional, pending, check, cached, keep, set_required, is_static: false } => {
                    let f = Self::fname("get", n, name);
                    let mut w = format!("fn {f}<'s, D: DomTypes>{} {{\n", header("scope"));
                    // WebIDL §3.7.6: `[LegacyLenientThis]` — чужой получатель даёт `undefined`.
                    let lenient_check = if *lenient { lenient_this(n) } else { String::new() };
                    w.push_str(&lenient_check);
                    let sn = snake(name);
                    if let Ty::Promise(inner) = ty {
                        // WebIDL §3.7.6: исключение геттера `Promise<T>` — отклонённый промис.
                        let q = if *raises_get { ".map_err(|e| ctx.wrap(e))?" } else { "?" };
                        // `pending`: промис реализации как есть (ошибка — новый отклонённый).
                        let helper = if *pending { "promise_pending" } else { "promise" };
                        // Промис и его значение — в realm получателя (ADR 039).
                        let recv = if *pending { "" } else { "Some(args.this()), " };
                        writeln!(w, "        let ctx = crate::conv::Ctx::get(\"{n}\", \"{name}\");").unwrap();
                        writeln!(w, "        crate::conv::{helper}(scope, {recv}|scope| {{").unwrap();
                        writeln!(w, "        let this_any = crate::conv::this(scope, &args).map_err(|e| ctx.wrap(e))?;").unwrap(); w.push_str(&self.global_this(n, &desc, true));
                        let (bind, ret) = if *pending {
                            (true, "untra_js_core::glue::promise_local(scope, r)".to_string())
                        } else {
                            self.promise_ret(inner, Some("args.this()"))
                        };
                        w.push_str(&self.dispatch(
                            &desc,
                            &|d| format!("<D::{d} as {n}Methods<D>>::{sn}(this, untra_js_core::glue::cx(scope)){q}"),
                            bind,
                            &ret,
                            true,
                        ));
                        w.push_str("        })\n}\n\n");
                    } else {
                        let q = if *raises_get { "?" } else { "" };
                        writeln!(w, "        let this_any = crate::conv::this(scope, &args)?;").unwrap(); w.push_str(&self.global_this(n, &desc, false));
                        let ret = if *optional {
                            // Значения нет — проверки и счётчик `stub_hits` заглушки, значение
                            // `undefined` (в том числе у интерфейса: `window.navigator` без
                            // профиля — не пустой экземпляр).
                            let global = self.m.ifaces[n].ext.has("Global");
                            let this = if global && !*lenient { "Wrapper" } else { "V8" };
                            let id = self.stubs.len();
                            self.stub(n, name, "Get", this, 0, Ret::Value);
                            format!(
                                "match r {{ Some(r) => Some({}), None => return crate::shape::stub_call(scope, args, {id}) }}",
                                self.ret_in(ty, "r", "args.this()")
                            )
                        } else {
                            format!("Some({})", self.ret_in(ty, "r", "args.this()"))
                        };
                        // `[SaveSameObject]`/`[CachedAttribute]` (Blink bind_gen): значение
                        // запоминается на обёртке получателя; без них — значение реализации
                        // при каждом чтении (`FrozenArray<T>` из вектора — новый массив).
                        let key = lit(&format!("{n}.{name}"));
                        let kept = format!("let Some(v) = crate::conv::kept(scope, args.this(), {key})");
                        let early = format!("if {kept} {{ return Ok(Some(v)); }}");
                        let ret = match keep {
                            Some(_) => format!("{ret}.map(|v| crate::conv::keep(scope, args.this(), {key}, v))"),
                            None => ret,
                        };
                        if let Some(Keep::Same) = keep {
                            writeln!(w, "        {early}").unwrap();
                        }
                        let ret = if *check { secured(&ret) } else { ret };
                        w.push_str(&self.dispatch(
                            &desc,
                            &|d| {
                                let call = format!("<D::{d} as {n}Methods<D>>::{sn}(this, untra_js_core::glue::cx(scope)){q}");
                                match keep {
                                    // Предикат — у реализации получателя, до её геттера.
                                    Some(Keep::Dirty(pred)) => format!(
                                        "{{ if !<D::{d} as {n}Methods<D>>::{pred}(this, untra_js_core::glue::cx(scope)) && {kept} {{ return Ok(Some(v)); }} {call} }}"
                                    ),
                                    _ => call,
                                }
                            },
                            true,
                            &ret,
                            false,
                        ));
                        w.push_str("}\n\n");
                    }
                    self.out.push_str(&w);
                    let gs = self.impl_slot(f);
                    if let Some(key) = *cached {
                        self.cached_impls.insert(usize::from(gs), key);
                        self.cached_keys.entry(key).or_default().insert(n.to_string());
                    }
                    let mut ss = None;
                    if !readonly {
                        let q = if *raises_set { ".map_err(|e| ctx.wrap(e))?" } else { "" };
                        let f = Self::fname("set", n, name);
                        let mut w = format!("fn {f}<'s, D: DomTypes>{} {{\n", header("scope"));
                        w.push_str(&lenient_check);
                        writeln!(w, "        let ctx = crate::conv::Ctx::set(\"{n}\", \"{name}\");").unwrap();
                        writeln!(w, "        let this_any = crate::conv::this(scope, &args)?;").unwrap(); w.push_str(&self.global_this(n, &desc, false));
                        // WebIDL §3.7.6: получатель, затем число аргументов (как Blink —
                        // только у части типов, `setter_requires_arg`).
                        if *set_required {
                            writeln!(w, "        crate::conv::require_args(&ctx, args.length(), 1)?;").unwrap();
                        } else {
                            writeln!(w, "        let _ = &ctx;").unwrap();
                        }
                        writeln!(w, "        let value = {};", self.conv_arg(ty, "args.get(0)", "0", true, 0)).unwrap();
                        let setter = setter_name(name);
                        w.push_str(&self.dispatch(
                            &desc,
                            &|d| format!("<D::{d} as {n}Methods<D>>::{setter}(this, untra_js_core::glue::cx(scope), value){q}"),
                            false,
                            "None",
                            false,
                        ));
                        w.push_str("}\n\n");
                        self.out.push_str(&w);
                        let f = if self.ce_reactions(n, name, true) { self.ce_wrap(f) } else { f };
                        ss = Some(self.impl_slot(f));
                    }
                    slots.insert(name.clone(), (gs, ss));
                }
                Implemented::Observable { name, elem } => {
                    let sn = snake(name);
                    let mut cs = name.chars();
                    let b = format!("Obs{n}{}{}", cs.next().map(|c| c.to_ascii_uppercase()).unwrap_or_default(), cs.as_str());
                    let key = lit(&format!("{n}.{name}"));
                    let named = Ty::Named(elem.clone());
                    let call = |m: &str, extra: &str, q: &str| {
                        let (m, extra, q, sn) = (m.to_string(), extra.to_string(), q.to_string(), sn.clone());
                        move |d: &str| format!("<D::{d} as {n}Methods<D>>::{sn}_{m}(this, untra_js_core::glue::cx(scope){extra}){q}")
                    };
                    let holder = "holder: untra_js_core::v8::Local<'s, untra_js_core::v8::Object>";
                    let unwrap = "        let this_any = untra_js_core::glue::unwrap_any(scope, holder).ok_or_else(crate::conv::illegal_invocation)?;\n";
                    // Список-основа для ловушек прокси: держатель — обёртка получателя.
                    let mut w = format!(
                        "/// Список-основа `{n}.{name}` для ловушек `observable`.\nstruct {b}<D>(core::marker::PhantomData<fn() -> D>);\n\nimpl<D: DomTypes> crate::observable::Backing for {b}<D> {{\n"
                    );
                    writeln!(w, "    fn length<'s>(scope: &mut untra_js_core::v8::PinScope<'s, '_>, {holder}) -> untra_js::Fallible<u32> {{\n{unwrap}").unwrap();
                    w.push_str(&self.dispatch(&desc, &call("len", "", ""), true, "r", false));
                    writeln!(w, "    }}\n    fn item<'s>(scope: &mut untra_js_core::v8::PinScope<'s, '_>, {holder}, index: u32) -> untra_js::Fallible<untra_js_core::v8::Local<'s, untra_js_core::v8::Value>> {{\n{unwrap}").unwrap();
                    let item = self.ret_in(&Ty::Nullable(Box::new(named.clone())), "r", "holder");
                    w.push_str(&self.dispatch(&desc, &call("item", ", index", ""), true, &item, false));
                    writeln!(w, "    }}\n    fn set<'s>(scope: &mut untra_js_core::v8::PinScope<'s, '_>, {holder}, index: u32, value: untra_js_core::v8::Local<'s, untra_js_core::v8::Value>) -> untra_js::Fallible<()> {{\n        let ctx = crate::conv::Ctx::bare();\n{unwrap}").unwrap();
                    // WebIDL «set the indexed value»: значение в тип элемента до алгоритмов.
                    writeln!(w, "        let value = {};", self.conv_arg(&named, "value", "0", true, 0)).unwrap();
                    w.push_str(&self.dispatch(&desc, &call("set", ", index, value", "?"), false, "()", false));
                    writeln!(w, "    }}\n    fn pop<'s>(scope: &mut untra_js_core::v8::PinScope<'s, '_>, {holder}) -> untra_js::Fallible<()> {{\n{unwrap}").unwrap();
                    w.push_str(&self.dispatch(&desc, &call("pop", "", "?"), false, "()", false));
                    w.push_str("    }\n}\n\n");
                    // Геттер: один объект массива на получателя (Blink: обёртка объекта
                    // `V8ObservableArray…` в мире), созданный в realm получателя.
                    let f = Self::fname("get", n, name);
                    writeln!(w, "fn {f}<'s, D: DomTypes>{} {{", header("scope")).unwrap();
                    writeln!(w, "        let this_any = crate::conv::this(scope, &args)?;").unwrap();
                    w.push_str(&self.global_this(n, &desc, false));
                    writeln!(w, "        if let Some(v) = crate::conv::kept(scope, args.this(), {key}) {{ return Ok(Some(v)); }}").unwrap();
                    let ret = format!(
                        "{{ let h = args.this(); let v = crate::conv::in_realm(scope, h, |scope| crate::observable::create::<{b}<D>>(scope, h))?; Some(crate::conv::keep(scope, h, {key}, v)) }}"
                    );
                    w.push_str(&self.dispatch(&desc, &|_| "let _ = this".to_string(), false, &ret, false));
                    w.push_str("}\n\n");
                    self.out.push_str(&w);
                    let gs = self.impl_slot(f);
                    // Сеттер (Blink `PerformAttributeSet`): `sequence<T>`, список — до пустого
                    // (алгоритм удаления каждого), затем алгоритм установки и запись по
                    // одному; ошибка алгоритма — список как есть. Ошибки — без префикса члена.
                    let f = Self::fname("set", n, name);
                    let mut w = format!("fn {f}<'s, D: DomTypes>{} {{\n", header("scope"));
                    writeln!(w, "        let ctx = crate::conv::Ctx::bare();").unwrap();
                    writeln!(w, "        let this_any = crate::conv::this(scope, &args)?;").unwrap();
                    w.push_str(&self.global_this(n, &desc, false));
                    let seq = Ty::Seq(Box::new(named), false);
                    writeln!(w, "        let value = {};", self.conv_arg(&seq, "args.get(0)", "0", true, 0)).unwrap();
                    // Элементы `sequence<T>` — `AnyGc` с проверенным типом `D::T`.
                    let body = |d: &str| {
                        let m = format!("<D::{d} as {n}Methods<D>>::{sn}");
                        format!(
                            "while {m}_len(this, untra_js_core::glue::cx(scope)) > 0 {{ {m}_pop(this, untra_js_core::glue::cx(scope))?; }}\n            for (i, v) in (0u32..).zip(value) {{ let Some(v) = v.downcast::<D::{elem}>() else {{ let m = format!(\"{elem}: объект {{}} не реализует интерфейс\", v.type_name()); debug_assert!(false, \"{{m}}\"); return Err(untra_js::Error::Type(m)); }}; {m}_set(this, untra_js_core::glue::cx(scope), i, v)?; }}"
                        )
                    };
                    w.push_str(&self.dispatch(&desc, &body, false, "None", false));
                    w.push_str("}\n\n");
                    self.out.push_str(&w);
                    let ss = self.impl_slot(f);
                    slots.insert(name.clone(), (gs, Some(ss)));
                }
                Implemented::Overloads { name, list, required, maxarg, pick, pending, is_static } => {
                    // Как Blink: получатель, число аргументов (наименьшее у перегрузок),
                    // выбор перегрузки по виду значения, затем её аргументы по порядку.
                    let f = Self::fname("op", n, name);
                    let mut w = format!("fn {f}<'s, D: DomTypes>{} {{\n", header("scope"));
                    writeln!(w, "        let ctx = crate::conv::Ctx::op(\"{n}\", \"{name}\");").unwrap();
                    if list.iter().all(|o| matches!(o.ret, Ty::Promise(_))) {
                        w.push_str(&self.promise_overloads(n, &desc, list, *required, *maxarg, pick, *pending));
                        self.out.push_str(&w);
                        let s = self.impl_slot(f);
                        slots.insert(name.clone(), (s, None));
                        continue;
                    }
                    // Статическая: получателя нет (слот — `static x`, как у одиночной).
                    let key = if *is_static { format!("static {name}") } else { name.clone() };
                    if !*is_static {
                        writeln!(w, "        let this_any = crate::conv::this(scope, &args)?;").unwrap(); w.push_str(&self.global_this(n, &desc, false));
                    }
                    if *required > 0 {
                        writeln!(w, "        crate::conv::require_args(&ctx, args.length(), {required})?;").unwrap();
                    }
                    writeln!(w, "        let argc = std::cmp::min({maxarg}, usize::try_from(args.length()).unwrap_or(0));").unwrap();
                    writeln!(w, "        let k: usize = match argc {{").unwrap();
                    for (c, e) in pick {
                        writeln!(w, "            {c} => {e},").unwrap();
                    }
                    writeln!(w, "            _ => return Err(ctx.type_error(\"Overload resolution failed.\")),").unwrap();
                    writeln!(w, "        }};").unwrap();
                    writeln!(w, "        match k {{").unwrap();
                    for (k, o) in list.iter().enumerate() {
                        let (body, names) = self.conv_args(&o.args);
                        let q = if o.raises { ".map_err(|e| ctx.wrap(e))?" } else { "" };
                        let m = &o.method;
                        let (bind, r) = if matches!(o.ret, Ty::Undefined) {
                            (false, "None".to_string())
                        } else {
                            (true, format!("Some({})", self.ret_in(&o.ret, "r", "args.this()")))
                        };
                        writeln!(w, "        {k} => {{").unwrap();
                        w.push_str(&body);
                        if *is_static {
                            let c = format!("<D::{n} as {n}Methods<D>>::{m}(untra_js_core::glue::cx(scope){names}){q}");
                            if matches!(o.ret, Ty::Undefined) {
                                writeln!(w, "        {c};\n        Ok(None)").unwrap();
                            } else {
                                writeln!(w, "        let r = {c};\n        Ok(Some({}))", self.ret_expr(&o.ret, "r", 0)).unwrap();
                            }
                            writeln!(w, "        }}").unwrap();
                            continue;
                        }
                        w.push_str(&self.dispatch(
                            &desc,
                            &|d| format!("<D::{d} as {n}Methods<D>>::{m}(this, untra_js_core::glue::cx(scope){names}){q}"),
                            bind,
                            &r,
                            false,
                        ));
                        writeln!(w, "        }}").unwrap();
                    }
                    writeln!(w, "        _ => unreachable!(\"номер перегрузки\"),\n        }}\n}}\n").unwrap();
                    self.out.push_str(&w);
                    let f = if !*is_static && self.ce_reactions(n, name, false) { self.ce_wrap(f) } else { f };
                    let s = self.impl_slot(f);
                    slots.insert(key, (s, None));
                }
                Implemented::Stringifier { via, ty, raises } => {
                    // Как операция без аргументов: получатель, вызов, строка.
                    let f = Self::fname("op", n, "toString");
                    let method = via.clone().unwrap_or_else(|| "to_string".into());
                    let q = if *raises { ".map_err(|e| ctx.wrap(e))?" } else { "" };
                    let mut w = format!("fn {f}<'s, D: DomTypes>{} {{\n", header("scope"));
                    writeln!(w, "        let ctx = crate::conv::Ctx::op(\"{n}\", \"toString\");").unwrap();
                    writeln!(w, "        let this_any = crate::conv::this(scope, &args)?;").unwrap(); w.push_str(&self.global_this(n, &desc, false));
                    if !raises {
                        writeln!(w, "        let _ = &ctx;").unwrap();
                    }
                    let r = format!("Some({})", self.ret_in(ty, "r", "args.this()"));
                    w.push_str(&self.dispatch(
                        &desc,
                        &|d| format!("<D::{d} as {n}Methods<D>>::{method}(this, untra_js_core::glue::cx(scope)){q}"),
                        true,
                        &r,
                        false,
                    ));
                    w.push_str("}\n\n");
                    self.out.push_str(&w);
                    let s = self.impl_slot(f);
                    slots.insert("toString".to_string(), (s, None));
                }
                Implemented::Op { name, args, ret, raises, pending, is_static, method, check } => {
                    // Слот статической — `static x`: у обычной с тем же именем свой.
                    let key = if *is_static { format!("static {name}") } else { name.clone() };
                    let f = Self::fname("op", n, &key.replace(' ', "_"));
                    let mut w = format!("fn {f}<'s, D: DomTypes>{} {{\n", header("scope"));
                    writeln!(w, "        let ctx = crate::conv::Ctx::op(\"{n}\", \"{name}\");").unwrap();
                    let req = args.iter().filter(|(a, _)| !a.optional).count();
                    let require = format!("        crate::conv::require_args(&ctx, args.length(), {req})?;\n");
                    let (body, names) = self.conv_args(args);
                    let sn = method;
                    let call = |q: &str, d: &str| {
                        format!("<D::{d} as {n}Methods<D>>::{sn}(this, untra_js_core::glue::cx(scope){names}){q}")
                    };
                    // Статическая без аргументов и без текста ошибки не берёт ни
                    // `args` (получателя нет), ни `ctx`.
                    if *is_static {
                        writeln!(w, "        let _ = (&args, &ctx);").unwrap();
                    }
                    let static_call = |q: &str| format!("<D::{n} as {n}Methods<D>>::{sn}(untra_js_core::glue::cx(scope){names}){q}");
                    if let Ty::Promise(inner) = ret {
                        // WebIDL §3.7.7: у операции с `Promise<T>` любое исключение —
                        // отклонённый промис; получатель — до числа аргументов (как у заглушки).
                        let q = if *raises { ".map_err(|e| ctx.wrap(e))?" } else { "?" };
                        let helper = if *pending { "promise_pending" } else { "promise" };
                        // Промис нестатической и его значение — в realm получателя (ADR 039).
                        let recv = match (*pending, *is_static) {
                            (true, _) => "",
                            (false, true) => "None, ",
                            (false, false) => "Some(args.this()), ",
                        };
                        writeln!(w, "        crate::conv::{helper}(scope, {recv}|scope| {{").unwrap();
                        if !*is_static {
                            writeln!(w, "        let this_any = crate::conv::this(scope, &args).map_err(|e| ctx.wrap(e))?;").unwrap(); w.push_str(&self.global_this(n, &desc, true));
                        }
                        if req > 0 {
                            w.push_str(&require);
                        }
                        w.push_str(&body);
                        let (bind, r) = if *pending {
                            (true, "untra_js_core::glue::promise_local(scope, r)".to_string())
                        } else {
                            self.promise_ret(inner, (!*is_static).then_some("args.this()"))
                        };
                        if *is_static {
                            // Получателя нет: число аргументов, аргументы, вызов.
                            let c = static_call(q);
                            if bind {
                                writeln!(w, "        let r = {c};").unwrap();
                            } else {
                                writeln!(w, "        {c};").unwrap();
                            }
                            writeln!(w, "        let v: untra_js_core::v8::Local<'s, untra_js_core::v8::Value> = {r};").unwrap();
                            writeln!(w, "        Ok(v)").unwrap();
                        } else {
                            w.push_str(&self.dispatch(&desc, &|d| call(q, d), bind, &r, true));
                        }
                        w.push_str("        })\n}\n\n");
                    } else if *is_static {
                        // Статическая: получателя нет — число аргументов, аргументы, вызов.
                        let q = if *raises { ".map_err(|e| ctx.wrap(e))?" } else { "" };
                        if req > 0 {
                            w.push_str(&require);
                        }
                        w.push_str(&body);
                        if matches!(ret, Ty::Undefined) {
                            writeln!(w, "        {};\n        Ok(None)\n}}\n", static_call(q)).unwrap();
                        } else {
                            writeln!(w, "        let r = {};", static_call(q)).unwrap();
                            writeln!(w, "        Ok(Some({}))\n}}\n", self.ret_expr(ret, "r", 0)).unwrap();
                        }
                    } else {
                        let q = if *raises { ".map_err(|e| ctx.wrap(e))?" } else { "" };
                        // Как у заглушек и Blink: получатель, затем число аргументов.
                        writeln!(w, "        let this_any = crate::conv::this(scope, &args)?;").unwrap(); w.push_str(&self.global_this(n, &desc, false));
                        if req > 0 {
                            w.push_str(&require);
                        }
                        w.push_str(&body);
                        // Преобразования без текста ошибки (`boolean`) `ctx` не берут.
                        if !body.contains("ctx") {
                            writeln!(w, "        let _ = &ctx;").unwrap();
                        }
                        let (bind, r) = if matches!(ret, Ty::Undefined) {
                            (false, "None".to_string())
                        } else {
                            (true, format!("Some({})", self.ret_in(ret, "r", "args.this()")))
                        };
                        let r = if *check { secured(&r) } else { r };
                        w.push_str(&self.dispatch(&desc, &|d| call(q, d), bind, &r, false));
                        w.push_str("}\n\n");
                    }
                    self.out.push_str(&w);
                    let f = if !*is_static && self.ce_reactions(n, name, false) { self.ce_wrap(f) } else { f };
                    let s = self.impl_slot(f);
                    slots.insert(key, (s, None));
                }
            }
        }
        if self.handlers.contains(n) {
            self.emit_handlers(n, &desc);
        }
        if self.rplans.get(n).is_some_and(|l| !l.is_empty()) {
            self.emit_reflect(n, &desc);
        }
        slots
    }

    /// Колбэки атрибутов-обработчиков событий интерфейса `n` (данные — номер
    /// имени в `HANDLER_NAMES`): геттер и сеттер на все атрибуты.
    fn emit_handlers(&mut self, n: &str, desc: &[String]) {
        let ty = Ty::Nullable(Box::new(Ty::Callback(true)));
        // Данные: номер имени, старший бит — `[LegacyLenientThis]`.
        let prelude = format!(
            "        let name = crate::HANDLER_NAMES[(id & !LENIENT) as usize].get();\n        if id & LENIENT != 0 && {} {{ return Ok(None); }}\n",
            lenient_cond(n)
        );
        let f = format!("ehget_{}", snake(n).trim_end_matches('_'));
        let mut w = format!("fn {f}<'s, D: DomTypes>{} {{\n", header_data("scope"));
        w.push_str(&prelude);
        writeln!(w, "        let this_any = crate::conv::this(scope, &args)?;").unwrap();
        let ret = format!("Some({})", self.ret_expr(&ty, "r", 0));
        w.push_str(&self.dispatch(
            desc,
            &|d| format!("<D::{d} as {n}Methods<D>>::event_handler(this, untra_js_core::glue::cx(scope), name)"),
            true,
            &ret,
            false,
        ));
        w.push_str("}\n\n");
        self.out.push_str(&w);
        let g = self.impl_slot_data(f);
        let f = format!("ehset_{}", snake(n).trim_end_matches('_'));
        let mut w = format!("fn {f}<'s, D: DomTypes>{} {{\n", header_data("scope"));
        w.push_str(&prelude);
        writeln!(w, "        let this_any = crate::conv::this(scope, &args)?;").unwrap();
        writeln!(w, "        if args.length() < 1 {{ crate::conv::require_args(&crate::conv::Ctx::set(\"{n}\", name), args.length(), 1)?; }}").unwrap();
        writeln!(w, "        let value = {};", self.conv_arg(&ty, "args.get(0)", "0", true, 0)).unwrap();
        w.push_str(&self.dispatch(
            desc,
            &|d| format!("<D::{d} as {n}Methods<D>>::set_event_handler(this, untra_js_core::glue::cx(scope), name, value)"),
            false,
            "None",
            false,
        ));
        w.push_str("}\n\n");
        self.out.push_str(&w);
        let s = self.impl_slot_data(f);
        self.hslots.insert(n.to_string(), (g, s));
    }

    /// Исход промиса из `T` реализации: `(связывать ли r, выражение значения)`;
    /// `recv` — получатель нестатического члена (значение — в его realm).
    fn promise_ret(&self, inner: &Ty, recv: Option<&str>) -> (bool, String) {
        (!matches!(inner, Ty::Undefined), self.ret_rx(inner, "r", 0, recv))
    }

    /// Тело колбэка перегрузок с `Promise<T>` после `ctx` (Blink
    /// `make_overload_dispatcher_function_def`: `ExceptionToRejectPromiseScope` на весь
    /// диспетчер). Число аргументов и выбор перегрузки, затем получатель (функция без
    /// `Signature`, проверка — `make_check_receiver` выбранной перегрузки), её аргументы и
    /// вызов; любая ошибка — отклонённый промис. Промис и значение — в realm получателя
    /// (ADR 039), `pending` — промис реализации как есть.
    #[allow(clippy::too_many_arguments)]
    fn promise_overloads(
        &self,
        n: &str,
        desc: &[String],
        list: &[Overload],
        required: usize,
        maxarg: usize,
        pick: &[(usize, String)],
        pending: bool,
    ) -> String {
        let mut w = String::new();
        let helper = if pending { "promise_pending" } else { "promise" };
        let recv = if pending { "" } else { "Some(args.this()), " };
        writeln!(w, "        crate::conv::{helper}(scope, {recv}|scope| {{").unwrap();
        if required > 0 {
            writeln!(w, "        crate::conv::require_args(&ctx, args.length(), {required})?;").unwrap();
        }
        writeln!(w, "        let argc = std::cmp::min({maxarg}, usize::try_from(args.length()).unwrap_or(0));").unwrap();
        writeln!(w, "        let k: usize = match argc {{").unwrap();
        for (c, e) in pick {
            writeln!(w, "            {c} => {e},").unwrap();
        }
        writeln!(w, "            _ => return Err(ctx.type_error(\"Overload resolution failed.\")),").unwrap();
        writeln!(w, "        }};").unwrap();
        writeln!(w, "        let this_any = crate::conv::this(scope, &args).map_err(|e| ctx.wrap(e))?;").unwrap();
        w.push_str(&self.global_this(n, desc, true));
        writeln!(w, "        match k {{").unwrap();
        for (k, o) in list.iter().enumerate() {
            let Ty::Promise(inner) = &o.ret else { unreachable!("исход перегрузок — Promise<T>") };
            let (body, names) = self.conv_args(&o.args);
            let q = if o.raises { ".map_err(|e| ctx.wrap(e))?" } else { "?" };
            let m = &o.method;
            let (bind, r) = if pending {
                (true, "untra_js_core::glue::promise_local(scope, r)".to_string())
            } else {
                self.promise_ret(inner, Some("args.this()"))
            };
            writeln!(w, "        {k} => {{").unwrap();
            w.push_str(&body);
            w.push_str(&self.dispatch(
                desc,
                &|d| format!("<D::{d} as {n}Methods<D>>::{m}(this, untra_js_core::glue::cx(scope){names}){q}"),
                bind,
                &r,
                true,
            ));
            writeln!(w, "        }}").unwrap();
        }
        writeln!(w, "        _ => unreachable!(\"номер перегрузки\"),\n        }}\n        }})\n}}\n").unwrap();
        w
    }

    /// Строки таблицы членов интерфейса в порядке установки (как в Blink): по группам
    /// (безусловные, по признакам в порядке имён, по контексту — после `constructor`),
    /// в группе — атрибуты в порядке IDL (атрибут-stringifier последним), константы,
    /// операции по имени, затем операции с `[NoAllocDirectCall]` по имени; у
    /// безусловных в конце — члены `iterable`/`maplike`/`setlike`.
    fn rows(
        &mut self,
        i: &Iface,
        slots: &BTreeMap<String, (u16, Option<u16>)>,
    ) -> Result<Rows, String> {
        let n = i.name.as_str();
        let global = i.ext.has("Global");
        let ns = i.kind == DefKind::Namespace;
        let cbi = i.kind == DefKind::CallbackInterface;
        let live: Vec<&Mem> = i.members.iter().filter(|m| !m.cond.never()).collect();
        // Индексный геттер — свой (как в Blink: анонимные геттеры не наследуются),
        // `length` — свой или унаследованный.
        let has_indexed_getter = live.iter().any(|m| {
            matches!(&m.m.kind, MemberKind::Op { specials, args, .. }
                if specials.iter().any(|s| matches!(s, Special::Getter))
                    && args.first().is_some_and(|a| a.ty.name.contains("long")))
        });
        let has_length = self.chain_has(i, |m| {
            m.m.name == "length" && matches!(m.m.kind, MemberKind::Attr { .. })
        });
        let own_names: BTreeSet<&str> = live.iter().map(|m| m.m.name.as_str()).collect();
        // Атрибут: группа, определение-источник, stringifier, `[NoAllocDirectCall]`, строка.
        let mut attrs: Vec<(Group, u32, bool, bool, Row)> = Vec::new();
        let mut consts: Vec<(Group, Row)> = Vec::new();
        let mut ops: BTreeMap<(bool, String), Vec<&Mem>> = BTreeMap::new();
        // Операции, которые даёт `stringifier` (у Blink — после остальных операций).
        let mut stringifier_ops: BTreeSet<String> = BTreeSet::new();
        let mut extra_ops: Vec<(String, i32)> = Vec::new();
        let mut aliases: Vec<(String, String)> = Vec::new();
        let mut size_row: Option<Row> = None;
        let mut iter_kind = 0u8;
        // Прототип объекта-итератора (как Blink): `iterable<K, V>`, `iterable<V>` без
        // индексного геттера, `maplike`, `setlike`, `async iterable`.
        let mut iter_spec: Option<IterSpec> = None;
        let mut unscopables: BTreeSet<String> = BTreeSet::new();
        for m in &live {
            if m.m.ext.has("Unscopable") {
                unscopables.insert(m.m.name.clone());
            }
            let unforgeable = m.unforgeable || m.m.ext.has("LegacyUnforgeable");
            let not_enum = m.m.ext.has("NotEnumerable");
            match &m.m.kind {
                MemberKind::Const { value } => {
                    let kind = format!("crate::shape::Kind::Num({})", const_value(value)?);
                    let place = if cbi || ns { "Iface" } else { "Const" };
                    consts.push((
                        m.group.clone(),
                        Row { name: m.m.name.clone(), kind, place, attr: 1 | 4, sig: false, cond: m.cond, late: false, cross: 0 },
                    ));
                }
                MemberKind::Attr { readonly, is_static, stringifier } => {
                    let name = m.m.name.clone();
                    let place = if ns || *is_static {
                        "Iface"
                    } else if global || unforgeable {
                        "Inst"
                    } else {
                        "Proto"
                    };
                    let lenient_this = m.m.ext.has("LegacyLenientThis");
                    // WebIDL §3.7.6: `[LegacyLenientThis]` — только у обычного атрибута.
                    if lenient_this && place == "Iface" {
                        return Err(format!("{n}.{name}: [LegacyLenientThis] у статического атрибута или атрибута пространства имён"));
                    }
                    // `Promise<T>`: ошибка получателя — отклонённым промисом, без `Signature`.
                    let promise = is_promise(&m.m.ty);
                    let probe = promise && place != "Iface" && !global && !lenient_this;
                    let sig = place != "Iface" && !global && !lenient_this && !probe;
                    let this_check = global && place == "Inst" && !lenient_this;
                    let this = if this_check {
                        "Wrapper"
                    } else if lenient_this && place != "Iface" {
                        "Lenient"
                    } else if probe {
                        "Probe"
                    } else {
                        "V8"
                    };
                    let has_setter = !readonly
                        || m.m.ext.has("Replaceable")
                        || m.m.ext.has("PutForwards")
                        || m.m.ext.has("LegacyLenientSetter");
                    let implemented = if *is_static { slots.get(&format!("static {name}")) } else { slots.get(&name) };
                    // Обработчик события: общие колбэки интерфейса, данные — имя.
                    let handler = match self.hslots.get(n) {
                        Some(&(g, s)) if implemented.is_none() && self.is_handler(m) => {
                            let bit = if lenient_this { LENIENT } else { 0 };
                            Some((g, s, self.handler_name_id(&name) | bit))
                        }
                        _ => None,
                    };
                    // WebIDL §3.7.6: сеттер `[Replaceable]` — собственное свойство данных.
                    // `[PutForwards=x]`: присваивание — свойству `x` значения атрибута.
                    let set_kind = match m.m.ext.get("PutForwards") {
                        _ if m.m.ext.has("Replaceable") => "Replace".to_string(),
                        Some(ExtVal::Ident(f)) => format!("Forward({})", self.s(f)),
                        Some(v) => return Err(format!("{n}.{name}: непонятный [PutForwards] {v:?}")),
                        None => "Set".to_string(),
                    };
                    // Отражённый атрибут (`reflect = true`): общие колбэки, данные — номер в `REFLECTED`.
                    let handler = match (handler, self.rslots.get(n)) {
                        (None, Some(&(g, s))) if implemented.is_none() => self
                            .reflect_ids
                            .get(&(n.to_string(), name.clone()))
                            .map(|&id| (g, s.filter(|_| !readonly), id)),
                        (h, _) => h.map(|(g, s, id)| (g, Some(s), id)),
                    };
                    let g = match (implemented, handler) {
                        (Some((g, _)), _) => format!("crate::shape::Cb::Impl({g}, 0)"),
                        (None, Some((g, _, id))) => format!("crate::shape::Cb::Impl({g}, {id})"),
                        (None, None) => {
                            let ret = if promise { Ret::Promise } else { Ret::Value };
                            if lenient_this && self.attr_target(i, m).is_some() {
                                return Err(format!("{n}.{name}: [LegacyLenientThis] у атрибута-объекта не поддержан"));
                            }
                            let kind = self.attr_stub_kind(i, m, place == "Iface");
                            self.stub(n, &name, &kind, this, 0, ret)
                        }
                    };
                    let s = match (implemented.and_then(|(_, s)| *s), handler) {
                        (Some(s), _) => format!("Some(crate::shape::Cb::Impl({s}, 0))"),
                        (None, Some((_, Some(s), id))) => format!("Some(crate::shape::Cb::Impl({s}, {id}))"),
                        (None, Some((_, None, _))) => "None".into(),
                        (None, None) if has_setter => {
                            let req = usize::from(self.setter_requires_arg(n, m));
                        format!("Some({})", self.stub(n, &name, &set_kind, this, req, Ret::Value))
                        }
                        (None, None) => "None".into(),
                    };
                    let attr = if unforgeable { 4 } else { 0 } | if not_enum { 2 } else { 0 };
                    attrs.push((
                        m.group.clone(),
                        m.container,
                        *stringifier,
                        m.m.ext.has("NoAllocDirectCall"),
                        Row { name: name.clone(), kind: format!("crate::shape::Kind::Attr({g}, {s})"), place, attr, sig, cond: m.cond, late: false, cross: cross_origin(m)? },
                    ));
                    if *stringifier && !own_names.contains("toString") {
                        stringifier_ops.insert("toString".to_string());
                        ops.entry((false, "toString".into())).or_default().push(m);
                    }
                }
                MemberKind::Op { specials, is_static, .. } => {
                    if m.m.name.is_empty() {
                        if specials.iter().any(|s| matches!(s, Special::Stringifier))
                            && !own_names.contains("toString")
                        {
                            stringifier_ops.insert("toString".to_string());
                            ops.entry((false, "toString".into())).or_default().push(m);
                        }
                        continue;
                    }
                    ops.entry((*is_static, m.m.name.clone())).or_default().push(m);
                }
                MemberKind::Stringifier => {
                    if !own_names.contains("toString") {
                        stringifier_ops.insert("toString".to_string());
                        ops.entry((false, "toString".into())).or_default().push(m);
                    }
                }
                MemberKind::Iterable { pair, is_async, args, .. } => {
                    if *is_async {
                        let v: &[&str] = if *pair { &["entries", "keys", "values"] } else { &["values"] };
                        let len = i32::try_from(required(args)).expect("аргументов меньше 2^31");
                        extra_ops.extend(v.iter().map(|x| (x.to_string(), len)));
                        let target = if *pair { "entries" } else { "values" };
                        aliases.push(("@@asyncIterator".into(), target.into()));
                        iter_spec = Some(IterSpec {
                            parent: "AsyncIteratorPrototype",
                            is_async: true,
                            ret: m.m.ext.has("HasAsyncIteratorReturnAlgorithm"),
                        });
                    } else if !pair && has_indexed_getter {
                        iter_kind = 2;
                    } else {
                        iter_spec = Some(IterSpec { parent: "IteratorPrototype", is_async: false, ret: false });
                        for (x, l) in [("entries", 0), ("forEach", 1), ("keys", 0), ("values", 0)] {
                            extra_ops.push((x.into(), l));
                        }
                        let target = if *pair { "entries" } else { "values" };
                        aliases.push(("@@iterator".into(), target.into()));
                    }
                }
                MemberKind::Maplike { readonly } | MemberKind::Setlike { readonly, .. } => {
                    let map = matches!(m.m.kind, MemberKind::Maplike { .. });
                    let parent = if map { "MapIteratorPrototype" } else { "SetIteratorPrototype" };
                    iter_spec = Some(IterSpec { parent, is_async: false, ret: false });
                    let g = match slots.get("size") {
                        Some((g, _)) => format!("crate::shape::Cb::Impl({g}, 0)"),
                        None => self.stub(n, "size", "Get", "V8", 0, Ret::Value),
                    };
                    size_row = Some(Row { name: "size".into(), kind: format!("crate::shape::Kind::Attr({g}, None)"), place: "Proto", attr: 0, sig: true, cond: Cond::ALWAYS, late: false, cross: 0 });
                    let mut v = vec![("entries", 0), ("forEach", 1), ("has", 1), ("keys", 0), ("values", 0)];
                    if map {
                        v.push(("get", 1));
                    }
                    if !readonly {
                        v.extend([("clear", 0), ("delete", 1)]);
                        v.push(if map { ("set", 2) } else { ("add", 1) });
                    }
                    for (x, l) in v {
                        if !own_names.contains(x) {
                            extra_ops.push((x.into(), l));
                        }
                    }
                    aliases.push(("@@iterator".into(), if map { "entries" } else { "values" }.into()));
                }
                MemberKind::Ctor { .. } | MemberKind::Field { .. } => {}
            }
        }
        // `[Global]`: индексный доступ — у WindowProxy, `@@iterator` на прототипе нет.
        if iter_kind == 0 && has_indexed_getter && has_length && !global {
            iter_kind = 1;
        }
        // Операции: одна функция на имя, `length` — по самой короткой перегрузке.
        // Группа, ранг (0 — обычная, 1 — stringifier, 2 — `[NoAllocDirectCall]`), строка.
        let mut op_rows: Vec<(Group, u8, Row)> = Vec::new();
        // Состав перегрузок — по каждому глобальному: `length` и условие строки
        // считаются по выставленным в нём (перегрузка воркера не меняет окно).
        // Глобальные с одинаковым составом — одна строка; у строк одного имени
        // условия не пересекаются.
        let globals_n = self.m.globals.ifaces.len();
        let mut op_parts: Vec<(&(bool, String), Vec<&Mem>, u128)> = Vec::new();
        for (key, all_ms) in &ops {
            if globals_n == 0 {
                op_parts.push((key, all_ms.clone(), u128::MAX));
            }
            let start = op_parts.len();
            for k in 0..globals_n {
                let on = Cond::at(k, 0xFF);
                let ms: Vec<&Mem> = all_ms.iter().copied().filter(|m| m.cond.mask & on != 0).collect();
                if ms.is_empty() {
                    continue;
                }
                let same = |p: &Vec<&Mem>| p.len() == ms.len() && p.iter().zip(&ms).all(|(a, b)| std::ptr::eq(*a, *b));
                match op_parts[start..].iter_mut().find(|(_, p, _)| same(p)) {
                    Some(part) => part.2 |= on,
                    None => op_parts.push((key, ms, on)),
                }
            }
        }
        for ((is_static, name), group_ms, on) in op_parts {
            let first = group_ms[0];
            let unforgeable = first.unforgeable || first.m.ext.has("LegacyUnforgeable");
            let len = group_ms
                .iter()
                .map(|m| match &m.m.kind {
                    MemberKind::Op { args, .. } => required(args),
                    _ => 0,
                })
                .min()
                .unwrap_or(0);
            let place = if ns || *is_static {
                "Iface"
            } else if global || unforgeable {
                "Inst"
            } else {
                "Proto"
            };
            let promise = group_ms.iter().any(|m| is_promise(&m.m.ty));
            // Перегрузки — по IDL, а не по выставленным (у Blink диспетчер
            // строится по всем, признаки проверяет при вызове).
            let overloaded = i
                .members
                .iter()
                .filter(|m| {
                    m.m.name == *name
                        && matches!(&m.m.kind, MemberKind::Op { is_static: s, .. } if s == is_static)
                })
                .count()
                > 1;
            let ret = match (promise, overloaded) {
                (false, _) => Ret::Value,
                (true, false) => Ret::Promise,
                (true, true) => Ret::OverloadedPromise,
            };
            let probe = promise && place != "Iface" && !global;
            let sig = place != "Iface" && !global && !probe;
            let key = if *is_static { format!("static {name}") } else { name.clone() };
            let dda = n == HTML_DDA && name == "item" && !*is_static;
            let cb = match slots.get(&key) {
                Some((s, _)) => {
                    if dda {
                        let (f, data) = &self.impls[usize::from(*s)];
                        let args = if *data { "scope, args, 0" } else { "scope, args" };
                        self.dda_call = Some((format!("{f}::<D>({args})"), true));
                    }
                    format!("crate::shape::Cb::Impl({s}, 0)")
                }
                _ => {
                    if dda {
                        let id = self.stubs.len();
                        self.dda_call = Some((format!("crate::shape::stub_call(scope, args, {id})"), false));
                    }
                    let k = if place == "Iface" { "Static" } else { "Op" };
                    let this = if place == "Iface" {
                        "V8"
                    } else if global {
                        "Wrapper"
                    } else if probe {
                        "Probe"
                    } else {
                        "V8"
                    };
                    self.stub(n, name, k, this, len, ret)
                }
            };
            let not_enum = first.m.ext.has("NotEnumerable");
            let attr = if unforgeable { 1 | 4 } else { 0 } | if not_enum { 2 } else { 0 };
            // Условие — объединение условий перегрузок в глобальных части.
            let cond = group_ms.iter().fold(Cond::NEVER, |acc, m| Cond {
                mask: acc.mask | m.cond.mask,
                touch: acc.touch | m.cond.touch,
                gpc: acc.gpc | m.cond.gpc,
                secure: if acc.mask == 0 { m.cond.secure } else { acc.secure && m.cond.secure },
            });
            let cond = cond.within(on);
            let fast = group_ms.iter().any(|m| m.m.ext.has("NoAllocDirectCall"));
            let rank = if fast {
                2
            } else if stringifier_ops.contains(name) && !is_static {
                1
            } else {
                0
            };
            op_rows.push((
                first.group.clone(),
                rank,
                Row { name: name.clone(), kind: format!("crate::shape::Kind::Op({cb}, {len})"), place, attr, sig, cond, late: false, cross: cross_origin(first)? },
            ));
        }
        let place = if global { "Inst" } else { "Proto" };
        extra_ops.sort();
        extra_ops.dedup();
        let mut tail: Vec<Row> = Vec::new();
        for (name, len) in &extra_ops {
            // Объект-итератор (WebIDL §3.7.9–3.7.10): `entries`/`keys`/`values` создают его,
            // `forEach` синхронного итератора обходит пары реализации.
            let kind = match (name.as_str(), &iter_spec) {
                ("entries", Some(_)) => "Iter(0)",
                ("keys", Some(_)) => "Iter(1)",
                ("values", Some(_)) => "Iter(2)",
                ("forEach", Some(sp)) if !sp.is_async => "ForEach",
                _ => "Op",
            };
            // Реализованная асинхронная итерация — колбэк `async_values_*` (аргументы).
            // Реализованные члены `setlike` (`has`, `add`, `delete`, `clear`) — свои колбэки.
            let imp = match (&iter_spec, slots.get(name)) {
                (Some(sp), Some((s, _))) if sp.is_async || matches!(name.as_str(), "has" | "add" | "delete" | "clear") => {
                    Some(format!("crate::shape::Cb::Impl({s}, 0)"))
                }
                _ => None,
            };
            let cb = match imp {
                Some(cb) => cb,
                None => self.stub(n, name, kind, if global { "Wrapper" } else { "V8" }, *len as usize, Ret::Value),
            };
            tail.push(Row { name: name.clone(), kind: format!("crate::shape::Kind::Op({cb}, {len})"), place, attr: 0, sig: !global, cond: Cond::ALWAYS, late: false, cross: 0 });
        }
        for (name, target) in &aliases {
            tail.push(Row {
                name: name.clone(),
                kind: format!("crate::shape::Kind::Alias({})", self.s(target)),
                place,
                attr: 2,
                sig: false,
                cond: Cond::ALWAYS,
                late: false,
                cross: 0,
            });
        }
        // Как в Blink: безусловные — атрибуты, константы, операции; затем группы по
        // признаку, затем по контексту (после `constructor`), и в каждой из двух —
        // отдельными проходами атрибуты, константы, операции, а группы в проходе —
        // по первому появлению среди членов этого вида.
        let mut rows = Vec::new();
        let emit_attrs = |rows: &mut Vec<Row>, g: &Group| {
            // Атрибуты: в порядке IDL; атрибут-stringifier — после остальных атрибутов
            // своего определения; затем с `[NoAllocDirectCall]` (у Blink — своя таблица).
            let base: Vec<&(Group, u32, bool, bool, Row)> =
                attrs.iter().filter(|a| &a.0 == g && !a.3).collect();
            let mut deferred: Vec<&(Group, u32, bool, bool, Row)> = Vec::new();
            for (k, a) in base.iter().enumerate() {
                if a.2 {
                    deferred.push(a);
                    continue;
                }
                rows.push(clone_row(&a.4));
                let last = !base[k + 1..].iter().any(|b| b.1 == a.1 && !b.2);
                if last {
                    for d in deferred.iter().filter(|d| d.1 == a.1) {
                        rows.push(clone_row(&d.4));
                    }
                    deferred.retain(|d| d.1 != a.1);
                }
            }
            rows.extend(deferred.iter().map(|d| clone_row(&d.4)));
            rows.extend(attrs.iter().filter(|a| &a.0 == g && a.3).map(|a| clone_row(&a.4)));
        };
        // Операции группы: обычные по имени, stringifier, `[NoAllocDirectCall]`.
        let emit_ops = |rows: &mut Vec<Row>, g: &Group| {
            for rank in 0..3 {
                rows.extend(op_rows.iter().filter(|(x, r, _)| x == g && *r == rank).map(|(_, _, r)| clone_row(r)));
            }
        };
        let always = Group::Always;
        emit_attrs(&mut rows, &always);
        rows.extend(size_row.take());
        rows.extend(consts.iter().filter(|(x, _)| *x == always).map(|(_, r)| clone_row(r)));
        emit_ops(&mut rows, &always);
        rows.append(&mut tail);
        let is_ctx = |g: &Group| matches!(g, Group::Context(_));
        // Интерфейс снимка контекста Blink: группы признаков ставятся на объекты
        // контекста (`InstallContextIndependentProps` из
        // `LocalWindowProxy::InstallConditionalFeatures`) — после групп контекста,
        // которые получила цепочка документа при создании его обёртки
        // (`UpdateDocumentForMainWorld`). У окна группы контекста ставит
        // `ConstructorForType(Window)` в начале `InstallContextIndependentProps`,
        // группы признаков — следом (`v8_context_snapshot_impl.cc`): тоже контекст,
        // затем признаки, и обе — на готовый глобальный объект (`shape::expose`).
        let window = self.m.globals.window.is_some_and(|k| self.m.globals.ifaces[k] == i.name);
        let late_features = i.snapshot && (!global || window);
        let passes = if late_features { [true, false] } else { [false, true] };
        let mut bounds = [rows.len(); 5];
        for (p, ctx) in passes.into_iter().enumerate() {
            let before = rows.len();
            let pick = |g: &&Group| !matches!(g, Group::Always) && is_ctx(g) == ctx;
            for g in first_seen(attrs.iter().map(|a| &a.0).filter(pick)) {
                emit_attrs(&mut rows, &g);
            }
            for g in first_seen(consts.iter().map(|c| &c.0).filter(pick)) {
                rows.extend(consts.iter().filter(|(x, _)| *x == g).map(|(_, r)| clone_row(r)));
            }
            bounds[2 * p + 1] = rows.len();
            let mut by_rank: Vec<&(Group, u8, Row)> = op_rows.iter().collect();
            by_rank.sort_by_key(|o| o.1);
            for g in first_seen(by_rank.iter().map(|o| &o.0).filter(pick)) {
                emit_ops(&mut rows, &g);
            }
            if p == 0 {
                bounds[2] = rows.len();
            }
            if ctx || late_features {
                for r in &mut rows[before..] {
                    r.late = true;
                }
            }
        }
        // Без снимка (IDL тестов) — прежний порядок: всё на шаблоне глобального.
        if window && late_features {
            bounds[4] = rows.len();
            self.window_bounds = Some((bounds, rows.iter().map(|r| r.place == "Inst").collect()));
        }
        Ok((rows, iter_kind, unscopables.into_iter().collect(), iter_spec))
    }

    /// Возвращает `(bindings.rs, порядок членов по интерфейсам — для отладки)`.
    pub fn emit(mut self) -> Result<(String, String), String> {
        self.w("// Сгенерировано crates/bindings/build.rs из IDL Chromium. Не править.");
        let mut plans = BTreeMap::new();
        for n in self.order.clone() {
            plans.insert(n.clone(), self.plan(&n)?);
            if self.reflect.contains(&n) {
                let r = self.reflect_plan(&n)?;
                self.rplans.insert(n.clone(), r);
            }
            if let Some(c) = self.coll_plan(&n)? {
                self.colls.insert(n.clone(), c);
            }
        }
        self.emit_traits(&plans);
        self.emit_enums(&plans)?;
        let mut slots: BTreeMap<String, BTreeMap<String, (u16, Option<u16>)>> = BTreeMap::new();
        for n in self.order.clone() {
            let s = self.emit_impl(&n, &plans[&n]);
            slots.insert(n, s);
        }
        let mut coll_no: BTreeMap<String, u16> = BTreeMap::new();
        for (n, c) in self.colls.clone() {
            let k = self.emit_collection(&n, &c);
            coll_no.insert(n, k);
        }
        let mut iter_no: BTreeMap<String, u16> = BTreeMap::new();
        for n in self.iters.clone() {
            let k = self.emit_iter(&n)?;
            iter_no.insert(n, k);
        }
        for (n, a) in self.asyncs.clone() {
            let k = self.emit_async(&n, &a, slots.entry(n.clone()).or_default());
            iter_no.insert(n, k);
        }
        // Таблицы интерфейсов.
        let empty = BTreeMap::new();
        // Общие массивы членов (`MEMBERS`) и собственных значений (`VALUES`):
        // интерфейс держит отрезки (`shape::Span`).
        let mut members: Vec<String> = Vec::new();
        let mut values: Vec<String> = Vec::new();
        let mut order = String::new();
        let mut entries = Vec::new();
        let model = self.m;
        let needed = self.needed();
        // Предки интерфейсов `[Global]` (всех, как `subclasses` Blink): прототип —
        // с неизменяемым [[Prototype]] (WebIDL `#platform-object-setprototypeof`).
        let mut global_ancestors: BTreeSet<&str> = BTreeSet::new();
        for i in model.ifaces.values().filter(|i| i.ext.has("Global")) {
            let mut p = i.parent.as_deref();
            while let Some(x) = p {
                if !global_ancestors.insert(x) {
                    break;
                }
                p = model.ifaces.get(x).and_then(|d| d.parent.as_deref());
            }
        }
        // Номер в `IFACES` (нужные интерфейсы в порядке `ifaces` — порядок таблицы):
        // обход цепочки и отметки доводки без поиска по имени.
        let at: HashMap<&str, usize> = model
            .ifaces
            .keys()
            .filter(|n| needed.contains(n.as_str()))
            .enumerate()
            .map(|(k, n)| (n.as_str(), k))
            .collect();
        // Номера прямого обхода дерева наследования (`Iface::pre`; поддерево — отрезок
        // `[pre, end)`): `shape::inherits` сравнивает числа, а не имена по цепочке.
        let mut kids: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        let mut roots: Vec<&str> = Vec::new();
        for n in model.ifaces.keys().filter(|n| at.contains_key(n.as_str())) {
            match model.ifaces[n].parent.as_deref().filter(|p| at.contains_key(p)) {
                Some(p) => kids.entry(p).or_default().push(n),
                None => roots.push(n),
            }
        }
        let mut walk: HashMap<&str, (usize, usize)> = HashMap::new();
        let mut next = 0;
        let mut stack: Vec<(&str, bool)> = roots.iter().rev().map(|r| (*r, false)).collect();
        while let Some((n, done)) = stack.pop() {
            if done {
                walk.get_mut(n).expect("номер обхода").1 = next;
                continue;
            }
            walk.insert(n, (next, 0));
            next += 1;
            stack.push((n, true));
            stack.extend(kids.get(n).into_iter().flatten().rev().map(|c| (*c, false)));
        }
        // Номер интерфейса среза — константа `crate::iface_no::<ИМЯ>` (аргументы и
        // получатели в клее: без поиска по имени).
        let mut consts: BTreeMap<String, String> = BTreeMap::new();
        for n in self.iface_used.borrow().iter() {
            if let Some(prev) = consts.insert(Self::iface_const_name(n), n.clone()) {
                return Err(format!("номер интерфейса: {prev} и {n} совпали без регистра"));
            }
        }
        for (n, i) in &model.ifaces {
            if !needed.contains(n.as_str()) {
                continue;
            }
            let sl = slots.get(n).unwrap_or(&empty).clone();
            let (rows, iter_kind, unscopables, iter_spec) = self.rows(i, &sl)?;
            let iter_proto = match iter_spec {
                None => "None".to_string(),
                Some(sp) => {
                    let tag = format!("{n} {}", if sp.is_async { "AsyncIterator" } else { "Iterator" });
                    format!(
                        "Some(crate::shape::IterProto {{ tag: {}, probe: {}, parent: untra_js_core::v8::Intrinsic::{}, is_async: {}, ret: {}, imp: {} }})",
                        self.s(&tag),
                        self.s(&format!("{tag} [[this]]")),
                        sp.parent,
                        sp.is_async,
                        sp.ret,
                        iter_no.get(n).map_or_else(|| "None".to_string(), |k| format!("Some({k})"))
                    )
                }
            };
            let m_span = format!("crate::shape::Span({}, {})", members.len(), members.len() + rows.len());
            for r in &rows {
                members.push(format!(
                    "    crate::shape::Member {{ name: {}, kind: {}, place: crate::shape::Place::{}, attr: {}, sig: {}, cond: {}, late: {}, cross: {} }},",
                    self.s(&r.name),
                    r.kind,
                    r.place,
                    r.attr,
                    r.sig,
                    self.cond_lit(r.cond),
                    r.late,
                    r.cross
                ));
            }
            let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
            writeln!(order, "{n}: {}", names.join(" ")).unwrap();
            // Конструктор один на все глобальные: состав перегрузок — тот же в
            // каждом, где выставлен интерфейс (иначе ошибка генератора).
            let ctor_ms = |on: u128| -> Vec<&Vec<Arg>> {
                i.members
                    .iter()
                    .filter(|m| m.cond.mask & on != 0 && !m.m.ext.has("HTMLConstructor"))
                    .filter_map(|m| match &m.m.kind {
                        MemberKind::Ctor { args } => Some(args),
                        _ => None,
                    })
                    .collect()
            };
            let mut per_global = (0..self.m.globals.ifaces.len())
                .map(|k| i.cond.mask & Cond::at(k, 0xFF))
                .filter(|&on| on != 0)
                .map(ctor_ms);
            let ctors = per_global.next().unwrap_or_else(|| ctor_ms(u128::MAX));
            if per_global.any(|c| c.len() != ctors.len() || c.iter().zip(&ctors).any(|(a, b)| !std::ptr::eq(*a, *b))) {
                return Err(format!("{n}: перегрузки конструктора различаются по глобальным"));
            }
            let html_ctor = i
                .members
                .iter()
                .any(|m| matches!(m.m.kind, MemberKind::Ctor { .. }) && m.m.ext.has("HTMLConstructor"));
            let length = ctors.iter().map(|a| required(a)).min().unwrap_or(0);
            let (kind, ctor) = match i.kind {
                DefKind::CallbackInterface => ("Callback", self.stub(n, n, "Callback", "V8", 0, Ret::Value)),
                DefKind::Namespace => ("Namespace", self.stub(n, n, "Illegal", "V8", 0, Ret::Value)),
                _ => {
                    let c = match sl.get("constructor") {
                        Some((s, _)) => format!("crate::shape::Cb::Impl({s}, 0)"),
                        None if html_ctor => self.stub(n, n, "Html", "V8", 0, Ret::Value),
                        None if !ctors.is_empty() => self.stub(n, n, "Ctor(None)", "V8", length, Ret::Value),
                        None => self.stub(n, n, "Illegal", "V8", 0, Ret::Value),
                    };
                    ("Interface", c)
                }
            };
            // Родитель — номер в `IFACES`: `needed` берёт предков вместе с потомком,
            // так что родителя без таблицы быть не может; иначе — ошибка, а не обрыв цепочки.
            let parent = match &i.parent {
                Some(p) => {
                    if !self.m.ifaces.contains_key(p) {
                        return Err(format!("{n}: нет родителя {p}"));
                    }
                    let k = at.get(p.as_str()).ok_or_else(|| format!("{n}: родитель {p} без таблицы"))?;
                    format!("Some({k})")
                }
                None => "None".into(),
            };
            let un = self.names(unscopables.iter().map(String::as_str));
            let v_start = values.len();
            for (k, e) in self.values.get(n).into_iter().flatten() {
                values.push(format!("    ({}, {e}),", self.s(k)));
            }
            let v_span = format!("crate::shape::Span({v_start}, {})", values.len());
            // WebIDL §3.14.1 (#es-DOMException-specialness): [[Prototype]] прототипа
            // DOMException — %Error.prototype%; правило названо в спецификации по имени.
            let error_proto = n == EXCEPTION;
            // Неизменяемый [[Prototype]] (WebIDL `#platform-object-setprototypeof`, §3.8.1; HTML `#location-setprototypeof`):
            // экземпляр и прототип `[Global]` и `Location`, прототип предка `[Global]`.
            let own_immutable = i.ext.has("Global") || n == LOCATION;
            let immutable_inst = own_immutable;
            let immutable_proto = own_immutable || global_ancestors.contains(n.as_str());
            entries.push(format!(
                "    crate::shape::Iface {{ name: {}, index: {}, kind: crate::shape::IKind::{kind}, parent: {parent}, ctor: {ctor}, length: {length}, members: {m_span}, iter: {iter_kind}, unscopables: {un}, pre: {}, end: {}, no_object: {}, error_proto: {error_proto}, immutable_inst: {immutable_inst}, undetectable: {}, immutable_proto: {immutable_proto}, probe: {}, values: {v_span}, collection: {}, named_props: {}, iter_proto: {iter_proto} }},",
                self.s(n),
                at[n.as_str()],
                walk[n.as_str()].0,
                walk[n.as_str()].1,
                i.ext.has("LegacyNoInterfaceObject"),
                // HTML `#the-htmlallcollection-interface` ([[IsHTMLDDA]]): правило
                // спецификации по имени, как `interface.py` Blink.
                n == HTML_DDA,
                self.s(&format!("{n} [[this]]")),
                coll_no.get(n).map_or_else(|| "None".to_string(), |k| format!("Some({k})")),
                self.colls.get(n).is_some_and(|c| c.props_object)
            ));
        }
        // Таблицы — чистые данные (`shape::S`, `shape::Span`, номера): без ссылок и
        // перемещений при загрузке.
        self.w("/// Интерфейсы по имени; номер — `index`.");
        self.w(&format!("pub(crate) static IFACES: [crate::shape::Iface; {}] = [", entries.len()));
        for e in &entries {
            self.w(e);
        }
        self.w("];\n");
        self.w("/// Номера интерфейсов среза в `IFACES`.\npub(crate) mod iface_no {");
        for (c, n) in &consts {
            let k = at.get(n.as_str()).ok_or_else(|| format!("{n}: номер интерфейса без таблицы"))?;
            self.w(&format!("    pub(crate) const {c}: u32 = {k};"));
        }
        self.w("}\n");
        let index = iface_index(&at)?;
        self.w("/// Хеш-указатель `shape::find`: открытая адресация с линейным пробированием по");
        self.w("/// `shape::name_hash`; ячейка — номер в `IFACES` плюс один, `0` — пусто.");
        self.w(&format!(
            "pub(crate) static IFACE_INDEX: [u16; {}] = [{}];\n",
            index.len(),
            index.iter().map(u16::to_string).collect::<Vec<_>>().join(", ")
        ));
        self.w("/// Члены всех интерфейсов подряд (`Iface::members` — отрезок).");
        self.w(&format!("pub(crate) static MEMBERS: [crate::shape::Member; {}] = [", members.len()));
        for m in &members {
            self.w(m);
        }
        self.w("];\n");
        self.w("/// Собственные свойства экземпляров вне IDL (`Iface::values` — отрезок).");
        self.w(&format!("pub(crate) static VALUES: [(crate::shape::S, crate::shape::Value); {}] = [", values.len()));
        for v in &values {
            self.w(v);
        }
        self.w("];\n");
        for ns in Self::TAG_NAMESPACES {
            let (tags, fallback) = self.tags.get(ns).cloned().unwrap_or_default();
            let up = ns.to_ascii_uppercase();
            self.w(&format!("/// Теги {ns} по имени (`*_tag_names.json5`, ADR 028): локальное имя,"));
            self.w("/// интерфейс JS, условие тега (`runtimeEnabled`).");
            self.w(&format!("pub(crate) static {up}_TAGS: [(crate::shape::S, crate::shape::S, crate::shape::Cond); {}] = [", tags.len()));
            for (t, i, c) in tags {
                let row = format!("    ({}, {}, {}),", self.s(&t), self.s(&i), self.cond_lit(c));
                self.w(&row);
            }
            self.w("];");
            self.w(&format!("/// Запасной интерфейс JS элемента {ns} (`fallbackJSInterfaceName`, иначе `fallbackInterfaceName`)."));
            self.w(&format!("pub(crate) const {up}_FALLBACK: &str = {};\n", lit(&fallback)));
        }
        let globals = self.globals(&slots)?;
        self.out.push_str(&globals);
        // Заглушки.
        let n_stubs = self.stubs.len();
        self.w(&format!("pub(crate) static STUBS: [crate::shape::Stub; {n_stubs}] = ["));
        for s in self.stubs.clone() {
            self.w(&format!("    {s},"));
        }
        self.w("];\n");
        if !self.reflected.is_empty() {
            self.w("/// Отражённые атрибуты (`reflect = true`, ADR 026): данные их общих колбэков.");
            self.w(&format!("static REFLECTED: [crate::reflect::Reflected; {}] = [", self.reflected.len()));
            for r in self.reflected.clone() {
                self.w(&format!("    {r},"));
            }
            self.w("];\n");
        }
        if !self.hslots.is_empty() {
            let names: Vec<String> = self.handler_names.iter().map(|n| self.s(n)).collect();
            self.w("/// Имена атрибутов-обработчиков событий: данные их общих колбэков.");
            self.w(&format!("pub(crate) static HANDLER_NAMES: [crate::shape::S; {}] = [{}];", names.len(), names.join(", ")));
            self.w(&format!("/// Бит данных: атрибут с `[LegacyLenientThis]`.\nconst LENIENT: u32 = {LENIENT};\n"));
        }
        self.w(&format!(
            "pub(crate) static HITS: [std::sync::atomic::AtomicU32; {n_stubs}] = [const {{ std::sync::atomic::AtomicU32::new(0) }}; {n_stubs}];\n"
        ));
        // Реализованные члены.
        for (k, (f, data)) in self.impls.clone().iter().enumerate() {
            if let Some(key) = self.cached_impls.get(&k).copied() {
                // Колбэк с данными над геттером без данных: данные шаблона не нужны.
                self.w(&format!(
                    "fn cached{k}<'s, D: DomTypes>{} {{\n    let _ = id;\n    {f}::<D>(scope, args)\n}}",
                    header_data("scope")
                ));
                self.w(&format!(
                    "fn mk{k}<'s, 'i, D: DomTypes>{MK_SIG} {{\n    let key = untra_js_core::glue::cached_accessor_key(s, {key});\n    untra_js_core::glue::function_template_with_cache(s, cached{k}::<D>, d, l, g, key)\n}}"
                ));
                continue;
            }
            let body = if *data {
                format!("untra_js_core::glue::function_template_with_data(s, {f}::<D>, d, l, g)")
            } else {
                format!("let _ = d;\n    untra_js_core::glue::function_template(s, {f}::<D>, l, g)")
            };
            self.w(&format!("fn mk{k}<'s, 'i, D: DomTypes>{MK_SIG} {{\n    {body}\n}}"));
        }
        self.w("fn impl_mk<D: DomTypes>(i: u16) -> crate::shape::Mk {\n    match i {");
        for k in 0..self.impls.len() {
            self.w(&format!("        {k} => mk{k}::<D>,"));
        }
        self.w("        _ => unreachable!(\"нет реализованного члена\"),\n    }\n}\n");
        // Установщики перехватчиков коллекций.
        for (k, ty) in self.coll_impls.clone().iter().enumerate() {
            self.w(&format!(
                "fn coll{k}<'s, 'i, D: DomTypes>(s: &mut untra_js_core::v8::PinScope<'s, 'i, ()>, t: untra_js_core::v8::Local<'s, untra_js_core::v8::ObjectTemplate>) -> Option<untra_js_core::glue::CrossIndexed> {{\n    untra_js_core::glue::collection::<{ty}<D>>(s, t, 0)\n}}"
            ));
        }
        // `legacycaller` [[IsHTMLDDA]]-шаблона: тело — колбэк операции `item`.
        match self.dda_call.clone() {
            None => self.w("fn dda_mk<'s, 'i>(_: &mut untra_js_core::v8::PinScope<'s, 'i, ()>, _: untra_js_core::v8::Local<'s, untra_js_core::v8::ObjectTemplate>) {\n    unreachable!(\"нет HTMLAllCollection\")\n}\n"),
            Some((body, generic)) => {
                let (g, d) = if generic { (", D: DomTypes", "::<D>") } else { ("", "") };
                self.w(&format!("fn dda_call<'s, 'i{g}>(scope: &mut untra_js_core::v8::PinScope<'s, 'i>, args: untra_js_core::v8::FunctionCallbackArguments<'s>) -> untra_js::Fallible<Option<untra_js_core::v8::Local<'s, untra_js_core::v8::Value>>> {{\n    {body}\n}}"));
                self.w(&format!("fn dda_mk<'s, 'i{g}>(s: &mut untra_js_core::v8::PinScope<'s, 'i, ()>, t: untra_js_core::v8::Local<'s, untra_js_core::v8::ObjectTemplate>) {{\n    untra_js_core::glue::mark_as_undetectable(s, t, dda_call{d});\n}}\n"));
            }
        }
        if self.iter_impls.is_empty() {
            self.w("fn iter_mk(i: u16) -> crate::shape::IterFn {\n    unreachable!(\"нет итерации {i}\")\n}\n");
        } else {
            self.w("fn iter_mk<D: DomTypes>(i: u16) -> crate::shape::IterFn {\n    match i {");
            for (k, f) in self.iter_impls.clone().iter().enumerate() {
                self.w(&format!("        {k} => {f}::<D>,"));
            }
            self.w("        _ => unreachable!(\"нет итерации\"),\n    }\n}\n");
        }
        if self.async_impls.is_empty() {
            self.w("fn async_mk(i: u16) -> crate::shape::AsyncFn {\n    unreachable!(\"нет асинхронной итерации {i}\")\n}\n");
        } else {
            self.w("fn async_mk<D: DomTypes>(i: u16) -> crate::shape::AsyncFn {\n    match i {");
            for (k, f) in self.async_impls.clone().iter().enumerate() {
                self.w(&format!("        {k} => {f}::<D>,"));
            }
            self.w("        _ => unreachable!(\"нет асинхронной итерации\"),\n    }\n}\n");
        }
        if self.coll_impls.is_empty() {
            self.w("fn coll_mk(i: u16) -> crate::shape::CollMk {\n    unreachable!(\"нет коллекции {i}\")\n}\n");
        } else {
            self.w("fn coll_mk<D: DomTypes>(i: u16) -> crate::shape::CollMk {\n    match i {");
            for k in 0..self.coll_impls.len() {
                self.w(&format!("        {k} => coll{k}::<D>,"));
            }
            self.w("        _ => unreachable!(\"нет коллекции\"),\n    }\n}\n");
        }
        self.emit_glue();
        self.emit_pool()?;
        self.emit_poly_to_js();
        Ok((self.out, order))
    }

    /// Есть ли у интерфейса объект на глобальном (при каком-либо условии).
    fn has_object(i: &Iface) -> bool {
        !i.cond.never()
            && !i.ext.has("LegacyNoInterfaceObject")
            && (i.kind != DefKind::CallbackInterface
                || i.members.iter().any(|m| matches!(m.m.kind, MemberKind::Const { .. })))
    }

    /// Интерфейсы, которым нужны таблицы: с объектом на глобальном, интерфейсы среза
    /// и все их предки (цепочка прототипов). `core/testing` — нет (ADR 018 п. 4).
    fn needed(&self) -> BTreeSet<&'a str> {
        let m = self.m;
        let mut set = BTreeSet::new();
        // Интерфейсы элементов по тегу (ADR 028): обёртка — их шаблон, даже если
        // объекта на глобальном нет (признак интерфейса выключен, а тега — нет).
        let tag_ifaces: BTreeSet<&str> = self
            .tags
            .values()
            .flat_map(|(rows, fallback)| {
                rows.iter().filter(|t| !t.2.never()).map(|t| t.1.as_str()).chain(Some(fallback.as_str()))
            })
            .collect();
        for i in m.ifaces.values() {
            if !(Self::has_object(i) || self.in_slice(&i.name) || tag_ifaces.contains(i.name.as_str())) || i.testing() {
                continue;
            }
            let mut cur = Some(i);
            while let Some(x) = cur {
                set.insert(x.name.as_str());
                cur = x.parent.as_deref().and_then(|p| m.ifaces.get(p));
            }
        }
        // Интерфейсы пустых экземпляров атрибутов (`object_target`) без объекта на
        // глобальном — и их атрибуты, до неподвижной точки.
        let mut todo: Vec<&'a str> = set.iter().copied().collect();
        while let Some(n) = todo.pop() {
            for mem in m.ifaces[n].members.iter().filter(|x| !x.cond.never()) {
                if !matches!(mem.m.kind, MemberKind::Attr { .. }) {
                    continue;
                }
                let mut cur = self.object_target(&mem.m.ty);
                while let Some(x) = cur {
                    if set.insert(x.name.as_str()) {
                        todo.push(x.name.as_str());
                    }
                    cur = x.parent.as_deref().and_then(|p| m.ifaces.get(p));
                }
            }
        }
        set
    }

    /// Порядок глобальных свойств: фабричные функции, псевдонимы, интерфейсы.
    fn globals(&mut self, slots: &BTreeMap<String, BTreeMap<String, (u16, Option<u16>)>>) -> Result<String, String> {
        // `(имя, интерфейс, строка GLOBALS, условие)`.
        let mut factories: Vec<(String, String, String, Cond)> = Vec::new();
        let mut aliases: Vec<(String, String, Cond)> = Vec::new();
        let mut ifaces: Vec<(String, Cond)> = Vec::new();
        let model = self.m;
        for i in model.ifaces.values() {
            if !Self::has_object(i) || i.testing() {
                continue;
            }
            ifaces.push((i.name.clone(), i.cond));
            // Псевдоним — только на `Window` (WebIDL §3.7.8 `[LegacyWindowAlias]`).
            let on_window = i.cond.within(model.globals.window.map_or(0, |k| Cond::at(k, 0xFF)));
            for a in i.ext.list("LegacyWindowAlias") {
                aliases.push((a, i.name.clone(), on_window));
            }
            for v in i.ext.all("LegacyFactoryFunction") {
                match v {
                    ExtVal::Named(f, args) => {
                        let len = required(args);
                        let cb = match slots.get(&i.name).and_then(|s| s.get(&format!("factory {f}"))) {
                            Some((s, _)) => format!("crate::shape::Cb::Impl({s}, 0)"),
                            None => {
                                let kind = format!("Ctor(Some({}))", self.s(&i.name));
                                self.stub(f, f, &kind, "V8", len, Ret::Value)
                            }
                        };
                        factories.push((
                            f.clone(),
                            i.name.clone(),
                            format!(
                                "(crate::shape::OnGlobal::Factory({}, {}, {len}, {cb}), {})",
                                self.s(f),
                                self.s(&i.name),
                                self.cond_lit(i.cond)
                            ),
                            i.cond,
                        ));
                    }
                    v => return Err(format!("{}: непонятный [LegacyFactoryFunction] {v:?}", i.name)),
                }
            }
        }
        factories.sort_by(|a, b| b.0.cmp(&a.0));
        aliases.sort_by(|a, b| b.0.cmp(&a.0));
        ifaces.sort_by(|a, b| b.0.cmp(&a.0));
        let n_globals = factories.len() + aliases.len() + ifaces.len();
        let mut s = format!("pub(crate) static GLOBALS: [(crate::shape::OnGlobal, crate::shape::Cond); {n_globals}] = [\n");
        for (_, _, f, _) in &factories {
            writeln!(s, "    {f},").unwrap();
        }
        for (a, n, c) in &aliases {
            writeln!(s, "    (crate::shape::OnGlobal::Alias({}, {}), {}),", self.s(a), self.s(n), self.cond_lit(*c)).unwrap();
        }
        for (n, c) in &ifaces {
            writeln!(s, "    (crate::shape::OnGlobal::Iface({}), {}),", self.s(n), self.cond_lit(*c)).unwrap();
        }
        s.push_str("];\n\n");
        // Строки `GLOBALS` с группой среди свойств окна: `(номер, группа, условие)`.
        let mut table: Vec<(usize, &Group, Cond)> = Vec::new();
        let mut k = 0;
        for (_, n, _, c) in &factories {
            table.push((k, &model.ifaces[n].construct, *c));
            k += 1;
        }
        for (_, n, c) in &aliases {
            table.push((k, &model.ifaces[n].alias, *c));
            k += 1;
        }
        for (n, c) in &ifaces {
            table.push((k, &model.ifaces[n].construct, *c));
            k += 1;
        }
        let g = model.globals.ifaces.len();
        let mut plans = vec![String::new(); g];
        let mut templates = vec![String::new(); g];
        if let (Some(w), Some((b, inst))) = (model.globals.window, &self.window_bounds) {
            table.retain(|e| e.2.byte(w) != 0);
            (templates[w], plans[w]) = window_plan(&table, *b, inst)?;
        }
        writeln!(s, "/// Строки `GLOBALS` на шаблоне экземпляра глобального интерфейса вида `GlobalKind`").unwrap();
        writeln!(s, "/// (`shape::build`, ленивые свойства шаблона) в порядке вызовов Blink.").unwrap();
        writeln!(s, "pub(crate) static GLOBAL_TEMPLATE: [&[u16]; {g}] = [").unwrap();
        for t in &templates {
            writeln!(s, "    &[{t}],").unwrap();
        }
        s.push_str("];\n\n");
        writeln!(s, "/// Порядок свойств глобального объекта вида `GlobalKind`, которые ставит").unwrap();
        writeln!(s, "/// `shape::expose` (пусто — члены на шаблоне, затем `GLOBALS`).").unwrap();
        writeln!(s, "pub(crate) static GLOBAL_PLAN: [&[crate::shape::Step]; {g}] = [").unwrap();
        for p in &plans {
            writeln!(s, "    &[{p}],").unwrap();
        }
        s.push_str("];\n\n");
        let g = model.globals.ifaces.len();
        writeln!(s, "/// Интерфейсы, видимые на глобальном объекте вида `GlobalKind` (при своих условиях).").unwrap();
        writeln!(s, "pub(crate) static INTERFACE_NAMES: [&[&str]; {g}] = [").unwrap();
        for k in 0..g {
            let names: Vec<String> = ifaces.iter().filter(|(_, c)| c.byte(k) != 0).map(|(n, _)| lit(n)).collect();
            writeln!(s, "    &[{}],", names.join(", ")).unwrap();
        }
        s.push_str("];\n\n");
        Ok(s)
    }

    fn emit_glue(&mut self) {
        let globals = self.m.globals.ifaces.clone();
        let g = globals.len();
        self.w("/// Вид глобального объекта контекста: интерфейс с `[Global]` (ADR 043 п. 3).");
        self.w("/// Выставленность интерфейсов и членов — по нему (`glue::install`).");
        self.w("#[derive(Clone, Copy, Debug, PartialEq, Eq)]");
        self.w(&format!("pub enum GlobalKind {{\n{}}}\n", globals.iter().map(|n| format!("    {n},\n")).collect::<String>()));
        self.w("impl GlobalKind {");
        self.w("    /// Номер вида: байт маски `CONDS`, бит маски `EAGER`.");
        self.w("    pub(crate) const fn index(self) -> usize {");
        self.w("        match self {");
        for (k, n) in globals.iter().enumerate() {
            self.w(&format!("            GlobalKind::{n} => {k},"));
        }
        self.w("        }\n    }\n}\n");
        // Жадные: `eager = true` манифеста — в глобальных, где интерфейс выставлен
        // (не выставлен нигде — во всех), и глобальный интерфейс вида (его шаблон
        // экземпляра нужен до контекста); предки строятся вместе с ними.
        let all = (0..g).fold(0u16, |a, k| a | 1 << k);
        let eager: Vec<String> = self
            .order
            .iter()
            .filter_map(|n| {
                let i = &self.m.ifaces[n];
                let own = globals.iter().position(|x| x == n).map_or(0, |k| 1u16 << k);
                let exposed = (0..g).filter(|k| i.cond.byte(*k) != 0).fold(0u16, |a, k| a | 1 << k);
                let mask = own
                    | if !self.eager.contains(n) {
                        0
                    } else if exposed == 0 {
                        all
                    } else {
                        exposed
                    };
                (mask != 0).then(|| format!("({}, {mask:#x})", self.s(n)))
            })
            .collect();
        self.w("/// Жадный набор (ADR 018 п. 7): шаблоны строятся в `install` вместе с");
        self.w("/// предками, остальные — при первом обращении или первой обёртке. Маска —");
        self.w("/// виды глобального (бит — `GlobalKind::index`), где интерфейс жадный.");
        self.w(&format!("pub(crate) static EAGER: [(crate::shape::S, u16); {}] = [{}];\n", eager.len(), eager.join(", ")));
        let gl: Vec<String> = globals
            .iter()
            .map(|n| if self.in_slice(n) { format!("Some({})", self.s(n)) } else { "None".to_string() })
            .collect();
        self.w("/// Глобальный интерфейс вида (`None` — не в срезе): шаблон экземпляра — шаблон");
        self.w("/// глобального объекта; его члены `[SecureContext]` экземпляра ставятся на");
        self.w("/// глобальный объект в `expose` (шаблон общий на изолят).");
        self.w(&format!("pub(crate) static GLOBAL_IFACES: [Option<crate::shape::S>; {g}] = [{}];\n", gl.join(", ")));
        self.w("/// Клей: установка привязок в изолят и контекст (уровень 2, ADR 014).");
        self.w("pub mod glue {\nuse super::*;\n");
        if self.in_slice(EXCEPTION) {
            self.w("/// Построитель `DOMException` ядра (`glue::set_exception_hook`, WebIDL §3.14.3):");
            self.w("/// объект реализации и его обёртка в текущем контексте.");
            self.w("fn exception_hook<'s, 'i, D: DomTypes>(scope: &mut untra_js_core::v8::PinScope<'s, 'i>, name: &'static str, message: String) -> untra_js::Fallible<untra_js_core::v8::Local<'s, untra_js_core::v8::Object>> {");
            self.w(&format!("    let e = <D::{EXCEPTION} as {EXCEPTION}Methods<D>>::create(untra_js_core::glue::cx(scope), name, message);"));
            self.w("    untra_js_core::glue::try_to_js(scope, e)\n}\n");
        }
        let ser: Vec<String> =
            self.order.iter().filter(|n| self.m.ifaces[*n].ext.has("Serializable")).cloned().collect();
        if !ser.is_empty() {
            self.w("/// Шаги сериализации платформенного объекта (`glue::set_host_codec`, HTML");
            self.w("/// «serializable objects»): интерфейс объекта — `[Serializable]` среза; данные —");
            self.w("/// имя интерфейса, `0`, данные реализации. Иначе — не сериализуем.");
            self.w("fn host_write<'s, 'i, D: DomTypes>(scope: &mut untra_js_core::v8::PinScope<'s, 'i>, obj: untra_js_core::v8::Local<'s, untra_js_core::v8::Object>) -> Option<Vec<u8>> {");
            self.w("    let any = untra_js_core::glue::unwrap_any(scope, obj)?;");
            for n in &ser {
                self.w(&format!("    if let Some(g) = any.downcast::<D::{n}>() && untra_js::Wrappable::interface_name(&*g) == {} {{", lit(n)));
                self.w(&format!("        let mut v = {}.as_bytes().to_vec();
        v.push(0);", lit(n)));
                self.w(&format!("        v.extend(<D::{n} as {n}Methods<D>>::serialization_steps(g, untra_js_core::glue::cx(scope)));
        return Some(v);
    }}"));
            }
            self.w("    None
}
");
            self.w("/// Шаги десериализации: объект интерфейса из данных `host_write` и его обёртка");
            self.w("/// в текущем контексте.");
            self.w("fn host_read<'s, 'i, D: DomTypes>(scope: &mut untra_js_core::v8::PinScope<'s, 'i>, data: &[u8]) -> Option<untra_js_core::v8::Local<'s, untra_js_core::v8::Object>> {");
            self.w("    let z = data.iter().position(|b| *b == 0)?;");
            self.w("    let (name, rest) = (&data[..z], &data[z + 1..]);");
            self.w("    let v = match name {");
            for n in &ser {
                self.w(&format!(
                    "        b{} => {{
            let g = <D::{n} as {n}Methods<D>>::deserialization_steps(untra_js_core::glue::cx(scope), rest)?;
            crate::conv::wrap_to_js(scope, g).ok()?
        }}",
                    lit(n)
                ));
            }
            self.w("        _ => return None,
    };
    v.try_into().ok()
}
");
        }
        self.w("/// Текст `SecurityError` доступа другого происхождения: текст реализации с");
        self.w("/// префиксом места отказа (`conv::access_context`).");
        self.w("fn access_denied<'s, 'i, D: DomTypes>(cx: &mut untra_js::Scope<'s, 'i>, accessing: Option<untra_js::AnyGc<'s>>, target: Option<untra_js::AnyGc<'s>>, iface: &'static str, at: untra_js_core::glue::Access<'_>) -> String {");
        self.w("    let m = D::access_denied_message(cx, accessing, target);\n    crate::conv::access_context(iface, at, m)\n}\n");
        if self.in_slice("HTMLElement") {
            self.w("/// `[HTMLConstructor]`, шаги 3–5 (`DomTypes::html_constructor_check`).");
            self.w("fn html_check<'s, 'i, D: DomTypes>(scope: &mut untra_js_core::v8::PinScope<'s, 'i>, iface: &'static str, new_target: untra_js_core::v8::Local<'s, untra_js_core::v8::Object>) -> untra_js::Fallible<()> {");
            self.w("    D::html_constructor_check(untra_js_core::glue::cx(scope), iface, untra_js_core::glue::js_object(new_target))\n}\n");
            self.w("/// `[HTMLConstructor]`, шаги 8–10 (Blink `AssociateObjectWithWrapper`): `this`");
            self.w("/// вызова — обёртка элемента; у элемента с обёрткой — она.");
            self.w("fn html_element<'s, 'i, D: DomTypes>(scope: &mut untra_js_core::v8::PinScope<'s, 'i>, this: untra_js_core::v8::Local<'s, untra_js_core::v8::Object>, new_target: untra_js_core::v8::Local<'s, untra_js_core::v8::Object>) -> untra_js::Fallible<untra_js_core::v8::Local<'s, untra_js_core::v8::Object>> {");
            self.w("    let el = D::html_constructor_element(untra_js_core::glue::cx(scope), untra_js_core::glue::js_object(new_target))?;");
            self.w("    if untra_js_core::glue::wrap_this(scope, this, el).is_ok() {\n        return Ok(this);\n    }");
            self.w("    untra_js_core::glue::try_to_js(scope, el)\n}\n");
        }
        // Наследники `EventTarget` во всём IDL (не только в срезе), кроме него самого.
        let targets: Vec<String> = if self.in_slice("EventTarget") {
            self.m
                .ifaces
                .keys()
                .filter(|k| {
                    let mut cur = self.m.ifaces.get(*k).and_then(|i| i.parent.clone());
                    for _ in 0..64 {
                        match cur {
                            Some(p) if p == "EventTarget" => return true,
                            Some(p) => cur = self.m.ifaces.get(&p).and_then(|i| i.parent.clone()),
                            None => return false,
                        }
                    }
                    false
                })
                .cloned()
                .collect()
        } else {
            Vec::new()
        };
        self.w("/// Объект Rust пустого экземпляра (`shape::Tables::empty`): наследнику");
        self.w("/// `EventTarget` — цель событий реализации (`DomTypes::event_target`).");
        if targets.is_empty() {
            self.w("fn empty_mk<'s, 'i>(_: &mut untra_js_core::v8::PinScope<'s, 'i>, _: untra_js_core::v8::Local<'s, untra_js_core::v8::Object>, _: &'static str) {}\n");
        } else {
            self.w("fn empty_mk<'s, 'i, D: DomTypes>(scope: &mut untra_js_core::v8::PinScope<'s, 'i>, obj: untra_js_core::v8::Local<'s, untra_js_core::v8::Object>, iface: &'static str) {");
            let names: Vec<String> = targets.iter().map(|t| lit(t)).collect();
            self.w(&format!("    if !matches!(iface, {}) {{\n        return;\n    }}", names.join(" | ")));
            self.w("    if let Some(t) = D::event_target(untra_js_core::glue::cx(scope), iface) {");
            self.w("        // Экземпляр только что создан: обёртки у `t` и объекта у `obj` нет.");
            self.w("        let _ = untra_js_core::glue::wrap_this(scope, obj, t);\n    }\n}\n");
        }
        self.w("/// Создаёт шаблоны жадного набора глобального вида `kind`, регистрирует");
        self.w("/// поставщик остальных и возвращает шаблон глобального объекта (интерфейс");
        self.w("/// `kind`). `platform` — платформа статуса признаков изолята: первая установка");
        self.w("/// задаёт её и вид, повторная с другими — ошибка (шаблоны общие на изолят).");
        self.w("/// Глобальный интерфейс вида не в срезе — ошибка.");
        self.w("pub fn install<'s, D: DomTypes>(scope: &mut untra_js_core::v8::PinScope<'s, '_, ()>, platform: crate::shape::Platform, kind: crate::GlobalKind) -> Result<untra_js_core::v8::Local<'s, untra_js_core::v8::ObjectTemplate>, String> {");
        let coll = if self.coll_impls.is_empty() { "coll_mk" } else { "coll_mk::<D>" };
        let iter = if self.iter_impls.is_empty() { "iter_mk" } else { "iter_mk::<D>" };
        let asy = if self.async_impls.is_empty() { "async_mk" } else { "async_mk::<D>" };
        let dda = if matches!(self.dda_call, Some((_, true))) { "dda_mk::<D>" } else { "dda_mk" };
        let html = if self.in_slice("HTMLElement") {
            "Some(crate::shape::HtmlHooks { check: html_check::<D>, element: html_element::<D> })"
        } else {
            "None"
        };
        let empty = if targets.is_empty() { "empty_mk" } else { "empty_mk::<D>" };
        self.w(&format!("    let g = crate::shape::install_eager(scope, kind.index(), crate::shape::Tables {{ imp: impl_mk::<D>, coll: {coll}, iter: {iter}, asy: {asy}, dda: {dda}, html: {html}, empty: {empty} }}, platform)?;"));
        if self.in_slice(EXCEPTION) {
            self.w("    untra_js_core::glue::set_exception_hook(scope, exception_hook::<D>);");
        }
        // Проверка доступа другого происхождения (ADR 058): решение и текст `SecurityError`.
        self.w("    untra_js_core::glue::set_access_hooks(scope, D::allow_access, access_denied::<D>);");
        if !ser.is_empty() {
            self.w("    untra_js_core::glue::set_host_codec(scope, untra_js_core::glue::HostCodec { write: host_write::<D>, read: host_read::<D> });");
        }
        // Ключи кэша — до первого контекста (`glue::cached_accessor_key`): шаблоны
        // геттеров членов групп окна строятся при `expose`, уже после создания контекста.
        for (key, owners) in self.cached_keys.clone() {
            let kinds: Vec<String> = owners
                .iter()
                .filter(|o| self.m.globals.ifaces.contains(*o))
                .map(|o| format!("crate::GlobalKind::{o}"))
                .collect();
            let reg = format!("untra_js_core::glue::cached_accessor_key(scope, {key});");
            if kinds.len() == owners.len() {
                self.w(&format!("    if matches!(kind, {}) {{\n        {reg}\n    }}", kinds.join(" | ")));
            } else {
                self.w(&format!("    {reg}"));
            }
        }
        self.w("    let t = untra_js_core::glue::interface_template(scope, g).expect(\"глобальный интерфейс\");\n    Ok(t.instance_template(scope))");
        self.w("}\n");
        self.w("/// Объекты интерфейсов, псевдонимы и фабричные функции на глобальном объекте,");
        self.w("/// выставленные в виде глобального изолята (`install`), которых нет на шаблоне,");
        self.w("/// и члены глобального интерфейса из групп контекста и признаков; `info` —");
        self.w("/// параметры контекста (безопасность: члены `[SecureContext]`).");
        self.w("pub fn expose<'s>(scope: &mut untra_js_core::v8::PinScope<'s, '_>, global: untra_js_core::v8::Local<'s, untra_js_core::v8::Object>, info: crate::shape::ContextInfo) {");
        self.w("    crate::shape::expose(scope, global, info);\n}\n");
        self.w("/// Включает в текущем контексте признак обнаружения касания (Blink `OriginTrialContext::AddFeature`");
        self.w("/// с `TouchEventFeatureDetection` при создании документа): члены с ним выставлены. До [`expose`].");
        self.w("pub fn enable_touch_detection(scope: &mut untra_js_core::v8::PinScope<'_, '_>) {");
        self.w("    crate::shape::enable_touch_detection(scope);\n}\n");
        self.w("/// Интерфейсы, видимые на глобальном объекте вида `kind` (без");
        self.w("/// `[LegacyNoInterfaceObject]`; при своих условиях платформы и контекста).");
        self.w("pub fn interface_objects(kind: crate::GlobalKind) -> &'static [&'static str] {");
        self.w("    crate::INTERFACE_NAMES[kind.index()]\n}");
        self.w("}");
    }
}

/// Метод трейта повторяет арность операции IDL: больше семи параметров —
/// не повод менять её форму (`clippy::too_many_arguments`).
fn many_args(n: usize) -> &'static str {
    if n > 7 { "    #[allow(clippy::too_many_arguments)]\n" } else { "" }
}

/// Вариант Rust для значения перечисления: части между знаками, кроме букв и
/// цифр, — с заглавной; пустое — `Empty`, с цифры — с приставкой `V`.
fn variant(v: &str) -> String {
    let mut out = String::new();
    for part in v.split(|c: char| !c.is_ascii_alphanumeric()).filter(|p| !p.is_empty()) {
        let mut cs = part.chars();
        if let Some(f) = cs.next() {
            out.push(f.to_ascii_uppercase());
            out.extend(cs);
        }
    }
    if out.is_empty() {
        return "Empty".into();
    }
    if out.starts_with(|c: char| c.is_ascii_digit()) {
        out.insert(0, 'V');
    }
    if out == "Self" {
        out.push('_');
    }
    ident(out)
}

/// Порядок свойств окна: `table` — строки `GLOBALS` окна в порядке `GLOBALS`, `b` —
/// границы членов окна, `inst` — член на экземпляре (`Gen::window_bounds`; константы и
/// прочее вне экземпляра остаются на шаблонах интерфейса). Исход — строки
/// `GLOBAL_TEMPLATE` и шаги `GLOBAL_PLAN` окна.
///
/// Как в Chrome 157 (ADR 118): безусловные объекты интерфейсов — ленивые свойства
/// шаблона экземпляра `Window` (`SetLazyDataProperty` в порядке таблицы Blink —
/// обратном `GLOBALS`); V8 ставит их раньше остальных свойств шаблона и в обратном
/// порядке вызовов — то есть в порядке `GLOBALS`; затем безусловные члены (тоже на
/// шаблоне, `shape::build`); затем то, что V8 и встраиватель ставят после создания
/// контекста. Шаги плана — то, что ставит `shape::expose` на готовый объект: группы
/// контекста и группы признаков — в каждой атрибуты и константы, объекты
/// интерфейсов, операции (Blink `interface.py`: таблицы `ExposedConstruct` между
/// константами и операциями). Объекты интерфейсов группы — в порядке таблицы Blink
/// (`idl_compiler.py` `_fill_exposed_constructs`: интерфейсы, псевдонимы, фабрики,
/// каждые по имени — обратный `GLOBALS`), группы — по первому появлению.
fn window_plan(table: &[(usize, &Group, Cond)], b: [usize; 5], inst: &[bool]) -> Result<(String, String), String> {
    let mut steps: Vec<String> = Vec::new();
    let globals = |steps: &mut Vec<String>, ctx: bool| {
        let picked: Vec<&(usize, &Group, Cond)> = table
            .iter()
            .rev()
            .filter(|e| !matches!(e.1, Group::Always) && matches!(e.1, Group::Context(_)) == ctx)
            .collect();
        for g in first_seen(picked.iter().map(|e| e.1)) {
            steps.extend(picked.iter().filter(|e| *e.1 == g).map(|e| format!("crate::shape::Step::Lazy({})", e.0)));
        }
    };
    let members = |steps: &mut Vec<String>, from: usize, to: usize| {
        steps.extend((from..to).filter(|&j| inst[j]).map(|j| format!("crate::shape::Step::Member({j})")));
    };
    let mut lazy: Vec<String> = Vec::new();
    for e in table.iter().rev().filter(|e| matches!(e.1, Group::Always)) {
        if e.2.secure {
            return Err(format!("GLOBALS[{}]: безусловный объект окна с [SecureContext]", e.0));
        }
        lazy.push(e.0.to_string());
    }
    // V8 `kMaxNumberOfDescriptors` (`objects/property-details.h`): объект шаблона с
    // большим числом свойств становится словарём, и `Genesis::TransferNamedProperties`
    // перенёс бы его аксессоры на глобальный объект как данные.
    let on_template = lazy.len() + (0..b[0]).filter(|&j| inst[j]).count();
    if on_template >= 1020 {
        return Err(format!("на шаблоне окна {on_template} свойств: предел V8 — 1020"));
    }
    members(&mut steps, b[0], b[1]);
    globals(&mut steps, true);
    members(&mut steps, b[1], b[2]);
    members(&mut steps, b[2], b[3]);
    globals(&mut steps, false);
    members(&mut steps, b[3], b[4]);
    Ok((lazy.join(", "), steps.join(", ")))
}

/// Группы в порядке первого появления.
fn first_seen<'g>(gs: impl Iterator<Item = &'g Group>) -> Vec<Group> {
    let mut out: Vec<Group> = Vec::new();
    for g in gs {
        if !out.contains(g) {
            out.push(g.clone());
        }
    }
    out
}

/// Тип `Promise<T>` (исход члена — промис).
fn is_promise(t: &Type) -> bool {
    t.name == "Promise"
}

fn clone_row(r: &Row) -> Row {
    Row {
        name: r.name.clone(),
        kind: r.kind.clone(),
        place: r.place,
        attr: r.attr,
        sig: r.sig,
        cond: r.cond,
        late: r.late,
        cross: r.cross,
    }
}

/// Имя буферного типа IDL (WebIDL §2.13.32–§2.13.34).
fn is_buffer_name(n: &str) -> bool {
    matches!(
        n,
        "ArrayBuffer"
            | "ArrayBufferView"
            | "DataView"
            | "Int8Array"
            | "Int16Array"
            | "Int32Array"
            | "Uint8Array"
            | "Uint16Array"
            | "Uint32Array"
            | "Uint8ClampedArray"
            | "BigInt64Array"
            | "BigUint64Array"
            | "Float16Array"
            | "Float32Array"
            | "Float64Array"
    )
}

/// Собственный `setlike<V>` интерфейса: `readonly` и тип значения.
fn setlike_of(i: &Iface) -> Option<(bool, Type)> {
    i.members.iter().find_map(|m| match &m.m.kind {
        MemberKind::Setlike { readonly, value } => Some((*readonly, value.clone())),
        _ => None,
    })
}

/// Член, который даёт `setlike` (WebIDL §3.7.12) и который реализация задаёт в `members`.
fn setlike_member(readonly: bool, name: &str) -> bool {
    matches!(name, "size" | "has") || (!readonly && matches!(name, "add" | "delete" | "clear"))
}
