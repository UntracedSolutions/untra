//! Отражённые атрибуты (HTML «Reflecting content attributes in IDL attributes»,
//! `[Reflect]` Blink IDL; ADR 026): чтение и запись по таблице генератора
//! (`REFLECTED`), атрибут содержимого — через хук реализации [`ContentAttributes`].
//! Правила разбора — HTML §2.3.4 (целые, неотрицательные целые, числа с плавающей точкой).
// Срезу без `reflect = true` часть функций не нужна.
#![allow(dead_code)]

use crate::conv::{self, Ctx};
use crate::shape::{S, Span};
use untra_js::{AnyGc, Fallible, Gc, Trace, Wrappable};
use untra_js_core::glue;
use untra_js_core::v8::{self, Local, PinScope as Scope, Value};

/// Хук реализации для отражённых атрибутов (`reflect = true` манифеста): атрибуты
/// содержимого получателя без пространства имён (HTML «get an attribute by namespace
/// and local name» с `null`), имя — локальное, в нижнем регистре ASCII.
pub trait ContentAttributes: Wrappable + Sized {
    /// Значение атрибута `name`; `None` — атрибута нет.
    fn content_attribute<'s>(this: Gc<'s, Self>, cx: &mut untra_js::Scope<'s, '_>, name: &'static str) -> Option<String>;
    /// DOM «set an attribute value»: создать или заменить атрибут `name`.
    fn set_content_attribute<'s>(this: Gc<'s, Self>, cx: &mut untra_js::Scope<'s, '_>, name: &'static str, value: String);
    /// DOM «remove an attribute by name»: удалить атрибут `name`, если есть.
    fn remove_content_attribute<'s>(this: Gc<'s, Self>, cx: &mut untra_js::Scope<'s, '_>, name: &'static str);
    /// HTML «encoding-parsing-and-serializing a URL» `url` относительно документа
    /// узла получателя; `None` — разбор не удался.
    fn resolve_url<'s>(this: Gc<'s, Self>, cx: &mut untra_js::Scope<'s, '_>, url: &str) -> Option<String>;
    /// HTML «reflect» `Element?` — геттер (Blink `Element::GetElementAttribute`): явно
    /// заданный элемент («explicitly set attr-element»), если он потомок одного из
    /// предков получателя с учётом теней, иначе — элемент по `id` из атрибута `name`
    /// (в дереве получателя); `None` — `null`. Значение — объект `Element`.
    fn element_attribute<'s>(this: Gc<'s, Self>, cx: &mut untra_js::Scope<'s, '_>, name: &'static str) -> Option<AnyGc<'s>>;
    /// Сеттер `Element?` (Blink `Element::SetElementAttribute`): `None` — снять явную
    /// ссылку и удалить атрибут `name`; иначе атрибут — `""`, явная ссылка — `value`
    /// (слабая; объект `Element` проверен).
    fn set_element_attribute<'s>(this: Gc<'s, Self>, cx: &mut untra_js::Scope<'s, '_>, name: &'static str, value: Option<AnyGc<'s>>);
    /// HTML «attr-associated elements» `FrozenArray<Element>?` (Blink
    /// `Element::GetAttrAssociatedElements`): явно заданные элементы, видимые из
    /// получателя, иначе элементы по `id` из атрибута `name`; `None` — `null` (нет ни
    /// явного списка, ни атрибута).
    fn element_array_attribute<'s>(this: Gc<'s, Self>, cx: &mut untra_js::Scope<'s, '_>, name: &'static str) -> Option<Vec<AnyGc<'s>>>;
    /// Сеттер `FrozenArray<Element>?` (Blink `Element::SetElementArrayAttribute`): `None` —
    /// снять явный список и удалить атрибут; иначе атрибут — `""`, явный список — `value`
    /// (слабые ссылки, повторы — один раз).
    fn set_element_array_attribute<'s>(
        this: Gc<'s, Self>,
        cx: &mut untra_js::Scope<'s, '_>,
        name: &'static str,
        value: Option<Vec<AnyGc<'s>>>,
    );
}

/// Преобразование строки IDL при записи (как у обычного атрибута того же типа).
#[derive(Clone, Copy, Debug)]
pub enum Text {
    /// `DOMString`, `USVString`.
    Plain,
    /// `[LegacyNullToEmptyString] DOMString`.
    NullEmpty,
    /// `ByteString`.
    Byte,
}

