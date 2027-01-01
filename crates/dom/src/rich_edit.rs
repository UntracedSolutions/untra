//! Правка `contenteditable` пользователем (Blink `TypingCommand` поверх `InsertTextCommand`,
//! `DeleteSelectionCommand`, `InsertLineBreakCommand`, `InsertParagraphSeparatorCommand`) без
//! раскладки: блок — по имени тега (Blink `EnclosingBlock` смотрит на бокс), позиции — точки
//! DOM выделения документа без канонизации видимых позиций. Вставка — в текстовый узел у
//! каретки с перебалансировкой пробелов (Blink `RebalanceWhitespaceOnTextSubstring`), Enter —
//! новый абзац (`div` по умолчанию, клон блока), Shift+Enter — `br`, удаление — символ,
//! узел-лист или слияние абзацев. Цель `input` — корень правки; `beforeinput` рассылает
//! вызывающий (`keyboard.rs`).

use crate::document::html_qual;
use crate::events::{self, Event, EventKind, Target, UiData};
use crate::mutation::NodeBag;
use crate::node::{Node, doc_of, window_of};
use crate::range::{Pt, Range, index_of, node_len};
use untra_bindings::{EventInit, RangeMethods};
use untra_js::{Gc, MemberVec, Scope};

/// Режим правки (`contenteditable`: `true`/пусто — богатый, `plaintext-only` — простой текст).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Rich,
    Plain,
}

/// Собственное значение атрибута: `Some(Some(_))` — правимый, `Some(None)` — `false`, `None` —
/// наследуется.
pub(crate) fn own_mode<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Option<Mode>> {
    if !n.is_html_element_any_ns() {
        return None;
    }
    let v = n.attribute(cx, "contenteditable")?;
    match v.to_ascii_lowercase().as_str() {
        "" | "true" => Some(Some(Mode::Rich)),
        "plaintext-only" => Some(Some(Mode::Plain)),
        "false" => Some(None),
        _ => None,
    }
}

/// Режим правки узла (Blink `UsedUserModify`): инертный — только чтение.
pub(crate) fn mode<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Mode> {
    mode_unstyled(cx, n).filter(|_| !crate::style::is_inert(cx, n))
}

/// [`mode`] без инертности: годен и во время пересчёта стилей (Blink `-webkit-user-modify`,
/// наследуется; `designMode` документа — для всех его узлов).
pub(crate) fn mode_unstyled<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Mode> {
    let mut cur = Some(n);
    while let Some(c) = cur {
        if c.is_element()
            && let Some(m) = own_mode(cx, c)
        {
            return m;
        }
        cur = c.parent(cx);
    }
    // Blink `Document::design_mode_`: корень документа правим целиком (UA-стиль
    // `-webkit-user-modify: read-write` у элементов документа в `designMode`).
    let root = crate::shadow::including_root(cx, n);
    (root.is_document() && crate::small_members::design_mode(cx, root)).then_some(Mode::Rich)
}

/// Blink `RootEditableElement`: высший правимый элемент среди предков `n` (включительно).
pub(crate) fn host<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    mode(cx, n)?;
    let mut h = if n.is_element() { n } else { n.parent(cx)? };
    // Blink `RootEditableElement`: подъём останавливается на `body` документа.
    while !h.is_html_element("body")
        && let Some(p) = h.parent(cx)
    {
        // Без своего `contenteditable` режим `h` — это режим `p`: заново от `p` подниматься незачем.
        if !p.is_element()
            || (own_mode(cx, h).is_some() && mode_unstyled(cx, p).is_none())
            || crate::style::is_inert(cx, p)
        {
            break;
        }
        h = p;
    }
    Some(h)
}

/// Корень правки, если правимый — сам элемент `el` в фокусе или его предок.
pub(crate) fn focused_host<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    if el.is_html_element("input") || el.is_html_element("textarea") {
        return None;
    }
    host(cx, el)
}

fn is_void(n: &Node) -> bool {
    ["br", "img", "input", "hr", "wbr", "area", "embed", "video", "audio", "iframe", "textarea", "select", "button"]
        .iter()
        .any(|t| n.is_html_element(t))
}

/// Блочный элемент по имени тега (UA-стили HTML `display: block`/`list-item`/`table`).
pub(crate) fn is_block(n: &Node) -> bool {
    [
        "address", "article", "aside", "blockquote", "center", "dd", "details", "dialog", "dir", "div", "dl", "dt",
        "fieldset", "figcaption", "figure", "footer", "form", "h1", "h2", "h3", "h4", "h5", "h6", "header", "hgroup",
        "hr", "li", "main", "menu", "nav", "ol", "p", "pre", "section", "summary", "table", "ul",
    ]
    .iter()
    .any(|t| n.is_html_element(t))
}

