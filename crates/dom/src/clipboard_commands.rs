// Copyright 2006 Apple Computer, Inc., 2018 The Chromium Authors (Blink `core/editing/commands/
// clipboard_commands.cc`, `replace_selection_command.cc`; BSD-3-Clause, см. LICENSE Chromium).
// Перенос на Rust — Untra (ADR 010 п. 5).
//! Команды буфера обмена с клавиатуры: `Copy`, `Cut`, `Paste`, `PasteAndMatchStyle` (Blink
//! `ClipboardCommands`, `EditorCommandSource::kMenuOrKeyBinding`). Буфер — сеанса
//! ([`crate::clipboard`]), системный не читается и не меняется.
//!
//! Долг: `beforecopy`, `beforecut`, `copy`, `cut`, `paste` не рассылаются — `ClipboardEvent` нет в
//! срезе привязок (`implemented.toml`, крейт `bindings`); место каждого — по порядку Blink.

use crate::element::{fragment_in, serialize_html};
use crate::mutation::NodeBag;
use crate::node::{Node, doc_of, next_in_tree};
use crate::range::{Pt, Range, index_of, next_skipping_children, node_len};
use crate::rich_edit::{self, Mode, Spaces};
use crate::text_edit::{self, Unit};
use crate::{clipboard, forms, keyboard, undo};
use untra_bindings::RangeMethods;
use untra_js::{Gc, MemberVec, Scope};

const PASTE: &str = "insertFromPaste";
const CUT: &str = "deleteByCut";

/// Где выделение кадра, над которым работает команда.
#[derive(Clone, Copy)]
enum Place<'s> {
    Field(Gc<'s, Node>),
    Rich(Gc<'s, Node>),
    /// Выделение документа вне правки: только копирование.
    Page,
}

fn place<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Place<'s> {
    let Some(el) = crate::focus::active_element(cx, doc) else { return Place::Page };
    if text_edit::is_text_control(cx, el) {
        return Place::Field(el);
    }
    match rich_edit::focused_host(cx, el) {
        Some(h) if rich_edit::has_selection(cx, h) => Place::Rich(h),
        _ => Place::Page,
    }
}

/// Исполнение команды; `false` — выключена (клавиша идёт дальше).
pub(crate) fn execute<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, name: &str) -> bool {
    let at = place(cx, doc);
    match name {
        "copy" => copy(cx, doc, at),
        "cut" => match at {
            Place::Field(el) => cut_field(cx, el),
            Place::Rich(host) => cut_rich(cx, doc, host),
            Place::Page => false,
        },
        _ => match at {
            Place::Field(el) => paste_field(cx, el),
            Place::Rich(host) => paste_rich(cx, host, name == "pasteandmatchstyle"),
            Place::Page => false,
        },
    }
}

/// Выделенный текст поля; `None` — `Editor::CanCopy` нет: выделение свёрнуто или поле пароля.
fn field_text<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<String> {
    if el.is_html_element("input") && forms::input_type(cx, el) == "password" {
        return None;
    }
    let (s, e, _) = text_edit::selection(cx, el);
    let v: Vec<u16> = text_edit::editor_text(cx, el).encode_utf16().collect();
    (s != e).then(|| String::from_utf16_lossy(&v[s as usize..e as usize]))
}

fn copy<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, at: Place<'s>) -> bool {
    if let Place::Field(el) = at {
        let text = field_text(cx, el);
        if let Some(t) = &text {
            clipboard::write_plain_text(t);
        }
        return text.is_some();
    }
    write_selection(cx, doc)
}

/// Blink `WriteSelectionToClipboard`: разметка и текст выделения документа, неразрывные пробелы
/// текста — обычные. `false` — выделения-диапазона нет.
fn write_selection<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> bool {
    let Some((a, f)) = crate::selection::points_of(cx, doc) else { return false };
    let order = crate::range::bp_cmp(cx, a, f);
    if order == 0 {
        return false;
    }
    let (s, e) = if order < 0 { (a, f) } else { (f, a) };
    let text = crate::inner_text::text_iterator::selected_text(cx, s, e).replace('\u{a0}', " ");
    let html = markup(cx, s, e);
    clipboard::write_formats(Some(text), html);
    true
}