/// Вид отражённого атрибута (тип IDL и расширенные атрибуты Blink).
#[derive(Clone, Copy, Debug)]
pub enum Kind {
    /// `DOMString` (`DOMString?` — `nullable`: нет атрибута — `null`, `null` — удалить).
    Str { text: Text, nullable: bool },
    /// `[URL]`: значение, разобранное как URL относительно документа, иначе как есть.
    Url { text: Text },
    /// `[ReflectOnly=(…)]` — перечисляемый, «limited to only known values»: значения по
    /// умолчанию `[ReflectMissing]`, `[ReflectInvalid]`, `[ReflectEmpty]`.
    Enum {
        text: Text,
        nullable: bool,
        /// Ключевые слова — отрезок `NAMES`.
        keywords: Span,
        missing: Option<S>,
        invalid: Option<S>,
        empty: Option<S>,
    },
    /// `boolean`: наличие атрибута.
    Bool,
    /// `long` (`mode` — режим преобразования: `conv::INT`, `ENFORCE_RANGE`, `CLAMP`):
    /// значение по умолчанию; «limited to only non-negative numbers»; граница записи
    /// по другому атрибуту (Blink: `maxLength` не меньше `minLength`).
    Long { mode: u8, default: i32, non_negative: bool, bound: Option<Bound> },
    /// `unsigned long`: значение по умолчанию и ограничение.
    ULong { mode: u8, default: u32, limit: ULimit },
    /// `double` (`restricted` — не `unrestricted`): значение по умолчанию;
    /// `positive` — «limited to only positive numbers».
    Double { restricted: bool, default: f64, positive: bool },
    /// `Element?` (HTML «reflect» с «explicitly set attr-element»): `iface` — номер
    /// `Element` в `IFACES` (проверка значения сеттера). Читается и пишется только
    /// [`get_el`]/[`convert_el`]/[`apply_el`].
    Element { iface: u32 },
    /// `FrozenArray<Element>?` («explicitly set attr-elements», «cached attr-associated
    /// elements»): `key` — ключ массива на обёртке получателя (`I.member`), `elem` —
    /// размер элемента вектора Blink (предел длины последовательности).
    Elements { iface: u32, key: S, elem: usize },
}

/// Ограничение отражённого `unsigned long` (HTML «Reflecting content attributes»).
#[derive(Clone, Copy, Debug)]
pub enum ULimit {
    None,
    /// «limited to only positive numbers»: 0 при записи — `IndexSizeError`.
    Positive,
    /// «limited to only positive numbers with fallback»: 0 при записи — по умолчанию.
    PositiveFallback,
    /// «clamped to the range» `[min, max]`.
    Clamp(u32, u32),
}

/// Граница записи `long` «limited to only non-negative numbers» по значению другого
/// атрибута содержимого с тем же правилом (нет или ошибка — границы нет): `upper` —
/// новое значение не больше его, иначе не меньше (Blink `TextControlElement`).
#[derive(Clone, Copy, Debug)]
pub struct Bound {
    pub content: S,
    pub upper: bool,
}

/// Строка таблицы `REFLECTED`: интерфейс и атрибут IDL (тексты ошибок), имя
/// атрибута содержимого, вид. Строки — из пула генератора (`shape::S`).
#[derive(Debug)]
pub struct Reflected {
    pub iface: S,
    pub attr: S,
    pub content: S,
    pub kind: Kind,
    /// Сеттер проверяет число аргументов (как Blink: общий путь `[CEReactions,
    /// Reflect]` элемента, nullable).
    pub set_required: bool,
    /// Сеттер с `[CEReactions]`: колбэк — в области реакций (`DomTypes::ce_push`).
    pub ce: bool,
}

