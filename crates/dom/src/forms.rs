//! Элементы форм HTML: `input`, `textarea` (значение, «проверенность», выделение,
//! санитизация по типу), владелец-форма. Состояние — `NodeRare::form` (`FormState`),
//! значения по умолчанию берутся из атрибутов при чтении (грязные флаги — в состоянии),
//! поэтому смена атрибута не требует хуков. Значения сверены с Chrome 157 (`./x chrome`).

use crate::user_state::FocusType;
use crate::Dom;
use crate::node::{Node, child_text_content, dom_err, root_of};
use untra_js::event_loop::{TaskSource, post_task};
use untra_js::{Error, Fallible, Gc, Root, Scope};
use crate::events::{Event, EventKind, Target};
use untra_web::{FormData, FormEntries, FormEntry};

/// Состояние элемента формы (создаётся вместе с редкими данными узла).
#[derive(Default, Clone, PartialEq)]
pub struct FormState {
    /// «dirty value flag» и значение (`input`, `textarea`).
    pub(crate) dirty_value: bool,
    pub(crate) value: String,
    /// «dirty checkedness flag» и «проверенность» (`input`).
    pub(crate) dirty_checked: bool,
    pub(crate) checked: bool,
    pub(crate) indeterminate: bool,
    /// Выделение в единицах UTF-16 и направление (0 — none, 1 — forward, 2 — backward).
    pub(crate) sel_start: u32,
    pub(crate) sel_end: u32,
    pub(crate) sel_dir: u8,
    /// Blink `value_before_first_user_edit_` (`input`, `textarea`): значение до первой правки
    /// пользователем с последнего `change`; `None` — правок нет (`text_edit.rs`).
    pub(crate) before_edit: Option<String>,
    /// Текст `setCustomValidity` (сбросом формы не затрагивается).
    pub(crate) custom: String,
    /// У `form`: HTML «firing submission events» (идёт проверка и событие `submit`).
    pub(crate) firing_submit: bool,
    /// У `form`: идёт отправка (Blink `is_submitting_`) и событие `formdata` (Blink
    /// `is_constructing_entry_list_`) — повторная отправка без действия.
    pub(crate) submitting: bool,
    pub(crate) constructing_entries: bool,
    /// Blink `has_scheduled_selectionchange_event_`: `selectionchange` элемента поставлен и
    /// ещё не разослан (схлопывание, [`schedule_selectionchange`]).
    pub(crate) selchange_queued: bool,
}

/// Сброс состояния к значениям по умолчанию; пользовательская ошибка валидации остаётся.
fn reset_state(s: &mut FormState) {
    *s = FormState { custom: std::mem::take(&mut s.custom), selchange_queued: s.selchange_queued, ..FormState::default() };
}

pub(crate) fn state<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> FormState {
    match el.rare(cx) {
        Some(r) => r.form.get(cx),
        None => FormState::default(),
    }
}

pub(crate) fn update<'s, R>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, f: impl FnOnce(&mut FormState) -> R) -> R {
    let r = el.ensure_rare(cx);
    let before = r.form.get(cx);
    let out = r.form.with(cx, f);
    // «Проверенность» без грязного флага — атрибут (`checked`, у пункта — `selected`).
    let attr = if el.qual_name().is_some_and(|q| &*q.local == "option") { "selected" } else { "checked" };
    let default = el.attribute(cx, attr).is_some();
    let same = r.form.with(cx, |s| styled(s, default) == styled(&before, default));
    // Состояние формы — вход псевдоклассов (`:checked`, `:placeholder-shown`…) и раскладки
    // (значение поля); выделение и флаги отправки — нет.
    let why = if same { crate::node::TreeBump::FormSame } else { crate::node::TreeBump::Form };
    let edit = crate::node::bump_dirty(cx, why, el, crate::node::StyleDirt::Form);
    if same {
        edit.silent("состояние формы, которое читают стиль и раскладка, прежнее");
    } else {
        crate::rendering::element_state_changed(cx, el, edit);
    }
    out
}

/// Части состояния, которые видят стили и раскладка: значение с флагом, «проверенность»
/// (`default` — при чистом флаге), `indeterminate`, текст `setCustomValidity` (валидность).
fn styled(s: &FormState, default: bool) -> (bool, &str, bool, bool, &str) {
    let checked = if s.dirty_checked { s.checked } else { default };
    (s.dirty_value, &s.value, checked, s.indeterminate, &s.custom)
}

pub(crate) fn u16len(s: &str) -> u32 {
    s.encode_utf16().count() as u32
}

/// HTML «owner form»: атрибут `form` (только у подключённого элемента — первый элемент
/// с таким `id` в его дереве, документе или теневом, он должен быть `form`; у хозяина с
/// `referenceTarget` — его цель, Blink `ListedElement::ResetFormOwner`), иначе ближайший
/// предок `form`.
pub(crate) fn form_owner<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let id = el.attribute(cx, "form");
    owner_by(cx, el, id.as_deref())
}

/// [`form_owner`] при значении `id` атрибута `form`.
pub(crate) fn owner_by<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, id: Option<&str>) -> Option<Gc<'s, Node>> {
    if let Some(id) = id
        && crate::shadow::is_connected(cx, el)
    {
        let root = root_of(cx, el);
        let f = crate::document::element_by_id(cx, root, id)?;
        let f = crate::shadow::shadow_reference_target_or_self(cx, f)?;
        return f.is_html_element("form").then_some(f);
    }
    ancestor_form(cx, el)
}

// --- input: тип и режим значения ---

const TYPES: [&str; 22] = [
    "hidden", "text", "search", "tel", "url", "email", "password", "date", "month", "week", "time",
    "datetime-local", "number", "range", "color", "checkbox", "radio", "file", "submit", "image",
    "reset", "button",
];

pub(crate) fn input_type<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> &'static str {
    let v = el.attribute(cx, "type");
    type_named(v.as_deref())
}

/// Тип `input` при значении `v` атрибута `type`.
fn type_named(v: Option<&str>) -> &'static str {
    let Some(v) = v else { return "text" };
    let v = v.to_ascii_lowercase();
    TYPES.iter().find(|t| **t == v).copied().unwrap_or("text")
}

// --- input: внутренняя тень ---

/// Типы с внутренней тенью из элементов (Blink `InputTypeView::NeedsShadowSubtree`). У кнопок в ней один
/// текст, а он живых списков не сбрасывает (`ChildrenChangeAffectsElements::kNo`).
fn shadow_has_elements(ty: &str) -> bool {
    !matches!(ty, "hidden" | "checkbox" | "radio" | "submit" | "image" | "reset" | "button")
}

/// Blink `HTMLInputElement::EnsureShadowSubtree`: внутренняя тень поля `el` создаётся один раз — раскладкой
/// документа (`Document::ProcessScheduledShadowTreeCreationsNow`) или раньше, когда понадобился редактор
/// ([`editor_written`], выделение). Самой тени у нас в дереве нет, но вставка её элементов сбрасывает живые
/// списки документа, как любая другая (container_node.cc:1747).
pub(crate) fn create_shadow<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    if !el.is_html_element("input") || el.own_mark.get(cx) != 0 || !shadow_has_elements(input_type(cx, el)) {
        return;
    }
    el.own_mark.set(cx, 1);
    crate::collections::form_names::lists_invalidated();
}

/// Значение поля записано (`changed` — новое, `empty` — пустое, а не незаданное): Blink
/// `TextFieldInputType::SetValue` пишет в редактор новое или отличное от показанного (у несозданного
/// редактора — пустого), а поля даты, времени и файла обращаются к тени всегда
/// (`MultipleFieldsTemporalInputTypeView::DidSetValue`, `FileInputType::UpdateView`). `range` и `color` ради
/// значения тень не создают.
fn editor_written<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, changed: bool, empty: bool) {
    let needs = match input_type(cx, el) {
        "text" | "search" | "tel" | "url" | "email" | "password" | "number" => changed || !empty,
        "date" | "month" | "week" | "time" | "datetime-local" | "file" => true,
        _ => false,
    };
    if needs {
        create_shadow(cx, el);
    }
}

/// У поля `el` нет атрибута `value`: значение по умолчанию не задано (в Blink — null, а не пустая строка).
fn default_unset<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    el.with_attribute(cx, "value", |v| v.is_none())
}

/// Сменился атрибут `type` элемента `el` (`old` — прежнее значение): Blink `HTMLInputElement::UpdateType`
/// при новом типе снимает прежнюю внутреннюю тень и сразу создаёт новую. Живые списки сбрасывает сам атрибут.
pub(crate) fn type_changed<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, old: Option<&str>) {
    if el.is_html_element("input") {
        let ty = input_type(cx, el);
        if ty != type_named(old) {
            el.own_mark.set(cx, u8::from(shadow_has_elements(ty)));
        }
    }
}

#[derive(PartialEq, Clone, Copy)]
enum Mode {
    Value,
    Default,
    DefaultOn,
    Filename,
}

fn mode_of(ty: &str) -> Mode {
    match ty {
        "hidden" | "submit" | "image" | "reset" | "button" => Mode::Default,
        "checkbox" | "radio" => Mode::DefaultOn,
        "file" => Mode::Filename,
        _ => Mode::Value,
    }
}

fn selectable(ty: &str) -> bool {
    matches!(ty, "text" | "search" | "tel" | "url" | "password")
}

// --- санитизация значения (HTML «value sanitization algorithm») ---

fn strip_newlines(s: &str) -> String {
    s.chars().filter(|c| *c != '\n' && *c != '\r').collect()
}

fn is_ws(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\x0c' | '\r' | ' ')
}

/// «Valid floating-point number».
pub(crate) fn parse_float(s: &str) -> Option<f64> {
    let b = s.as_bytes();
    let mut i = 0;
    if b.first() == Some(&b'-') {
        i = 1;
    }
    let int_start = i;
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    let has_int = i > int_start;
    if i < b.len() && b[i] == b'.' {
        i += 1;
        let f = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == f {
            return None;
        }
    } else if !has_int {
        return None;
    }
    if i < b.len() && (b[i] == b'e' || b[i] == b'E') {
        i += 1;
        if i < b.len() && (b[i] == b'-' || b[i] == b'+') {
            i += 1;
        }
        let f = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == f {
            return None;
        }
    }
    if i != b.len() {
        return None;
    }
    s.parse::<f64>().ok().filter(|v| v.is_finite())
}

fn digits(s: &str, n: usize) -> Option<u32> {
    if s.len() == n && s.bytes().all(|b| b.is_ascii_digit()) { s.parse().ok() } else { None }
}

fn leap(y: u32) -> bool {
    (y.is_multiple_of(4) && !y.is_multiple_of(100)) || y.is_multiple_of(400)
}

fn days_in(y: u32, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ => {
            if leap(y) {
                29
            } else {
                28
            }
        }
    }
}

fn year_month(s: &str) -> Option<(u32, u32)> {
    let (y, m) = s.rsplit_once('-')?;
    if y.len() < 4 || !y.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let y: u32 = y.parse().ok()?;
    let m = digits(m, 2)?;
    (y > 0 && (1..=12).contains(&m)).then_some((y, m))
}

fn valid_date(s: &str) -> bool {
    let Some((ym, d)) = s.rsplit_once('-') else { return false };
    let (Some((y, m)), Some(d)) = (year_month(ym), digits(d, 2)) else { return false };
    d >= 1 && d <= days_in(y, m)
}

fn valid_week(s: &str) -> bool {
    let Some((y, w)) = s.split_once("-W") else { return false };
    if y.len() < 4 || !y.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let (Ok(y), Some(w)) = (y.parse::<u32>(), digits(w, 2)) else { return false };
    if y == 0 {
        return false;
    }
    // 0001-01-01 — понедельник; год с 53 неделями: 1 января — четверг, либо високосный
    // и 1 января — среда.
    let p = i64::from(y) - 1;
    let jan1 = (p * 365 + p / 4 - p / 100 + p / 400).rem_euclid(7);
    let weeks = if jan1 == 3 || (leap(y) && jan1 == 2) { 53 } else { 52 };
    (1..=weeks).contains(&w)
}

fn valid_time(s: &str) -> bool {
    let p: Vec<&str> = s.splitn(3, ':').collect();
    if p.len() < 2 {
        return false;
    }
    let (Some(h), Some(m)) = (digits(p[0], 2), digits(p[1], 2)) else { return false };
    if h > 23 || m > 59 {
        return false;
    }
    match p.get(2) {
        None => true,
        Some(sec) => {
            let (whole, frac) = match sec.split_once('.') {
                Some((w, f)) => (w, Some(f)),
                None => (*sec, None),
            };
            digits(whole, 2).is_some_and(|v| v <= 59)
                && frac.is_none_or(|f| (1..=3).contains(&f.len()) && f.bytes().all(|b| b.is_ascii_digit()))
        }
    }
}

fn fmt_num(v: f64) -> String {
    if v == 0.0 { "0".into() } else { format!("{v}") }
}

fn or_empty(ok: bool, raw: String) -> String {
    if ok { raw } else { String::new() }
}

pub(crate) fn sanitize<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, ty: &str, raw: String) -> String {
    match ty {
        "text" | "search" | "tel" | "password" => strip_newlines(&raw),
        "url" => strip_newlines(&raw).trim_matches(is_ws).to_string(),
        "email" => {
            let s = strip_newlines(&raw);
            if el.attribute(cx, "multiple").is_some() {
                s.split(',').map(|p| p.trim_matches(is_ws)).collect::<Vec<_>>().join(",")
            } else {
                s.trim_matches(is_ws).to_string()
            }
        }
        "number" => or_empty(parse_float(&raw).is_some(), raw),
        "color" => sanitize_color(&raw),
        "date" => or_empty(valid_date(&raw), raw),
        "month" => or_empty(year_month(&raw).is_some(), raw),
        "week" => or_empty(valid_week(&raw), raw),
        "time" => or_empty(valid_time(&raw), raw),
        "datetime-local" => {
            let n = raw.replacen(' ', "T", 1);
            match n.split_once('T') {
                Some((d, t)) if valid_date(d) && valid_time(t) => n,
                _ => String::new(),
            }
        }
        "range" => sanitize_range(cx, el, &raw),
        _ => raw,
    }
}