fn child_at<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, i: u32) -> Option<Gc<'s, Node>> {
    let mut c = n.first_child(cx);
    for _ in 0..i {
        c = c?.next_sibling(cx);
    }
    c
}

fn is_collapsible_ws(s: &str) -> bool {
    s.chars().all(|c| matches!(c, ' ' | '\t' | '\n' | '\r'))
}

/// Blink `FirstPositionInOrBeforeNode` после канонизации: первый текст внутри `n` (пропуская
/// пробельные узлы разметки), иначе перед первым листом-элементом, иначе `(n, 0)`.
fn first_position<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Pt<'s> {
    let mut c = n;
    'outer: loop {
        let mut ch = c.first_child(cx);
        while let Some(k) = ch {
            if k.is_text() {
                let d = k.data(cx);
                if !(is_collapsible_ws(&d) && k.next_sibling(cx).is_some()) {
                    return (k, 0);
                }
            } else if k.is_element() {
                if is_void(&k) {
                    return (c, index_of(cx, k));
                }
                c = k;
                continue 'outer;
            }
            ch = k.next_sibling(cx);
        }
        return (c, 0);
    }
}

/// Точки выделения `(начало, конец)` в порядке документа, если обе — внутри `host`.
pub(crate) fn range_in<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>) -> Option<(Pt<'s>, Pt<'s>)> {
    let doc = doc_of(cx, host)?;
    let (a, f) = crate::selection::points_of(cx, doc)?;
    if !crate::node::is_inclusive_ancestor(cx, host, a.0) || !crate::node::is_inclusive_ancestor(cx, host, f.0) {
        return None;
    }
    Some(if crate::range::bp_cmp(cx, a, f) <= 0 { (a, f) } else { (f, a) })
}

/// Выделение документа — внутри корня правки `host` (Blink `Editor::CanEdit`).
pub(crate) fn has_selection<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>) -> bool {
    range_in(cx, host).is_some()
}

pub(crate) fn set_caret<'s>(cx: &mut Scope<'s, '_>, p: Pt<'s>) {
    if let Some(doc) = doc_of(cx, p.0) {
        crate::selection::set_points(cx, doc, p, p);
    }
}

/// Blink `Element::UpdateSelectionOnFocus` у корня правки: выделение вне него — каретка в
/// первую позицию.
pub(crate) fn caret_on_focus<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    let Some(h) = focused_host(cx, el) else { return };
    if !Gc::ptr_eq(h, el) || range_in(cx, h).is_some() {
        return;
    }
    let p = first_position(cx, h);
    set_caret(cx, p);
}

/// Выделить всё содержимое корня правки (команда `SelectAll`).
pub(crate) fn select_all<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>) {
    let Some(doc) = doc_of(cx, host) else { return };
    let len = node_len(cx, host);
    crate::selection::set_points(cx, doc, (host, 0), (host, len));
}

/// Blink `AssociatedElementOf(selection.Start())`: цель `beforeinput` команд редактора.
pub(crate) fn command_target<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>) -> Gc<'s, Node> {
    match range_in(cx, host) {
        Some(((n, _), _)) if n.is_element() => n,
        Some(((n, _), _)) => n.parent(cx).unwrap_or(host),
        None => host,
    }
}

pub(crate) fn input_event<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>, input_type: &str, data: Option<String>) {
    let init = EventInit { bubbles: true, cancelable: false, composed: true };
    let e = Event::new(cx, EventKind::Input, "input".to_string(), &init, true);
    e.set_ui(cx, UiData { input_type: input_type.to_string(), input_data: data, ..UiData::default() });
    let view = Node::owner_document(host, cx).and_then(|d| window_of(cx, d));
    e.set_view(cx, view);
    events::dispatch(cx, Target::Node(host), e, None);
}

/// Ближайший блок-предок `n` внутри `host` (или сам `host`).
pub(crate) fn block_of<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>, n: Gc<'s, Node>) -> Gc<'s, Node> {
    let mut c = if n.is_element() { n } else { n.parent(cx).unwrap_or(host) };
    while !Gc::ptr_eq(c, host) {
        if is_block(&c) {
            return c;
        }
        let Some(p) = c.parent(cx) else { break };
        c = p;
    }
    host
}

/// Предыдущий узел в порядке дерева внутри `root` (последний потомок предыдущего брата или
/// родитель).
fn prev_in_tree<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, root: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    if Gc::ptr_eq(n, root) {
        return None;
    }
    match n.prev_sibling(cx) {
        Some(mut s) => {
            while let Some(l) = s.last_child(cx) {
                s = l;
            }
            Some(s)
        }
        None => n.parent(cx).filter(|p| !Gc::ptr_eq(*p, root)),
    }
}