/// Разметка диапазона с оформляющими предками (Blink `CreateMarkup`,
/// `HighestAncestorToWrapMarkup`). Вычисленные стили в `style` не переносятся (долг).
fn markup<'s>(cx: &mut Scope<'s, '_>, s: Pt<'s>, e: Pt<'s>) -> Option<String> {
    let r = Range::live(cx, s.0, s.1);
    let _ = Range::set_end(r, cx, e.0, e.1);
    let common = Range::common_ancestor_container(r, cx);
    let frag = Range::clone_contents(r, cx);
    Range::unregister(r, cx);
    let mut root = frag.ok()?;
    let mut c = Some(common);
    while let Some(n) = c {
        if rich_edit::is_block(&n) || n.is_document() {
            break;
        }
        // `IsPresentationalHTMLElement` и ссылка.
        if ["a", "b", "em", "i", "s", "strike", "strong", "u"].iter().any(|t| n.is_html_element(t)) {
            let wrap = crate::tree::clone_node(cx, n, false);
            let _ = crate::tree::pre_insert(cx, root, wrap, None);
            let holder = Node::new(cx, crate::node::NodeKind::Fragment);
            let owner = doc_of(cx, n);
            holder.set_owner(cx, owner);
            let _ = crate::tree::pre_insert(cx, wrap, holder, None);
            root = holder;
        }
        c = n.parent(cx);
    }
    Some(serialize_html(cx, root, false))
}

/// Blink `ExecuteCut` в поле: запись в буфер, `beforeinput` без данных, удаление.
fn cut_field<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    if !text_edit::is_editable(cx, el) {
        return false;
    }
    let Some(text) = field_text(cx, el) else { return false };
    clipboard::write_plain_text(&text);
    if text_edit::before_input(cx, el, CUT, None) {
        let (s, e, _) = text_edit::selection(cx, el);
        if s != e {
            text_edit::delete(cx, el, false, Unit::Char, CUT);
        }
    }
    true
}

/// Выделение всё ещё правится: обработчик мог снять `contenteditable` (Blink `IsContentEditable` в
/// `ReplaceSelectionWithFragment`, `IsEditablePosition` в `DeleteSelectionCommand::DoApply`).
fn still_editable<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>) -> bool {
    let target = rich_edit::command_target(cx, host);
    rich_edit::mode(cx, target).is_some()
}

fn cut_rich<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, host: Gc<'s, Node>) -> bool {
    if !write_selection(cx, doc) {
        return false;
    }
    let target = rich_edit::command_target(cx, host);
    if text_edit::before_input(cx, target, CUT, None)
        && still_editable(cx, host)
        && let Some((s, e)) = rich_edit::range_in(cx, host)
        && !(Gc::ptr_eq(s.0, e.0) && s.1 == e.1)
    {
        rich_edit::delete(cx, host, false, CUT);
    }
    true
}

/// Blink `ClipboardCommands::Paste` в поле: `beforeinput` с текстом, `textInput`, вставка.
fn paste_field<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    if !text_edit::is_editable(cx, el) {
        return false;
    }
    let sequence = clipboard::sequence();
    let text = clipboard::read_plain_text();
    if !text_edit::before_input(cx, el, PASTE, Some(text.clone())) || clipboard::sequence() != sequence {
        return true;
    }
    if keyboard::text_event(cx, el, &text) && !text.is_empty() && text_edit::is_editable(cx, el) {
        // `CreateFragmentFromText`: завершающий перевод строки — отдельный узел, `data` — `null`.
        text_edit::insert(cx, el, &text, PASTE, !text.ends_with(['\n', '\r']));
    }
    true
}

fn paste_rich<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>, match_style: bool) -> bool {
    let sequence = clipboard::sequence();
    let rich = rich_edit::mode(cx, host) == Some(Mode::Rich);
    let text = clipboard::read_plain_text();
    let target = rich_edit::command_target(cx, host);
    // `DispatchBeforeInputDataTransfer`: в богатой правке данные — в `dataTransfer` (нет в срезе
    // привязок), `data` — `null`.
    let data = (!rich).then(|| text.clone());
    if !text_edit::before_input(cx, target, PASTE, data) || clipboard::sequence() != sequence {
        return true;
    }
    let target = rich_edit::command_target(cx, host);
    if rich
        && !match_style
        && let Some(html) = clipboard::read_html()
    {
        let frag = fragment_in(cx, host, &html, crate::script::Created::Fragment, false);
        strip_scripting(cx, frag);
        // `TextEvent::CreateForFragmentPaste`: `data` пуст.
        if frag.first_child(cx).is_some() && keyboard::text_event(cx, target, "") && still_editable(cx, host) {
            insert_fragment(cx, host, frag);
        }
        return true;
    }
    if keyboard::text_event(cx, target, &text) && !text.is_empty() && still_editable(cx, host) {
        rich_edit::insert_text(cx, host, &text, PASTE);
    }
    true
}