/// Значение `color`: CSS-цвет без прозрачности — `#rrggbb`; иначе `#000000`. Разбираются
/// имена, `#`-записи и `rgb()`/`rgba()` с целыми/процентами (прочие функции — долг).
fn sanitize_color(raw: &str) -> String {
    let s = raw.trim_matches(is_ws);
    let rgb = if let Some(h) = s.strip_prefix('#') {
        cssparser::color::parse_hash_color(h.as_bytes()).ok().map(|(r, g, b, _)| (r, g, b))
    } else if s.eq_ignore_ascii_case("transparent") {
        Some((0, 0, 0))
    } else if let Some(args) = s
        .get(..4)
        .filter(|p| p.eq_ignore_ascii_case("rgb("))
        .and_then(|_| s.strip_suffix(')'))
        .map(|x| &x[4..])
        .or_else(|| {
            s.get(..5)
                .filter(|p| p.eq_ignore_ascii_case("rgba("))
                .and_then(|_| s.strip_suffix(')'))
                .map(|x| &x[5..])
        })
    {
        rgb_function(args)
    } else {
        cssparser::color::parse_named_color(&s.to_ascii_lowercase()).ok()
    };
    let (r, g, b) = rgb.unwrap_or((0, 0, 0));
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn rgb_function(args: &str) -> Option<(u8, u8, u8)> {
    let parts: Vec<&str> = args.split([',', '/', ' ']).filter(|p| !p.is_empty()).collect();
    if parts.len() < 3 || parts.len() > 4 {
        return None;
    }
    let ch = |p: &str| -> Option<u8> {
        let v = match p.strip_suffix('%') {
            Some(n) => n.parse::<f64>().ok()? * 2.55,
            None => p.parse::<f64>().ok()?,
        };
        Some(v.round().clamp(0.0, 255.0) as u8)
    };
    Some((ch(parts[0])?, ch(parts[1])?, ch(parts[2])?))
}

pub(crate) fn attr_f64<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, name: &str) -> Option<f64> {
    el.attribute(cx, name).and_then(|v| parse_float(&v))
}

fn sanitize_range<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, raw: &str) -> String {
    let min = attr_f64(cx, el, "min").unwrap_or(0.0);
    let max = attr_f64(cx, el, "max").unwrap_or(100.0).max(min);
    let step = if el.attribute(cx, "step").is_some_and(|s| s.eq_ignore_ascii_case("any")) {
        None
    } else {
        Some(attr_f64(cx, el, "step").filter(|s| *s > 0.0).unwrap_or(1.0))
    };
    let mut v = parse_float(raw).unwrap_or(min + (max - min) / 2.0);
    v = v.clamp(min, max);
    if let Some(step) = step {
        let snapped = ((v - min) / step).round() * step + min;
        v = if snapped > max { snapped - step } else { snapped };
        v = v.clamp(min, max);
    }
    fmt_num(v)
}

/// API-значение `input.value` по режиму значения.
pub(crate) fn input_value<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> String {
    let ty = input_type(cx, el);
    match mode_of(ty) {
        Mode::Value => {
            let st = state(cx, el);
            let raw = if st.dirty_value { st.value } else { el.attribute(cx, "value").unwrap_or_default() };
            sanitize(cx, el, ty, raw)
        }
        Mode::Default => el.attribute(cx, "value").unwrap_or_default(),
        Mode::DefaultOn => el.attribute(cx, "value").unwrap_or_else(|| "on".into()),
        Mode::Filename => crate::file_list::value(cx, el),
    }
}

// --- выделение ---

fn dir_name(d: u8) -> &'static str {
    match d {
        1 => "forward",
        2 => "backward",
        _ => "none",
    }
}

fn dir_of(s: &str) -> u8 {
    match s {
        "forward" => 1,
        "backward" => 2,
        _ => 0,
    }
}

pub(crate) fn sel_read<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, len: u32) -> (u32, u32, u8) {
    let st = state(cx, el);
    let end = st.sel_end.min(len);
    (st.sel_start.min(end), end, sel_dir(cx, el))
}

/// Направление выделения поля: Blink `EditingBehavior::ShouldConsiderSelectionAsDirectional`
/// (у Windows и Linux истинно) с кадром — `none` не бывает (начальное `cached_selection_direction_` и
/// `SetSelectionRange` дают `forward`). Без профиля платформа неизвестна — `none` по HTML.
fn sel_dir<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> u8 {
    let d = state(cx, el).sel_dir;
    if d != 0 {
        return d;
    }
    no_direction_as(cx, el)
}

/// Чем читается направление `none` поля (см. [`sel_dir`]): `forward` (1) или `none` (0).
fn no_direction_as<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> u8 {
    let window = Node::owner_document(el, cx).and_then(|doc| crate::node::window_of(cx, doc));
    u8::from(window.is_some_and(|w| w.profile().is_some()))
}

/// Blink `TextControlElement::SetSelectionRange` (внутренний путь, без `select`): зажим по
/// длине, `none` на платформе с направленным выделением — `forward`; `true` — выделение
/// изменилось (`CacheSelection`: начало, конец или направление).
pub(crate) fn sel_write<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, start: u32, end: u32, dir: u8, len: u32) -> bool {
    let end = end.min(len);
    let start = start.min(end);
    let none_as = no_direction_as(cx, el);
    let eff = |d: u8| if d == 0 { none_as } else { d };
    let changed = update(cx, el, |s| {
        let changed = (s.sel_start, s.sel_end, eff(s.sel_dir)) != (start, end, eff(dir));
        s.sel_start = start;
        s.sel_end = end;
        s.sel_dir = dir;
        changed
    });
    // Blink `TextControlElement::SetSelectionRange` (`did_change`) и
    // `FrameSelection::DidSetSelectionDeprecated` с якорем в элементе.
    if changed {
        schedule_selectionchange(cx, el);
    }
    changed
}

/// Blink `TextControlElement::setSelectionRangeForBinding` (путь привязок: `select()`,
/// `selectionStart`/`End`/`Direction`, `setSelectionRange`, `setRangeText`): как
/// [`sel_write`], при изменении — `select` в следующем кадре (`ScheduleSelectEvent`).
fn sel_write_binding<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, start: u32, end: u32, dir: u8, len: u32) {
    if sel_write(cx, el, start, end, dir, len) {
        crate::rendering::enqueue_select_event(cx, el);
    }
}

/// Blink `TextControlElement::ScheduleSelectionchangeEvent` (`DispatchSelectionchangeEvent
/// PerElement`, `CoalesceSelectionchangeEvent`): `selectionchange` (всплывает) — задачей у
/// самого текстового элемента управления; пока она не разослана, новые не ставятся.
pub(crate) fn schedule_selectionchange<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    let r = el.ensure_rare(cx);
    if r.form.with(cx, |s| std::mem::replace(&mut s.selchange_queued, true)) {
        return;
    }
    let target = Root::new(el);
    // Источник `kMiscPlatformAPI` делит очередь с `kDOMManipulation` (`selection.rs`).
    post_task(cx, TaskSource::DomManipulation, move |cx| {
        let el = target.get(cx);
        el.ensure_rare(cx).form.with(cx, |s| s.selchange_queued = false);
        crate::events::fire(cx, Target::Node(el), "selectionchange", true);
        Ok(())
    });
}

/// Префикс «Failed to …» добавляют привязки.
fn no_selection(ty: &str) -> untra_js::Error {
    dom_err("InvalidStateError", format!("The input element's type ('{ty}') does not support selection."))
}

fn set_sel_part<'s>(
    cx: &mut Scope<'s, '_>,
    el: Gc<'s, Node>,
    len: u32,
    f: impl FnOnce((u32, u32, u8)) -> (u32, u32, u8),
) {
    create_shadow(cx, el);
    let cur = sel_read(cx, el, len);
    let (a, b, d) = f(cur);
    sel_write_binding(cx, el, a, b, d, len);
}

/// Blink `TextControlElement::setRangeText` (`text_control_element.cc:459-536`): `range` —
/// `(start, end, mode)`, без него — текущее выделение и `preserve`. Значение записывается как
/// `SetValue(kDispatchNoEvent, kDoNotSet)` (грязный флаг, выделение не трогается), затем
/// выделение по режиму — путём привязок (`select` при изменении). Длины — в UTF-16.
fn set_range_text<'s>(
    cx: &mut Scope<'s, '_>,
    el: Gc<'s, Node>,
    replacement: &str,
    range: Option<(u32, u32, untra_bindings::SelectionMode)>,
) -> Fallible<()> {
    use untra_bindings::SelectionMode;
    let textarea = el.is_html_element("textarea");
    let original = crate::text_edit::editor_text(cx, el);
    let units: Vec<u16> = original.encode_utf16().collect();
    let text_len = u32::try_from(units.len()).unwrap_or(u32::MAX);
    let (sel_start, sel_end, _) = sel_read(cx, el, text_len);
    let (start, end, mode) = range.unwrap_or((sel_start, sel_end, SelectionMode::Preserve));
    if start > end {
        return Err(dom_err(
            "IndexSizeError",
            format!("The provided start value ({start}) is larger than the provided end value ({end})."),
        ));
    }
    create_shadow(cx, el);
    let start = start.min(text_len);
    let end = end.min(text_len);
    let mut text = units[..start as usize].to_vec();
    text.extend(replacement.encode_utf16());
    text.extend_from_slice(&units[end as usize..]);
    let text = String::from_utf16_lossy(&text);
    // `HTMLTextAreaElement::SetValue` — переводы строк к LF; `HTMLInputElement::SetValue` —
    // санитизация по типу.
    let value = if textarea {
        normalize_newlines(&text)
    } else {
        let ty = input_type(cx, el);
        sanitize(cx, el, ty, text)
    };
    let new_len = u16len(&value);
    update(cx, el, |s| {
        s.dirty_value = true;
        s.value = value;
    });
    let repl_len = i64::from(u16len(replacement));
    let (start64, end64) = (i64::from(start), i64::from(end));
    let (mut new_start, mut new_end) = (i64::from(sel_start), i64::from(sel_end));
    match mode {
        SelectionMode::Select => (new_start, new_end) = (start64, start64 + repl_len),
        SelectionMode::Start => (new_start, new_end) = (start64, start64),
        SelectionMode::End => (new_start, new_end) = (start64 + repl_len, start64 + repl_len),
        SelectionMode::Preserve => {
            let delta = repl_len - (end64 - start64);
            if new_start > end64 {
                new_start += delta;
            } else if new_start > start64 {
                new_start = start64;
            }
            if new_end > end64 {
                new_end += delta;
            } else if new_end > start64 {
                new_end = start64 + repl_len;
            }
        }
    }
    let clamp = |v: i64| u32::try_from(v.max(0)).unwrap_or(u32::MAX);
    sel_write_binding(cx, el, clamp(new_start), clamp(new_end), 0, new_len);
    Ok(())
}


/// Blink `ParseHTMLFloatingPointNumber`: пробелы в начале, затем самая длинная десятичная
/// запись с необязательными знаком и порядком; хвост игнорируется; не число или не
/// конечное — `fallback`.
fn lenient_float(raw: Option<&str>, fallback: f64) -> f64 {
    let Some(raw) = raw else { return fallback };
    let t = raw.trim_start_matches(is_ws);
    let b = t.as_bytes();
    if !matches!(b.first(), Some(b'0'..=b'9' | b'+' | b'-' | b'.')) {
        return fallback;
    }
    let digits = |mut i: usize| {
        while b.get(i).is_some_and(u8::is_ascii_digit) {
            i += 1;
        }
        i
    };
    let mut i = usize::from(matches!(b[0], b'+' | b'-'));
    let int_end = digits(i);
    let mut n = int_end - i;
    i = int_end;
    if b.get(i) == Some(&b'.') {
        let frac_end = digits(i + 1);
        n += frac_end - i - 1;
        i = frac_end;
    }
    if n == 0 {
        return fallback;
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        let mut j = i + 1;
        if matches!(b.get(j), Some(b'+' | b'-')) {
            j += 1;
        }
        let e_end = digits(j);
        if e_end > j {
            i = e_end;
        }
    }
    match t[..i].parse::<f64>() {
        Ok(v) if v.is_finite() => v + 0.0,
        _ => fallback,
    }
}

/// ECMAScript `Number::toString` (Blink `SerializeForNumberType`).
pub(crate) fn js_number_string(v: f64) -> String {
    if v == 0.0 {
        return "0".into();
    }
    if !v.is_finite() {
        return if v.is_nan() { "NaN" } else if v > 0.0 { "Infinity" } else { "-Infinity" }.into();
    }
    let sign = if v < 0.0 { "-" } else { "" };
    let sci = format!("{:e}", v.abs());
    let (mant, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let digits: String = mant.chars().filter(|c| *c != '.').collect();
    let k = digits.len() as i32;
    let n = exp.parse::<i32>().unwrap_or(0) + 1;
    let body = if k <= n && n <= 21 {
        format!("{digits}{}", "0".repeat((n - k) as usize))
    } else if 0 < n && n <= 21 {
        format!("{}.{}", &digits[..n as usize], &digits[n as usize..])
    } else if -6 < n && n <= 0 {
        format!("0.{}{digits}", "0".repeat((-n) as usize))
    } else {
        let e = n - 1;
        let es = format!("{}{}", if e < 0 { '-' } else { '+' }, e.abs());
        if k == 1 { format!("{digits}e{es}") } else { format!("{}.{}e{es}", &digits[..1], &digits[1..]) }
    };
    format!("{sign}{body}")
}

/// HTML «IDL-exposed autofill value» (Blink `IDLExposedAutofillValue`).
fn autofill_idl(raw: Option<&str>, hidden_input: bool) -> String {
    #[derive(PartialEq, Clone, Copy)]
    enum Cat {
        None,
        Off,
        Auto,
        Normal,
        Contact,
        Credential,
    }
    fn cat(t: &str) -> Cat {
        const NORMAL: &[&str] = &[
            "name", "honorific-prefix", "given-name", "additional-name", "family-name", "honorific-suffix", "nickname",
            "organization-title", "username", "new-password", "current-password", "one-time-code", "organization",
            "street-address", "address-line1", "address-line2", "address-line3", "address-level4", "address-level3",
            "address-level2", "address-level1", "country", "country-name", "postal-code", "cc-name", "cc-given-name",
            "cc-additional-name", "cc-family-name", "cc-number", "cc-exp", "cc-exp-month", "cc-exp-year", "cc-csc",
            "cc-type", "transaction-currency", "transaction-amount", "language", "bday", "bday-day", "bday-month",
            "bday-year", "sex", "url", "photo",
        ];
        const CONTACT: [&str; 10] =
            ["tel", "tel-country-code", "tel-national", "tel-area-code", "tel-local", "tel-local-prefix", "tel-local-suffix", "tel-extension", "email", "impp"];
        match t {
            "off" => Cat::Off,
            "on" => Cat::Auto,
            "webauthn" => Cat::Credential,
            _ if NORMAL.contains(&t) => Cat::Normal,
            _ if CONTACT.contains(&t) => Cat::Contact,
            _ => Cat::None,
        }
    }
    fn max(c: Cat) -> usize {
        match c {
            Cat::None => 0,
            Cat::Off | Cat::Auto => 1,
            Cat::Normal => 3,
            Cat::Contact => 4,
            Cat::Credential => 5,
        }
    }
    let Some(raw) = raw else { return String::new() };
    let lower = raw.to_ascii_lowercase();
    let tokens: Vec<&str> = lower.split(is_ws).filter(|t| !t.is_empty()).collect();
    let Some(mut index) = tokens.len().checked_sub(1) else { return String::new() };
    let field = tokens[index];
    let mut c = cat(field);
    if c == Cat::None || tokens.len() > max(c) {
        return String::new();
    }
    if matches!(c, Cat::Off | Cat::Auto) {
        if hidden_input {
            return String::new();
        }
        return if c == Cat::Off { "off" } else { "on" }.into();
    }
    let mut idl = field.to_string();
    if c == Cat::Credential && index != 0 {
        index -= 1;
        c = cat(tokens[index]);
        if !matches!(c, Cat::Normal | Cat::Contact) || index > max(c) - 1 {
            return String::new();
        }
        idl = format!("{} {idl}", tokens[index]);
    }
    if index != 0 {
        index -= 1;
        if c == Cat::Contact && matches!(tokens[index], "home" | "work" | "mobile" | "fax" | "pager") {
            idl = format!("{} {idl}", tokens[index]);
            if index == 0 {
                return idl;
            }
            index -= 1;
        }
        if matches!(tokens[index], "shipping" | "billing") {
            idl = format!("{} {idl}", tokens[index]);
            if index == 0 {
                return idl;
            }
            index -= 1;
        }
        if index != 0 || !tokens[index].starts_with("section-") {
            return String::new();
        }
        idl = format!("{} {idl}", tokens[index]);
    }
    idl
}

macro_rules! autocomplete_methods {
    ($hidden:expr) => {
        fn autocomplete<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
            let raw = this.attribute(cx, "autocomplete");
            let hidden: fn(&mut Scope<'s, '_>, Gc<'s, Node>) -> bool = $hidden;
            let h = hidden(cx, this);
            crate::forms::autofill_idl(raw.as_deref(), h)
        }

        fn set_autocomplete<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
            crate::element::set_attr_value(cx, this, crate::node::plain_name("autocomplete"), value);
        }
    };
}