/// Лист с содержимым: непустой текст или пустой элемент (`br`, `img`, …).
fn is_leaf<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> bool {
    if n.is_text() {
        return node_len(cx, n) > 0;
    }
    n.is_element() && is_void(&n)
}

/// Первый лист перед точкой `p` (не входя в `host` извне); текст точки с символами до неё —
/// он сам.
pub(crate) fn leaf_before<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>, p: Pt<'s>) -> Option<Gc<'s, Node>> {
    let (n, o) = p;
    if n.is_text() && o > 0 {
        return Some(n);
    }
    let mut cur = if n.is_text() {
        prev_in_tree(cx, n, host)
    } else if o > 0 {
        let mut c = child_at(cx, n, o - 1)?;
        while let Some(l) = c.last_child(cx) {
            c = l;
        }
        Some(c)
    } else {
        prev_in_tree(cx, n, host)
    };
    while let Some(c) = cur {
        if is_leaf(cx, c) {
            return Some(c);
        }
        cur = prev_in_tree(cx, c, host);
    }
    None
}

/// Первый лист после точки `p`; текст точки с символами после неё — он сам.
pub(crate) fn leaf_after<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>, p: Pt<'s>) -> Option<Gc<'s, Node>> {
    let (n, o) = p;
    if n.is_text() && o < node_len(cx, n) {
        return Some(n);
    }
    let mut cur = if n.is_text() {
        skip_subtree(cx, n, host)
    } else {
        match child_at(cx, n, o) {
            Some(c) => Some(c),
            None => skip_subtree(cx, n, host),
        }
    };
    while let Some(c) = cur {
        if is_leaf(cx, c) {
            return Some(c);
        }
        cur = crate::node::next_in_tree(cx, c, host);
    }
    None
}

/// Следующий узел порядка дерева после поддерева `n` внутри `root`.
fn skip_subtree<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, root: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let mut c = n;
    loop {
        if Gc::ptr_eq(c, root) {
            return None;
        }
        if let Some(s) = c.next_sibling(cx) {
            return Some(s);
        }
        c = c.parent(cx)?;
    }
}

/// Позиция перед узлом `n`.
fn before<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Pt<'s>> {
    let p = n.parent(cx)?;
    Some((p, index_of(cx, n)))
}

/// Удаляет содержимое между точками (DOM `Range.deleteContents`); возврат — схлопнутая точка.
fn delete_between<'s>(cx: &mut Scope<'s, '_>, s: Pt<'s>, e: Pt<'s>) -> Pt<'s> {
    let r = Range::live(cx, s.0, s.1);
    let _ = Range::set_end(r, cx, e.0, e.1);
    let _ = Range::delete_contents(r, cx);
    let p = r.start_pt(cx);
    Range::unregister(r, cx);
    p
}

fn new_element<'s>(cx: &mut Scope<'s, '_>, near: Gc<'s, Node>, tag: &str) -> Gc<'s, Node> {
    let n = Node::new_element(cx, html_qual(tag), Vec::new());
    let doc = doc_of(cx, near);
    n.set_owner(cx, doc);
    n
}

fn new_text<'s>(cx: &mut Scope<'s, '_>, near: Gc<'s, Node>, s: &str) -> Gc<'s, Node> {
    let n = Node::new_text(cx, s.to_string());
    let doc = doc_of(cx, near);
    n.set_owner(cx, doc);
    n
}

fn insert_before<'s>(cx: &mut Scope<'s, '_>, node: Gc<'s, Node>, parent: Gc<'s, Node>, child: Option<Gc<'s, Node>>) {
    let _ = crate::tree::pre_insert(cx, node, parent, child);
}

fn remove<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) {
    let _ = crate::tree::remove(cx, n);
}

/// Пустой блок (кроме корня) получает местозаполнитель `br` (Blink `AppendBlockPlaceholder`).
fn fill_empty_block<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>, block: Gc<'s, Node>) {
    if Gc::ptr_eq(block, host) || !crate::node::is_inclusive_ancestor(cx, host, block) {
        return;
    }
    if leaf_after(cx, block, (block, 0)).is_none() {
        let br = new_element(cx, block, "br");
        insert_before(cx, br, block, None);
    }
}

/// `white-space-collapse` текста: `ShouldPreserveWhiteSpaces`, `ShouldCollapseBreaks` Blink.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Spaces {
    Collapse,
    KeepBreaks,
    Preserve,
}

