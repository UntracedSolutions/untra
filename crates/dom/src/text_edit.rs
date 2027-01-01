//! Правка текстового элемента управления пользователем (Blink `TextControlElement`,
//! `TextFieldInputType::FilterBeforeTextInserted`, `HTMLTextAreaElement::FilterBeforeTextInserted`,
//! `TypingCommand` для полей ввода): вставка с заменой выделения, удаление, движение каретки,
//! `beforeinput`/`input` (`InputEvent`) и `change` при завершении правки. Значение поля
//! редактора — сырое (`FormState::value`), `input.value` — после санитизации (как
//! `InnerEditorValue` и `Value` у Blink). Позиции — в единицах UTF-16.

use crate::events::{self, Event, EventKind, Target, UiData};
use crate::forms::{self, FormState};
use crate::node::{Node, window_of};
use untra_bindings::EventInit;
use untra_js::{Gc, Scope};

/// Blink `IsTextField`: типы `input` с внутренним редактором текста.
pub(crate) fn is_text_field<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    el.is_html_element("input")
        && matches!(forms::input_type(cx, el), "text" | "search" | "tel" | "url" | "email" | "password" | "number")
}

/// Текстовый элемент управления: поле ввода или `textarea`.
pub(crate) fn is_text_control<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    el.is_html_element("textarea") || is_text_field(cx, el)
}

/// Значение правится пользователем: текстовый элемент управления без `disabled` и `readonly`
/// (Blink `IsDisabledOrReadOnly`).
pub(crate) fn is_editable<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    is_text_control(cx, el)
        && !crate::html_element::is_disabled_form_control(cx, el)
        && el.attribute(cx, "readonly").is_none()
}

/// Поле всё ещё правится: обработчик `beforeinput` мог убрать его из документа или сменить тип —
/// в Blink с внутренним редактором уходит и выделение, по которому работает команда.
fn still_editable<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    is_editable(cx, el) && crate::shadow::is_connected(cx, el)
}

/// Текст внутреннего редактора (Blink `InnerEditorValue`).
pub(crate) fn editor_text<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> String {
    if el.is_html_element("textarea") {
        return forms::textarea_value(cx, el);
    }
    let st = forms::state(cx, el);
    if st.dirty_value {
        st.value
    } else {
        forms::input_value(cx, el)
    }
}

/// API-значение (`value`).
fn api_value<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> String {
    if el.is_html_element("textarea") { forms::textarea_value(cx, el) } else { forms::input_value(cx, el) }
}

/// Выделение `(начало, конец, направление)` в пределах текста редактора.
pub(crate) fn selection<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> (u32, u32, u8) {
    let len = forms::u16len(&editor_text(cx, el));
    forms::sel_read(cx, el, len)
}

pub(crate) fn set_selection<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, start: u32, end: u32, dir: u8) {
    let len = forms::u16len(&editor_text(cx, el));
    forms::sel_write(cx, el, start, end, dir, len);
    frame_selection_changed(cx, el);
}

/// Выделение поля в фокусе — выделение кадра (во внутреннем редакторе): точки
/// `getSelection()` и `selectionchange` поля ([`crate::selection::control_changed`]).
pub(crate) fn frame_selection_changed<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    let focused = Node::owner_document(el, cx)
        .and_then(|d| crate::focus::active_element(cx, d))
        .is_some_and(|a| Gc::ptr_eq(a, el));
    if focused && is_text_control(cx, el) {
        crate::selection::control_changed(cx, el);
    }
}

/// `maxlength`: «rules for parsing non-negative integers»; у `input` — только типы
/// `BaseTextInputType` (`number` — нет).
fn max_length<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<u32> {
    if el.is_html_element("input") && forms::input_type(cx, el) == "number" {
        return None;
    }
    let v = el.attribute(cx, "maxlength")?;
    crate::html_element::parse_int(&v).and_then(|n| u32::try_from(n).ok())
}

/// Первые `max` единиц UTF-16 строки, не разрывая суррогатную пару (Blink `LimitLength`).
fn limit_units(units: &[u16], max: usize) -> &[u16] {
    let mut n = max.min(units.len());
    if n < units.len() && n > 0 && (0xD800..0xDC00).contains(&units[n - 1]) {
        n -= 1;
    }
    &units[..n]
}