/// `formAction` кнопок и полей: нет атрибута или он пуст — URL документа, иначе URL
/// относительно базового (Blink `HTMLFormControlElement::formAction`).
fn form_action<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> String {
    let raw = el.attribute(cx, "formaction").unwrap_or_default();
    complete_url_or_doc(cx, el, &raw)
}

/// Blink: пустой (без обрезки) атрибут — URL документа, иначе `CompleteURL` обрезанной
/// строки (пробельный — базовый URL); ошибка разбора — обрезанная строка.
fn complete_url_or_doc<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, raw: &str) -> String {
    if raw.is_empty() {
        return doc_url(cx, el);
    }
    let v = raw.trim_matches(is_ws);
    if v.is_empty() {
        return <Node as untra_bindings::NodeMethods<Dom>>::base_uri(el, cx);
    }
    match crate::node::encoding_parse_url(cx, el, v) {
        Ok(u) => u.as_str().to_owned(),
        Err(_) => v.to_owned(),
    }
}

/// Blink `ParseHTMLNonNegativeInteger`: `int` без отрицательных.
pub(crate) fn non_negative_int(raw: &str) -> Option<u32> {
    let t = raw.trim_start_matches(is_ws);
    let (neg, t) = match t.as_bytes().first()? {
        b'-' => (true, &t[1..]),
        b'+' => (false, &t[1..]),
        _ => (false, t),
    };
    let end = t.bytes().take_while(u8::is_ascii_digit).count();
    if end == 0 {
        return None;
    }
    let v: i64 = t[..end].parse().ok()?;
    if v > i64::from(i32::MAX) || (neg && v != 0) {
        return None;
    }
    Some(v as u32)
}

/// `width`/`height` поля: не `image` — 0; `image` без раскладки — атрибут, иначе
/// естественный размер (картинки не декодируются — 0).
fn input_dimension<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, name: &str) -> u32 {
    if input_type(cx, el) != "image" {
        return 0;
    }
    el.attribute(cx, name).and_then(|v| non_negative_int(&v)).unwrap_or(0)
}

fn set_input_dimension<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, name: &str, value: u32) {
    set_unsigned_attr(cx, el, name, value);
}

/// Blink `SetUnsignedIntegralAttribute`: значение выше `INT_MAX` — 0.
pub(crate) fn set_unsigned_attr<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, name: &str, value: u32) {
    let v = if value > 0x7fff_ffff { 0 } else { value };
    crate::element::set_attr_value(cx, el, crate::node::plain_name(name), v.to_string());
}

macro_rules! form_action_methods {
    () => {
        fn form_action<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
            crate::forms::form_action(cx, this)
        }

        fn set_form_action<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
            crate::element::set_attr_value(cx, this, crate::node::plain_name("formaction"), value);
        }
    };
}

fn meter_attr<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, name: &str, fallback: f64) -> f64 {
    lenient_float(el.attribute(cx, name).as_deref(), fallback)
}

fn meter_min<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> f64 {
    meter_attr(cx, el, "min", 0.0)
}

fn meter_max<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> f64 {
    let min = meter_min(cx, el);
    meter_attr(cx, el, "max", min.max(1.0)).max(min)
}

fn meter_low<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> f64 {
    let (min, max) = (meter_min(cx, el), meter_max(cx, el));
    meter_attr(cx, el, "low", min).max(min).min(max)
}

fn meter_set<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, name: &str, v: f64) {
    crate::element::set_attr_value(cx, el, crate::node::plain_name(name), js_number_string(v));
}

impl untra_bindings::HTMLMeterElementMethods<Dom> for Node {
    fn labels<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::collections::NodeList> {
        crate::collections::NodeList::labels_of(cx, this)
    }

    fn value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        let (min, max) = (meter_min(cx, this), meter_max(cx, this));
        meter_attr(cx, this, "value", 0.0).max(min).min(max)
    }

    fn set_value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: f64) {
        meter_set(cx, this, "value", value);
    }

    fn min<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        meter_min(cx, this)
    }

    fn set_min<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: f64) {
        meter_set(cx, this, "min", value);
    }

    fn max<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        meter_max(cx, this)
    }

    fn set_max<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: f64) {
        meter_set(cx, this, "max", value);
    }

    fn low<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        meter_low(cx, this)
    }

    fn set_low<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: f64) {
        meter_set(cx, this, "low", value);
    }

    fn high<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        let (low, max) = (meter_low(cx, this), meter_max(cx, this));
        meter_attr(cx, this, "high", max).max(low).min(max)
    }

    fn set_high<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: f64) {
        meter_set(cx, this, "high", value);
    }

    fn optimum<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        let (min, max) = (meter_min(cx, this), meter_max(cx, this));
        meter_attr(cx, this, "optimum", (max + min) / 2.0).max(min).min(max)
    }

    fn set_optimum<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: f64) {
        meter_set(cx, this, "optimum", value);
    }
}

impl untra_bindings::HTMLInputElementMethods<Dom> for Node {
    /// Blink `HTMLElement::labels`: у не «labelable» (`type=hidden`) — `null`.
    fn labels<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, crate::collections::NodeList>> {
        labelable(cx, this).then(|| crate::collections::NodeList::labels_of(cx, this))
    }

    crate::validity::constraint_methods!();
    autocomplete_methods!(|cx, el| input_type(cx, el) == "hidden");
    form_action_methods!();

    fn width<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        input_dimension(cx, this, "width")
    }

    fn set_width<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: u32) {
        set_input_dimension(cx, this, "width", value);
    }

    fn height<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        input_dimension(cx, this, "height")
    }

    fn set_height<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: u32) {
        set_input_dimension(cx, this, "height", value);
    }

    fn type_<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        input_type(cx, this).to_string()
    }

    fn set_type<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        crate::element::set_attr_value(cx, this, crate::node::plain_name("type"), value);
    }

    fn value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        input_value(cx, this)
    }

    fn files<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, crate::FileList>> {
        crate::file_list::files(cx, this)
    }

    fn set_files<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: Option<Gc<'s, crate::FileList>>) {
        if let Some(list) = value {
            crate::file_list::set_files(cx, this, list);
        }
    }

    fn set_value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> Fallible<()> {
        let ty = input_type(cx, this);
        match mode_of(ty) {
            Mode::Value => {
                let old = input_value(cx, this);
                let v = sanitize(cx, this, ty, value);
                let changed = v != old;
                let len = u16len(&v);
                // Blink `non_attribute_value_`: до первой записи без атрибута `value` — null, а он не равен "".
                let unset = !state(cx, this).dirty_value && default_unset(cx, this);
                update(cx, this, |s| {
                    s.dirty_value = true;
                    s.value = v;
                });
                editor_written(cx, this, changed || unset, len == 0);
                if changed {
                    sel_write(cx, this, len, len, 0, len);
                }
                Ok(())
            }
            Mode::Default | Mode::DefaultOn => {
                crate::element::set_attr_value(cx, this, crate::node::plain_name("value"), value);
                Ok(())
            }
            Mode::Filename => {
                if value.is_empty() {
                    crate::file_list::clear(cx, this);
                    editor_written(cx, this, true, true);
                    Ok(())
                } else {
                    Err(dom_err(
                        "InvalidStateError",
                        "This input element accepts a filename, which may only be programmatically set to the empty string.",
                    ))
                }
            }
        }
    }

    fn checked<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        checked(cx, this)
    }

    fn set_checked<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: bool) {
        set_checked(cx, this, value);
    }

    fn indeterminate<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        state(cx, this).indeterminate
    }

    fn set_indeterminate<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: bool) {
        update(cx, this, |s| s.indeterminate = value);
    }

    /// Blink `HTMLInputElement::listForBinding`: элемент по `list`, если он (или цель его
    /// `referenceTarget`) — `datalist`; хозяин цели не раскрывается.
    fn list<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        if this.attribute(cx, "list").is_none_or(|v| v.is_empty()) {
            return None;
        }
        const RESPECT: [&str; 13] = [
            "text", "search", "tel", "url", "email", "number", "date", "datetime-local", "month", "time", "week",
            "color", "range",
        ];
        if !RESPECT.contains(&input_type(cx, this)) {
            return None;
        }
        let e = crate::attr_elements::element(cx, this, "list")?;
        let t = crate::shadow::shadow_reference_target_or_self(cx, e)?;
        t.is_html_element("datalist").then_some(e)
    }

    fn form<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        form_of(cx, this)
    }

    fn select<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        let ty = input_type(cx, this);
        if selectable(ty) {
            create_shadow(cx, this);
            let len = u16len(&input_value(cx, this));
            sel_write_binding(cx, this, 0, len, 0, len);
        }
    }

    fn selection_start<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Option<u32>> {
        if !selectable(input_type(cx, this)) {
            return Ok(None);
        }
        let len = u16len(&input_value(cx, this));
        Ok(Some(sel_read(cx, this, len).0))
    }

    fn set_selection_start<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: Option<u32>) -> Fallible<()> {
        let ty = input_type(cx, this);
        if !selectable(ty) {
            return Err(no_selection(ty));
        }
        let len = u16len(&input_value(cx, this));
        let v = value.unwrap_or(0);
        set_sel_part(cx, this, len, |(_, e, d)| (v, e.max(v), d));
        Ok(())
    }

    fn selection_end<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Option<u32>> {
        if !selectable(input_type(cx, this)) {
            return Ok(None);
        }
        let len = u16len(&input_value(cx, this));
        Ok(Some(sel_read(cx, this, len).1))
    }

    fn set_selection_end<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: Option<u32>) -> Fallible<()> {
        let ty = input_type(cx, this);
        if !selectable(ty) {
            return Err(no_selection(ty));
        }
        let len = u16len(&input_value(cx, this));
        let v = value.unwrap_or(0);
        set_sel_part(cx, this, len, |(s, _, d)| (s, v, d));
        Ok(())
    }

    fn selection_direction<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<Option<String>> {
        if !selectable(input_type(cx, this)) {
            return Ok(None);
        }
        Ok(Some(dir_name(sel_dir(cx, this)).to_string()))
    }

    fn set_selection_direction<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        value: Option<String>,
    ) -> Fallible<()> {
        let ty = input_type(cx, this);
        if !selectable(ty) {
            return Err(no_selection(ty));
        }
        let len = u16len(&input_value(cx, this));
        let d = dir_of(value.as_deref().unwrap_or(""));
        set_sel_part(cx, this, len, |(s, e, _)| (s, e, d));
        Ok(())
    }

    fn set_selection_range<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        start: u32,
        end: u32,
        direction: Option<String>,
    ) -> Fallible<()> {
        let ty = input_type(cx, this);
        if !selectable(ty) {
            return Err(no_selection(ty));
        }
        create_shadow(cx, this);
        let len = u16len(&input_value(cx, this));
        sel_write_binding(cx, this, start, end, dir_of(direction.as_deref().unwrap_or("")), len);
        Ok(())
    }

    /// Blink `HTMLInputElement::setRangeText`: тип без API выделения — `InvalidStateError`.
    fn set_range_text<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, replacement: String) -> Fallible<()> {
        let ty = input_type(cx, this);
        if !selectable(ty) {
            return Err(no_selection(ty));
        }
        set_range_text(cx, this, &replacement, None)
    }

    fn set_range_text_2<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        replacement: String,
        start: u32,
        end: u32,
        selection_mode: untra_bindings::SelectionMode,
    ) -> Fallible<()> {
        let ty = input_type(cx, this);
        if !selectable(ty) {
            return Err(no_selection(ty));
        }
        set_range_text(cx, this, &replacement, Some((start, end, selection_mode)))
    }
}

/// HTML «checkedness»: грязное значение либо атрибут `checked`.
pub(crate) fn checked<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    let st = state(cx, el);
    if st.dirty_checked { st.checked } else { el.attribute(cx, "checked").is_some() }
}

/// Запись «проверенности» (грязный флаг); `radio` в состоянии «проверен» снимает отметку
/// у остальных кнопок группы.
pub(crate) fn set_checked<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, value: bool) {
    update(cx, el, |s| {
        s.dirty_checked = true;
        s.checked = value;
    });
    if value && input_type(cx, el) == "radio" {
        uncheck_group(cx, el);
    }
}

/// В группе радиокнопки `el` (без неё самой) есть отмеченная.
pub(crate) fn radio_group_has_checked<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    let name = el.attribute(cx, "name").unwrap_or_default();
    if name.is_empty() {
        return false;
    }
    let owner = form_owner(cx, el);
    let root = root_of(cx, el);
    let mut cur = crate::node::next_in_tree(cx, root, root);
    while let Some(n) = cur {
        if !Gc::ptr_eq(n, el)
            && n.is_html_element("input")
            && input_type(cx, n) == "radio"
            && n.attribute(cx, "name").as_deref() == Some(name.as_str())
            && checked(cx, n)
        {
            let o = form_owner(cx, n);
            let same = match (owner, o) {
                (Some(a), Some(b)) => Gc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            };
            if same {
                return true;
            }
        }
        cur = crate::node::next_in_tree(cx, n, root);
    }
    false
}