pub(crate) fn spaces<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, Node>) -> Spaces {
    use untra_css::{PropertyId, Value, ValueId as K};
    let el = if t.is_element() { Some(t) } else { t.parent(cx) };
    let Some(style) = el.and_then(|e| crate::style::computed_style(cx, e)) else { return Spaces::Collapse };
    match style.style().get(PropertyId::WhiteSpaceCollapse) {
        Some(Value::Ident(K::Preserve | K::BreakSpaces)) => Spaces::Preserve,
        Some(Value::Ident(K::PreserveBreaks)) => Spaces::KeepBreaks,
        _ => Spaces::Collapse,
    }
}

/// Перебалансировка пробелов вокруг `[from, to)` текстового узла `t` (Blink
/// `RebalanceWhitespaceOnTextSubstring` + `StringWithRebalancedWhitespace`).
pub(crate) fn rebalance<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>, t: Gc<'s, Node>, from: u32, to: u32) {
    // Blink `CanRebalance` и `IsWhitespaceForRebalance`.
    let spaces = spaces(cx, t);
    if mode(cx, t) != Some(Mode::Rich) || spaces == Spaces::Preserve {
        return;
    }
    let ws = |u: u16| matches!(u, 0x20 | 0xA0 | 0x09) || (u == 0x0A && spaces == Spaces::Collapse);
    let v: Vec<u16> = t.data(cx).encode_utf16().collect();
    let (mut up, mut down) = (from as usize, (to as usize).min(v.len()));
    while up > 0 && ws(v[up - 1]) {
        up -= 1;
    }
    while down < v.len() && ws(v[down]) {
        down += 1;
    }
    if up == down {
        return;
    }
    let block = block_of(cx, host, t);
    let start_para = up == 0 && leaf_before(cx, block, (t, 0)).is_none_or(|l| !Gc::ptr_eq(block_of(cx, host, l), block));
    let len = node_len(cx, t);
    let end_para = down == v.len() && leaf_after(cx, block, (t, len)).is_none_or(|l| !Gc::ptr_eq(block_of(cx, host, l), block));
    let next_text = t.next_sibling(cx).filter(|s| s.is_text()).is_some_and(|s| {
        let d = s.data(cx);
        d.encode_utf16().next().is_some_and(|u| !ws(u))
    });
    let nbsp_end = (end_para || down == v.len()) && !next_text;
    let start = start_para || up == 0;
    let run = &v[up..down];
    let mut out: Vec<u16> = Vec::with_capacity(run.len());
    let mut prev = 0u16;
    for (i, &u) in run.iter().enumerate() {
        let c = if !ws(u) {
            u
        } else if (i == 0 && start) || (i + 1 == run.len() && nbsp_end) || prev == 0x20 {
            0xA0
        } else if prev == 0xA0 {
            0x20
        } else if i + 1 < run.len() && ws(run[i + 1]) {
            0xA0
        } else {
            0x20
        };
        out.push(c);
        prev = c;
    }
    if out != run {
        let s = String::from_utf16_lossy(&out);
        crate::range::char_replace(cx, t, up as u32, (down - up) as u32, &s);
    }
}

/// Текст в точку `p` (Blink `InsertTextCommand`): в текстовый узел у каретки, удаляя
/// местозаполнитель `br`; возврат — точка после вставки.
pub(crate) fn insert_at<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>, p: Pt<'s>, text: &str) -> Pt<'s> {
    let len = text.encode_utf16().count() as u32;
    let (n, o) = p;
    let (t, at) = if n.is_text() {
        (n, o)
    } else {
        let prev = if o > 0 { child_at(cx, n, o - 1) } else { None };
        let mut next = child_at(cx, n, o);
        // Blink `ComputePlaceholderToCollapseAt`: `br` у каретки в конце блока и начале
        // абзаца схлопнется после вставки — снимается.
        if let Some(b) = next
            && b.is_html_element("br")
        {
            let block = block_of(cx, host, n);
            let end_of_block = leaf_after(cx, host, (n, o + 1)).is_none_or(|l| !Gc::ptr_eq(block_of(cx, host, l), block));
            let start_of_para = leaf_before(cx, host, p)
                .is_none_or(|l| l.is_html_element("br") || !Gc::ptr_eq(block_of(cx, host, l), block));
            if end_of_block && start_of_para {
                next = b.next_sibling(cx);
                remove(cx, b);
            }
        }
        if let Some(t) = prev.filter(|p| p.is_text()) {
            (t, node_len(cx, t))
        } else if let Some(t) = next.filter(|n| n.is_text()) {
            (t, 0)
        } else {
            let t = new_text(cx, n, "");
            insert_before(cx, t, n, next);
            (t, 0)
        }
    };
    crate::range::char_replace(cx, t, at, 0, text);
    // Blink `kRebalanceLeadingAndTrailingWhitespaces`.
    rebalance(cx, host, t, at + len, at + len);
    if !is_collapsible_ws(text) {
        rebalance(cx, host, t, at, at);
    }
    (t, at + len)
}

