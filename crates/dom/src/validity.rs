//! Проверка ограничений (HTML «constraint validation»): `ValidityState`, `willValidate`,
//! `validity`, `validationMessage`, `checkValidity`, `reportValidity`, `setCustomValidity`.
//! Флаги считаются при чтении по текущему состоянию элемента. Сообщения — Chrome 157 на
//! языке профиля (ru или en).

use crate::Dom;
use crate::forms::{self, attr_f64, candidate, input_type, input_value, parse_float, sanitize, state, update};
use crate::node::Node;
use untra_bindings::{ValidityStateFlags, ValidityStateMethods};
use untra_js::{Gc, Member, Scope, Trace, Wrappable, WrapperSlot};

/// `ValidityState` элемента формы (живой: читает флаги из элемента).
#[derive(Trace)]
pub struct ValidityState {
    wrapper: WrapperSlot,
    owner: Member<Node>,
}

impl Wrappable for ValidityState {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "ValidityState"
    }
}

impl ValidityState {
    pub(crate) fn of<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Gc<'s, ValidityState> {
        let rare = el.ensure_rare(cx);
        if let Some(v) = rare.validity.get(cx) {
            return v;
        }
        let v = Gc::new(cx, ValidityState { wrapper: WrapperSlot::new(), owner: Member::empty() });
        v.owner.set(cx, Some(el));
        rare.validity.set(cx, Some(v));
        v
    }

    fn flags<'s>(&self, cx: &mut Scope<'s, '_>) -> Flags {
        self.owner.get(cx).map(|el| flags(cx, el)).unwrap_or_default()
    }
}

/// Нарушения ограничений элемента. `tooLong`, `tooShort`, `badInput` бывают только от
/// ввода пользователя (из скрипта в Chrome всегда `false`), `patternMismatch` требует
/// регулярных выражений JS — здесь `false` (SPEC).
#[derive(Default, Clone, Copy)]
pub(crate) struct Flags {
    missing: bool,
    type_mismatch: bool,
    under: bool,
    over: bool,
    step: bool,
    custom: bool,
    /// Только из `ElementInternals.setValidity`.
    pattern: bool,
    long: bool,
    short: bool,
    bad: bool,
}

impl Flags {
    pub(crate) fn any(self) -> bool {
        self.missing
            || self.type_mismatch
            || self.under
            || self.over
            || self.step
            || self.custom
            || self.pattern
            || self.long
            || self.short
            || self.bad
    }

    pub(crate) fn from_dict(d: &ValidityStateFlags) -> Flags {
        Flags {
            missing: d.value_missing,
            type_mismatch: d.type_mismatch,
            under: d.range_underflow,
            over: d.range_overflow,
            step: d.step_mismatch,
            custom: d.custom_error,
            pattern: d.pattern_mismatch,
            long: d.too_long,
            short: d.too_short,
            bad: d.bad_input,
        }
    }
}

macro_rules! flag_getter {
    ($($name:ident => $e:expr),* $(,)?) => {
        impl ValidityStateMethods<Dom> for ValidityState {
            $(fn $name<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
                let f = this.flags(cx);
                let g: fn(Flags) -> bool = $e;
                g(f)
            })*
            fn valid<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
                !this.flags(cx).any()
            }
        }
    };
}

flag_getter! {
    value_missing => |f| f.missing,
    type_mismatch => |f| f.type_mismatch,
    pattern_mismatch => |f| f.pattern,
    too_long => |f| f.long,
    too_short => |f| f.short,
    range_underflow => |f| f.under,
    range_overflow => |f| f.over,
    step_mismatch => |f| f.step,
    bad_input => |f| f.bad,
    custom_error => |f| f.custom,
}

fn is_email(s: &str) -> bool {
    let Some((local, domain)) = s.split_once('@') else { return false };
    let ok_local = !local.is_empty()
        && local.bytes().all(|b| b.is_ascii_alphanumeric() || b".!#$%&'*+/=?^_`{|}~-".contains(&b));
    ok_local
        && !domain.is_empty()
        && domain.split('.').all(|l| {
            let b = l.as_bytes();
            !b.is_empty()
                && b.len() <= 63
                && b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'-')
                && b[0] != b'-'
                && b[b.len() - 1] != b'-'
        })
}