/// Группа радиокнопок: тот же владелец-форма (или оба без формы в одном дереве), то же
/// непустое имя; остальным — «unchecked». Возврат — прежняя отмеченная кнопка группы.
fn uncheck_group<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let name = el.attribute(cx, "name").unwrap_or_default();
    if name.is_empty() {
        return None;
    }
    let owner = form_owner(cx, el);
    let root = root_of(cx, el);
    let mut prev = None;
    let mut cur = crate::node::next_in_tree(cx, root, root);
    while let Some(n) = cur {
        if !Gc::ptr_eq(n, el)
            && n.is_html_element("input")
            && input_type(cx, n) == "radio"
            && n.attribute(cx, "name").as_deref() == Some(name.as_str())
        {
            let o = form_owner(cx, n);
            let same = match (owner, o) {
                (Some(a), Some(b)) => Gc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            };
            if same {
                if prev.is_none() && checked(cx, n) {
                    prev = Some(n);
                }
                update(cx, n, |s| {
                    s.dirty_checked = true;
                    s.checked = false;
                });
            }
        }
        cur = crate::node::next_in_tree(cx, n, root);
    }
    prev
}

/// HTML «insertion steps» радиокнопки: вставленная отмеченной — снимает отметку у группы.
pub(crate) fn inserted<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    if el.is_html_element("input") && input_type(cx, el) == "radio" && checked(cx, el) {
        uncheck_group(cx, el);
    }
    if el.is_html_element("option") {
        if let Some(s) = option_select(cx, el) {
            selectedness_setting(cx, s, Some(el));
        }
    } else if el.is_html_element("optgroup") || el.is_html_element("select") {
        let select = if el.is_html_element("select") { Some(el) } else { el.parent(cx).filter(|p| p.is_html_element("select")) };
        if let Some(s) = select {
            selectedness_setting(cx, s, None);
        }
    }
}

/// Вызывается после отсоединения `child` от `parent`.
pub(crate) fn removed<'s>(cx: &mut Scope<'s, '_>, parent: Gc<'s, Node>, child: Gc<'s, Node>) {
    if !child.is_html_element("option") && !child.is_html_element("optgroup") {
        return;
    }
    let select = if parent.is_html_element("select") {
        Some(parent)
    } else if parent.is_html_element("optgroup") {
        parent.parent(cx).filter(|p| p.is_html_element("select"))
    } else {
        None
    };
    if let Some(s) = select {
        selectedness_setting(cx, s, None);
    }
}

/// HTML «selectedness setting algorithm» после вставки или удаления `option`: у
/// одиночного выбора выбранным остаётся один (вставленный `option` в приоритете, как у
/// Blink, иначе последний); если выбранных нет, сброс «явного» выбора вернёт выбор
/// по умолчанию (первый не выключенный при «display size» 1).
fn selectedness_setting<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>, inserted: Option<Gc<'s, Node>>) {
    if is_multiple(cx, select) {
        return;
    }
    let mut chosen = Vec::new();
    each_option(cx, select, |cx, _, o| {
        if own_selectedness(cx, o) {
            chosen.push(o);
        }
        true
    });
    let keep = inserted
        .filter(|i| chosen.iter().any(|o| Gc::ptr_eq(*o, *i)))
        .or_else(|| chosen.last().copied());
    for o in &chosen {
        if !keep.is_some_and(|k| Gc::ptr_eq(k, *o)) {
            set_selectedness(cx, *o, false);
        }
    }
    if keep.is_none() {
        update(cx, select, |s| s.dirty_value = false);
    }
}

// --- активация (HTML «activation behavior», DOM «legacy-pre-activation») ---

/// Что запомнила предварительная активация (для отката при отмене `click`).
pub(crate) struct Saved<'s> {
    checked: bool,
    indeterminate: bool,
    prev_radio: Option<Gc<'s, Node>>,
}

/// Предварительная активация `input` (не выключенного): `checkbox` переключается и теряет
/// `indeterminate`, `radio` становится отмеченным.
pub(crate) fn pre_activation<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Saved<'s>> {
    if !el.is_html_element("input") || crate::html_element::is_disabled_form_control(cx, el) {
        return None;
    }
    let ty = input_type(cx, el);
    let st = state(cx, el);
    let was = checked(cx, el);
    let saved = Saved { checked: was, indeterminate: st.indeterminate, prev_radio: None };
    match ty {
        "checkbox" => {
            update(cx, el, |s| {
                s.dirty_checked = true;
                s.checked = !was;
                s.indeterminate = false;
            });
            Some(saved)
        }
        "radio" => {
            update(cx, el, |s| {
                s.dirty_checked = true;
                s.checked = true;
            });
            let prev_radio = uncheck_group(cx, el);
            Some(Saved { prev_radio, ..saved })
        }
        _ => None,
    }
}

/// «Legacy-canceled-activation»: `click` отменён — состояние возвращается.
pub(crate) fn canceled_activation<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, saved: Saved<'s>) {
    update(cx, el, |s| {
        s.dirty_checked = true;
        s.checked = saved.checked;
        s.indeterminate = saved.indeterminate;
    });
    if input_type(cx, el) == "radio"
        && let Some(p) = saved.prev_radio
    {
        set_checked(cx, p, true);
    }
}

pub(crate) fn fire_bubbling<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, ty: &str, composed: bool) {
    let init = untra_bindings::EventInit { bubbles: true, cancelable: false, composed };
    let e = crate::events::Event::new(cx, crate::events::EventKind::Event, ty.to_string(), &init, true);
    crate::events::dispatch(cx, crate::events::Target::Node(el), e, None);
}

/// Поведение активации `checkbox`/`radio` после неотменённого `click` (фиксация): `input` и
/// `change` — только у подключённого элемента; у `radio` — только если кнопка не была отмечена.
pub(crate) fn commit_activation<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, saved: &Saved<'s>) {
    let changed = input_type(cx, el) != "radio" || !saved.checked;
    if changed && crate::shadow::is_connected(cx, el) {
        fire_bubbling(cx, el, "input", true);
        fire_bubbling(cx, el, "change", false);
    }
}

/// `click` у `label` (Blink `HTMLLabelElement::DefaultEventHandlerInternal`): щелчок по элементу
/// управления; на самом элементе управления или внутри интерактивного — не в счёт, как и `click`
/// во время обработки прежнего (`processing_click_`). Элемент управления, фокусируемый мышью
/// (`IsMouseFocusable() || IsShadowHostWithDelegatesFocus()`; здесь — только первое условие),
/// получает фокус (`FocusType` по доверенности `click`), затем ему — `DispatchSimulatedClick` с
/// исходным `click` ([`crate::ui_events::fire_click_from`]). Возврат — щёлкнул (`click` обработан).
pub(crate) fn label_activation<'s>(
    cx: &mut Scope<'s, '_>,
    el: Gc<'s, Node>,
    target: Option<Gc<'s, Node>>,
    click: Gc<'s, crate::events::Event>,
) -> bool {
    let Some(control) = label_target(cx, el) else { return false };
    let mut cur = target;
    while let Some(n) = cur {
        if Gc::ptr_eq(n, control) {
            return false;
        }
        if Gc::ptr_eq(n, el) {
            break;
        }
        if ["a", "button", "input", "select", "textarea"].iter().any(|t| n.is_html_element(t)) {
            return false;
        }
        cur = n.parent(cx);
    }
    let rare = el.ensure_rare(cx);
    if rare.label_processing_click.get(cx) {
        return false;
    }
    rare.label_processing_click.set(cx, true);
    if crate::focus::focusable(cx, control) {
        // `label.click()` из скрипта — не мышь (html_label_element.cc:268).
        let ty = if <crate::events::Event as untra_bindings::EventMethods<Dom>>::is_trusted(click, cx) { FocusType::Mouse } else { FocusType::Script };
        crate::focus::focus_as(cx, control, ty);
    }
    simulated_click(cx, control, click);
    rare.label_processing_click.set(cx, false);
    true
}

/// Blink `EventDispatcher::DispatchSimulatedClick`: у выключенного элемента управления и при
/// повторном входе (`nodes_dispatching_simulated_clicks`, здесь — «click in progress») — ничего.
fn simulated_click<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, under: Gc<'s, crate::events::Event>) {
    if crate::html_element::is_disabled_form_control(cx, el) {
        return;
    }
    let rare = el.ensure_rare(cx);
    if rare.click_in_progress.get(cx) {
        return;
    }
    rare.click_in_progress.set(cx, true);
    crate::ui_events::fire_click_from(cx, el, under);
    rare.click_in_progress.set(cx, false);
}

/// Поведение активации кнопок (Blink `SubmitInputType`/`ImageInputType`/`ResetInputType`
/// `HandleDOMActivateEvent`, `HTMLButtonElement::HandleButtonActivation`): у не выключенной
/// кнопки с формой-владельцем — отправка формы с ней или сброс формы. Возврат — `click`
/// обработан.
pub(crate) fn button_activation<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    let kind = if el.is_html_element("input") {
        input_type(cx, el)
    } else {
        match <Node as untra_bindings::HTMLButtonElementMethods<Dom>>::type_(el, cx).as_str() {
            "submit" => "submit",
            "reset" => "reset",
            _ => return false,
        }
    };
    if !matches!(kind, "submit" | "image" | "reset") || crate::html_element::is_disabled_form_control(cx, el) {
        return false;
    }
    let Some(form) = form_owner(cx, el) else { return false };
    if kind == "reset" {
        <Node as untra_bindings::HTMLFormElementMethods<Dom>>::reset(form, cx);
    } else {
        prepare_submission(cx, form, Some(el));
    }
    true
}

/// HTML «submit» не из `submit()` (Blink `HTMLFormElement::PrepareForSubmission`): документ без
/// окна, повторный вход («firing submission events») и неподключённая форма — ничего; проверка
/// ограничений (если нет `novalidate`/`formnovalidate`), событие `submit` (`SubmitEvent`);
/// песочница без `allow-forms` — ничего. Не отменено — [`crate::submission::submit`].
pub(crate) fn prepare_submission<'s>(cx: &mut Scope<'s, '_>, form: Gc<'s, Node>, submitter: Option<Gc<'s, Node>>) {
    let Some(w) = crate::node::doc_of(cx, form).and_then(|d| crate::node::window_of(cx, d)) else { return };
    let st = state(cx, form);
    if st.firing_submit || st.submitting || !crate::shadow::is_connected(cx, form) {
        return;
    }
    if crate::submission::forms_sandboxed(cx, w) {
        return;
    }
    update(cx, form, |s| s.firing_submit = true);
    let skip_validation = form.attribute(cx, "novalidate").is_some()
        || submitter.is_some_and(|s| s.attribute(cx, "formnovalidate").is_some());
    let mut go = false;
    if skip_validation || validate(cx, form, true) {
        // Blink `HTMLFormElement::PrepareForSubmission`: с отправителем событие составное
        // (`ShadowRootReferenceTarget`, stable в 157), путь режется по отправителю (`events::dispatch`).
        let init = untra_bindings::EventInit { bubbles: true, cancelable: true, composed: submitter.is_some() };
        let e = Event::new(cx, EventKind::Submit, "submit".into(), &init, true);
        e.set_submitter(cx, submitter);
        go = crate::events::dispatch(cx, Target::Node(form), e, None);
    }
    update(cx, form, |s| s.firing_submit = false);
    if go && !crate::html_dialog::submit_form(cx, form, submitter) {
        crate::submission::submit(cx, form, submitter);
    }
}

// --- textarea ---

pub(crate) fn normalize_newlines(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n")
}

pub(crate) fn textarea_value<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> String {
    let st = state(cx, el);
    // Значение без признака правки — у копии без детей ([`cloned_childless`]).
    if st.dirty_value || (!st.value.is_empty() && el.first_child(cx).is_none()) {
        st.value
    } else {
        normalize_newlines(&child_text_content(cx, el))
    }
}

impl untra_bindings::HTMLTextAreaElementMethods<Dom> for Node {
    fn labels<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::collections::NodeList> {
        crate::collections::NodeList::labels_of(cx, this)
    }

    crate::validity::constraint_methods!();
    autocomplete_methods!(|_, _| false);

    fn type_<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        "textarea".into()
    }

    fn default_value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        child_text_content(cx, this)
    }

    fn set_default_value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        crate::tree::replace_all_with_text(cx, this, value);
    }

    fn value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        textarea_value(cx, this)
    }

    fn set_value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        let old = textarea_value(cx, this);
        let v = normalize_newlines(&value);
        let changed = v != old;
        let len = u16len(&v);
        update(cx, this, |s| {
            s.dirty_value = true;
            s.value = v;
        });
        if changed {
            sel_write(cx, this, len, len, 0, len);
        }
    }

    fn text_length<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        u16len(&textarea_value(cx, this))
    }

    fn form<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        form_of(cx, this)
    }

    fn select<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        let len = u16len(&textarea_value(cx, this));
        sel_write_binding(cx, this, 0, len, 0, len);
    }

    fn selection_start<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        let len = u16len(&textarea_value(cx, this));
        sel_read(cx, this, len).0
    }

    fn set_selection_start<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: u32) {
        let len = u16len(&textarea_value(cx, this));
        set_sel_part(cx, this, len, |(_, e, d)| (value, e.max(value), d));
    }

    fn selection_end<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        let len = u16len(&textarea_value(cx, this));
        sel_read(cx, this, len).1
    }

    fn set_selection_end<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: u32) {
        let len = u16len(&textarea_value(cx, this));
        set_sel_part(cx, this, len, |(s, _, d)| (s, value, d));
    }

    fn selection_direction<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        dir_name(sel_dir(cx, this)).to_string()
    }

    fn set_selection_direction<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        let len = u16len(&textarea_value(cx, this));
        let d = dir_of(&value);
        set_sel_part(cx, this, len, |(s, e, _)| (s, e, d));
    }

    fn set_selection_range<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        start: u32,
        end: u32,
        direction: Option<String>,
    ) {
        let len = u16len(&textarea_value(cx, this));
        sel_write_binding(cx, this, start, end, dir_of(direction.as_deref().unwrap_or("")), len);
    }

    fn set_range_text<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, replacement: String) -> Fallible<()> {
        set_range_text(cx, this, &replacement, None)
    }

    fn set_range_text_2<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        replacement: String,
        start: u32,
        end: u32,
        selection_mode: untra_bindings::SelectionMode,
    ) -> Fallible<()> {
        set_range_text(cx, this, &replacement, Some((start, end, selection_mode)))
    }
}