/// Вставка узла в точку `p` (текст делится).
pub(crate) fn insert_node_at<'s>(cx: &mut Scope<'s, '_>, p: Pt<'s>, node: Gc<'s, Node>) {
    let (n, o) = p;
    if n.is_text() {
        let Some(parent) = n.parent(cx) else { return };
        let len = node_len(cx, n);
        if o == 0 {
            insert_before(cx, node, parent, Some(n));
        } else if o >= len {
            let next = n.next_sibling(cx);
            insert_before(cx, node, parent, next);
        } else if let Ok(tail) = crate::document::split_text(cx, n, o) {
            insert_before(cx, node, parent, Some(tail));
        }
    } else {
        let next = child_at(cx, n, o);
        insert_before(cx, node, n, next);
    }
}

/// Удаление выделения, если оно не свёрнуто; возврат — каретка.
pub(crate) fn delete_selection<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>, s: Pt<'s>, e: Pt<'s>) -> Pt<'s> {
    if Gc::ptr_eq(s.0, e.0) && s.1 == e.1 {
        return s;
    }
    let sb = block_of(cx, host, s.0);
    let p = delete_between(cx, s, e);
    fill_empty_block(cx, host, sb);
    p
}

/// Вставка текста вместо выделения (`insertText`, Blink `TypingCommand::InsertText`): переводы
/// строк — новые абзацы (простой текст — `br`/`\n`), затем `input` на корне правки.
pub(crate) fn insert_text<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>, text: &str, input_type: &str) {
    let Some((s, e)) = range_in(cx, host) else { return };
    let snap = crate::undo::begin(cx, host);
    let mut p = delete_selection(cx, host, s, e);
    let text = crate::forms::normalize_newlines(text);
    // Blink `CreateFragmentFromText`: простая правка и сохранённые переводы строк — один текст.
    let whole = input_type == "insertFromPaste"
        && !text.ends_with('\n')
        && (mode(cx, host) == Some(Mode::Plain) || spaces(cx, p.0) != Spaces::Collapse);
    let pieces: Vec<&str> = if whole { vec![&text] } else { text.split('\n').collect() };
    for (i, piece) in pieces.into_iter().enumerate() {
        if i > 0 {
            let plain = mode(cx, host) == Some(Mode::Plain);
            p = break_at(cx, host, p, plain);
        }
        if !piece.is_empty() {
            p = insert_at(cx, host, p, piece);
        }
    }
    set_caret(cx, p);
    crate::undo::record(cx, host, snap, input_type);
    // Blink `ReplacementFragment::UpdateTrivialReplacementText`: у вставки из буфера `data` —
    // только текст одним узлом.
    let one = whole || input_type != "insertFromPaste" || (!text.is_empty() && !text.contains('\n'));
    input_event(cx, host, input_type, one.then_some(text));
}

/// Перевод строки (`insertLineBreak`, Blink `InsertLineBreakCommand`): `br` (в простом тексте —
/// `\n`), в конце абзаца без перевода — два, каретка перед вторым.
pub(crate) fn insert_line_break<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>) {
    let Some((s, e)) = range_in(cx, host) else { return };
    let snap = crate::undo::begin(cx, host);
    let p = delete_selection(cx, host, s, e);
    let p = line_break_at(cx, host, p);
    set_caret(cx, p);
    crate::undo::record(cx, host, snap, "insertLineBreak");
    input_event(cx, host, "insertLineBreak", None);
}

/// Новый абзац (`insertParagraph`, Blink `InsertParagraphSeparatorCommand`); в простом тексте —
/// перевод строки.
pub(crate) fn insert_paragraph<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>) {
    let Some((s, e)) = range_in(cx, host) else { return };
    let snap = crate::undo::begin(cx, host);
    let p = delete_selection(cx, host, s, e);
    let plain = mode(cx, host) == Some(Mode::Plain);
    let p = break_at(cx, host, p, plain);
    set_caret(cx, p);
    let input_type = if plain { "insertLineBreak" } else { "insertParagraph" };
    crate::undo::record(cx, host, snap, input_type);
    input_event(cx, host, input_type, None);
}

fn break_at<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>, p: Pt<'s>, plain: bool) -> Pt<'s> {
    if plain { line_break_at(cx, host, p) } else { paragraph_at(cx, host, p) }
}