fn type_mismatch<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, ty: &str, v: &str) -> bool {
    match ty {
        "email" => {
            if el.attribute(cx, "multiple").is_some() {
                v.split(',').any(|p| !is_email(p.trim_matches(|c| matches!(c, '\t' | '\n' | '\x0c' | '\r' | ' '))))
            } else {
                !is_email(v)
            }
        }
        "url" => !untra_url::Url::parse(v).is_valid(),
        _ => false,
    }
}

fn temporal(ty: &str) -> bool {
    matches!(ty, "date" | "month" | "week" | "time" | "datetime-local")
}

/// Допустимое значение границы `min`/`max` для временных типов.
fn limit<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, ty: &str, name: &str) -> Option<String> {
    let a = el.attribute(cx, name)?;
    (sanitize(cx, el, ty, a.clone()) == a).then_some(a)
}


/// Дни с 1970-01-01 для даты гражданского календаря (Хиннант).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn time_ms(s: &str) -> Option<i64> {
    let mut p = s.splitn(3, ':');
    let h: i64 = p.next()?.parse().ok()?;
    let m: i64 = p.next()?.parse().ok()?;
    let mut ms = (h * 60 + m) * 60_000;
    if let Some(sec) = p.next() {
        let (w, f) = sec.split_once('.').unwrap_or((sec, ""));
        ms += w.parse::<i64>().ok()? * 1000 + format!("{f:0<3}").parse::<i64>().ok()?;
    }
    Some(ms)
}

/// Числовое значение временного типа (мс; для `month` — месяцы): строки с годом длиннее
/// четырёх цифр и время с секундами сравниваются по значению, не по записи.
fn temporal_key(ty: &str, s: &str) -> Option<i64> {
    let ymd = |d: &str| -> Option<i64> {
        let mut p = d.rsplitn(3, '-');
        let day: i64 = p.next()?.parse().ok()?;
        let mon: i64 = p.next()?.parse().ok()?;
        let year: i64 = p.next()?.parse().ok()?;
        Some(days_from_civil(year, mon, day))
    };
    match ty {
        "time" => time_ms(s),
        "date" => ymd(s)?.checked_mul(86_400_000),
        "datetime-local" => {
            let (d, t) = s.split_once('T')?;
            ymd(d)?.checked_mul(86_400_000)?.checked_add(time_ms(t)?)
        }
        "month" => {
            let (y, m) = s.rsplit_once('-')?;
            Some((y.parse::<i64>().ok()? - 1970) * 12 + m.parse::<i64>().ok()? - 1)
        }
        "week" => {
            let (y, w) = s.split_once("-W")?;
            let (y, w): (i64, i64) = (y.parse().ok()?, w.parse().ok()?);
            let jan4 = days_from_civil(y, 1, 4);
            // 1970-01-01 — четверг: номер дня недели с понедельником = 0.
            let monday = jan4 - (jan4 + 3).rem_euclid(7);
            (monday + (w - 1) * 7).checked_mul(86_400_000)
        }
        _ => None,
    }
}

/// Нарушение границ временного типа: `(меньше min, больше max)`; у `time` с `min > max`
/// диапазон обратный — вне `[max, min]` оба флага.
fn temporal_range(ty: &str, v: &str, min: Option<&str>, max: Option<&str>) -> (bool, bool) {
    let k = |s: &str| temporal_key(ty, s);
    let (Some(x), lo, hi) = (k(v), min.and_then(k), max.and_then(k)) else { return (false, false) };
    if ty == "time"
        && let (Some(a), Some(b)) = (lo, hi)
        && a > b
    {
        let out = x < a && x > b;
        return (out, out);
    }
    (lo.is_some_and(|m| x < m), hi.is_some_and(|m| x > m))
}

/// Шаг числа: `None` — `step=any`.
fn step_of<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<f64> {
    if el.attribute(cx, "step").is_some_and(|s| s.eq_ignore_ascii_case("any")) {
        return None;
    }
    Some(attr_f64(cx, el, "step").filter(|s| *s > 0.0).unwrap_or(1.0))
}