// --- владелец-форма и «labelable» ---

/// `form` элемента формы (Blink `ListedElement::RetargetedForm`): владелец, перенацеленный в
/// дерево элемента — форма цели `referenceTarget` видна как её хозяин.
fn form_of<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let f = form_owner(cx, el)?;
    Some(crate::shadow::retarget(cx, f, el))
}

impl untra_bindings::HTMLButtonElementMethods<Dom> for Node {
    fn labels<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::collections::NodeList> {
        crate::collections::NodeList::labels_of(cx, this)
    }

    crate::validity::constraint_methods!();
    form_action_methods!();

    fn type_<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        crate::html_dialog::button_type(cx, this).into()
    }

    fn set_type<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        crate::element::set_attr_value(cx, this, crate::node::plain_name("type"), value);
    }

    fn command<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        crate::html_dialog::command_of(cx, this).map(|(_, name)| name).unwrap_or_default()
    }

    fn set_command<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        crate::element::set_attr_value(cx, this, crate::node::plain_name("command"), value);
    }

    fn form<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        form_of(cx, this)
    }
}

impl untra_bindings::HTMLFieldSetElementMethods<Dom> for Node {
    crate::validity::constraint_methods!();

    fn type_<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        "fieldset".into()
    }

    fn elements<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::collections::HtmlCollection> {
        crate::collections::HtmlCollection::get(cx, this, crate::collections::CollKind::FieldsetControls)
    }

    fn form<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        form_of(cx, this)
    }
}

impl untra_bindings::HTMLLegendElementMethods<Dom> for Node {
    /// Blink `HTMLLegendElement::formForBinding`: форма родителя `fieldset`, иначе `null`.
    fn form<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        let p = this.parent(cx).filter(|p| p.is_html_element("fieldset"))?;
        form_of(cx, p)
    }
}

impl untra_bindings::HTMLObjectElementMethods<Dom> for Node {
    /// Blink `HTMLObjectElement::formForBinding` (`ListedElement::RetargetedForm`).
    fn form<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        form_of(cx, this)
    }
}

/// HTML «labelable element».
fn labelable<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    if !el.is_element() {
        return false;
    }
    if el.is_html_element("input") {
        return input_type(cx, el) != "hidden";
    }
    if ["button", "meter", "output", "progress", "select", "textarea"].iter().any(|n| el.is_html_element(n)) {
        return true;
    }
    if crate::custom_elements::is_face(cx, el) {
        return true;
    }
    // Blink `HTMLElement::IsLabelable`: прочий HTML-элемент — по цели `referenceTarget` корня.
    el.is_html_element_any_ns()
        && crate::shadow::shadow_reference_target(cx, el).is_some_and(|t| t.is_html_element_any_ns() && labelable(cx, t))
}

/// Blink `HTMLLabelElement::Control` (html_label_element.cc:102): `label.control`, а у хозяина
/// с `referenceTarget` — его цель, если она HTML-элемент (`DynamicTo<HTMLElement>`), иначе нет.
pub(crate) fn label_target<'s>(cx: &mut Scope<'s, '_>, label: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let c = label_control(cx, label)?;
    match crate::shadow::shadow_reference_target(cx, c) {
        Some(t) => t.is_html_element_any_ns().then_some(t),
        None => Some(c),
    }
}

/// `label.control` (Blink `HTMLLabelElement::controlForBinding`): элемент по `for` в дереве
/// метки (должен быть «labelable»; метка вне документа и теневого дерева — `IsInTreeScope`
/// ложно — без цели), иначе первый «labelable» потомок.
pub(crate) fn label_control<'s>(cx: &mut Scope<'s, '_>, label: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    if let Some(id) = label.attribute(cx, "for") {
        let root = root_of(cx, label);
        if !root.is_document() && !root.is_shadow_root() {
            return None;
        }
        let e = crate::document::element_by_id(cx, root, &id)?;
        return labelable(cx, e).then_some(e);
    }
    let mut cur = crate::node::next_in_tree(cx, label, label);
    while let Some(n) = cur {
        if labelable(cx, n) {
            return Some(n);
        }
        cur = crate::node::next_in_tree(cx, n, label);
    }
    None
}

impl untra_bindings::HTMLLabelElementMethods<Dom> for Node {
    fn control<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        label_control(cx, this)
    }

    /// Blink `HTMLLabelElement::formForBinding`: форма элемента по цели `referenceTarget`
    /// (`Control`), перенацеленная в его дерево.
    fn form<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        let c = label_target(cx, this)?;
        form_of(cx, c)
    }
}

// --- output ---

/// Blink `HTMLProgressElement::max`: не положительное и не число — 1.
fn progress_max<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> f64 {
    let max = meter_attr(cx, el, "max", 1.0);
    if max > 0.0 { max } else { 1.0 }
}

impl untra_bindings::HTMLProgressElementMethods<Dom> for Node {
    fn labels<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::collections::NodeList> {
        crate::collections::NodeList::labels_of(cx, this)
    }

    /// Blink `HTMLProgressElement::value`: в пределах 0…`max`.
    fn value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        meter_attr(cx, this, "value", 0.0).max(0.0).min(progress_max(cx, this))
    }

    fn set_value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: f64) {
        meter_set(cx, this, "value", value.max(0.0));
    }

    /// Blink `HTMLProgressElement::position`: −1 без атрибута `value`.
    fn position<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
        if this.attribute(cx, "value").is_none() {
            return -1.0;
        }
        <Self as untra_bindings::HTMLProgressElementMethods<Dom>>::value(this, cx) / progress_max(cx, this)
    }
}

impl untra_bindings::HTMLOutputElementMethods<Dom> for Node {
    fn labels<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::collections::NodeList> {
        crate::collections::NodeList::labels_of(cx, this)
    }

    crate::validity::constraint_methods!();

    fn type_<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        "output".into()
    }

    /// Blink `HTMLOutputElement::htmlFor`: `DOMTokenList` атрибута `for` (`[SameObject]`).
    fn html_for<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::DomTokenList> {
        crate::DomTokenList::html_for(cx, this)
    }

    fn form<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        form_of(cx, this)
    }

    fn value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        <Node as untra_bindings::NodeMethods<Dom>>::text_content(this, cx).unwrap_or_default()
    }

    /// HTML: значение — `textContent`; первая запись сохраняет прежний текст как
    /// «значение по умолчанию» (флаг «default value override»).
    fn set_value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        let text = <Node as untra_bindings::NodeMethods<Dom>>::text_content(this, cx).unwrap_or_default();
        update(cx, this, |s| {
            if !s.dirty_value {
                s.dirty_value = true;
                s.value = text;
            }
        });
        crate::tree::replace_all_with_text(cx, this, value);
    }

    fn default_value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        let st = state(cx, this);
        if st.dirty_value {
            st.value
        } else {
            <Node as untra_bindings::NodeMethods<Dom>>::text_content(this, cx).unwrap_or_default()
        }
    }

    fn set_default_value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        if state(cx, this).dirty_value {
            update(cx, this, |s| s.value = value);
        } else {
            crate::tree::replace_all_with_text(cx, this, value);
        }
    }
}

// --- select и option ---

/// Выбор по списку `option` (прямые дети `select` и дети его `optgroup`): `f(i, option)`
/// возвращает `false` — остановить.
pub(crate) fn each_option<'s>(
    cx: &mut Scope<'s, '_>,
    select: Gc<'s, Node>,
    mut f: impl FnMut(&mut Scope<'s, '_>, usize, Gc<'s, Node>) -> bool,
) {
    let mut i = 0;
    let mut c = select.first_child(cx);
    while let Some(ch) = c {
        if ch.is_html_element("option") {
            if !f(cx, i, ch) {
                return;
            }
            i += 1;
        } else if ch.is_html_element("optgroup") {
            let mut g = ch.first_child(cx);
            while let Some(o) = g {
                if o.is_html_element("option") {
                    if !f(cx, i, o) {
                        return;
                    }
                    i += 1;
                }
                g = o.next_sibling(cx);
            }
        }
        c = ch.next_sibling(cx);
    }
}

pub(crate) fn option_count<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>) -> usize {
    let mut n = 0;
    each_option(cx, select, |_, _, _| {
        n += 1;
        true
    });
    n
}

/// Выбранность опции `opt` (Blink `HTMLOptionElement::Selected`): у одиночного `select` —
/// опция под его индексом выбора, иначе — собственная выбранность.
pub(crate) fn option_selected<'s>(cx: &mut Scope<'s, '_>, opt: Gc<'s, Node>) -> bool {
    match option_select(cx, opt) {
        Some(s) if !is_multiple(cx, s) => {
            let Some(me) = option_index(cx, s, opt) else { return false };
            single_index(cx, s) == Some(me)
        }
        _ => own_selectedness(cx, opt),
    }
}

/// `select` — владелец `option`: родитель либо родитель `optgroup`-родителя.
pub(crate) fn option_select<'s>(cx: &mut Scope<'s, '_>, opt: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let p = opt.parent(cx)?;
    if p.is_html_element("select") {
        return Some(p);
    }
    if p.is_html_element("optgroup") {
        let g = p.parent(cx)?;
        return g.is_html_element("select").then_some(g);
    }
    None
}

/// «Selectedness» самого `option` (без учёта правил `select`).
pub(crate) fn own_selectedness<'s>(cx: &mut Scope<'s, '_>, opt: Gc<'s, Node>) -> bool {
    let st = state(cx, opt);
    if st.dirty_checked { st.checked } else { opt.attribute(cx, "selected").is_some() }
}

pub(crate) fn set_selectedness<'s>(cx: &mut Scope<'s, '_>, opt: Gc<'s, Node>, v: bool) {
    update(cx, opt, |s| {
        s.dirty_checked = true;
        s.checked = v;
    });
}

pub(crate) fn is_multiple<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>) -> bool {
    select.attribute(cx, "multiple").is_some()
}

/// HTML «display size» (`size` — целое > 0, иначе 4 у `multiple` и 1 у остальных).
pub(crate) fn display_size<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>) -> u32 {
    let n = select
        .attribute(cx, "size")
        .and_then(|v| {
            let t = v.trim_start_matches(is_ws);
            let d: String = t.chars().take_while(char::is_ascii_digit).collect();
            d.parse::<u32>().ok()
        })
        .filter(|n| *n > 0);
    n.unwrap_or(if is_multiple(cx, select) { 4 } else { 1 })
}

pub(crate) fn option_disabled<'s>(cx: &mut Scope<'s, '_>, opt: Gc<'s, Node>) -> bool {
    opt.attribute(cx, "disabled").is_some()
        || opt
            .parent(cx)
            .is_some_and(|p| p.is_html_element("optgroup") && p.attribute(cx, "disabled").is_some())
}

/// Blink `HTMLSelectElement::UsesMenuList` (`UpdateUsesMenuList`): у `multiple` — только при
/// `size` = 1, у остальных — `size` ≤ 1 (`size_` — `ParseHTMLNonNegativeInteger`, ошибка — 0).
pub fn uses_menu_list<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>) -> bool {
    let multiple = is_multiple(cx, select);
    menu_list(multiple, select.attribute(cx, "size").as_deref())
}

fn menu_list(multiple: bool, size: Option<&str>) -> bool {
    let n = size.map(|v| non_negative_int(v).unwrap_or(0));
    if multiple { n == Some(1) } else { n.unwrap_or(0) <= 1 }
}

/// Число элементов списка `select` (Blink `GetListItems`): `option`, `hr` и `optgroup` в
/// обходе [`each_option`] (дети и дети `optgroup`).
fn list_item_count<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>) -> usize {
    let item = |n: Gc<'s, Node>| n.is_html_element("option") || n.is_html_element("hr");
    let mut count = 0;
    let mut c = select.first_child(cx);
    while let Some(ch) = c {
        if item(ch) {
            count += 1;
        } else if ch.is_html_element("optgroup") {
            count += 1;
            let mut g = ch.first_child(cx);
            while let Some(o) = g {
                count += usize::from(item(o));
                g = o.next_sibling(cx);
            }
        }
        c = ch.next_sibling(cx);
    }
    count
}

/// Blink `ListBoxSelectType::SelectAll` (`select` без выпадающего списка, `FrameSelection::
/// SelectAll`): у `multiple` с боксом выбраны все `option` с боксом и без `disabled` (диапазон
/// от первого до последнего выбираемого, `UpdateListBoxSelection`); затем `ListBoxOnChange`:
/// выбор изменился — `input` и `change`, пустой список — только `change`.
pub(crate) fn list_box_select_all<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>) {
    if !crate::mouse_select::has_layout(cx, select) || !is_multiple(cx, select) {
        return;
    }
    let mut changed = false;
    each_option(cx, select, |cx, _, o| {
        if !option_disabled(cx, o) && crate::mouse_select::has_layout(cx, o) {
            changed |= !own_selectedness(cx, o);
            set_selectedness(cx, o, true);
        }
        true
    });
    if list_item_count(cx, select) == 0 {
        fire_bubbling(cx, select, "change", false);
    } else if changed {
        fire_bubbling(cx, select, "input", true);
        fire_bubbling(cx, select, "change", false);
    }
}

/// Номер выбранного `option` в `select` с одиночным выбором: последний с «selectedness»
/// «истина»; иначе при «display size» 1 — первый не выключенный (HTML «ask for a
/// reset»), если выбор не сброшен явно (`dirty_value` у `select`).
fn single_index<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>) -> Option<usize> {
    let mut last = None;
    let mut first_enabled = None;
    each_option(cx, select, |cx, i, o| {
        if own_selectedness(cx, o) {
            last = Some(i);
        }
        if first_enabled.is_none() && !option_disabled(cx, o) {
            first_enabled = Some(i);
        }
        true
    });
    if last.is_some() {
        return last;
    }
    if state(cx, select).dirty_value || display_size(cx, select) > 1 {
        return None;
    }
    first_enabled
}

pub(crate) fn selected_index<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>) -> i32 {
    if is_multiple(cx, select) {
        let mut r = -1;
        each_option(cx, select, |cx, i, o| {
            if own_selectedness(cx, o) {
                r = i as i32;
                return false;
            }
            true
        });
        r
    } else {
        single_index(cx, select).map_or(-1, |i| i as i32)
    }
}

pub(crate) fn option_at<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>, idx: usize) -> Option<Gc<'s, Node>> {
    let mut r = None;
    each_option(cx, select, |_, i, o| {
        if i == idx {
            r = Some(o);
            return false;
        }
        true
    });
    r
}

pub(crate) fn option_index<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>, opt: Gc<'s, Node>) -> Option<usize> {
    let mut r = None;
    each_option(cx, select, |_, i, o| {
        if Gc::ptr_eq(o, opt) {
            r = Some(i);
            return false;
        }
        true
    });
    r
}