fn line_break_at<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>, p: Pt<'s>) -> Pt<'s> {
    let plain = mode(cx, p.0) == Some(Mode::Plain);
    let block = block_of(cx, host, p.0);
    let next = leaf_after(cx, host, p);
    let end_of_para = next.is_none_or(|l| !Gc::ptr_eq(block_of(cx, host, l), block));
    let has_break = next.is_some_and(|l| l.is_html_element("br") || (l.is_text() && l.data(cx).starts_with('\n')));
    let node = line_break_node(cx, host, plain);
    insert_node_at(cx, p, node);
    if end_of_para && !has_break {
        let extra = line_break_node(cx, host, plain);
        let parent = node.parent(cx).unwrap_or(host);
        let after = node.next_sibling(cx);
        insert_before(cx, extra, parent, after);
        return before(cx, extra).unwrap_or(p);
    }
    match node.next_sibling(cx) {
        Some(n) if n.is_text() => (n, 0),
        _ => {
            let parent = node.parent(cx).unwrap_or(host);
            (parent, index_of(cx, node) + 1)
        }
    }
}

fn line_break_node<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>, plain: bool) -> Gc<'s, Node> {
    if plain { new_text(cx, host, "\n") } else { new_element(cx, host, "br") }
}

/// Цепочка встроенных предков `n` до блока `block` (снизу вверх).
pub(crate) fn inline_ancestors<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, block: Gc<'s, Node>) -> Gc<'s, NodeBag> {
    let out = bag(cx);
    let mut c = if n.is_element() { Some(n) } else { n.parent(cx) };
    while let Some(e) = c {
        if Gc::ptr_eq(e, block) {
            break;
        }
        out.v.push(cx, e);
        c = e.parent(cx);
    }
    out
}

fn bag<'s>(cx: &mut Scope<'s, '_>) -> Gc<'s, NodeBag> {
    Gc::new(cx, NodeBag { v: MemberVec::new() })
}

pub(crate) fn paragraph_at<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>, p: Pt<'s>) -> Pt<'s> {
    let block = block_of(cx, host, p.0);
    let nest = Gc::ptr_eq(block, host);
    // Абзац корня — встроенное содержимое между соседними блоками.
    let first = leaf_before(cx, host, p).is_none_or(|l| !Gc::ptr_eq(block_of(cx, host, l), block));
    let after = leaf_after(cx, host, p);
    let last = after.is_none_or(|l| !Gc::ptr_eq(block_of(cx, host, l), block));
    let heading = ["h1", "h2", "h3", "h4", "h5"].iter().any(|t| block.is_html_element(t));
    let new_block = if nest || (last && heading) { new_element(cx, host, "div") } else { crate::tree::clone_node(cx, block, false) };
    let ancestors = inline_ancestors(cx, p.0, block);
    if last {
        if nest {
            if first && after.is_none_or(|l| !l.is_html_element("br")) && leaf_before(cx, host, p).is_none() {
                let extra = new_element(cx, host, "div");
                let br = new_element(cx, host, "br");
                insert_before(cx, br, extra, None);
                insert_before(cx, extra, host, None);
            }
            // Блок встаёт в конец абзаца корня — перед следующим блоком.
            let at = top_child(cx, host, p.0).and_then(|t| following_block(cx, t));
            insert_before(cx, new_block, host, at);
        } else {
            let parent = block.parent(cx).unwrap_or(host);
            let next = block.next_sibling(cx);
            insert_before(cx, new_block, parent, next);
        }
        let inner = clone_chain(cx, ancestors, new_block);
        let br = new_element(cx, host, "br");
        insert_before(cx, br, inner, None);
        return (inner, 0);
    }
    if first {
        // Пустой абзац перед текущим; каретка остаётся.
        if nest {
            let at = top_child(cx, host, p.0);
            let start = at.and_then(|t| paragraph_start(cx, t));
            insert_before(cx, new_block, host, start);
        } else {
            let parent = block.parent(cx).unwrap_or(host);
            insert_before(cx, new_block, parent, Some(block));
        }
        let inner = clone_chain(cx, ancestors, new_block);
        let br = new_element(cx, host, "br");
        insert_before(cx, br, inner, None);
        return p;
    }
    // Середина: хвост абзаца уходит в новый блок.
    let end = if nest {
        let t = top_child(cx, host, p.0);
        match t.and_then(|t| following_block(cx, t)) {
            Some(b) => (host, index_of(cx, b)),
            None => (host, node_len(cx, host)),
        }
    } else {
        (block, node_len(cx, block))
    };
    let r = Range::live(cx, p.0, p.1);
    let _ = Range::set_end(r, cx, end.0, end.1);
    let frag = Range::extract_contents(r, cx);
    Range::unregister(r, cx);
    if let Ok(frag) = frag {
        insert_before(cx, frag, new_block, None);
    }
    if nest {
        let t = top_child(cx, host, p.0);
        let at = t.and_then(|t| following_block(cx, t));
        insert_before(cx, new_block, host, at);
    } else {
        let parent = block.parent(cx).unwrap_or(host);
        let next = block.next_sibling(cx);
        insert_before(cx, new_block, parent, next);
    }
    first_position(cx, new_block)
}