/// Blink `kDisallowScriptingAndPluginContent` разборщика: без скриптов и плагинов (у `object` и
/// `applet` содержимое остаётся) и без исполняемых атрибутов (`Element::StripScriptingAttributes`),
/// содержимое `template` — тоже.
fn strip_scripting<'s>(cx: &mut Scope<'s, '_>, frag: Gc<'s, Node>) {
    let roots = Gc::new(cx, NodeBag { v: MemberVec::new() });
    roots.v.push(cx, frag);
    let mut i = 0;
    while let Some(root) = roots.v.get(cx, i) {
        i += 1;
        let mut c = root.first_child(cx);
        while let Some(n) = c {
            if n.qual_name().is_some_and(crate::is_script_name) || n.is_html_element("embed") {
                c = next_skipping_children(cx, n);
                let _ = crate::tree::remove(cx, n);
                continue;
            }
            if ["object", "applet"].iter().any(|t| n.is_html_element(t)) {
                c = next_in_tree(cx, n, root);
                while let (Some(ch), Some(parent)) = (n.first_child(cx), n.parent(cx)) {
                    let _ = crate::tree::pre_insert(cx, ch, parent, Some(n));
                }
                let _ = crate::tree::remove(cx, n);
                continue;
            }
            if n.is_element() {
                strip_attributes(cx, n);
            }
            if crate::template::is_template(&n)
                && let Some(content) = crate::template::content_if(cx, n)
            {
                roots.v.push(cx, content);
            }
            c = next_in_tree(cx, n, root);
        }
    }
}

fn strip_attributes<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) {
    let bad: Vec<usize> = n.with_attrs(cx, |list| {
        let js = |v: &str| {
            let v: String = v.trim_start_matches(|c: char| c <= ' ').chars().filter(|c| !"\t\n\r".contains(*c)).collect();
            v.get(..11).is_some_and(|p| p.eq_ignore_ascii_case("javascript:"))
        };
        let hit = |a: &crate::node::Attr| match &*a.name.local {
            "srcdoc" => true,
            // `SVGAnimateElement::IsSVGAnimationAttributeSettingJavaScriptURL`.
            "values" => a.value.split(';').any(js),
            name => name.starts_with("on") || js(&a.value),
        };
        (0..list.len()).filter(|&i| hit(&list[i])).collect()
    });
    for i in bad.into_iter().rev() {
        crate::element::remove_attr_quiet(cx, n, i);
    }
}

fn has_block<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>) -> bool {
    let mut c = root.first_child(cx);
    while let Some(n) = c {
        if rich_edit::is_block(&n) {
            return true;
        }
        c = next_in_tree(cx, n, root);
    }
    false
}

/// Единственный лист блока — `br`-местозаполнитель; `Err` — есть другое содержимое.
fn placeholder<'s>(cx: &mut Scope<'s, '_>, block: Gc<'s, Node>) -> Result<Option<Gc<'s, Node>>, ()> {
    let mut found = None;
    let mut c = block.first_child(cx);
    while let Some(n) = c {
        if n.is_html_element("br") {
            if found.is_some() {
                return Err(());
            }
            found = Some(n);
        } else if n.first_child(cx).is_none() && !(n.is_text() && node_len(cx, n) == 0) {
            return Err(());
        }
        c = next_in_tree(cx, n, block);
    }
    Ok(found)
}

/// Вставка одного строчного узла в `p`; возврат — точка после него.
fn insert_inline<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>, p: Pt<'s>, n: Gc<'s, Node>) -> Pt<'s> {
    let block = rich_edit::block_of(cx, host, p.0);
    let br = placeholder(cx, block).ok().flatten();
    if n.is_text() && node_len(cx, n) == 0 {
        return p;
    }
    rich_edit::insert_node_at(cx, p, n);
    let end = match n.parent(cx) {
        _ if n.is_text() => (n, node_len(cx, n)),
        Some(parent) => (parent, index_of(cx, n) + 1),
        None => return p,
    };
    if let Some(br) = br.filter(|b| !Gc::ptr_eq(*b, end.0)) {
        let _ = crate::tree::remove(cx, br);
    }
    end
}

fn insert_children<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>, mut p: Pt<'s>, from: Gc<'s, Node>) -> Pt<'s> {
    while let Some(c) = from.first_child(cx) {
        let _ = crate::tree::remove(cx, c);
        p = insert_inline(cx, host, p, c);
    }
    p
}