/// «Selectedness» всех `option` — ложь, кроме номера `only`; выбор не сбрасывается
/// «по умолчанию», если `only` пуст.
fn select_only<'s>(cx: &mut Scope<'s, '_>, select: Gc<'s, Node>, only: Option<usize>) {
    each_option(cx, select, |cx, i, o| {
        set_selectedness(cx, o, Some(i) == only);
        true
    });
    update(cx, select, |s| s.dirty_value = only.is_none());
    let chosen = only.and_then(|i| option_at(cx, select, i));
    crate::select_type::did_select_option(cx, select, chosen, true);
}

/// HTML «collapse and strip ASCII whitespace» текста потомков без `script`.
pub(crate) fn option_text<'s>(cx: &mut Scope<'s, '_>, opt: Gc<'s, Node>) -> String {
    let mut raw = String::new();
    let mut cur = opt.first_child(cx);
    // Обход в глубину с пропуском поддеревьев `script` (HTML и SVG).
    while let Some(n) = cur {
        let skip = n.is_element() && n.qual_name().is_some_and(|q| &*q.local == "script");
        if n.is_text() {
            raw.push_str(&n.data(cx));
        }
        cur = match (skip, n.first_child(cx)) {
            (false, Some(c)) => Some(c),
            _ => {
                let mut x = n;
                loop {
                    if Gc::ptr_eq(x, opt) {
                        break None;
                    }
                    if let Some(s) = x.next_sibling(cx) {
                        break Some(s);
                    }
                    match x.parent(cx) {
                        Some(p) if !Gc::ptr_eq(p, opt) => x = p,
                        _ => break None,
                    }
                }
            }
        };
    }
    let mut out = String::new();
    for w in raw.split(is_ws).filter(|w| !w.is_empty()) {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(w);
    }
    out
}

impl untra_bindings::HTMLOptionElementMethods<Dom> for Node {
    fn factory_option<'s>(
        cx: &mut Scope<'s, '_>,
        text: String,
        value: Option<String>,
        default_selected: bool,
        selected: bool,
    ) -> untra_js::Fallible<Gc<'s, Node>> {
        let doc = crate::document::current_document(cx);
        let el = Node::new_element(cx, crate::document::html_qual("option"), Vec::new());
        el.set_owner(cx, doc);
        crate::tree::replace_all_with_text(cx, el, text);
        if let Some(v) = value {
            crate::element::set_attr_value(cx, el, crate::node::plain_name("value"), v);
        }
        if default_selected {
            crate::element::set_attr_value(cx, el, crate::node::plain_name("selected"), String::new());
        }
        if selected {
            set_selectedness(cx, el, true);
        }
        Ok(el)
    }

    fn form<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        let s = option_select(cx, this)?;
        form_owner(cx, s)
    }

    fn text<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        option_text(cx, this)
    }

    fn set_text<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        crate::tree::replace_all_with_text(cx, this, value);
    }

    fn value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        match this.attribute(cx, "value") {
            Some(v) => v,
            None => option_text(cx, this),
        }
    }

    fn set_value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        crate::element::set_attr_value(cx, this, crate::node::plain_name("value"), value);
    }

    fn label<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        match this.attribute(cx, "label").filter(|l| !l.is_empty()) {
            Some(l) => l,
            None => option_text(cx, this),
        }
    }

    fn set_label<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        crate::element::set_attr_value(cx, this, crate::node::plain_name("label"), value);
    }

    fn index<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> i32 {
        option_select(cx, this).and_then(|s| option_index(cx, s, this)).map_or(0, |i| i as i32)
    }

    fn selected<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        option_selected(cx, this)
    }

    fn set_selected<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: bool) {
        set_selectedness(cx, this, value);
        if let Some(s) = option_select(cx, this) {
            if value && !is_multiple(cx, s) {
                each_option(cx, s, |cx, _, o| {
                    if !Gc::ptr_eq(o, this) {
                        set_selectedness(cx, o, false);
                    }
                    true
                });
            }
            if value {
                update(cx, s, |st| st.dirty_value = false);
                let multiple = is_multiple(cx, s);
                crate::select_type::did_select_option(cx, s, Some(this), !multiple);
            }
        }
    }
}

pub(crate) const MAX_OPTIONS: u32 = 100_000;

impl untra_bindings::HTMLSelectElementMethods<Dom> for Node {
    fn labels<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::collections::NodeList> {
        crate::collections::NodeList::labels_of(cx, this)
    }

    crate::validity::constraint_methods!();
    autocomplete_methods!(|_, _| false);

    fn type_<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        if is_multiple(cx, this) { "select-multiple" } else { "select-one" }.into()
    }

    fn value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        let i = selected_index(cx, this);
        if i < 0 {
            return String::new();
        }
        match option_at(cx, this, i as usize) {
            Some(o) => <Node as untra_bindings::HTMLOptionElementMethods<Dom>>::value(o, cx),
            None => String::new(),
        }
    }

    fn set_value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        let mut found = None;
        each_option(cx, this, |cx, i, o| {
            if <Node as untra_bindings::HTMLOptionElementMethods<Dom>>::value(o, cx) == value {
                found = Some(i);
                return false;
            }
            true
        });
        select_only(cx, this, found);
    }

    fn selected_index<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> i32 {
        selected_index(cx, this)
    }

    fn set_selected_index<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: i32) {
        let only = usize::try_from(value).ok().filter(|i| *i < option_count(cx, this));
        select_only(cx, this, only);
    }

    fn length<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        option_count(cx, this) as u32
    }

    /// HTML: больше текущей длины — добавляются пустые `option`, меньше — удаляются
    /// последние; свыше 100000 — ничего.
    fn set_length<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: u32) -> Fallible<()> {
        let cur = option_count(cx, this) as u32;
        if value > cur {
            if value > MAX_OPTIONS {
                return Ok(());
            }
            let doc = crate::node::doc_of(cx, this);
            for _ in cur..value {
                let o = Node::new_element(cx, crate::document::html_qual("option"), Vec::new());
                o.set_owner(cx, doc);
                crate::tree::insert_node(cx, this, o, None, false);
            }
        } else {
            for i in (value as usize..cur as usize).rev() {
                if let Some(o) = option_at(cx, this, i) {
                    crate::tree::remove_node(cx, o, false);
                }
            }
        }
        Ok(())
    }

    fn options<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::collections::HtmlCollection> {
        crate::collections::HtmlCollection::get(cx, this, crate::collections::CollKind::Options)
    }

    fn selected_options<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
    ) -> Gc<'s, crate::collections::HtmlCollection> {
        crate::collections::HtmlCollection::get(cx, this, crate::collections::CollKind::SelectedOptions)
    }

    fn form<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        form_of(cx, this)
    }

    fn item<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Option<Gc<'s, Node>> {
        option_at(cx, this, index as usize)
    }

    fn named_item<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) -> Option<Gc<'s, Node>> {
        let options = <Self as untra_bindings::HTMLSelectElementMethods<Dom>>::options(this, cx);
        <crate::collections::HtmlCollection as untra_bindings::HTMLCollectionMethods<Dom>>::named_item(options, cx, name)
    }

    /// Blink `HTMLSelectElement::add`: `before` — ребёнок `select` или номер `option` (вставка
    /// в родителя этого `option`; нет такого — в конец `select`).
    fn add<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        element: untra_bindings::HTMLOptGroupElementOrHTMLOptionElement<'s, Dom>,
        before: Option<untra_bindings::HTMLElementOrLong<'s, Dom>>,
    ) -> Fallible<()> {
        use untra_bindings::{HTMLElementOrLong as B, HTMLOptGroupElementOrHTMLOptionElement as E};
        let (E::HTMLOptGroupElement(el) | E::HTMLOptionElement(el)) = element;
        let (parent, before) = match before {
            None => (this, None),
            Some(B::HTMLElement(b)) => (this, Some(b)),
            Some(B::Long(i)) => {
                let o = usize::try_from(i).ok().and_then(|i| option_at(cx, this, i));
                (o.and_then(|o| o.parent(cx)).unwrap_or(this), o)
            }
        };
        crate::tree::pre_insert(cx, el, parent, before)
    }

    /// `remove()` — `ChildNode.remove` самого `select`.
    fn remove<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<()> {
        crate::tree::remove(cx, this)
    }

    /// `remove(index)`: снимает `option` с этим номером.
    fn remove_2<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: i32) {
        if let Some(o) = usize::try_from(index).ok().and_then(|i| option_at(cx, this, i)) {
            crate::tree::remove_node(cx, o, false);
        }
    }

    fn indexed_set<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        index: u32,
        value: Option<Gc<'s, Node>>,
    ) -> Fallible<()> {
        crate::collections::options_set(cx, this, index, value)
    }
}

// --- состояния для селекторов ---

pub(crate) fn is_submit_button<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    if el.is_html_element("input") {
        return matches!(input_type(cx, el), "submit" | "image");
    }
    el.is_html_element("button")
        && <Node as untra_bindings::HTMLButtonElementMethods<Dom>>::type_(el, cx) == "submit"
}

/// `:default`: отмеченный по умолчанию `checkbox`/`radio`, `option` с `selected`, первая
/// кнопка отправки формы.
pub(crate) fn is_default<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    if el.is_html_element("input") && matches!(input_type(cx, el), "checkbox" | "radio") {
        return el.attribute(cx, "checked").is_some();
    }
    if el.is_html_element("option") {
        return el.attribute(cx, "selected").is_some();
    }
    if !is_submit_button(cx, el) {
        return false;
    }
    let Some(owner) = form_owner(cx, el) else { return false };
    let mut cur = crate::node::next_in_tree(cx, owner, owner);
    // Первая кнопка отправки формы в порядке дерева (внутри формы).
    while let Some(n) = cur {
        if is_submit_button(cx, n) && form_owner(cx, n).is_some_and(|o| Gc::ptr_eq(o, owner)) {
            return Gc::ptr_eq(n, el);
        }
        cur = crate::node::next_in_tree(cx, n, owner);
    }
    false
}

/// `:indeterminate`: `checkbox` с признаком, `radio` группы без отмеченной, `progress`
/// без `value`.
pub(crate) fn is_indeterminate<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    if el.is_html_element("progress") {
        return el.attribute(cx, "value").is_none();
    }
    if !el.is_html_element("input") {
        return false;
    }
    match input_type(cx, el) {
        "checkbox" => state(cx, el).indeterminate,
        "radio" => {
            if checked(cx, el) {
                return false;
            }
            let name = el.attribute(cx, "name").unwrap_or_default();
            if name.is_empty() {
                return true;
            }
            let owner = form_owner(cx, el);
            let root = root_of(cx, el);
            let mut cur = crate::node::next_in_tree(cx, root, root);
            while let Some(n) = cur {
                if n.is_html_element("input")
                    && input_type(cx, n) == "radio"
                    && n.attribute(cx, "name").as_deref() == Some(name.as_str())
                    && checked(cx, n)
                {
                    let o = form_owner(cx, n);
                    let same = match (owner, o) {
                        (Some(a), Some(b)) => Gc::ptr_eq(a, b),
                        (None, None) => true,
                        _ => false,
                    };
                    if same {
                        return false;
                    }
                }
                cur = crate::node::next_in_tree(cx, n, root);
            }
            true
        }
        _ => false,
    }
}

/// `:placeholder-shown`: есть атрибут `placeholder` и значение пусто.
pub(crate) fn placeholder_shown<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    if el.attribute(cx, "placeholder").is_none() {
        return false;
    }
    if el.is_html_element("textarea") {
        return textarea_value(cx, el).is_empty();
    }
    el.is_html_element("input")
        && matches!(input_type(cx, el), "text" | "search" | "tel" | "url" | "email" | "password" | "number")
        && input_value(cx, el).is_empty()
}

// --- форма: список элементов, события, отправка и сброс ---

/// HTML «listed element» (`form.elements`).
pub(crate) fn listed<'s>(el: Gc<'s, Node>) -> bool {
    ["button", "fieldset", "input", "object", "output", "select", "textarea"].iter().any(|n| el.is_html_element(n))
}

/// [`listed`] или `formAssociated`-элемент.
pub(crate) fn listed_any<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    listed(el) || crate::custom_elements::is_face(cx, el)
}

/// Элементы формы в порядке дерева: `f(el)` — `false` останавливает обход.
pub(crate) fn each_listed<'s>(
    cx: &mut Scope<'s, '_>,
    form: Gc<'s, Node>,
    mut f: impl FnMut(&mut Scope<'s, '_>, Gc<'s, Node>) -> bool,
) {
    let mut cur = next_listed_node(cx, form, None);
    while let Some(n) = cur {
        if n.is_element() && listed_any(cx, n) && form_owner(cx, n).is_some_and(|o| Gc::ptr_eq(o, form)) && !f(cx, n) {
            return;
        }
        cur = next_listed_node(cx, form, Some(n));
    }
}

/// Blink `HTMLFormElement::GetReferenceTargetScope`: корень области дерева самого внешнего
/// хозяина из цепочки, чья цель `referenceTarget` (`form`) — эта форма; `None` — форма не цель.
fn reference_target_scope<'s>(cx: &mut Scope<'s, '_>, form: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let mut scope = None;
    let root = root_of(cx, form);
    let mut host = crate::shadow::host_of(cx, root);
    while let Some(h) = host
        && crate::shadow::shadow_reference_target(cx, h).is_some_and(|t| Gc::ptr_eq(t, form))
    {
        let r = crate::shadow::tree_scope_root(cx, h);
        scope = Some(r);
        host = crate::shadow::host_of(cx, r);
    }
    scope
}

/// Узел обхода кандидатов в элементы формы после `cur` (`None` — первый; Blink
/// `HTMLFormElement::CollectAndCacheListedElements`): у формы — цели `referenceTarget` —
/// от области самого внешнего такого хозяина с заходом в теневые деревья хозяев, чья цель —
/// форма (`CollectListedElementsForReferenceTarget`), иначе всё дерево формы.
pub(crate) fn next_listed_node<'s>(cx: &mut Scope<'s, '_>, form: Gc<'s, Node>, cur: Option<Gc<'s, Node>>) -> Option<Gc<'s, Node>> {
    match reference_target_scope(cx, form) {
        Some(scope) => crate::collections::next_through_targets(cx, form, cur.unwrap_or(scope), scope),
        None => {
            let top = root_of(cx, form);
            crate::node::next_in_tree(cx, cur.unwrap_or(top), top)
        }
    }
}

/// Ближайший предок-форма: владелец `img` (атрибут `form` у него ничего не значит).
pub(crate) fn ancestor_form<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let mut cur = el.parent(cx);
    while let Some(p) = cur {
        if p.is_html_element("form") {
            return Some(p);
        }
        cur = p.parent(cx);
    }
    None
}