/// Десятичное число (`coef * 10^exp`) для расчётов шага: Blink считает в `Decimal`, а не в `f64`.
/// Порядок разобранного числа ограничен ([`Dec::parse`]): `|exp|` не больше ~1100, поэтому
/// разности порядков в `i32` не переполняются.
#[derive(Clone, Copy)]
struct Dec {
    coef: i128,
    exp: i32,
}

impl Dec {
    /// Разбор допустимого числа с плавающей точкой HTML (знак, цифры, точка, порядок), как
    /// Blink `ParseToDecimalForNumberType`: больше `f64::MAX` по модулю — не число; порядок
    /// ниже `Decimal` (−1023 у коэффициента из 18 цифр) — ноль.
    fn parse(s: &str) -> Option<Dec> {
        let s = s.trim_matches(|c| matches!(c, '\t' | '\n' | '\x0c' | '\r' | ' '));
        let (neg, rest) = match s.strip_prefix('-') {
            Some(r) => (true, r),
            None => (false, s),
        };
        let (mant, e) = match rest.find(['e', 'E']) {
            Some(i) => (&rest[..i], Self::exponent(&rest[i + 1..])?),
            None => (rest, 0),
        };
        let (int, frac) = mant.split_once('.').unwrap_or((mant, ""));
        if int.is_empty() && frac.is_empty() || !int.bytes().chain(frac.bytes()).all(|b| b.is_ascii_digit()) {
            return None;
        }
        let digits = format!("{int}{frac}");
        let digits = digits.trim_start_matches('0');
        if digits.len() > 30 {
            return None;
        }
        if digits.is_empty() {
            return Some(Dec { coef: 0, exp: 0 });
        }
        let coef: i128 = digits.parse().ok()?;
        let n = i64::try_from(digits.len()).ok()?;
        let exp = e - i64::try_from(frac.len()).ok()?;
        // Положение точки после первой цифры: `f64::MAX` = 1.7976931348623157e308.
        let point = n + exp;
        if point > 309 || point == 309 && format!("{digits:0<30}") > format!("{:0<30}", "17976931348623157") {
            return None;
        }
        // Blink оставляет 18 цифр коэффициента; меньший порядок — ноль.
        if exp + (n - 18).max(0) < -1023 {
            return Some(Dec { coef: 0, exp: 0 });
        }
        Some(Dec { coef: if neg { -coef } else { coef }, exp: i32::try_from(exp).ok()? })
    }

    /// Порядок записи (`[+-]цифры`), насыщенный за пределами `Decimal` (как Blink
    /// `Decimal::FromString`: дальше значение — бесконечность или ноль).
    fn exponent(s: &str) -> Option<i64> {
        let (neg, d) = match s.as_bytes().first() {
            Some(b'-') => (true, &s[1..]),
            Some(b'+') => (false, &s[1..]),
            _ => (false, s),
        };
        if d.is_empty() || !d.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let v = d.bytes().fold(0i64, |v, b| (v * 10 + i64::from(b - b'0')).min(100_000));
        Some(if neg { -v } else { v })
    }

    /// Целые коэффициенты на общем порядке; `None` — если выходят за разумный размер.
    fn align(a: Dec, b: Dec) -> Option<(i128, i128, i32)> {
        let e = a.exp.min(b.exp);
        let up = |d: Dec| 10i128.checked_pow(u32::try_from(d.exp - e).ok().filter(|k| *k <= 30)?)?.checked_mul(d.coef);
        Some((up(a)?, up(b)?, e))
    }

    fn sub(self, o: Dec) -> Option<Dec> {
        let (a, b, exp) = Dec::align(self, o)?;
        Some(Dec { coef: a.checked_sub(b)?, exp })
    }

    fn add(self, o: Dec) -> Option<Dec> {
        let (a, b, exp) = Dec::align(self, o)?;
        Some(Dec { coef: a.checked_add(b)?, exp })
    }