/// Текст, который войдёт в поле при вставке `text` поверх выделения длины `sel_len`.
fn filter<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, text: &str, old_len: usize, sel_len: usize) -> String {
    let max = max_length(cx, el).map_or(usize::MAX, |m| m as usize);
    let appendable = max.saturating_sub(old_len - sel_len);
    if el.is_html_element("textarea") {
        // `SanitizeUserInputValue`: CRLF считается одной единицей.
        let units: Vec<u16> = text.encode_utf16().collect();
        let mut count = 0usize;
        let mut i = 0usize;
        while i < units.len() {
            if units[i] == u16::from(b'\r') && units.get(i + 1) == Some(&u16::from(b'\n')) {
                i += 1;
                continue;
            }
            count += 1;
            if count > appendable {
                break;
            }
            i += 1;
        }
        return String::from_utf16_lossy(limit_units(&units, i));
    }
    let mut t = text.trim_end_matches(['\r', '\n']).to_string();
    if forms::input_type(cx, el) == "number" {
        // `NumberInputType::FilterBeforeTextInserted` (локаль без посимвольной фильтрации).
        t.retain(|c| "0123456789.Ee-+".contains(c));
    }
    let t = t.replace("\r\n", " ").replace(['\r', '\n'], " ");
    let units: Vec<u16> = t.encode_utf16().collect();
    String::from_utf16_lossy(limit_units(&units, appendable))
}

/// Новое значение после правки пользователем, каретка — `caret` (Blink
/// `SetNonAttributeValueByUserEdit`/`SetValueBeforeFirstUserEditIfNotSet`/`CheckIfValueWasReverted`).
fn commit<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, text: String, caret: u32) {
    set_by_user(cx, el, |s| {
        s.value = text;
        s.sel_start = caret;
        s.sel_end = caret;
        s.sel_dir = 0;
    });
    frame_selection_changed(cx, el);
}

/// Правка состояния поля пользователем с отметкой для `change` (`SetNonAttributeValueByUserEdit`).
pub(crate) fn set_by_user<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, f: impl FnOnce(&mut FormState)) {
    let before = api_value(cx, el);
    forms::update(cx, el, |s| {
        if s.before_edit.is_none() {
            s.before_edit = Some(before);
        }
        s.dirty_value = true;
        f(s);
    });
    let now = api_value(cx, el);
    forms::update(cx, el, |s| {
        if s.before_edit.as_deref() == Some(now.as_str()) {
            s.before_edit = None;
        }
    });
}

/// Значение и выделение шага отмены (`undo.rs`): правка пользователя, как и набор.
pub(crate) fn restore<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, text: String, (start, end, dir): (u32, u32, u8)) {
    commit(cx, el, text, start);
    set_selection(cx, el, start, end, dir);
}

/// Событие `input` правки.
pub(crate) fn input<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, input_type: &str, data: Option<String>) {
    input_event(cx, el, "input", false, input_type, data);
}

fn input_event<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, ty: &str, cancelable: bool, input_type: &str, data: Option<String>) -> bool {
    let init = EventInit { bubbles: true, cancelable, composed: true };
    let e = Event::new(cx, EventKind::Input, ty.to_string(), &init, true);
    e.set_ui(cx, UiData { input_type: input_type.to_string(), input_data: data, ..UiData::default() });
    let view = Node::owner_document(el, cx).and_then(|d| window_of(cx, d));
    e.set_view(cx, view);
    events::dispatch(cx, Target::Node(el), e, None)
}

/// `beforeinput` (отменяемое, Blink `DispatchBeforeInputInsertText`/`…EditorCommand`); возврат —
/// не отменено.
pub(crate) fn before_input<'s>(cx: &mut Scope<'s, '_>, target: Gc<'s, Node>, input_type: &str, data: Option<String>) -> bool {
    input_event(cx, target, "beforeinput", true, input_type, data)
}