/// Значение геттера.
#[derive(Debug, PartialEq)]
pub enum Out {
    Null,
    Str(String),
    /// Ключевое слово перечисления (без копии в кучу).
    Static(&'static str),
    Bool(bool),
    Num(f64),
}

/// Действие сеттера над атрибутом содержимого.
#[derive(Debug, PartialEq)]
pub enum Update {
    Set(String),
    Remove,
    /// Не менять (`double` «limited to only positive numbers»: запись не больше 0).
    Keep,
    /// Записать `long`, если он в пределах [`Bound`] (проверка — по атрибутам получателя).
    Bounded(i32),
}

/// Верхняя граница `unsigned long` отражения (HTML: 2147483647).
const ULONG_MAX: u32 = 0x7FFF_FFFF;

/// Геттер по значению атрибута содержимого `value` (`None` — нет атрибута);
/// `resolve` — разбор URL относительно документа (только `[URL]`).
pub fn read(kind: &Kind, value: Option<String>, resolve: impl FnOnce(&str) -> Option<String>) -> Out {
    match *kind {
        Kind::Str { nullable, .. } => match value {
            Some(v) => Out::Str(v),
            None if nullable => Out::Null,
            None => Out::Str(String::new()),
        },
        Kind::Url { .. } => match value {
            Some(v) => Out::Str(resolve(&v).unwrap_or(v)),
            None => Out::Str(String::new()),
        },
        Kind::Enum { nullable, keywords, missing, invalid, empty, .. } => {
            let keywords = keywords.of(&crate::NAMES).iter().map(|k| k.get());
            let [missing, invalid, empty] = [missing, invalid, empty].map(|d| d.map(S::get));
            let state = enumerated(value.as_deref(), keywords, missing, invalid, empty);
            match state {
                Some(k) => Out::Static(k),
                None if nullable => Out::Null,
                None => Out::Str(String::new()),
            }
        }
        Kind::Bool => Out::Bool(value.is_some()),
        Kind::Long { default, non_negative, .. } => Out::Num(f64::from(long_value(value.as_deref(), non_negative).unwrap_or(default))),
        Kind::ULong { default, limit, .. } => {
            let v = value.as_deref();
            let x = match limit {
                // Blink `ParseHTMLClampedNonNegativeInteger`: переполнение — верхняя граница.
                ULimit::Clamp(lo, hi) => v.and_then(parse_non_negative_saturating).map(|x| {
                    let hi = u64::from(hi);
                    u32::try_from(x.min(hi)).unwrap_or(u32::MAX).max(lo)
                }),
                ULimit::None | ULimit::Positive | ULimit::PositiveFallback => v
                    .and_then(parse_non_negative)
                    .and_then(|x| u32::try_from(x).ok())
                    .filter(|x| *x <= ULONG_MAX)
                    .filter(|x| *x > 0 || matches!(limit, ULimit::None)),
            };
            Out::Num(f64::from(x.unwrap_or(default)))
        }
        Kind::Double { default, positive, .. } => {
            let x = value.as_deref().and_then(parse_float).filter(|x| !positive || *x > 0.0);
            Out::Num(x.unwrap_or(default))
        }
        // Значение — элементы, а не атрибут содержимого: [`get_el`].
        Kind::Element { .. } | Kind::Elements { .. } => Out::Null,
    }
}

/// Ключевое слово состояния перечисляемого атрибута (HTML «enumerated attributes»):
/// нет атрибута — значение по умолчанию для отсутствующего, пустая строка — для
/// пустого, ключевое слово без учёта регистра ASCII — его каноническая запись,
/// иначе — значение по умолчанию для недопустимого. `None` — нет состояния.
pub fn enumerated(
    value: Option<&str>,
    keywords: impl IntoIterator<Item = &'static str>,
    missing: Option<&'static str>,
    invalid: Option<&'static str>,
    empty: Option<&'static str>,
) -> Option<&'static str> {
    let Some(v) = value else {
        return missing;
    };
    if v.is_empty() && empty.is_some() {
        return empty;
    }
    keywords.into_iter().find(|k| k.eq_ignore_ascii_case(v)).or(invalid)
}

/// Значение `long` из атрибута содержимого: HTML «rules for parsing integers» в
/// пределах `long`; `non_negative` — отрицательное как ошибка.
fn long_value(value: Option<&str>, non_negative: bool) -> Option<i32> {
    value
        .and_then(parse_int)
        .and_then(|x| i32::try_from(x).ok())
        .filter(|x| !non_negative || *x >= 0)
}

/// `IndexSizeError` сеттера (текст — после префикса `ctx`).
fn index_size(message: String) -> untra_js::Error {
    untra_js::Error::Dom { name: "IndexSizeError", message }
}