/// Ребёнок `host`, содержащий `n`.
fn top_child<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>, n: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let mut c = n;
    loop {
        let p = c.parent(cx)?;
        if Gc::ptr_eq(p, host) {
            return Some(c);
        }
        c = p;
    }
}

/// Первый блок среди следующих братьев `n` (конец встроенного абзаца).
fn following_block<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let mut c = n.next_sibling(cx);
    while let Some(s) = c {
        if is_block(&s) {
            return Some(s);
        }
        c = s.next_sibling(cx);
    }
    None
}

/// Первый узел встроенного абзаца, в котором лежит `n` (после предыдущего блока).
fn paragraph_start<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let mut start = n;
    while let Some(s) = start.prev_sibling(cx) {
        if is_block(&s) {
            break;
        }
        start = s;
    }
    Some(start)
}

/// Blink `CloneHierarchyUnderNewBlock`: клоны встроенных предков внутри нового блока;
/// возврат — самый внутренний.
fn clone_chain<'s>(cx: &mut Scope<'s, '_>, ancestors: Gc<'s, NodeBag>, block: Gc<'s, Node>) -> Gc<'s, Node> {
    let mut parent = block;
    for i in (0..ancestors.v.len(cx)).rev() {
        let Some(a) = ancestors.v.get(cx, i) else { continue };
        let c = crate::tree::clone_node(cx, a, false);
        insert_before(cx, c, parent, None);
        parent = c;
    }
    parent
}

/// Удаление (Blink `TypingCommand::DeleteKeyPressed`/`ForwardDeleteKeyPressed`): выделение,
/// иначе символ (суррогатная пара — одна единица) или лист перед/после каретки, на границе
/// абзацев — их слияние. `input` — только если что-то удалено.
pub(crate) fn delete<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>, forward: bool, input_type: &str) {
    let Some((s, e)) = range_in(cx, host) else { return };
    let snap = crate::undo::begin(cx, host);
    let p = if Gc::ptr_eq(s.0, e.0) && s.1 == e.1 {
        let Some(p) = delete_one(cx, host, s, forward) else { return };
        p
    } else {
        delete_selection(cx, host, s, e)
    };
    if p.0.is_text() && node_len(cx, p.0) > 0 {
        rebalance(cx, host, p.0, p.1, p.1);
    }
    set_caret(cx, p);
    crate::undo::record(cx, host, snap, input_type);
    input_event(cx, host, input_type, None);
}

fn delete_one<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>, p: Pt<'s>, forward: bool) -> Option<Pt<'s>> {
    let (n, o) = p;
    if n.is_text() {
        let v: Vec<u16> = n.data(cx).encode_utf16().collect();
        let o = (o as usize).min(v.len());
        let range = if forward && o < v.len() {
            let w = if o + 1 < v.len() && (0xD800..0xDC00).contains(&v[o]) { 2 } else { 1 };
            Some((o, o + w))
        } else if !forward && o > 0 {
            let w = if o >= 2 && (0xDC00..0xE000).contains(&v[o - 1]) && (0xD800..0xDC00).contains(&v[o - 2]) { 2 } else { 1 };
            Some((o - w, o))
        } else {
            None
        };
        if let Some((a, b)) = range {
            crate::range::char_replace(cx, n, a as u32, (b - a) as u32, "");
            return Some((n, a as u32));
        }
    }
    let block = block_of(cx, host, n);
    if forward {
        let leaf = leaf_after(cx, host, p)?;
        let lb = block_of(cx, host, leaf);
        if Gc::ptr_eq(lb, block) {
            return Some(delete_leaf(cx, leaf, true, p));
        }
        // Конец абзаца: следующий абзац сливается с текущим.
        merge(cx, host, block, leaf, p)
    } else {
        let leaf = leaf_before(cx, host, p)?;
        let lb = block_of(cx, host, leaf);
        if Gc::ptr_eq(lb, block) {
            return Some(delete_leaf(cx, leaf, false, p));
        }
        let start = first_leaf_of_paragraph(cx, host, p);
        merge(cx, host, lb, start, p)
    }
}