/// Вставка `text` вместо выделения (Blink `TypingCommand::InsertText`/`InsertLineBreak` в
/// текстовом элементе управления): фильтр типа и `maxlength`; пустая вставка в свёрнутое
/// выделение — ничего; иначе новое значение, каретка после вставки и `input` (`data` —
/// вставленный текст, если `with_data`, иначе `null`).
pub(crate) fn insert<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, text: &str, input_type: &str, with_data: bool) {
    if !still_editable(cx, el) {
        return;
    }
    let value: Vec<u16> = editor_text(cx, el).encode_utf16().collect();
    let before = selection(cx, el);
    let (start, end) = (before.0 as usize, before.1 as usize);
    // Значение `textarea` хранит переводы строк как LF.
    let text = if el.is_html_element("textarea") { forms::normalize_newlines(text) } else { text.to_string() };
    let add = filter(cx, el, &text, value.len(), end - start);
    if add.is_empty() && start == end {
        return;
    }
    let add_units: Vec<u16> = add.encode_utf16().collect();
    let mut out = value[..start].to_vec();
    out.extend_from_slice(&add_units);
    out.extend_from_slice(&value[end..]);
    let caret = (start + add_units.len()) as u32;
    let open = crate::undo::typing_open(cx, el);
    commit(cx, el, String::from_utf16_lossy(&out), caret);
    crate::undo::record_field(cx, el, &value, before, input_type, open);
    let data = with_data.then_some(add);
    input_event(cx, el, "input", false, input_type, data);
}

/// Шаг удаления.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unit {
    Char,
    Word,
    Line,
}

/// Удаление выделения или единицы перед/после каретки (Blink `TypingCommand::DeleteKeyPressed`/
/// `ForwardDeleteKeyPressed`); при изменении — `input` с `input_type`.
pub(crate) fn delete<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, forward: bool, unit: Unit, input_type: &str) {
    if !still_editable(cx, el) {
        return;
    }
    let value: Vec<u16> = editor_text(cx, el).encode_utf16().collect();
    let before = selection(cx, el);
    let (mut start, mut end) = (before.0 as usize, before.1 as usize);
    if start == end {
        let multiline = el.is_html_element("textarea");
        if forward {
            end = step(&value, end, true, unit, multiline);
        } else {
            start = step(&value, start, false, unit, multiline);
        }
    }
    if start == end {
        return;
    }
    let mut out = value[..start].to_vec();
    out.extend_from_slice(&value[end..]);
    let open = crate::undo::typing_open(cx, el);
    commit(cx, el, String::from_utf16_lossy(&out), start as u32);
    crate::undo::record_field(cx, el, &value, before, input_type, open);
    input_event(cx, el, "input", false, input_type, None);
}

fn is_surrogate_pair(v: &[u16], i: usize) -> bool {
    i + 1 < v.len() && (0xD800..0xDC00).contains(&v[i]) && (0xDC00..0xE000).contains(&v[i + 1])
}

fn is_word(u: u16) -> bool {
    char::from_u32(u32::from(u)).is_some_and(char::is_alphanumeric) || u == u16::from(b'_') || (0xD800..0xE000).contains(&u)
}

/// Позиция после шага от `pos` вперёд/назад.
fn step(v: &[u16], pos: usize, forward: bool, unit: Unit, multiline: bool) -> usize {
    let nl = u16::from(b'\n');
    match (unit, forward) {
        (Unit::Char, true) => {
            if pos >= v.len() {
                pos
            } else if is_surrogate_pair(v, pos) {
                pos + 2
            } else {
                pos + 1
            }
        }
        (Unit::Char, false) => {
            if pos == 0 {
                0
            } else if pos >= 2 && is_surrogate_pair(v, pos - 2) {
                pos - 2
            } else {
                pos - 1
            }
        }
        (Unit::Word, true) => {
            let mut i = pos;
            while i < v.len() && !is_word(v[i]) {
                i += 1;
            }
            while i < v.len() && is_word(v[i]) {
                i += 1;
            }
            i
        }
        (Unit::Word, false) => {
            let mut i = pos;
            while i > 0 && !is_word(v[i - 1]) {
                i -= 1;
            }
            while i > 0 && is_word(v[i - 1]) {
                i -= 1;
            }
            i
        }
        (Unit::Line, true) => {
            if !multiline {
                return v.len();
            }
            let mut i = pos;
            while i < v.len() && v[i] != nl {
                i += 1;
            }
            i
        }
        (Unit::Line, false) => {
            if !multiline {
                return 0;
            }
            let mut i = pos;
            while i > 0 && v[i - 1] != nl {
                i -= 1;
            }
            i
        }
    }
}

/// Движение каретки (команды `Move*` Blink).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Move {
    Left,
    Right,
    WordLeft,
    WordRight,
    Up,
    Down,
    LineStart,
    LineEnd,
    ParagraphBackward,
    ParagraphForward,
    DocStart,
    DocEnd,
}