/// Сеттер `long`: «limited to only non-negative numbers» — отрицательное
/// бросает (текст Blink `TextControlElement::setMaxLength`); с границей — проверка
/// при записи.
pub fn long_update(kind: &Kind, x: i32) -> Result<Update, untra_js::Error> {
    match *kind {
        Kind::Long { non_negative: true, .. } if x < 0 => {
            Err(index_size(format!("The value provided ({x}) is not positive or 0.")))
        }
        Kind::Long { bound: Some(_), .. } => Ok(Update::Bounded(x)),
        _ => Ok(Update::Set(x.to_string())),
    }
}

/// Сеттер `unsigned long` (Blink `SetUnsignedIntegralAttribute`): вне
/// 0..=2147483647 — значение по умолчанию; 0 у «positive» бросает (текст Blink
/// `HTMLInputElement::setSize`), у «positive with fallback» — по умолчанию.
pub fn ulong_update(kind: &Kind, x: u32) -> Result<Update, untra_js::Error> {
    let Kind::ULong { default, limit, .. } = *kind else {
        return Ok(Update::Set(x.to_string()));
    };
    let x = match limit {
        ULimit::Positive if x == 0 => {
            return Err(index_size("The value provided is 0, which is an invalid size.".to_string()));
        }
        ULimit::PositiveFallback if x == 0 => default,
        _ if x > ULONG_MAX => default,
        _ => x,
    };
    Ok(Update::Set(x.to_string()))
}

/// Проверка [`Bound`]: `other` — значение другого атрибута (`None` — нет границы).
/// Тексты — Blink `ExceptionMessages::IndexExceedsMinimumBound`/`MaximumBound`.
pub fn bound_error(attr: &str, x: i32, upper: bool, other: Option<i32>) -> Option<untra_js::Error> {
    let b = other?;
    if upper && x > b {
        Some(index_size(format!("The {attr} provided ({x}) is greater than the maximum bound ({b}).")))
    } else if !upper && x < b {
        Some(index_size(format!("The {attr} provided ({x}) is less than the minimum bound ({b}).")))
    } else {
        None
    }
}

/// HTML «rules for parsing non-negative integers» без верхнего предела: больше
/// `u64` — `u64::MAX`; `-0` — 0, иное отрицательное — ошибка.
pub fn parse_non_negative_saturating(s: &str) -> Option<u64> {
    let b = s.as_bytes();
    let mut i = b.iter().take_while(|c| is_space(**c)).count();
    let neg = match b.get(i) {
        Some(b'-') => {
            i += 1;
            true
        }
        Some(b'+') => {
            i += 1;
            false
        }
        _ => false,
    };
    let digits = &b[i.min(b.len())..];
    let digits = &digits[..digits.iter().take_while(|c| c.is_ascii_digit()).count()];
    if digits.is_empty() {
        return None;
    }
    let x = digits
        .iter()
        .try_fold(0u64, |x, c| x.checked_mul(10)?.checked_add(u64::from(c - b'0')))
        .unwrap_or(u64::MAX);
    if neg && x != 0 {
        return None;
    }
    Some(x)
}

/// HTML «ASCII whitespace».
fn is_space(b: u8) -> bool {
    matches!(b, b'\t' | b'\n' | b'\x0C' | b'\r' | b' ')
}

/// HTML «rules for parsing integers»; `None` — ошибка (в том числе вне `i64`).
pub fn parse_int(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    let mut i = b.iter().take_while(|c| is_space(**c)).count();
    let neg = match b.get(i) {
        Some(b'-') => {
            i += 1;
            true
        }
        Some(b'+') => {
            i += 1;
            false
        }
        _ => false,
    };
    let digits = b[i.min(b.len())..].iter().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 {
        return None;
    }
    let mut x: i64 = 0;
    for c in &b[i..i + digits] {
        let d = i64::from(c - b'0');
        x = x.checked_mul(10)?;
        x = if neg { x.checked_sub(d)? } else { x.checked_add(d)? };
    }
    Some(x)
}

/// HTML «rules for parsing non-negative integers».
pub fn parse_non_negative(s: &str) -> Option<i64> {
    parse_int(s).filter(|x| *x >= 0)
}