    fn mul_int(self, k: i128) -> Option<Dec> {
        Some(Dec { coef: self.coef.checked_mul(k)?, exp: self.exp })
    }

    fn cmp(self, o: Dec) -> Option<std::cmp::Ordering> {
        let (a, b, _) = Dec::align(self, o)?;
        Some(a.cmp(&b))
    }

    /// Запись без хвостовых нулей и порядка (`0.3`).
    fn show(self) -> String {
        let (mut c, mut e) = (self.coef, self.exp);
        while c != 0 && c % 10 == 0 {
            c /= 10;
            e += 1;
        }
        if c == 0 {
            return "0".into();
        }
        let neg = c < 0;
        let d = c.unsigned_abs().to_string();
        // Как `Decimal::ToString`: положение точки, далеко за точностью (18 цифр) или правее
        // шести нулей после точки — научная запись.
        let point = d.len() as i32 + e;
        let body = if point > 18 || point <= -6 {
            let rest = if d.len() > 1 { format!(".{}", &d[1..]) } else { String::new() };
            let x = point - 1;
            format!("{}{rest}e{}{}", &d[..1], if x < 0 { "-" } else { "+" }, x.abs())
        } else if e >= 0 {
            format!("{d}{}", "0".repeat(e as usize))
        } else if point > 0 {
            let k = (-e) as usize;
            format!("{}.{}", &d[..d.len() - k], &d[d.len() - k..])
        } else {
            format!("0.{}{d}", "0".repeat((-point) as usize))
        };
        if neg { format!("-{body}") } else { body }
    }
}

/// Параметры шага числа: значение, шаг и основание в десятичной записи.
fn step_decimals<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, v: &str) -> Option<(Dec, Dec, Dec)> {
    step_of(cx, el)?;
    let step = el
        .attribute(cx, "step")
        .and_then(|a| Dec::parse(&a))
        .filter(|d| d.coef > 0)
        .unwrap_or(Dec { coef: 1, exp: 0 });
    let base = el
        .attribute(cx, "min")
        .and_then(|a| Dec::parse(&a))
        .or_else(|| el.attribute(cx, "value").and_then(|a| Dec::parse(&a)))
        .unwrap_or(Dec { coef: 0, exp: 0 });
    Some((Dec::parse(v)?, step, base))
}

/// Blink `StepRange::StepMismatch`: остаток от шага допускает ошибку `шаг / 2^24`.
fn step_mismatch(x: Dec, step: Dec, base: Dec) -> bool {
    let Some(diff) = x.sub(base) else { return false };
    let Some((v, st, _)) = Dec::align(Dec { coef: diff.coef.abs(), exp: diff.exp }, step) else { return false };
    if st <= 0 {
        return false;
    }
    if st.checked_mul(1 << 53).is_some_and(|m| v > m) {
        return false;
    }
    let r = v % st;
    let (Some(lo), Some(hi)) = (r.checked_mul(1 << 24), st.checked_mul((1 << 24) - 1)) else { return false };
    lo > st && lo < hi
}

/// Ближайшие допустимые значения для числа `v` (меньшее, большее) в границах.
fn step_neighbours<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, v: &str) -> (Option<Dec>, Option<Dec>) {
    let Some((x, step, base)) = step_decimals(cx, el, v) else { return (None, None) };
    let Some(diff) = x.sub(base) else { return (None, None) };
    let Some((dv, st, e)) = Dec::align(diff, step) else { return (None, None) };
    let q = dv.div_euclid(st);
    let unit = Dec { coef: st, exp: e };
    let Some(lo) = unit.mul_int(q).and_then(|d| d.add(base)) else { return (None, None) };
    let Some(hi) = lo.add(step) else { return (None, None) };
    let min = el.attribute(cx, "min").and_then(|a| Dec::parse(&a));
    let max = el.attribute(cx, "max").and_then(|a| Dec::parse(&a));
    let ok_lo = min.is_none_or(|m| lo.cmp(m).is_some_and(|o| o.is_ge()));
    let ok_hi = max.is_none_or(|m| hi.cmp(m).is_some_and(|o| o.is_le()));
    (ok_lo.then_some(lo), ok_hi.then_some(hi))
}