/// Вставка разметки вместо выделения (Blink `ReplaceSelectionCommand::DoApply`, без раскладки):
/// первый абзац сливается с абзацем каретки, следующие — новые абзацы, блок с блоками внутри
/// (список, таблица) встаёт целиком.
fn insert_fragment<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>, frag: Gc<'s, Node>) {
    let Some((s, e)) = rich_edit::range_in(cx, host) else { return };
    let snap = undo::begin(cx, host);
    let only = frag.first_child(cx).filter(|n| n.is_text() && n.next_sibling(cx).is_none());
    let data = only.map(|n| n.data(cx));
    let mut p = rich_edit::delete_selection(cx, host, s, e);
    // `PerformTrivialReplace`: один текст в текст у каретки — без перебалансировки.
    if p.0.is_text()
        && let Some(text) = &data
    {
        let len = text.encode_utf16().count() as u32;
        crate::range::char_replace(cx, p.0, p.1, 0, text);
        plain_nbsp(cx, host, p.0, p.1, p.1 + len);
        finish(cx, host, snap, (p.0, p.1 + len), data);
        return;
    }
    split_spaces(cx, p);
    let inserted = Gc::new(cx, NodeBag { v: MemberVec::new() });
    collect_text(cx, frag, inserted);
    let mut after_block = false;
    let mut first = true;
    while let Some(n) = frag.first_child(cx) {
        let next_is_block = n.next_sibling(cx).is_some_and(|x| rich_edit::is_block(&x));
        let _ = crate::tree::remove(cx, n);
        // Пробелы разметки между блоками не отображаются.
        if n.is_text() && (after_block || next_is_block) && n.data(cx).trim_matches(|c: char| c.is_ascii_whitespace()).is_empty() {
            continue;
        }
        let block = rich_edit::is_block(&n);
        if block && has_block(cx, n) {
            p = insert_whole(cx, host, p, n);
            (after_block, first) = (true, false);
            continue;
        }
        if after_block || (block && !first) {
            p = rich_edit::paragraph_at(cx, host, p);
        }
        p = if block { insert_children(cx, host, p, n) } else { insert_inline(cx, host, p, n) };
        (after_block, first) = (block, false);
    }
    p = settle(cx, host, inserted, p);
    finish(cx, host, snap, p, data);
}

fn finish<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>, snap: Gc<'s, undo::Snapshot>, p: Pt<'s>, data: Option<String>) {
    rich_edit::set_caret(cx, p);
    undo::record(cx, host, snap, PASTE);
    rich_edit::input_event(cx, host, PASTE, data);
}

/// Непустые тексты поддерева `root` в порядке документа.
fn collect_text<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>, out: Gc<'s, NodeBag>) {
    let mut c = root.first_child(cx);
    while let Some(n) = c {
        if n.is_text() && node_len(cx, n) > 0 {
            out.v.push(cx, n);
        }
        c = next_in_tree(cx, n, root);
    }
}

/// Blink `PrepareWhitespaceAtPositionForSplit`: схлопываемые пробелы у точки вставки — неразрывные.
fn split_spaces<'s>(cx: &mut Scope<'s, '_>, p: Pt<'s>) {
    let (t, o) = p;
    if !t.is_text() || rich_edit::spaces(cx, t) == Spaces::Preserve {
        return;
    }
    let v: Vec<u16> = t.data(cx).encode_utf16().collect();
    for i in [o.checked_sub(1), Some(o)].into_iter().flatten() {
        if v.get(i as usize).is_some_and(|u| matches!(u, 0x20 | 0x0A | 0x09)) {
            crate::range::char_replace(cx, t, i, 1, "\u{a0}");
        }
    }
}

/// Blink `CompleteHtmlReplacement`: пробелы по краям вставленного, слияние крайних текстов с
/// соседними, `NormalizeNbspInInsertedContent`. Возврат — каретка.
fn settle<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>, inserted: Gc<'s, NodeBag>, p: Pt<'s>) -> Pt<'s> {
    let mut i = 0;
    // Пробельный текст между блоками во вставку не попал.
    while let Some(t) = inserted.v.get(cx, i) {
        if crate::node::is_inclusive_ancestor(cx, host, t) {
            i += 1;
        } else {
            inserted.v.remove(cx, i);
        }
    }
    let Some(last) = i.checked_sub(1).and_then(|k| inserted.v.get(cx, k)) else { return p };
    let Some(first) = inserted.v.get(cx, 0) else { return p };
    rich_edit::rebalance(cx, host, first, 0, 0);
    let len = node_len(cx, last);
    rich_edit::rebalance(cx, host, last, len, len);
    for k in 0..i {
        if let Some(t) = inserted.v.get(cx, k) {
            let len = node_len(cx, t);
            plain_nbsp(cx, host, t, 0, len);
        }
    }
    let p = merge_around(cx, first, p);
    if Gc::ptr_eq(first, last) { p } else { merge_around(cx, last, p) }
}