/// HTML «rules for parsing floating-point number values»; `None` — ошибка
/// (в том числе вне конечных `double`). `-0` — `0`.
pub fn parse_float(s: &str) -> Option<f64> {
    let b = s.as_bytes();
    let at = |i: usize| b.get(i).copied();
    let mut i = b.iter().take_while(|c| is_space(**c)).count();
    let mut sign = "";
    match at(i) {
        Some(b'-') => {
            sign = "-";
            i += 1;
        }
        Some(b'+') => i += 1,
        _ => {}
    }
    let digits = |from: usize| b[from.min(b.len())..].iter().take_while(|c| c.is_ascii_digit()).count();
    let int_len = digits(i);
    let leading_dot = int_len == 0 && at(i) == Some(b'.') && at(i + 1).is_some_and(|c| c.is_ascii_digit());
    if int_len == 0 && !leading_dot {
        return None;
    }
    let int = &s[i..i + int_len];
    i += int_len;
    let mut frac = "";
    if at(i) == Some(b'.') {
        let n = digits(i + 1);
        frac = &s[i + 1..i + 1 + n];
        i += 1 + n;
    }
    let mut exp = String::new();
    if matches!(at(i), Some(b'e' | b'E')) {
        let mut j = i + 1;
        let mut esign = "";
        match at(j) {
            Some(b'-') => {
                esign = "-";
                j += 1;
            }
            Some(b'+') => j += 1,
            _ => {}
        }
        let n = digits(j);
        if n > 0 {
            exp = format!("e{esign}{}", &s[j..j + n]);
        }
    }
    let int = if int.is_empty() { "0" } else { int };
    let frac = if frac.is_empty() { String::new() } else { format!(".{frac}") };
    let x: f64 = format!("{sign}{int}{frac}{exp}").parse().ok()?;
    if !x.is_finite() {
        return None;
    }
    Some(if x == 0.0 { 0.0 } else { x })
}

/// Геттер отражённого атрибута `r` у получателя `this`.
pub fn get<'s, T: ContentAttributes>(
    scope: &mut Scope<'s, '_>,
    this: Gc<'s, T>,
    r: &Reflected,
) -> Fallible<Local<'s, Value>> {
    let value = T::content_attribute(this, glue::cx(scope), r.content.get());
    let out = read(&r.kind, value, |u| T::resolve_url(this, glue::cx(scope), u));
    Ok(match out {
        Out::Null => v8::null(scope).into(),
        Out::Str(s) => conv::str_to_js(scope, &s)?,
        Out::Static(s) => conv::str_to_js(scope, s)?,
        Out::Bool(b) => v8::Boolean::new(scope, b).into(),
        Out::Num(x) => conv::num_to_js(scope, x),
    })
}

/// Значение сеттера `v` как тип IDL атрибута (WebIDL §3.2, тексты Chrome) и
/// действие над атрибутом содержимого.
pub fn convert<'s>(scope: &mut Scope<'s, '_>, v: Local<'s, Value>, ctx: &Ctx, kind: &Kind) -> Fallible<Update> {
    let text = |scope: &mut Scope<'s, '_>, t: Text| match t {
        Text::Plain => conv::string(scope, v, ctx),
        Text::NullEmpty => conv::string_null_empty(scope, v, ctx),
        Text::Byte => conv::byte_string(scope, v, ctx),
    };
    Ok(match *kind {
        Kind::Str { nullable: true, .. } | Kind::Enum { nullable: true, .. } if v.is_null_or_undefined() => Update::Remove,
        Kind::Str { text: t, .. } | Kind::Url { text: t } | Kind::Enum { text: t, .. } => Update::Set(text(scope, t)?),
        Kind::Bool => {
            if v.boolean_value(scope) {
                Update::Set(String::new())
            } else {
                Update::Remove
            }
        }
        Kind::Long { mode, .. } => long_update(kind, conv::int::<i32>(scope, v, ctx, mode)?).map_err(|e| ctx.wrap(e))?,
        Kind::ULong { mode, .. } => ulong_update(kind, conv::int::<u32>(scope, v, ctx, mode)?).map_err(|e| ctx.wrap(e))?,
        Kind::Double { restricted, positive, .. } => {
            // HTML: «the best representation of the number as a floating-point number» —
            // `Number::toString` (ECMAScript); «limited to only positive numbers» —
            // не больше 0 не меняет атрибут (Blink `HTMLProgressElement::setMax`).
            let x = conv::double(scope, v, ctx, restricted)?;
            if positive && x <= 0.0 {
                return Ok(Update::Keep);
            }
            let s = v8::Number::new(scope, x).to_string(scope).ok_or(untra_js::Error::Thrown)?;
            Update::Set(s.to_rust_string_lossy(scope))
        }
        // Значение — элементы: [`convert_el`].
        Kind::Element { .. } | Kind::Elements { .. } => Update::Keep,
    })
}