pub(crate) fn flags<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Flags {
    if crate::custom_elements::internals_form_associated(cx, el) {
        return crate::custom_elements::internals_of(cx, el).map(|i| i.flags(cx)).unwrap_or_default();
    }
    let mut f = Flags { custom: !state(cx, el).custom.is_empty(), ..Flags::default() };
    if !candidate(cx, el) {
        return f;
    }
    f.missing = forms::value_missing(cx, el);
    if !el.is_html_element("input") {
        return f;
    }
    let ty = input_type(cx, el);
    let v = input_value(cx, el);
    if v.is_empty() {
        return f;
    }
    f.type_mismatch = type_mismatch(cx, el, ty, &v);
    if ty == "number" {
        if let Some(x) = parse_float(&v) {
            f.under = attr_f64(cx, el, "min").is_some_and(|m| x < m);
            f.over = attr_f64(cx, el, "max").is_some_and(|m| x > m);
            if let Some((d, step, base)) = step_decimals(cx, el, &v) {
                f.step = step_mismatch(d, step, base);
            }
        }
    } else if temporal(ty) {
        let (lo, hi) = (limit(cx, el, ty, "min"), limit(cx, el, ty, "max"));
        (f.under, f.over) = temporal_range(ty, &v, lo.as_deref(), hi.as_deref());
    }
    f
}

pub(crate) fn will_validate<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    candidate(cx, el)
}

/// HTML «check validity»: `invalid` у недопустимого кандидата; `true` — допустим.
pub(crate) fn check_validity<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    if !candidate(cx, el) || !flags(cx, el).any() {
        return true;
    }
    forms::fire_invalid(cx, el);
    false
}

/// Кому достанется фокус при показе проверки (Blink `ValidationAnchorOrHostIsFocusable`,
/// `ShowValidationMessage`): `anchor` из `setValidity`, иначе сам элемент; хозяин с
/// `delegatesFocus` годится, если фокусируема его область — туда его переведёт `focus_as`.
pub(crate) fn shown_at<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let anchor = crate::custom_elements::internals_of(cx, el).and_then(|i| i.anchor(cx)).unwrap_or(el);
    if crate::focus::focusable(cx, anchor) {
        return Some(anchor);
    }
    let area = crate::focus::focusable_area(cx, el);
    let host = crate::focus::focusable(cx, el) || area.is_some_and(|a| crate::focus::focusable(cx, a));
    host.then_some(el)
}

/// «Report validity»: как `checkValidity`, неотменённое событие — фокус на элемент.
pub(crate) fn report_validity<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    if !candidate(cx, el) || !flags(cx, el).any() {
        return true;
    }
    if forms::fire_invalid(cx, el)
        && let Some(target) = shown_at(cx, el)
    {
        crate::focus::focus_as(cx, target, crate::user_state::FocusType::Script);
    }
    false
}

pub(crate) fn set_custom_validity<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, error: String) {
    update(cx, el, |s| s.custom = error);
}

fn ru<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    let Some(doc) = crate::node::doc_of(cx, el) else { return false };
    crate::node::window_of(cx, doc).is_some_and(|w| w.lang_is_ru())
}

fn num(v: f64, ru: bool) -> String {
    num_str(&format!("{v}"), ru)
}

fn num_str(s: &str, ru: bool) -> String {
    if ru { s.replace('.', ",") } else { s.to_string() }
}

/// Значение границы для сообщения (ru: как в Chrome; en — запись значения как есть).
fn shown(ty: &str, v: &str, ru: bool) -> String {
    const MONTHS: [&str; 12] = [
        "январь", "февраль", "март", "апрель", "май", "июнь", "июль", "август", "сентябрь", "октябрь", "ноябрь", "декабрь",
    ];
    let date = |d: &str| {
        let p: Vec<&str> = d.rsplitn(3, '-').collect();
        if p.len() == 3 { format!("{}.{}.{}", p[0], p[1], p[2]) } else { d.to_string() }
    };
    if !ru {
        return v.to_string();
    }
    match ty {
        "date" => date(v),
        "datetime-local" => match v.split_once('T') {
            Some((d, t)) => format!("{}, {t}", date(d)),
            None => v.to_string(),
        },
        "month" => match v.rsplit_once('-').and_then(|(y, m)| Some((y, m.parse::<usize>().ok()?))) {
            Some((y, m)) if (1..=12).contains(&m) => format!("{} {y}\u{202f}г.", MONTHS[m - 1]),
            _ => v.to_string(),
        },
        "week" => match v.split_once("-W") {
            Some((y, w)) => format!("Неделя {w}, {y}"),
            None => v.to_string(),
        },
        _ => v.to_string(),
    }
}