/// `MergeTextNodesAroundPosition`: соседние с `t` тексты — в него; `p` — точка, что двигается следом.
fn merge_around<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, Node>, p: Pt<'s>) -> Pt<'s> {
    const LIMIT: u32 = 1024;
    if node_len(cx, t) > LIMIT {
        return p;
    }
    let mut p = p;
    let near = |n: Option<Gc<'s, Node>>| n.filter(|n| n.is_text());
    if let Some(prev) = near(t.prev_sibling(cx))
        && node_len(cx, prev) <= LIMIT
    {
        let (data, len) = (prev.data(cx), node_len(cx, prev));
        crate::range::char_replace(cx, t, 0, 0, &data);
        if Gc::ptr_eq(p.0, t) {
            p.1 += len;
        } else if t.parent(cx).is_some_and(|x| Gc::ptr_eq(x, p.0)) && p.1 > index_of(cx, prev) {
            p.1 -= 1;
        }
        let _ = crate::tree::remove(cx, prev);
    }
    if let Some(next) = near(t.next_sibling(cx))
        && node_len(cx, next) <= LIMIT
    {
        let (data, len) = (next.data(cx), node_len(cx, t));
        crate::range::char_replace(cx, t, len, 0, &data);
        if Gc::ptr_eq(p.0, next) {
            p = (t, p.1 + len);
        } else if t.parent(cx).is_some_and(|x| Gc::ptr_eq(x, p.0)) && p.1 > index_of(cx, next) {
            p.1 -= 1;
        }
        let _ = crate::tree::remove(cx, next);
    }
    p
}

/// `NormalizeNbspInInsertedContent`: неразрывный пробел `[from, to)` текста `t` между
/// непробельными знаками — обычный.
fn plain_nbsp<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>, t: Gc<'s, Node>, from: u32, to: u32) {
    let old: Vec<u16> = t.data(cx).encode_utf16().collect();
    if !old.contains(&0xA0) || rich_edit::spaces(cx, t) == Spaces::Preserve {
        return;
    }
    let block = rich_edit::block_of(cx, host, t);
    let near = |cx: &mut Scope<'s, '_>, after: bool| {
        let leaf = if after {
            let len = node_len(cx, t);
            rich_edit::leaf_after(cx, block, (t, len))
        } else {
            rich_edit::leaf_before(cx, block, (t, 0))
        };
        let leaf = leaf.filter(|l| l.is_text())?;
        if !Gc::ptr_eq(rich_edit::block_of(cx, host, leaf), block) {
            return None;
        }
        let d = leaf.data(cx);
        if after { d.encode_utf16().next() } else { d.encode_utf16().last() }
    };
    let (before, after) = (near(cx, false), near(cx, true));
    let solid = |u: Option<u16>| u.is_some_and(|u| !matches!(u, 0x20 | 0xA0 | 0x0A | 0x09));
    for i in from as usize..(to as usize).min(old.len()) {
        let prev = if i == 0 { before } else { Some(old[i - 1]) };
        let next = if i + 1 == old.len() { after } else { Some(old[i + 1]) };
        if old[i] == 0xA0 && solid(prev) && solid(next) {
            crate::range::char_replace(cx, t, i as u32, 1, " ");
        }
    }
}

/// Блок `n` целиком — после абзаца каретки, пустой абзац он заменяет; возврат — конец `n`.
fn insert_whole<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>, p: Pt<'s>, n: Gc<'s, Node>) -> Pt<'s> {
    let block = rich_edit::block_of(cx, host, p.0);
    let empty = placeholder(cx, block);
    if Gc::ptr_eq(block, host) {
        rich_edit::insert_node_at(cx, p, n);
        if let Ok(Some(br)) = empty {
            let _ = crate::tree::remove(cx, br);
        }
    } else {
        let parent = block.parent(cx).unwrap_or(host);
        let next = block.next_sibling(cx);
        let _ = crate::tree::pre_insert(cx, n, parent, next);
        if empty.is_ok() {
            let _ = crate::tree::remove(cx, block);
        }
    }
    let mut last = n;
    while let Some(c) = last.last_child(cx) {
        last = c;
    }
    if last.is_text() || last.is_html_element("li") {
        return (last, node_len(cx, last));
    }
    match last.parent(cx) {
        Some(parent) => (parent, index_of(cx, last) + 1),
        None => p,
    }
}