/// Удаление первого (`forward`) или последнего символа листа.
fn delete_leaf<'s>(cx: &mut Scope<'s, '_>, leaf: Gc<'s, Node>, forward: bool, p: Pt<'s>) -> Pt<'s> {
    if leaf.is_text() {
        let len = node_len(cx, leaf);
        let at = if forward { 0 } else { len };
        return delete_one_in_text(cx, leaf, at, forward).unwrap_or(p);
    }
    let at = before(cx, leaf).unwrap_or(p);
    remove(cx, leaf);
    at
}

fn delete_one_in_text<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, Node>, at: u32, forward: bool) -> Option<Pt<'s>> {
    let v: Vec<u16> = t.data(cx).encode_utf16().collect();
    let o = at as usize;
    let (a, b) = if forward {
        let w = if o + 1 < v.len() && (0xD800..0xDC00).contains(&v[o]) { 2 } else { 1 };
        (o, (o + w).min(v.len()))
    } else {
        let w = if o >= 2 && (0xDC00..0xE000).contains(&v[o - 1]) && (0xD800..0xDC00).contains(&v[o - 2]) { 2 } else { 1 };
        (o.checked_sub(w)?, o)
    };
    crate::range::char_replace(cx, t, a as u32, (b - a) as u32, "");
    Some((t, a as u32))
}

/// Первый лист абзаца, в котором точка `p` стоит в начале.
fn first_leaf_of_paragraph<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>, p: Pt<'s>) -> Gc<'s, Node> {
    if p.0.is_text() && node_len(cx, p.0) > 0 {
        return p.0;
    }
    leaf_after(cx, host, p).unwrap_or(p.0)
}

/// Слияние абзаца, начинающегося листом `start`, с концом блока `into` (Blink
/// `DeleteSelectionCommand::MergeParagraphs`): содержимое абзаца переходит в конец `into`
/// (замыкающий `br`-местозаполнитель снимается), опустевший блок удаляется.
fn merge<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>, into: Gc<'s, Node>, start: Gc<'s, Node>, p: Pt<'s>) -> Option<Pt<'s>> {
    let from = block_of(cx, host, start);
    if Gc::ptr_eq(from, into) {
        return None;
    }
    // Узлы, которые переезжают: дети блока-источника или встроенный абзац корня.
    let moving = if Gc::ptr_eq(from, host) {
        let v = bag(cx);
        let mut c = top_child(cx, host, start);
        while let Some(n) = c {
            if is_block(&n) {
                break;
            }
            c = n.next_sibling(cx);
            v.v.push(cx, n);
        }
        v
    } else {
        crate::mutation::children_bag(cx, from)
    };
    let count = moving.v.len(cx);
    let first = moving.v.get(cx, 0);
    // Местозаполнитель в конце приёмника.
    let mut tail = into.last_child(cx);
    if Gc::ptr_eq(into, host) {
        tail = from_prev_inline(cx, from);
    }
    if let Some(b) = tail
        && b.is_html_element("br")
    {
        remove(cx, b);
    }
    let only_br = count == 1 && first.is_some_and(|n| n.is_html_element("br"));
    let caret = if Gc::ptr_eq(into, host) {
        before(cx, from).unwrap_or(p)
    } else {
        (into, node_len(cx, into))
    };
    if !only_br {
        let (parent, child) = if Gc::ptr_eq(into, host) { (host, Some(from)) } else { (into, None) };
        for i in 0..count {
            if let Some(n) = moving.v.get(cx, i) {
                insert_before(cx, n, parent, child);
            }
        }
    }
    if !Gc::ptr_eq(from, host) && leaf_after(cx, from, (from, 0)).is_none_or(|l| l.is_html_element("br")) {
        remove(cx, from);
    } else if only_br && let Some(b) = first {
        remove(cx, b);
    }
    fill_empty_block(cx, host, into);
    Some(normalize_caret(cx, caret))
}

/// Последний встроенный узел корня перед блоком `from`.
fn from_prev_inline<'s>(cx: &mut Scope<'s, '_>, from: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    from.prev_sibling(cx).filter(|s| !is_block(s))
}

/// Точка `(элемент, k)` после текста — в конец этого текста.
fn normalize_caret<'s>(cx: &mut Scope<'s, '_>, p: Pt<'s>) -> Pt<'s> {
    let (n, o) = p;
    if n.is_element()
        && o > 0
        && let Some(t) = child_at(cx, n, o - 1)
        && t.is_text()
    {
        let len = node_len(cx, t);
        return (t, len);
    }
    p
}