fn missing_message<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, ru: bool) -> &'static str {
    let kind = if el.is_html_element("select") {
        "select"
    } else if el.is_html_element("input") {
        input_type(cx, el)
    } else {
        "text"
    };
    match (kind, ru) {
        ("checkbox", true) => "Чтобы продолжить, установите этот флажок.",
        ("checkbox", false) => "Please check this box if you want to proceed.",
        ("radio", true) => "Выберите один из вариантов.",
        ("radio", false) => "Please select one of these options.",
        ("file", true) => "Выберите файл.",
        ("file", false) => "Please select a file.",
        ("select", true) => "Выберите один из пунктов списка.",
        ("select", false) => "Please select an item in the list.",
        (_, true) => "Заполните это поле.",
        (_, false) => "Please fill out this field.",
    }
}

fn mismatch_message<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, ty: &str, v: &str, ru: bool) -> String {
    if ty == "url" {
        return if ru { "Введите URL." } else { "Please enter a URL." }.into();
    }
    // email: первый неверный адрес.
    let multiple = el.attribute(cx, "multiple").is_some();
    let bad = if multiple {
        v.split(',').map(|p| p.trim_matches(|c| matches!(c, '\t' | '\n' | '\x0c' | '\r' | ' '))).find(|p| !is_email(p)).unwrap_or(v)
    } else {
        v
    };
    let generic = |list: bool| {
        match (ru, list) {
            (true, false) => "Введите адрес электронной почты.",
            (true, true) => "Введите адреса электронной почты через запятую.",
            (false, false) => "Please enter an email address.",
            (false, true) => "Please enter a list of email addresses separated by commas.",
        }
        .to_string()
    };
    if bad.is_empty() {
        return generic(false);
    }
    let Some((local, domain)) = bad.split_once('@') else {
        return if ru {
            format!("Адрес электронной почты должен содержать символ \"@\". В адресе \"{bad}\" отсутствует символ \"@\".")
        } else {
            format!("Please include an '@' in the email address. '{bad}' is missing an '@'.")
        };
    };
    if local.is_empty() {
        return if ru {
            format!("Введите часть адреса до символа \"@\". Адрес \"{bad}\" неполный.")
        } else {
            format!("Please enter a part followed by '@'. '{bad}' is incomplete.")
        };
    }
    if domain.is_empty() {
        return if ru {
            format!("Введите часть адреса после символа \"@\". Адрес \"{bad}\" неполный.")
        } else {
            format!("Please enter a part following '@'. '{bad}' is incomplete.")
        };
    }
    if let Some(c) = local.chars().find(|c| !c.is_ascii_alphanumeric() && !".!#$%&'*+/=?^_`{|}~-".contains(*c)) {
        return if ru {
            format!("Часть адреса до символа \"@\" не должна содержать символ \"{c}\".")
        } else {
            format!("A part followed by '@' should not contain the symbol '{c}'.")
        };
    }
    if let Some(c) = domain.chars().find(|c| !c.is_ascii_alphanumeric() && !"-.".contains(*c)) {
        return if ru {
            format!("Часть адреса после символа \"@\" не должна содержать символ \"{c}\".")
        } else {
            format!("A part following '@' should not contain the symbol '{c}'.")
        };
    }
    if domain.starts_with('.') || domain.ends_with('.') || domain.contains("..") {
        return if ru {
            format!("Недопустимое положение символа \".\" в адресе \"{domain}\".")
        } else {
            format!("'.' is used at a wrong position in '{domain}'.")
        };
    }
    generic(multiple)
}