/// Движение каретки или расширение выделения (`extend`) в текстовом элементе управления.
pub(crate) fn move_caret<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, mv: Move, extend: bool) {
    let v: Vec<u16> = editor_text(cx, el).encode_utf16().collect();
    let multiline = el.is_html_element("textarea");
    let (start, end, dir) = selection(cx, el);
    let (start, end) = (start as usize, end as usize);
    // Опора и фокус выделения: направление «назад» — фокус в начале.
    let (anchor, focus) = if dir == 2 { (end, start) } else { (start, end) };
    let collapsed = start == end;
    let target = match mv {
        // Свёрнутое по стрелке выделение — к своему краю.
        Move::Left if !extend && !collapsed => start,
        Move::Right if !extend && !collapsed => end,
        Move::Left => step(&v, focus, false, Unit::Char, multiline),
        Move::Right => step(&v, focus, true, Unit::Char, multiline),
        Move::WordLeft => step(&v, focus, false, Unit::Word, multiline),
        Move::WordRight => step(&v, focus, true, Unit::Word, multiline),
        Move::LineStart => step(&v, focus, false, Unit::Line, multiline),
        Move::LineEnd => step(&v, focus, true, Unit::Line, multiline),
        Move::ParagraphBackward => {
            let s = step(&v, focus, false, Unit::Line, multiline);
            if s == focus && multiline && s > 0 { step(&v, s - 1, false, Unit::Line, true) } else { s }
        }
        Move::ParagraphForward => {
            let e = step(&v, focus, true, Unit::Line, multiline);
            if e == focus && multiline && e < v.len() { step(&v, e + 1, true, Unit::Line, true) } else { e }
        }
        Move::Up | Move::Down => vertical(&v, focus, mv == Move::Down, multiline),
        Move::DocStart => 0,
        Move::DocEnd => v.len(),
    };
    let (s, e, d) = if !extend {
        (target, target, 0)
    } else if target < anchor {
        (target, anchor, 2)
    } else {
        (anchor, target, 1)
    };
    set_selection(cx, el, s as u32, e as u32, d);
}

/// Строка выше/ниже по жёстким переводам строк с той же колонкой; у однострочного поля и
/// на крайней строке — к началу/концу.
fn vertical(v: &[u16], pos: usize, down: bool, multiline: bool) -> usize {
    if !multiline {
        return if down { v.len() } else { 0 };
    }
    let line_start = step(v, pos, false, Unit::Line, true);
    let col = pos - line_start;
    if down {
        let line_end = step(v, pos, true, Unit::Line, true);
        if line_end >= v.len() {
            return v.len();
        }
        let next = line_end + 1;
        let next_end = step(v, next, true, Unit::Line, true);
        (next + col).min(next_end)
    } else {
        if line_start == 0 {
            return 0;
        }
        let prev_start = step(v, line_start - 1, false, Unit::Line, true);
        (prev_start + col).min(line_start - 1)
    }
}

/// Выделить всё значение (команда `SelectAll` в текстовом элементе управления).
pub(crate) fn select_all<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    let len = forms::u16len(&editor_text(cx, el));
    forms::sel_write(cx, el, 0, len, 0, len);
    frame_selection_changed(cx, el);
}

/// Blink `TextControlElement::DispatchFormControlChangeEvent`: значение изменено пользователем
/// с последнего `change` — событие `change` (всплывает, не отменяемое); отметка снимается.
pub(crate) fn dispatch_change<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    if crate::date_edit::is_date(cx, el) {
        crate::date_edit::blurred(cx, el);
    } else if !is_text_control(cx, el) {
        return;
    }
    let before = forms::state(cx, el).before_edit;
    if before.is_none() {
        return;
    }
    forms::update(cx, el, |s| s.before_edit = None);
    let now = api_value(cx, el);
    if before.as_deref() != Some(now.as_str()) {
        let init = EventInit { bubbles: true, cancelable: false, composed: false };
        let e = Event::new(cx, EventKind::Event, "change".into(), &init, true);
        events::dispatch(cx, Target::Node(el), e, None);
    }
}

/// Снять отметку правки без события (Blink `ClearValueBeforeFirstUserEdit`: удаление из дерева).
pub(crate) fn clear_edit<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    if el.rare(cx).is_some() && forms::state(cx, el).before_edit.is_some() {
        forms::update(cx, el, |s| s.before_edit = None);
    }
}