/// `el` — поле или `img` формы `form` (Blink `ListedElements`, `ImageElements`).
pub(crate) fn belongs_to<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, form: Gc<'s, Node>) -> bool {
    let owner = if el.is_html_element("img") { ancestor_form(cx, el) } else { form_owner(cx, el) };
    owner.is_some_and(|o| Gc::ptr_eq(o, form))
}

/// Собирает в `out` элементы `form.elements` и `img` формы `form` в порядке дерева; `known` — прошлый
/// обход, если поля вне формы с тех пор не менялись.
pub(crate) fn controls_and_images<'s>(
    cx: &mut Scope<'s, '_>,
    form: Gc<'s, Node>,
    known: Option<Gc<'s, crate::collections::form_names::FormFields>>,
    out: Gc<'s, crate::collections::form_names::FormFields>,
) -> crate::collections::form_names::FieldWalk {
    use crate::collections::form_names::FieldWalk;
    // Корень обхода один на весь обход (как в [`next_listed_node`]): дерево здесь не меняется.
    let target = reference_target_scope(cx, form);
    let known = if target.is_some() { None } else { known };
    let top = target.unwrap_or_else(|| if known.is_some() { form } else { root_of(cx, form) });
    if let Some(k) = known {
        out.push_known(cx, k, true);
    }
    let mut before = !Gc::ptr_eq(top, form);
    let mut cur = top;
    loop {
        let next = match target {
            Some(scope) => crate::collections::next_through_targets(cx, form, cur, scope),
            None => crate::node::next_in_tree(cx, cur, top),
        };
        let Some(n) = next else { break };
        cur = n;
        if !n.is_element() {
            continue;
        }
        if Gc::ptr_eq(n, form) {
            before = false;
        } else if n.is_html_element("img") {
            if belongs_to(cx, n, form) {
                out.images.push(cx, n);
            }
        } else if listed_any(cx, n) {
            let has_form = n.with_attribute(cx, "form", |v| v.map(crate::collections::form_names::owned_by_id).is_some());
            if is_form_control_of(cx, form, n) {
                if has_form && !crate::node::is_inclusive_ancestor(cx, form, n) {
                    out.push_outside(cx, n, before);
                } else {
                    out.controls.push(cx, n);
                }
            }
        }
    }
    if let Some(k) = known {
        out.push_known(cx, k, false);
        return FieldWalk::Form;
    }
    if target.is_some() { FieldWalk::Targets } else { FieldWalk::Tree }
}

/// Копия `to` поля `from`: введённое значение (Blink
/// `HTMLTextAreaElement::CloneNonAttributePropertiesFrom`), выделение — в начале.
pub(crate) fn cloned<'s>(cx: &mut Scope<'s, '_>, from: Gc<'s, Node>, to: Gc<'s, Node>) {
    // Blink `HTMLInputElement::CloneNonAttributePropertiesFrom` обновляет редактор копии.
    if to.is_html_element("input") {
        editor_written(cx, to, true, false);
    }
    if !from.is_html_element("textarea") {
        return;
    }
    let s = state(cx, from);
    if s.dirty_value {
        update(cx, to, |t| {
            t.dirty_value = true;
            t.value = s.value;
        });
    }
}

/// `cloneNode(false)`: значение нетронутой `textarea` остаётся у копии и без детей — Blink копирует
/// `Value()`, а пересчитывает его только `ChildrenChanged`.
pub(crate) fn cloned_childless<'s>(cx: &mut Scope<'s, '_>, from: Gc<'s, Node>, to: Gc<'s, Node>) {
    if from.is_html_element("textarea") && !state(cx, from).dirty_value {
        let v = textarea_value(cx, from);
        if !v.is_empty() {
            update(cx, to, |t| t.value = v);
        }
    }
}

/// Элемент `n` входит в `form.elements` формы `form`.
pub(crate) fn is_form_control_of<'s>(cx: &mut Scope<'s, '_>, form: Gc<'s, Node>, n: Gc<'s, Node>) -> bool {
    listed_any(cx, n)
        && !(n.is_html_element("input") && input_type(cx, n) == "image")
        && form_owner(cx, n).is_some_and(|o| Gc::ptr_eq(o, form))
}

fn in_datalist<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    let mut cur = el.parent(cx);
    while let Some(p) = cur {
        if p.is_html_element("datalist") {
            return true;
        }
        cur = p.parent(cx);
    }
    false
}

/// Проверка `submitter` (`FormData(form, submitter)`, `requestSubmit`).
fn check_submitter<'s>(cx: &mut Scope<'s, '_>, form: Gc<'s, Node>, s: Gc<'s, Node>) -> Fallible<()> {
    if !s.is_element() || !is_submit_button(cx, s) {
        return Err(Error::Type("The specified element is not a submit button.".into()));
    }
    if !form_owner(cx, s).is_some_and(|o| Gc::ptr_eq(o, form)) {
        return Err(dom_err("NotFoundError", "The specified element is not owned by this form element."));
    }
    Ok(())
}

/// Blink `TextControlElement::DirectionForFormData` по значениям `dir` элемента и его
/// HTML-предков (`dirs`, от элемента вверх): первое `ltr`/`rtl` (ASCII без учёта регистра;
/// как записано); `auto` — направленность элемента (её нет: «ltr», долг SPEC); у `tel` (`tel`)
/// элемент без `dir` обрывает поиск; иначе «ltr».
fn direction_from_dirs(dirs: impl IntoIterator<Item = Option<String>>, tel: bool) -> String {
    for dir in dirs {
        let Some(dir) = dir else {
            if tel {
                break;
            }
            continue;
        };
        if dir.eq_ignore_ascii_case("rtl") || dir.eq_ignore_ascii_case("ltr") {
            return dir;
        }
        if dir.eq_ignore_ascii_case("auto") {
            break;
        }
    }
    "ltr".into()
}

fn direction_for_form_data<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> String {
    let tel = el.is_html_element("input") && input_type(cx, el) == "tel";
    let mut dirs = Vec::new();
    let mut cur = Some(el);
    while let Some(e) = cur {
        dirs.push(e.attribute(cx, "dir"));
        cur = e.parent(cx);
        while let Some(p) = cur.filter(|p| !p.is_html_element_any_ns()) {
            cur = p.parent(cx);
        }
    }
    direction_from_dirs(dirs, tel)
}

/// Типы `input` с записью `dirname` (Blink `IsAutoDirectionalityFormAssociated`: текстовые,
/// `hidden`, кнопки; у `reset`/`button` записей нет, у `image` — нет).
fn has_dirname_entry(ty: &str) -> bool {
    matches!(ty, "text" | "search" | "tel" | "url" | "email" | "password" | "hidden" | "submit")
}

/// Blink `HiddenInputType::AppendToFormData`: скрытое поле `_charset_` (ASCII без учёта
/// регистра) даёт имя кодировки списка.
fn is_charset_field(ty: &str, name: &str) -> bool {
    ty == "hidden" && name.eq_ignore_ascii_case("_charset_")
}

/// Запись `dirname` элемента (Blink `InputType::AppendToFormData`,
/// `HTMLTextAreaElement::AppendToFormData`): атрибут задан — `<dirname>=ltr|rtl`.
fn push_dirname<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, out: &mut Vec<FormEntry>) {
    if let Some(name) = el.attribute(cx, "dirname") {
        let value = direction_for_form_data(cx, el);
        out.push(FormEntry::Text { name, value });
    }
}

/// HTML «constructing the entry list» без события (Blink `HTMLFormElement::ConstructEntryList`,
/// `AppendToFormData` элементов) в кодировке `charset` (имя — значение `_charset_`).
pub(crate) fn entries<'s>(
    cx: &mut Scope<'s, '_>,
    form: Gc<'s, Node>,
    submitter: Option<Gc<'s, Node>>,
    charset: &str,
) -> Fallible<Vec<FormEntry>> {
    if let Some(s) = submitter {
        check_submitter(cx, form, s)?;
    }
    let mut out = Vec::new();
    each_listed(cx, form, |cx, el| {
        if crate::html_element::is_disabled_form_control(cx, el) {
            return true;
        }
        let name = el.attribute(cx, "name").unwrap_or_default();
        if crate::custom_elements::is_face(cx, el) {
            if let Some(i) = crate::custom_elements::internals_of(cx, el) {
                i.append_entries(cx, &name, &mut out);
            }
            return true;
        }
        let is_submitter = submitter.is_some_and(|s| Gc::ptr_eq(s, el));
        if el.is_html_element("input") {
            let ty = input_type(cx, el);
            match ty {
                "image" => {
                    if is_submitter {
                        let p = if name.is_empty() { String::new() } else { format!("{name}.") };
                        out.push(FormEntry::Text { name: format!("{p}x"), value: "0".into() });
                        out.push(FormEntry::Text { name: format!("{p}y"), value: "0".into() });
                    }
                    return true;
                }
                "reset" | "button" => return true,
                _ => {}
            }
            if name.is_empty() {
                return true;
            }
            match ty {
                // Blink `SubmitInputType::AppendToFormData`: `dirname` — у любой кнопки, значение —
                // только у отправителя.
                "submit" => {
                    push_dirname(cx, el, &mut out);
                    if is_submitter {
                        let value = input_value(cx, el);
                        out.push(FormEntry::Text { name, value });
                    }
                }
                "checkbox" | "radio" if !checked(cx, el) => {}
                "file" => {
                    let files = crate::file_list::chosen(cx, el);
                    if files.is_empty() {
                        out.push(FormEntry::EmptyFile { name });
                        return true;
                    }
                    for f in files {
                        out.push(FormEntry::File { name: name.clone(), file: f });
                    }
                }
                _ if is_charset_field(ty, &name) => {
                    out.push(FormEntry::Text { name, value: charset.to_owned() });
                }
                _ => {
                    let value = input_value(cx, el);
                    out.push(FormEntry::Text { name, value });
                    if has_dirname_entry(ty) {
                        push_dirname(cx, el, &mut out);
                    }
                }
            }
        } else if el.is_html_element("button") {
            if is_submitter && !name.is_empty() {
                let value = el.attribute(cx, "value").unwrap_or_default();
                out.push(FormEntry::Text { name, value });
            }
        } else if el.is_html_element("textarea") {
            if !name.is_empty() {
                let value = textarea_value(cx, el);
                out.push(FormEntry::Text { name, value });
                push_dirname(cx, el, &mut out);
            }
        } else if el.is_html_element("select") && !name.is_empty() {
            let multiple = is_multiple(cx, el);
            let single = if multiple { None } else { single_index(cx, el) };
            let mut vals = Vec::new();
            each_option(cx, el, |cx, i, o| {
                let on = if multiple { own_selectedness(cx, o) } else { single == Some(i) };
                if on && !option_disabled(cx, o) {
                    vals.push(<Node as untra_bindings::HTMLOptionElementMethods<Dom>>::value(o, cx));
                }
                true
            });
            for value in vals {
                out.push(FormEntry::Text { name: name.clone(), value });
            }
        }
        true
    });
    Ok(out)
}

/// Список записей для отправки (Blink `HTMLFormElement::ConstructEntryList` с кодировкой
/// отправки): записи в `FormData`, событие `formdata` с ним; итог — его записи после событий.
pub(crate) fn construct_entry_list<'s>(
    cx: &mut Scope<'s, '_>,
    form: Gc<'s, Node>,
    submitter: Option<Gc<'s, Node>>,
    charset: &str,
) -> Option<Gc<'s, FormData>> {
    let list = entries(cx, form, submitter, charset).ok()?;
    let fd = <FormData as untra_bindings::FormDataMethods<Dom>>::constructor(cx, None, None).ok()?;
    for e in list {
        match e {
            FormEntry::Text { name, value } => <FormData as untra_bindings::FormDataMethods<Dom>>::append(fd, cx, name, value),
            FormEntry::File { name, file } => {
                let f = file.get(cx);
                <FormData as untra_bindings::FormDataMethods<Dom>>::append_2(fd, cx, name, f, None);
            }
            FormEntry::EmptyFile { name } => {
                let b = untra_web::Blob::new(cx, Vec::new(), "application/octet-stream");
                <FormData as untra_bindings::FormDataMethods<Dom>>::append_2(fd, cx, name, b, Some(String::new()));
            }
        }
    }
    <Node as FormEntries<Node>>::fire_formdata(form, cx, fd);
    Some(fd)
}

impl FormEntries<Node> for Node {
    /// `new FormData(form, submitter)`: кодировка — UTF-8 (Blink `FormData(form)`).
    fn entry_list<'s>(
        form: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        submitter: Option<Gc<'s, Node>>,
    ) -> Fallible<Vec<FormEntry>> {
        entries(cx, form, submitter, "UTF-8")
    }

    fn fire_formdata<'s>(form: Gc<'s, Self>, cx: &mut Scope<'s, '_>, data: Gc<'s, FormData>) {
        let init = untra_bindings::EventInit { bubbles: true, cancelable: false, composed: false };
        let e = Event::new(cx, EventKind::FormData, "formdata".into(), &init, true);
        e.set_form_data(cx, Some(data));
        let outer = update(cx, form, |s| std::mem::replace(&mut s.constructing_entries, true));
        crate::events::dispatch(cx, Target::Node(form), e, None);
        update(cx, form, |s| s.constructing_entries = outer);
    }
}

impl untra_bindings::SubmitEventMethods<Dom> for Event {
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        type_: String,
        init: untra_bindings::SubmitEventInit<'s, Dom>,
    ) -> Fallible<Gc<'s, Self>> {
        let e = Event::new(cx, EventKind::Submit, type_, &init.base, false);
        e.set_submitter(cx, init.submitter);
        Ok(e)
    }

    fn submitter<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        this.submitter(cx)
    }
}

impl untra_bindings::FormDataEventMethods<Dom> for Event {
    fn constructor<'s>(
        cx: &mut Scope<'s, '_>,
        type_: String,
        init: untra_bindings::FormDataEventInit<'s, Dom>,
    ) -> Fallible<Gc<'s, Self>> {
        let e = Event::new(cx, EventKind::FormData, type_, &init.base, false);
        e.set_form_data(cx, Some(init.form_data));
        Ok(e)
    }

    fn form_data<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, FormData> {
        this.form_data(cx).expect("formData события")
    }
}

// --- проверка ограничений ---

/// Кандидат на проверку ограничений: не выключен, не в `datalist`, тип и `readonly` не
/// «исключают» элемент.
pub(crate) fn candidate<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    if crate::html_element::is_disabled_form_control(cx, el) || in_datalist(cx, el) {
        return false;
    }
    if el.is_html_element("input") {
        let ty = input_type(cx, el);
        if matches!(ty, "hidden" | "reset" | "button" | "image") {
            return false;
        }
        return !(el.attribute(cx, "readonly").is_some()
            && !matches!(ty, "checkbox" | "radio" | "file" | "submit" | "range" | "color"));
    }
    if el.is_html_element("textarea") || crate::custom_elements::internals_form_associated(cx, el) {
        return el.attribute(cx, "readonly").is_none();
    }
    el.is_html_element("select")
        || (el.is_html_element("button")
            && <Node as untra_bindings::HTMLButtonElementMethods<Dom>>::type_(el, cx) == "submit")
}