/// `validationMessage`: пустая строка, если элемент не проверяется или допустим.
pub(crate) fn validation_message<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> String {
    if crate::custom_elements::internals_form_associated(cx, el) {
        return match crate::custom_elements::internals_of(cx, el) {
            Some(i) if candidate(cx, el) => i.message(cx),
            _ => String::new(),
        };
    }
    let custom = state(cx, el).custom;
    if !candidate(cx, el) {
        return String::new();
    }
    if !custom.is_empty() {
        return custom;
    }
    let f = flags(cx, el);
    let ru = ru(cx, el);
    if f.missing {
        return missing_message(cx, el, ru).into();
    }
    let ty = if el.is_html_element("input") { input_type(cx, el) } else { "" };
    let v = if ty.is_empty() { String::new() } else { input_value(cx, el) };
    if f.type_mismatch {
        return mismatch_message(cx, el, ty, &v, ru);
    }
    if f.under && f.over && ru {
        let (lo, hi) = (limit(cx, el, ty, "min").unwrap_or_default(), limit(cx, el, ty, "max").unwrap_or_default());
        return format!("Укажите значение времени от {} до {}.", shown(ty, &lo, true), shown(ty, &hi, true));
    }
    if f.under || f.over {
        let (name, lo) = if f.under { ("min", true) } else { ("max", false) };
        let shown = if ty == "number" {
            num(attr_f64(cx, el, name).unwrap_or(0.0), ru)
        } else {
            shown(ty, &limit(cx, el, ty, name).unwrap_or_default(), ru)
        };
        return match (ty == "number", lo, ru) {
            (true, true, true) => format!("Значение должно быть больше или равно {shown}."),
            (true, false, true) => format!("Значение должно быть меньше или равно {shown}."),
            (true, true, false) => format!("Value must be greater than or equal to {shown}."),
            (true, false, false) => format!("Value must be less than or equal to {shown}."),
            (false, true, true) => format!("Минимальное значение должно быть {shown}."),
            (false, false, true) => format!("Максимальное значение должно быть {shown}."),
            (false, true, false) => format!("Value must be {shown} or later."),
            (false, false, false) => format!("Value must be {shown} or earlier."),
        };
    }
    if f.step {
        let (lo, hi) = step_neighbours(cx, el, &v);
        let (lo, hi) = (lo.map(Dec::show), hi.map(Dec::show));
        let ruc = |d: &String| num_str(d, true);
        let enc = |d: &String| num_str(d, false);
        return match (lo, hi, ru) {
            (Some(a), Some(b), true) => format!(
                "Введите допустимое значение. Ближайшие допустимые значения: {} и {}.",
                ruc(&a),
                ruc(&b)
            ),
            (Some(a), Some(b), false) => format!(
                "Please enter a valid value. The two nearest valid values are {} and {}.",
                enc(&a),
                enc(&b)
            ),
            (Some(a), None, r) | (None, Some(a), r) => {
                if r {
                    format!("Введите допустимое значение. Ближайшее допустимое значение: {}.", ruc(&a))
                } else {
                    format!("Please enter a valid value. The nearest valid value is {}.", enc(&a))
                }
            }
            (None, None, true) => "Введите допустимое значение.".into(),
            (None, None, false) => "Please enter a valid value.".into(),
        };
    }
    String::new()
}

/// Общие члены проверки ограничений элементов формы.
macro_rules! constraint_methods {
    () => {
        fn will_validate<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
            crate::validity::will_validate(cx, this)
        }

        fn validity<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::validity::ValidityState> {
            crate::validity::ValidityState::of(cx, this)
        }

        fn validation_message<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
            crate::validity::validation_message(cx, this)
        }

        fn check_validity<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
            crate::validity::check_validity(cx, this)
        }

        fn report_validity<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
            crate::validity::report_validity(cx, this)
        }

        fn set_custom_validity<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, error: String) {
            crate::validity::set_custom_validity(cx, this, error)
        }
    };
}
pub(crate) use constraint_methods;