/// Запись: действие сеттера над атрибутом содержимого получателя.
pub fn apply<'s, T: ContentAttributes>(
    scope: &mut Scope<'s, '_>,
    this: Gc<'s, T>,
    r: &Reflected,
    u: Update,
    ctx: &Ctx,
) -> Fallible<()> {
    let content = r.content.get();
    match u {
        Update::Set(s) => T::set_content_attribute(this, glue::cx(scope), content, s),
        Update::Remove => T::remove_content_attribute(this, glue::cx(scope), content),
        Update::Keep => {}
        Update::Bounded(x) => {
            if let Kind::Long { bound: Some(b), .. } = r.kind {
                let other = T::content_attribute(this, glue::cx(scope), b.content.get());
                if let Some(e) = bound_error(r.attr.get(), x, b.upper, long_value(other.as_deref(), true)) {
                    return Err(ctx.wrap(e));
                }
            }
            T::set_content_attribute(this, glue::cx(scope), content, x.to_string());
        }
    }
    Ok(())
}

/// Значение сеттера интерфейса с отражёнными элементами ([`convert_el`]).
pub enum Set<'s> {
    Attr(Update),
    Element(Option<AnyGc<'s>>),
    Elements(Option<Vec<AnyGc<'s>>>),
}

/// Объект `Element` (тип Rust `E` — `D::Element`) из значения хука; чужой тип —
/// ошибка реализации: `Error::internal` (в отладочной сборке — ещё `debug_assert`).
fn element<'s, E: Trace + Wrappable + 'static>(a: AnyGc<'s>) -> Fallible<Gc<'s, E>> {
    a.downcast::<E>().ok_or_else(|| {
        let m = format!("Element: object {} does not implement the interface", a.type_name());
        debug_assert!(false, "{m}");
        untra_js::Error::internal(&m)
    })
}

/// Геттер интерфейса с отражёнными элементами (`E` — `D::Element`, `recv` —
/// обёртка получателя): `Element?` — элемент хука или `null`; `FrozenArray<Element>?`
/// (HTML «reflect», шаги геттера; Blink `Element::GetElementArrayAttribute`): нет
/// списка — `null` и кэш снят; содержимое равно запомненному массиву — он же, иначе
/// новый замороженный массив, он и запоминается. Прочие виды — [`get`].
pub fn get_el<'s, T: ContentAttributes, E: Trace + Wrappable + 'static>(
    scope: &mut Scope<'s, '_>,
    this: Gc<'s, T>,
    r: &Reflected,
    recv: Local<'s, v8::Object>,
) -> Fallible<Local<'s, Value>> {
    match r.kind {
        Kind::Element { .. } => match T::element_attribute(this, glue::cx(scope), r.content.get()) {
            Some(a) => conv::wrap_to_js_in(scope, element::<E>(a)?, recv),
            None => Ok(v8::null(scope).into()),
        },
        Kind::Elements { key, .. } => {
            let key = key.get();
            let Some(list) = T::element_array_attribute(this, glue::cx(scope), r.content.get()) else {
                let undefined = v8::undefined(scope).into();
                conv::keep(scope, recv, key, undefined);
                return Ok(v8::null(scope).into());
            };
            let mut items = Vec::with_capacity(list.len());
            for a in list {
                items.push(conv::wrap_to_js_in(scope, element::<E>(a)?, recv)?);
            }
            // Запомненный массив — свой замороженный: чтение элементов кода страницы не исполняет.
            if let Some(c) = conv::kept(scope, recv, key)
                && let Ok(arr) = Local::<v8::Array>::try_from(c)
                && arr.length() as usize == items.len()
            {
                let mut same = true;
                for (i, x) in (0u32..).zip(&items) {
                    if !arr.get_index(scope, i).is_some_and(|y| y.strict_equals(*x)) {
                        same = false;
                        break;
                    }
                }
                if same {
                    return Ok(c);
                }
            }
            let a = conv::frozen_array(scope, &items)?;
            Ok(conv::keep(scope, recv, key, a))
        }
        _ => get(scope, this, r),
    }
}

/// Значение сеттера интерфейса с отражёнными элементами (WebIDL: `Element?`,
/// `FrozenArray<Element>?`; `null`/`undefined` — `None`; тексты Chrome: не элемент —
/// `Failed to convert value to 'Element'.`). Прочие виды — [`convert`].
pub fn convert_el<'s, E: Trace + Wrappable + 'static>(
    scope: &mut Scope<'s, '_>,
    v: Local<'s, Value>,
    ctx: &Ctx,
    kind: &Kind,
) -> Fallible<Set<'s>> {
    Ok(match *kind {
        Kind::Element { .. } | Kind::Elements { .. } if v.is_null_or_undefined() => match *kind {
            Kind::Element { .. } => Set::Element(None),
            _ => Set::Elements(None),
        },
        Kind::Element { iface } => Set::Element(Some(conv::interface::<E>(scope, v, ctx, 0, iface)?.into())),
        Kind::Elements { iface, elem, .. } => Set::Elements(Some(conv::sequence(scope, v, ctx, elem, |scope, x| {
            let a: AnyGc<'_> = conv::interface::<E>(scope, x, ctx, conv::ELEMENT, iface)?.into();
            Ok(a)
        })?)),
        _ => Set::Attr(convert(scope, v, ctx, kind)?),
    })
}