/// HTML «suffering from being missing».
pub(crate) fn value_missing<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    if el.attribute(cx, "required").is_none() || !candidate(cx, el) {
        return false;
    }
    if el.is_html_element("input") {
        return match input_type(cx, el) {
            "checkbox" => !checked(cx, el),
            "radio" => {
                if checked(cx, el) {
                    return false;
                }
                let name = el.attribute(cx, "name").unwrap_or_default();
                if name.is_empty() {
                    return true;
                }
                let owner = form_owner(cx, el);
                let root = root_of(cx, el);
                let mut cur = crate::node::next_in_tree(cx, root, root);
                while let Some(n) = cur {
                    if n.is_html_element("input")
                        && input_type(cx, n) == "radio"
                        && n.attribute(cx, "name").as_deref() == Some(name.as_str())
                        && checked(cx, n)
                    {
                        let o = form_owner(cx, n);
                        let same = match (owner, o) {
                            (Some(a), Some(b)) => Gc::ptr_eq(a, b),
                            (None, None) => true,
                            _ => false,
                        };
                        if same {
                            return false;
                        }
                    }
                    cur = crate::node::next_in_tree(cx, n, root);
                }
                true
            }
            "file" => crate::file_list::chosen(cx, el).is_empty(),
            "submit" | "range" | "color" => false,
            _ => input_value(cx, el).is_empty(),
        };
    }
    if el.is_html_element("textarea") {
        return textarea_value(cx, el).is_empty();
    }
    if el.is_html_element("select") {
        let multiple = is_multiple(cx, el);
        if multiple {
            return selected_index(cx, el) < 0;
        }
        let i = selected_index(cx, el);
        if i < 0 {
            return true;
        }
        // Выбран «placeholder label option»: первый `option`-ребёнок с пустым значением
        // у `select` с одиночным выбором и «display size» 1.
        if i == 0 && display_size(cx, el) == 1 {
            let first = option_at(cx, el, 0);
            return first.is_some_and(|o| {
                o.parent(cx).is_some_and(|p| Gc::ptr_eq(p, el))
                    && <Node as untra_bindings::HTMLOptionElementMethods<Dom>>::value(o, cx).is_empty()
            });
        }
    }
    false
}

/// Элемент — кандидат на проверку и нарушает хотя бы одно ограничение.
fn is_invalid<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    candidate(cx, el) && crate::validity::flags(cx, el).any()
}

/// Событие `invalid` (не всплывает, отменяемое); `true` — не отменено.
pub(crate) fn fire_invalid<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    let init = untra_bindings::EventInit { bubbles: false, cancelable: true, composed: false };
    let e = Event::new(cx, EventKind::Event, "invalid".into(), &init, true);
    crate::events::dispatch(cx, Target::Node(el), e, None)
}

/// HTML «statically validate the constraints»: у каждого недопустимого элемента —
/// `invalid`; `focus` — после всех событий фокус первому элементу, чьё событие не
/// отменено («interactively validate»). `true` — форма допустима.
fn validate<'s>(cx: &mut Scope<'s, '_>, form: Gc<'s, Node>, focus: bool) -> bool {
    let mut bad = 0usize;
    let mut open: Vec<usize> = Vec::new();
    // Элементы по одному: список собирается повторными обходами, чтобы не держать `Gc`
    // в контейнерах (события могут менять дерево).
    let mut skip = 0usize;
    loop {
        let mut found = None;
        let (mut idx, mut abs) = (0usize, 0usize);
        each_listed(cx, form, |cx, el| {
            if is_invalid(cx, el) {
                if idx >= skip {
                    found = Some((el, abs));
                    return false;
                }
                idx += 1;
            }
            abs += 1;
            true
        });
        let Some((el, abs)) = found else { break };
        skip += 1;
        bad += 1;
        if fire_invalid(cx, el) {
            open.push(abs);
        }
    }
    if focus && !open.is_empty() {
        // Первый неотменённый из фокусируемых (нефокусируемый Chrome пропускает).
        let mut n = 0usize;
        let mut target = None;
        each_listed(cx, form, |cx, el| {
            if open.contains(&n) {
                target = crate::validity::shown_at(cx, el);
                if target.is_some() {
                    return false;
                }
            }
            n += 1;
            true
        });
        if let Some(el) = target {
            crate::focus::focus_as(cx, el, FocusType::Script);
        }
    }
    bad == 0
}

fn doc_url<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> String {
    match crate::node::doc_of(cx, el) {
        Some(d) => <Node as untra_bindings::DocumentMethods<Dom>>::url(d, cx),
        None => "about:blank".into(),
    }
}

fn enumerated<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, name: &str, known: &[&'static str], default: &'static str) -> String {
    match el.attribute(cx, name).map(|v| v.to_ascii_lowercase()) {
        Some(v) => known.iter().find(|k| **k == v).copied().unwrap_or(default).to_string(),
        None => default.to_string(),
    }
}

const ENCTYPES: [&str; 3] = ["application/x-www-form-urlencoded", "multipart/form-data", "text/plain"];

impl untra_bindings::HTMLFormElementMethods<Dom> for Node {
    fn rel_list<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::DomTokenList> {
        crate::DomTokenList::rel(cx, this)
    }
    /// HTML: нет атрибута или он пуст (после обрезки пробелов) — URL документа, иначе
    /// разбор относительно базового URL; ошибка разбора — обрезанное значение.
    fn action<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        // Blink: значение `action` обрезается при разборе атрибута.
        let raw = this.attribute(cx, "action").unwrap_or_default();
        complete_url_or_doc(cx, this, raw.trim_matches(is_ws))
    }

    fn set_action<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        crate::element::set_attr_value(cx, this, crate::node::plain_name("action"), value);
    }

    fn method<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        enumerated(cx, this, "method", &["get", "post", "dialog"], "get")
    }

    fn set_method<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        crate::element::set_attr_value(cx, this, crate::node::plain_name("method"), value);
    }

    fn enctype<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        enumerated(cx, this, "enctype", &ENCTYPES, ENCTYPES[0])
    }

    fn set_enctype<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        crate::element::set_attr_value(cx, this, crate::node::plain_name("enctype"), value);
    }

    fn encoding<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        enumerated(cx, this, "enctype", &ENCTYPES, ENCTYPES[0])
    }

    fn set_encoding<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        crate::element::set_attr_value(cx, this, crate::node::plain_name("enctype"), value);
    }

    fn elements<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::collections::HtmlCollection> {
        crate::collections::HtmlCollection::get(cx, this, crate::collections::CollKind::FormControls)
    }

    fn check_validity<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        validate(cx, this, false)
    }

    fn report_validity<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        validate(cx, this, true)
    }

    /// Число элементов формы (кроме `input type=image`).
    fn length<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> i32 {
        crate::collections::HtmlCollection::form_length(cx, this).try_into().unwrap_or(i32::MAX)
    }

    /// `form[i]` — `elements[i]` при `i` меньше `form.length` (проверка индекса привязок Blink).
    fn indexed_get<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Option<Gc<'s, Node>> {
        if index >= crate::collections::HtmlCollection::form_length(cx, this) {
            return None;
        }
        let c = <Self as untra_bindings::HTMLFormElementMethods<Dom>>::elements(this, cx);
        <crate::collections::HtmlCollection as untra_bindings::HTMLCollectionMethods<Dom>>::item(c, cx, index)
    }

    fn named_get<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        name: String,
    ) -> Option<untra_bindings::ElementOrRadioNodeList<'s, Dom>> {
        crate::collections::HtmlCollection::form_named(cx, this, &name)
    }

    fn supported_names<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<String> {
        let c = <Self as untra_bindings::HTMLFormElementMethods<Dom>>::elements(this, cx);
        <crate::collections::HtmlCollection as untra_bindings::HTMLCollectionMethods<Dom>>::supported_names(c, cx)
    }

    fn has_name<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &str) -> bool {
        crate::collections::HtmlCollection::form_has_name(cx, this, name)
    }

    /// `submit()` (Blink `submitFromJavaScript`): без проверки и события `submit`.
    fn submit<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        if !crate::html_dialog::submit_form(cx, this, None) {
            crate::submission::submit(cx, this, None);
        }
    }

    /// HTML «requestSubmit»: проверка `submitter`, затем [`prepare_submission`].
    fn request_submit<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, submitter: Option<Gc<'s, Node>>) -> Fallible<()> {
        if let Some(s) = submitter {
            check_submitter(cx, this, s)?;
        }
        prepare_submission(cx, this, submitter);
        Ok(())
    }

    /// HTML «reset»: событие `reset` (всплывает, отменяемое); не отменено — каждый
    /// элемент возвращается к значениям по умолчанию.
    fn reset<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        let init = untra_bindings::EventInit { bubbles: true, cancelable: true, composed: false };
        let e = Event::new(cx, EventKind::Event, "reset".into(), &init, true);
        if !crate::events::dispatch(cx, Target::Node(this), e, None) {
            return;
        }
        let mut skip = 0usize;
        loop {
            let mut found = None;
            let mut idx = 0usize;
            each_listed(cx, this, |_, el| {
                if idx == skip {
                    found = Some(el);
                    return false;
                }
                idx += 1;
                true
            });
            let Some(el) = found else { break };
            skip += 1;
            reset_control(cx, el);
        }
    }
}

/// HTML «reset algorithm» элемента формы.
fn reset_control<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    if crate::custom_elements::is_face(cx, el) {
        crate::custom_elements::form_reset(cx, el);
    } else if el.is_html_element("input") || el.is_html_element("textarea") {
        crate::file_list::clear(cx, el);
        let old = if el.is_html_element("input") { input_value(cx, el) } else { String::new() };
        update(cx, el, reset_state);
        // Значение по умолчанию записывается как новое: курсор — в конец.
        let len = if el.is_html_element("input") {
            let v = input_value(cx, el);
            // Без атрибута `value` Blink записывает null (`SetNonDirtyValue(DefaultValue())`).
            let unset = default_unset(cx, el);
            editor_written(cx, el, v != old || unset, v.is_empty());
            u16len(&v)
        } else {
            u16len(&textarea_value(cx, el))
        };
        sel_write(cx, el, len, len, 0, len);
    } else if el.is_html_element("select") {
        update(cx, el, reset_state);
        each_option(cx, el, |cx, _, o| {
            update(cx, o, |s| *s = FormState::default());
            true
        });
    } else if el.is_html_element("output") {
        let st = state(cx, el);
        if st.dirty_value {
            crate::tree::replace_all_with_text(cx, el, st.value);
            update(cx, el, reset_state);
        }
    }
}

/// Текущее состояние поля для `untra_dom::field_state`.
pub(crate) fn field_state<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<crate::FieldState> {
    let mut st = crate::FieldState::default();
    if el.is_html_element("input") {
        st.value = Some(input_value(cx, el));
        if matches!(input_type(cx, el), "checkbox" | "radio") {
            st.checked = Some(checked(cx, el));
        }
    } else if el.is_html_element("textarea") {
        st.value = Some(textarea_value(cx, el));
    } else if el.is_html_element("select") {
        st.value = Some(<Node as untra_bindings::HTMLSelectElementMethods<Dom>>::value(el, cx));
    } else if el.is_html_element("option") {
        st.value = Some(<Node as untra_bindings::HTMLOptionElementMethods<Dom>>::value(el, cx));
        let selected = <Node as untra_bindings::HTMLOptionElementMethods<Dom>>::selected(el, cx);
        st.selected = Some(selected);
    } else {
        return None;
    }
    st.disabled = Some(crate::html_element::is_disabled_form_control(cx, el));
    if !el.is_html_element("option") {
        st.required = Some(el.attribute(cx, "required").is_some());
        st.valid = Some(!is_invalid(cx, el));
        if !el.is_html_element("select") {
            st.readonly = Some(el.attribute(cx, "readonly").is_some());
        }
    }
    Some(st)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dirs(v: &[Option<&str>]) -> Vec<Option<String>> {
        v.iter().map(|d| d.map(str::to_owned)).collect()
    }

    #[test]
    fn dirname_direction() {
        assert_eq!(direction_from_dirs(dirs(&[]), false), "ltr");
        assert_eq!(direction_from_dirs(dirs(&[None, Some("rtl")]), false), "rtl");
        // Значение — как записано (Blink возвращает атрибут).
        assert_eq!(direction_from_dirs(dirs(&[Some("RTL")]), false), "RTL");
        assert_eq!(direction_from_dirs(dirs(&[Some("bogus"), None, Some("rtl")]), false), "rtl");
        assert_eq!(direction_from_dirs(dirs(&[Some("ltr"), Some("rtl")]), false), "ltr");
        assert_eq!(direction_from_dirs(dirs(&[Some("auto"), Some("rtl")]), false), "ltr");
        // `tel`: элемент без `dir` в цепочке обрывает поиск.
        assert_eq!(direction_from_dirs(dirs(&[None, Some("rtl")]), true), "ltr");
        assert_eq!(direction_from_dirs(dirs(&[Some("x"), Some("rtl")]), true), "rtl");
    }

    /// `UpdateUsesMenuList`: `multiple` — выпадающий список только при `size=1`; иначе
    /// `size` ≤ 1 (ошибка разбора — 0).
    #[test]
    fn select_uses_menu_list() {
        for size in [None, Some("1"), Some("0"), Some("x"), Some("-2"), Some(" 1")] {
            assert!(menu_list(false, size), "{size:?}");
        }
        for size in [Some("2"), Some("4"), Some(" 3x")] {
            assert!(!menu_list(false, size), "{size:?}");
        }
        assert!(menu_list(true, Some("1")));
        assert!(menu_list(true, Some("+1")));
        for size in [None, Some("0"), Some("x"), Some("4"), Some("")] {
            assert!(!menu_list(true, size), "{size:?}");
        }
    }

    #[test]
    fn dirname_and_charset_fields() {
        for ty in ["text", "search", "tel", "url", "email", "password", "hidden", "submit"] {
            assert!(has_dirname_entry(ty), "{ty}");
        }
        for ty in ["image", "reset", "button", "checkbox", "radio", "file", "number", "date", "color", "range"] {
            assert!(!has_dirname_entry(ty), "{ty}");
        }
        assert!(is_charset_field("hidden", "_CharSet_"));
        assert!(!is_charset_field("text", "_charset_"));
        assert!(!is_charset_field("hidden", "charset"));
    }
}