/// Запись значения [`convert_el`].
pub fn apply_el<'s, T: ContentAttributes>(
    scope: &mut Scope<'s, '_>,
    this: Gc<'s, T>,
    r: &Reflected,
    v: Set<'s>,
    ctx: &Ctx,
) -> Fallible<()> {
    match v {
        Set::Attr(u) => return apply(scope, this, r, u, ctx),
        Set::Element(e) => T::set_element_attribute(this, glue::cx(scope), r.content.get(), e),
        Set::Elements(l) => T::set_element_array_attribute(this, glue::cx(scope), r.content.get(), l),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integers() {
        for (s, want) in [
            ("12abc", Some(12)),
            ("  -5", Some(-5)),
            ("+7", Some(7)),
            ("\t\n\x0C\r 3", Some(3)),
            ("x", None),
            ("", None),
            ("-", None),
            ("+-1", None),
            ("0x10", Some(0)),
            ("1e3", Some(1)),
            (" -0", Some(0)),
            ("\u{A0}1", None),
            ("99999999999999999999", None),
        ] {
            assert_eq!(parse_int(s), want, "{s:?}");
        }
        assert_eq!(parse_non_negative("-1"), None);
        assert_eq!(parse_non_negative("-0"), Some(0));
    }

    #[test]
    fn floats() {
        for (s, want) in [
            ("1.5", Some(1.5)),
            (" -2.5e1x", Some(-25.0)),
            (".5", Some(0.5)),
            ("+.5", Some(0.5)),
            ("1.", Some(1.0)),
            ("1.e2", Some(100.0)),
            ("1e", Some(1.0)),
            ("1e+", Some(1.0)),
            ("2E-1", Some(0.2)),
            (".", None),
            (".e1", None),
            ("x", None),
            ("-0", Some(0.0)),
            ("1e400", None),
            ("1e-400", Some(0.0)),
        ] {
            assert_eq!(parse_float(s), want, "{s:?}");
        }
        assert!(parse_float("-0").is_some_and(f64::is_sign_positive));
    }

    #[test]
    fn enumerated_states() {
        const K: &[&str] = &["anonymous", "use-credentials"];
        let e = |v| enumerated(v, K.iter().copied(), None, Some("anonymous"), Some("anonymous"));
        assert_eq!(e(None), None);
        assert_eq!(e(Some("")), Some("anonymous"));
        assert_eq!(e(Some("USE-Credentials")), Some("use-credentials"));
        assert_eq!(e(Some("x")), Some("anonymous"));
        // Регистр — только ASCII: `K` (U+212A) не равен `k`.
        assert_eq!(enumerated(Some("\u{212A}"), ["k"], None, None, None), None);
        // `""` — ключевое слово, пустого значения по умолчанию нет.
        assert_eq!(enumerated(Some(""), ["", "origin"], Some(""), Some(""), None), Some(""));
    }

    #[test]
    fn numbers_read_and_write() {
        const LONG: Kind = Kind::Long { mode: 0, default: 0, non_negative: false, bound: None };
        const ULONG: Kind = Kind::ULong { mode: 0, default: 0, limit: ULimit::None };
        let r = |k: Kind, v: &str| read(&k, Some(v.to_string()), |_| None);
        assert_eq!(r(LONG, "99999999999"), Out::Num(0.0));
        assert_eq!(r(LONG, "-2147483648"), Out::Num(-2_147_483_648.0));
        assert_eq!(r(ULONG, "2147483648"), Out::Num(0.0));
        assert_eq!(r(ULONG, "-3"), Out::Num(0.0));
        assert_eq!(r(ULONG, "2147483647"), Out::Num(2_147_483_647.0));
        assert_eq!(read(&LONG, None, |_| None), Out::Num(0.0));
        assert_eq!(ulong_update(&ULONG, u32::MAX).ok(), Some(Update::Set("0".into())));
        assert_eq!(ulong_update(&ULONG, ULONG_MAX).ok(), Some(Update::Set("2147483647".into())));
        assert_eq!(long_update(&LONG, -1).ok(), Some(Update::Set("-1".into())));
    }

    #[test]
    fn limits_and_defaults() {
        let r = |k: Kind, v: Option<&str>| read(&k, v.map(String::from), |_| None);
        // `col.span`: 1..=1000, по умолчанию 1; переполнение — верхняя граница.
        let span = Kind::ULong { mode: 0, default: 1, limit: ULimit::Clamp(1, 1000) };
        for (v, want) in [(None, 1.0), (Some("0"), 1.0), (Some("-0"), 1.0), (Some("-1"), 1.0), (Some("5"), 5.0), (Some("1001"), 1000.0)] {
            assert_eq!(r(span, v), Out::Num(want), "{v:?}");
        }
        assert_eq!(r(span, Some("99999999999999999999999")), Out::Num(1000.0));
        assert_eq!(ulong_update(&span, 0).ok(), Some(Update::Set("0".into())));
        assert_eq!(ulong_update(&span, 2_147_483_648).ok(), Some(Update::Set("1".into())));
        // `textarea.cols`: «positive with fallback», по умолчанию 20.
        let cols = Kind::ULong { mode: 0, default: 20, limit: ULimit::PositiveFallback };
        assert_eq!(r(cols, Some("0")), Out::Num(20.0));
        assert_eq!(r(cols, Some("2147483648")), Out::Num(20.0));
        assert_eq!(r(cols, Some("7")), Out::Num(7.0));
        assert_eq!(ulong_update(&cols, 0).ok(), Some(Update::Set("20".into())));
        // `input.size`: «positive», 0 бросает.
        let size = Kind::ULong { mode: 0, default: 20, limit: ULimit::Positive };
        assert!(ulong_update(&size, 0).is_err());
        assert_eq!(ulong_update(&size, 3).ok(), Some(Update::Set("3".into())));
        // `canvas.width`: по умолчанию 300, 0 допустим.
        let width = Kind::ULong { mode: 0, default: 300, limit: ULimit::None };
        assert_eq!(r(width, Some("0")), Out::Num(0.0));
        assert_eq!(r(width, Some("x")), Out::Num(300.0));
        // `maxLength`: «non-negative», по умолчанию −1; граница по `minlength`.
        let max_len = Kind::Long { mode: 0, default: -1, non_negative: true, bound: None };
        assert_eq!(r(max_len, Some("-5")), Out::Num(-1.0));
        assert_eq!(r(max_len, Some("5")), Out::Num(5.0));
        assert!(long_update(&max_len, -1).is_err());
        assert!(bound_error("maxLength", 3, false, Some(5)).is_some());
        assert!(bound_error("maxLength", 5, false, Some(5)).is_none());
        assert!(bound_error("minLength", 6, true, Some(5)).is_some());
        assert!(bound_error("minLength", 6, true, None).is_none());
        // `progress.max`: «positive», по умолчанию 1.
        let max = Kind::Double { restricted: true, default: 1.0, positive: true };
        assert_eq!(r(max, Some("0")), Out::Num(1.0));
        assert_eq!(r(max, Some("-2")), Out::Num(1.0));
        assert_eq!(r(max, Some("2.5")), Out::Num(2.5));
        assert_eq!(parse_non_negative_saturating("+7x"), Some(7));
        assert_eq!(parse_non_negative_saturating("-00"), Some(0));
        assert_eq!(parse_non_negative_saturating("-"), None);
    }
}
