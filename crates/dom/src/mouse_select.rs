// Авторские права исходных файлов Chromium 157.0.8103.78 (third_party/blink/renderer/core/editing/), дословно:
// selection_controller.cc:
//   Copyright (C) 2006, 2007, 2008, 2009, 2010, 2011 Apple Inc. All rights
//   reserved.
//   Copyright (C) 2006 Alexey Proskuryakov (ap@webkit.org)
//   Copyright (C) 2012 Digia Plc. and/or its subsidiary(-ies)
//   Copyright (C) 2015 Google Inc. All rights reserved.
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions
// are met:
// 1. Redistributions of source code must retain the above copyright
//    notice, this list of conditions and the following disclaimer.
// 2. Redistributions in binary form must reproduce the above copyright
//    notice, this list of conditions and the following disclaimer in the
//    documentation and/or other materials provided with the distribution.
//
// THIS SOFTWARE IS PROVIDED BY APPLE COMPUTER, INC. ``AS IS'' AND ANY
// EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
// IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR
// PURPOSE ARE DISCLAIMED.  IN NO EVENT SHALL APPLE COMPUTER, INC. OR
// CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL,
// EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO,
// PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR
// PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY
// OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
// (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
// OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
//
// Перенесено из Chromium 157.0.8103.78: selection_controller.cc.

//! Выделение мышью (Blink 157 `SelectionController` для мыши): нажатие ставит каретку в
//! точке (двойное — слово, тройное — абзац, Shift — расширение), перетаскивание левой кнопкой
//! расширяет выделение, отпускание в выделении без движения снимает его. Перед изменением —
//! `selectstart` (отменяемое, всплывающее, не `composed`) во внутренний узел проверки
//! попадания (`DispatchSelectStart`); у текстового элемента управления этот узел — внутренний
//! редактор в теневом дереве агента, поэтому событие странице не видно и не рассылается.
//!
//! Позиция в точке (`LayoutObject::PositionForPoint`) — по прямоугольникам текста строк
//! ([`content_quads`]) и замеру его ширины шрифтом профиля: строки восстанавливаются по
//! ширинам прямоугольников (перенос — на пробелах), смещение — ближайшая граница символа.

mod units;

use crate::events::{self, Event, EventKind, Target};
use crate::node::{Node, window_of};
use crate::node_geometry::{box_model, content_quads};
use crate::range::{Pt, bp_cmp, index_of};
use crate::selection::Granularity;
use crate::style::LayoutNode;
use crate::{forms, rich_edit, selection, text_edit};
use std::rc::Rc;
use std::sync::Arc;
use untra_bindings::EventInit;
use untra_css::PropertyId;
use untra_js::{Gc, Scope};
use untra_layout::{GfxText, LayoutUnit, TextMeasure};
use untra_style::ComputedStyle;

/// Blink `HitTestResult::InnerNode`: текстовый ребёнок элемента попадания `el`, если точка на
/// его тексте, иначе сам элемент.
pub(crate) fn inner_node<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, x: f64, y: f64) -> Gc<'s, Node> {
    let mut c = el.first_child(cx);
    while let Some(n) = c {
        if n.is_text() {
            let hit = crate::style::node_layout(cx, n, |l, scroll, ln| match ln {
                LayoutNode::Text(i) => l.text_rects(scroll, i).iter().any(|r| {
                    let (left, top) = (r.offset.left.to_f64(), r.offset.top.to_f64());
                    x >= left && x < left + r.size.width.to_f64() && y >= top && y < top + r.size.height.to_f64()
                }),
                LayoutNode::Element(_) => false,
            });
            if hit == Some(true) {
                return n;
            }
        }
        c = n.next_sibling(cx);
    }
    el
}

/// У узла есть бокс (Blink `GetLayoutObject`): у элемента — рамка, у текста — строки.
pub(crate) fn has_layout<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> bool {
    crate::style::node_layout(cx, n, |l, scroll, ln| match ln {
        LayoutNode::Element(i) => l.border_box(i).is_some(),
        LayoutNode::Text(i) => !l.text_rects(scroll, i).is_empty(),
    }) == Some(true)
}

/// Правимый узел (Blink `IsEditable`: `-webkit-user-modify` не `read-only`).
fn editable<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> bool {
    crate::rich_edit::mode(cx, n).is_some()
}

/// `UsedUserSelect` (у инертного — `none`) и `-webkit-user-drag` элемента узла (у текста —
/// родителя).
fn select_style<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<(String, String)> {
    let el = if n.is_element() { n } else { n.parent(cx)? };
    let v = crate::style::computed_style(cx, el)?;
    let select = if v.style().is_inert() { "none".into() } else { v.value("user-select")? };
    Some((select, v.value("-webkit-user-drag").unwrap_or_default()))
}

/// Blink `HTMLCanvasElement::IsContentDrawable`: `content` = `drawable` без учёта регистра
/// ASCII (`CanvasDrawElement` в 157 — `stable`).
fn canvas_drawable(content: Option<&str>) -> bool {
    content.is_some_and(|v| v.eq_ignore_ascii_case("drawable"))
}

/// Blink `HTMLPlugInElement::ObjectContentType`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ObjectContent {
    Frame,
    Image,
    /// `kPlugin` и `kExternalPlugin`: тип поддержан плагином профиля.
    Plugin,
    None,
}

/// Blink `HTMLPlugInElement::GetObjectContentType`: тип — `type` (нижний регистр ASCII до
/// `;`), без него — известный тип по расширению имени файла пути `data` (`ResolveMIMEType`,
/// `KURL::LastPathComponent`, `GetWellKnownMIMETypeForExtension`); тип не определён — кадр.
/// `plugin_types` — типы плагинов профиля (`PluginData::SupportsMimeType`).
fn object_content(ty: &str, path: &str, plugin_types: &[&str]) -> ObjectContent {
    let mime = if ty.is_empty() {
        let file = last_path_component(path);
        match file.rfind('.').and_then(|i| crate::mime::well_known_for_extension(&file[i + 1..])) {
            Some(m) => m,
            None => return ObjectContent::Frame,
        }
    } else {
        ty
    };
    let plugin = plugin_types.contains(&mime);
    if crate::mime::is_supported_image(mime) {
        return if plugin { ObjectContent::Plugin } else { ObjectContent::Image };
    }
    if plugin {
        ObjectContent::Plugin
    } else if crate::mime::is_supported_non_image(mime) {
        ObjectContent::Frame
    } else {
        ObjectContent::None
    }
}

/// Blink `KURL::LastPathComponent` (`url::ExtractFileName`): один завершающий `/` снимается,
/// имя — после последней косой черты до первой `;` за ней.
fn last_path_component(path: &str) -> &str {
    let path = path.strip_suffix('/').unwrap_or(path);
    let file = path.rfind(['/', '\\']).map_or(path, |i| &path[i + 1..]);
    file.split(';').next().unwrap_or("")
}

/// Blink `HTMLObjectElement::UseFallbackContent` по итогу `UpdatePluginInternal` (после
/// раскладки, у элемента с боксом) там, где он не зависит от загрузки: есть запасное
/// содержимое (`HasFallbackContent`), а объект не запрашивается — `classid` не пуст (кроме
/// `java:` с типом апплета), нет ни `data`, ни `type`, `data` — `javascript:` или
/// недопустимый URL, тип — апплет Java (`RequestObject`, `AllowedToLoadObject`), — или
/// запрос не находит обработчика: тип не поддержан ни Chrome, ни плагином профиля
/// (`kNone`: `LoadPlugin` с `use_fallback`), тип плагина в песочнице (`AllowedToLoadPlugin`:
/// `kPlugins` ставит любой атрибут `sandbox`). Кадр и изображение грузятся.
/// `data` — без крайних пробелов HTML; `type` — в нижнем регистре ASCII до `;`.
fn object_fallback_static(
    classid: &str,
    ty: &str,
    data: &str,
    valid_url: bool,
    has_fallback: bool,
    content: ObjectContent,
    sandboxed: bool,
) -> bool {
    let java = ["application/x-java-applet", "application/x-java-bean", "application/x-java-vm"]
        .iter()
        .any(|p| ty.starts_with(p));
    let valid_classid = classid.is_empty()
        || (java && classid.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("java:")));
    let requested = !(data.is_empty() && ty.is_empty()) && !is_javascript_url(data) && (data.is_empty() || valid_url) && !java;
    let handled = match content {
        ObjectContent::Frame | ObjectContent::Image => true,
        ObjectContent::Plugin => !sandboxed,
        ObjectContent::None => false,
    };
    has_fallback && (!valid_classid || !requested || !handled)
}

/// Blink `ProtocolIsJavaScript` (`FindAndCompareScheme`): схема до первого `:` после ведущих
/// символов ≤ U+0020.
fn is_javascript_url(url: &str) -> bool {
    let t = url.trim_start_matches(|c: char| c <= ' ');
    t.split_once(':').is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("javascript"))
}

/// Blink `HTMLObjectElement::HasFallbackContent`: ребёнок — не `param` и не текст из одних
/// пробелов.
fn has_fallback_content<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    let mut c = el.first_child(cx);
    while let Some(n) = c {
        if n.is_text() {
            if !n.data(cx).chars().all(|ch| matches!(ch, ' ' | '\t' | '\n' | '\x0c' | '\r')) {
                return true;
            }
        } else if !n.is_html_element("param") {
            return true;
        }
        c = n.next_sibling(cx);
    }
    false
}

/// [`object_fallback_static`] для элемента `object`.
fn object_fallback<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    if !has_layout(cx, el) {
        return false;
    }
    let html_space = |c: char| matches!(c, ' ' | '\t' | '\n' | '\x0c' | '\r');
    let classid = el.attribute(cx, "classid").unwrap_or_default();
    let mut ty = el.attribute(cx, "type").unwrap_or_default().to_ascii_lowercase();
    if let Some(i) = ty.find(';') {
        ty.truncate(i);
    }
    let raw = el.attribute(cx, "data").unwrap_or_default();
    let data = raw.trim_matches(html_space);
    let url = (!data.is_empty()).then(|| crate::node::encoding_parse_url(cx, el, data));
    let valid_url = url.as_ref().is_none_or(|u| u.is_ok());
    let path = url.as_ref().and_then(|u| u.as_ref().ok()).map_or("", |u| u.path());
    let has_fallback = has_fallback_content(cx, el);
    let doc = Node::owner_document(el, cx);
    let window = doc.and_then(|d| crate::node::window_of(cx, d));
    let profile = window.and_then(|w| w.profile().cloned());
    let plugin_types: Vec<&str> =
        profile.as_ref().map_or_else(Vec::new, |p| p.navigator.mime_types.iter().map(|m| m.kind.as_str()).collect());
    let content = object_content(&ty, path, &plugin_types);
    let sandboxed = window.is_some_and(|w| crate::frames::sandbox_of(cx, w).navigation);
    object_fallback_static(&classid, &ty, data, valid_url, has_fallback, content, sandboxed)
}

/// SVG `a` — ссылка (Blink `SVGAElement::IsLink`: `AnchorElementUtils::UpdateHref` по
/// `LegacyHrefString`).
fn svg_link<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    el.qual_name().is_some_and(|q| q.ns == html5ever::ns!(svg) && &*q.local == "a")
        && crate::svg_href(cx, el).is_some()
}

/// Blink `Node::CanStartSelection` с переопределениями элементов (`HTMLButtonElement`,
/// `HTMLSelectElement`, `HTMLImageElement`, `HTMLMediaElement` — нет; `HTMLInputElement` —
/// только текстовое поле; `HTMLCanvasElement` — только `content=drawable`; `HTMLPlugInElement`
/// — только с запасным содержимым; ссылка HTML и SVG — только правимая).
pub(crate) fn can_start<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> bool {
    let mut cur = Some(n);
    while let Some(c) = cur {
        if c.is_element() {
            if ["button", "select", "img", "video", "audio", "embed"].iter().any(|t| c.is_html_element(t)) {
                return false;
            }
            if c.is_html_element("input") && !crate::text_edit::is_text_field(cx, c) {
                return false;
            }
            if c.is_html_element("canvas") && !canvas_drawable(c.attribute(cx, "content").as_deref()) {
                return false;
            }
            if c.is_html_element("object") && !object_fallback(cx, c) {
                return false;
            }
            if ((c.is_html_element("a") || c.is_html_element("area")) && c.attribute(cx, "href").is_some())
                || svg_link(cx, c)
            {
                return editable(cx, c);
            }
        }
        if editable(cx, c) {
            return true;
        }
        if has_layout(cx, c)
            && let Some((select, drag)) = select_style(cx, c)
        {
            if select == "none" {
                return false;
            }
            if drag != "element" && (select == "text" || select == "all") {
                return true;
            }
        }
        cur = c.parent(cx);
    }
    true
}

/// Blink `DispatchSelectStart`: у узла без бокса события нет. Возврат — не отменено.
fn dispatch<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> bool {
    if !has_layout(cx, n) {
        return true;
    }
    let init = EventInit { bubbles: true, cancelable: true, composed: false };
    let e = Event::new(cx, EventKind::Event, "selectstart".into(), &init, true);
    events::dispatch(cx, Target::Node(n), e, None)
}

/// Blink `UpdateSelectionForMouseDownDispatchingSelectStart`: невыделяемому узлу
/// (`user-select: none` без правки) события нет.
fn start<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> bool {
    if has_layout(cx, n)
        && !editable(cx, n)
        && select_style(cx, n).is_some_and(|(s, _)| s == "none")
    {
        return false;
    }
    dispatch(cx, n)
}

/// Blink `SelectionController::SelectionState`.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
enum Phase {
    #[default]
    NotStarted,
    Caret,
    Extended,
}

/// Состояние выделения мышью документа между событиями.
#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct MouseSelect {
    /// Blink `mouse_down_may_start_select_`.
    may_start: bool,
    phase: Phase,
    /// Blink `mouse_down_was_single_click_in_selection_`.
    in_selection: bool,
    /// Blink `mouse_down_may_start_drag_`: движение может начать перетаскивание выделенного.
    may_drag: bool,
    /// Перетаскивание началось (порог пройден): до отпускания выделение не меняется.
    dragged: bool,
    /// Левая кнопка нажата (Blink `mouse_pressed_` для перетаскивания).
    pressed: bool,
    /// Точка нажатия в окне (Blink `mouse_down_pos_`).
    down: (f64, f64),
    /// Фокус мышью перенёс выделение в поле, у Blink оно туда ещё не перешло
    /// (`SelectionBehaviorOnFocus::kNone`): нажатие его не видит.
    fresh: bool,
}

/// Точка нажатия: позиция в документе или в значении текстового элемента управления. `soft_end`
/// — конец мягко перенесённой строки (Blink `TextAffinity::kUpstream`).
#[derive(Clone, Copy)]
enum Spot<'s> {
    /// Внутренний узел проверки попадания и позиция.
    Doc { inner: Gc<'s, Node>, pos: Pt<'s>, soft_end: bool },
    /// Внутренний редактор поля `el`: смещение в значении (UTF-16).
    Field { el: Gc<'s, Node>, offset: u32, soft_end: bool },
}

impl<'s> Spot<'s> {
    fn inner(self) -> Gc<'s, Node> {
        match self {
            Spot::Doc { inner, .. } => inner,
            Spot::Field { el, .. } => el,
        }
    }

    fn field(self) -> Option<Gc<'s, Node>> {
        match self {
            Spot::Doc { .. } => None,
            Spot::Field { el, .. } => Some(el),
        }
    }

    /// Позиция; в поле — `(поле, смещение)`.
    fn pt(self) -> Pt<'s> {
        match self {
            Spot::Doc { pos, .. } => pos,
            Spot::Field { el, offset, .. } => (el, offset),
        }
    }

    fn soft_end(self) -> bool {
        match self {
            Spot::Doc { soft_end, .. } | Spot::Field { soft_end, .. } => soft_end,
        }
    }
}

fn state<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> MouseSelect {
    doc.rare(cx).map(|r| r.pointer.get(cx).select).unwrap_or_default()
}

fn set_state<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, s: MouseSelect) {
    let rare = doc.ensure_rare(cx);
    let mut p = rare.pointer.get(cx);
    p.select = s;
    rare.pointer.set(cx, p);
}

/// Blink `SelectionController::NotifySelectionChanged`: выделение документа изменено.
pub(crate) fn selection_changed<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) {
    let mut st = state(cx, doc);
    st.fresh = false;
    st.phase = match current(cx, doc) {
        None => Phase::NotStarted,
        Some((a, f)) if bp_cmp(cx, a, f) == 0 => Phase::Caret,
        Some(_) => Phase::Extended,
    };
    set_state(cx, doc, st);
}

/// Blink `SelectionController::InitializeSelectionState`: после `pointerdown` и `mousedown`,
/// до фокуса.
pub(crate) fn initialize<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) {
    let mut st = state(cx, doc);
    st.phase = Phase::NotStarted;
    st.fresh = false;
    set_state(cx, doc, st);
}

/// Выделение поля `target` до фокуса мышью; `None` — не поле или выделение кадра уже в нём.
pub(crate) fn before_focus<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, target: Gc<'s, Node>) -> Option<(u32, u32, u8)> {
    let inside = control(cx, doc).is_some_and(|c| Gc::ptr_eq(c, target));
    (!inside && text_edit::is_text_control(cx, target)).then(|| text_edit::selection(cx, target))
}

/// Blink `SelectionBehaviorOnFocus::kNone`: фокус мышью выделения не ставит — фаза остаётся
/// прежней, если его не изменил обработчик.
pub(crate) fn after_focus<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, target: Gc<'s, Node>, before: (u32, u32, u8)) {
    if control(cx, doc).is_some_and(|c| Gc::ptr_eq(c, target)) && text_edit::selection(cx, target) == before {
        let mut st = state(cx, doc);
        st.phase = Phase::NotStarted;
        st.fresh = true;
        set_state(cx, doc, st);
    }
}

/// Blink `EventHandler::HandleMousePressEvent`: нажатие `pointerdown`/`mousedown` не отменено и
/// фокус обработан — `SelectionController::HandleMousePressEvent`. `el` — элемент под точкой.
#[allow(clippy::too_many_arguments)]
pub(crate) fn press<'s>(
    cx: &mut Scope<'s, '_>,
    doc: Gc<'s, Node>,
    el: Gc<'s, Node>,
    x: f64,
    y: f64,
    left: bool,
    click_count: i32,
    shift: bool,
    alt: bool,
) {
    let spot = spot_at(cx, el, x, y);
    let inner = spot.inner();
    let over_link = link_of(cx, inner).is_some();
    let mut st = MouseSelect {
        // Blink `CanMouseDownStartSelect`: узел без бокса — да; внутренний редактор поля
        // правимый — да.
        may_start: matches!(spot, Spot::Field { .. }) || !has_layout(cx, inner) || can_start(cx, inner) || (alt && over_link),
        in_selection: false,
        may_drag: false,
        dragged: false,
        pressed: left,
        down: (x, y),
        ..state(cx, doc)
    };
    set_state(cx, doc, st);
    if click_count >= 3 {
        if st.may_start && left {
            select_granular(cx, doc, spot, Granularity::Paragraph);
        }
        return;
    }
    if click_count == 2 {
        if left && has_range(cx, doc) {
            st.phase = Phase::Extended;
            set_state(cx, doc, st);
        } else if left && st.may_start {
            select_granular(cx, doc, spot, Granularity::Word);
        }
        return;
    }
    single(cx, doc, spot, st, shift, over_link);
}

/// Blink `SelectionController::HandleSingleClick`.
fn single<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, spot: Spot<'s>, mut st: MouseSelect, shift: bool, over_link: bool) {
    let inner = spot.inner();
    if !st.may_start || !has_layout(cx, inner) {
        return;
    }
    let now = current(cx, doc);
    let field = control(cx, doc);
    // Blink `IsExtendingSelection`: Shift, кроме нажатия по ссылке, изображению и
    // перетаскиваемому элементу.
    let extend = shift
        && !over_link
        && !inner.is_html_element("img")
        && select_style(cx, inner).is_none_or(|(_, drag)| drag != "element");
    if !extend && contains(cx, doc, spot) {
        st.in_selection = true;
        st.may_drag = true;
        set_state(cx, doc, st);
        return;
    }
    if extend && let Some((a, f)) = now {
        if !select_start(cx, spot, true) {
            return;
        }
        let g = selection::granularity_of(cx, doc);
        let Some(target) = adjust(cx, doc, spot, (a, f)) else { return };
        let (a, f) = extend_directional(cx, target, a, f, g);
        apply(cx, doc, target.field(), a, f, g);
        return;
    }
    if st.phase == Phase::Extended {
        // Выделение поставил обработчик фокуса: остаётся.
        if select_start(cx, spot, true)
            && let Some((a, f)) = now
        {
            apply(cx, doc, field, a, f, Granularity::Character);
        }
        return;
    }
    if select_start(cx, spot, true) {
        apply(cx, doc, spot.field(), spot.pt(), spot.pt(), Granularity::Character);
    }
}

/// Blink `MouseEventManager::HandleMouseDraggedEvent` → `SelectionController::
/// HandleMouseDraggedEvent`: движение с нажатой левой кнопкой после `mousemove`. `inner` —
/// [`inner_node`] цели `el` до рассылки: обработчик мог снять его или лишить бокса.
pub(crate) fn drag<'s>(
    cx: &mut Scope<'s, '_>,
    doc: Gc<'s, Node>,
    el: Gc<'s, Node>,
    inner: Gc<'s, Node>,
    x: f64,
    y: f64,
) {
    let mut st = state(cx, doc);
    if !st.pressed || !st.may_start {
        return;
    }
    // Blink `MouseEventManager::HandleDrag`: нажатие в выделении перетаскивает выделенное.
    // События drag — долг в SPEC.
    if st.may_drag {
        let moved = |a: f64, b: f64| (a.floor() - b.floor()).abs() >= 4.0;
        st.dragged |= moved(x, st.down.0) || moved(y, st.down.1);
        set_state(cx, doc, st);
        return;
    }
    if !has_layout(cx, inner) && !crate::flat_tree::parent(cx, inner).is_some_and(|p| has_layout(cx, p)) {
        return;
    }
    if st.phase != Phase::Extended
        && let Some(down_el) = crate::pointer::hit(cx, doc, st.down.0, st.down.1)
    {
        drag_to(cx, doc, down_el, st.down.0, st.down.1);
    }
    // Blink `HitTestResult::GetPosition`: без бокса позиции нет.
    if has_layout(cx, inner) && crate::shadow::is_connected(cx, el) {
        drag_to(cx, doc, el, x, y);
    }
}

/// Blink `SelectionController::UpdateSelectionForMouseDrag`: выделение, ещё не начатое
/// движением, схлопывается в точку, начатое — расширяется до неё.
fn drag_to<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, el: Gc<'s, Node>, x: f64, y: f64) {
    if !state(cx, doc).may_start || !selection_has_focus(cx, doc) {
        return;
    }
    let hit = spot_at(cx, el, x, y);
    let Some(target) = bound(cx, doc, hit, x, y) else { return };
    if state(cx, doc).phase == Phase::NotStarted && !select_start(cx, hit, false) {
        return;
    }
    let mut st = state(cx, doc);
    let extend = st.phase == Phase::Extended;
    st.phase = Phase::Extended;
    set_state(cx, doc, st);
    let Some((a, f)) = current(cx, doc) else { return };
    let Some(target) = adjust(cx, doc, target, (a, f)) else { return };
    let g = selection::granularity_of(cx, doc);
    let (a, f) = if extend { extend_directional(cx, target, a, f, g) } else { (target.pt(), target.pt()) };
    selection::set_user(cx, doc, target.field(), a, f, g);
}

/// Blink `SelectionController::HandleMouseReleaseEvent`: отпускание в выделении без движения
/// снимает его (в правимом — каретка в точке).
pub(crate) fn release<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, el: Option<Gc<'s, Node>>, x: f64, y: f64, right: bool) {
    let mut st = state(cx, doc);
    let collapse = st.in_selection
        && !st.dragged
        && st.phase != Phase::Extended
        && (st.down.0.floor(), st.down.1.floor()) == (x.floor(), y.floor())
        && !right;
    st.may_start = false;
    st.pressed = false;
    set_state(cx, doc, st);
    let Some(el) = el else { return };
    if collapse && has_range(cx, doc) {
        match spot_at(cx, el, x, y) {
            Spot::Doc { inner, .. } if !editable(cx, inner) => selection::clear_points(cx, doc),
            spot => selection::set_user(cx, doc, spot.field(), spot.pt(), spot.pt(), Granularity::Character),
        }
    }
    if let Some(f) = control(cx, doc) {
        user_selection_changed(cx, f);
    }
}

/// Blink `TextControlElement::SelectionChanged(user_triggered)`: выделение в поле изменено
/// пользователем и непусто — `select` (всплывает, не отменяемое) синхронно.
pub(crate) fn user_selection_changed<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    let (s, e, _) = text_edit::selection(cx, el);
    if s == e {
        return;
    }
    let init = EventInit { bubbles: true, cancelable: false, composed: false };
    let ev = Event::new(cx, EventKind::Event, "select".into(), &init, true);
    events::dispatch(cx, Target::Node(el), ev, None);
}

/// Blink `MouseEventManager::ReleaseMousePress` (перед `contextmenu`): протяжки больше нет.
pub(crate) fn release_press<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) {
    let mut st = state(cx, doc);
    st.pressed = false;
    set_state(cx, doc, st);
}

// ---------- события и выделение ----------

/// `selectstart` перед изменением выделения: при нажатии — Blink
/// `UpdateSelectionForMouseDownDispatchingSelectStart` (у узла без бокса выделение не
/// меняется), при протяжке — `DispatchSelectStart`. `false` — выделение не менять. Внутренний
/// редактор поля — в теневом дереве агента: событие до страницы не доходит.
fn select_start<'s>(cx: &mut Scope<'s, '_>, spot: Spot<'s>, on_press: bool) -> bool {
    let Spot::Doc { inner, .. } = spot else { return true };
    if on_press { has_layout(cx, inner) && start(cx, inner) } else { dispatch(cx, inner) }
}

/// Точка — в том же редакторе, что и выделение: одно поле или оба в документе.
fn same_editor<'s>(field: Option<Gc<'s, Node>>, spot: Spot<'s>) -> bool {
    match (field, spot.field()) {
        (Some(a), Some(b)) => Gc::ptr_eq(a, b),
        (a, b) => a.is_none() && b.is_none(),
    }
}

/// Поле, в котором выделение кадра.
fn control<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    selection::control_in(cx, doc).map(|(el, _)| el)
}

/// Anchor и focus выделения кадра; в поле — `(поле, смещение)`.
fn current<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<(Pt<'s>, Pt<'s>)> {
    if state(cx, doc).fresh {
        return None;
    }
    match selection::control_in(cx, doc) {
        Some((el, anchor_end)) => {
            let (s, e, _) = text_edit::selection(cx, el);
            Some(if anchor_end { ((el, e), (el, s)) } else { ((el, s), (el, e)) })
        }
        None => selection::points_of(cx, doc),
    }
}

/// Выделение — непустой диапазон.
fn has_range<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> bool {
    current(cx, doc).is_some_and(|(a, f)| bp_cmp(cx, a, f) != 0)
}

/// Blink `FrameSelection::Contains`: точка внутри непустого выделения (границы включительно).
fn contains<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, spot: Spot<'s>) -> bool {
    let field = control(cx, doc);
    let Some((a, f)) = current(cx, doc).filter(|_| same_editor(field, spot)) else { return false };
    let order = bp_cmp(cx, a, f);
    let (s, e) = if order < 0 { (a, f) } else { (f, a) };
    order != 0 && bp_cmp(cx, s, spot.pt()) <= 0 && bp_cmp(cx, spot.pt(), e) <= 0
}

/// Blink `FrameSelection::SelectionHasFocus`.
fn selection_has_focus<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> bool {
    let Some(focused) = crate::focus::active_element(cx, doc) else { return true };
    if let Some(f) = control(cx, doc) {
        return Gc::ptr_eq(f, focused);
    }
    let Some((a, _)) = selection::points_of(cx, doc) else { return false };
    let in_editor = editable(cx, a.0);
    let mut cur = Some(a.0);
    while let Some(c) = cur {
        if in_editor && !editable(cx, c) {
            return false;
        }
        if Gc::ptr_eq(c, focused) {
            return true;
        }
        cur = c.parent(cx);
    }
    false
}

/// Blink `PositionRespectingEditingBoundary`: протяжка из поля или правимого не выходит за его
/// пределы — позиция ищется внутри.
fn bound<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, hit: Spot<'s>, x: f64, y: f64) -> Option<Spot<'s>> {
    if let Some(el) = control(cx, doc) {
        let (offset, soft_end) = field_offset(cx, el, x, y);
        return Some(Spot::Field { el, offset, soft_end });
    }
    let (a, _) = current(cx, doc)?;
    let Some(host) = rich_edit::host(cx, a.0) else { return Some(hit) };
    let mut cur = Some(hit.inner());
    while let Some(c) = cur {
        if Gc::ptr_eq(c, host) {
            return Some(hit);
        }
        cur = c.parent(cx);
    }
    let (pos, soft_end) = element_position(cx, host, x, y, 0);
    Some(Spot::Doc { inner: host, pos, soft_end })
}

/// Blink `AdjustSelectionToAvoidCrossingEditingBoundaries` и `…ShadowBoundaries`: выделение от
/// `sel` не заходит в другое поле и в чужое правимое — останавливается у его края.
fn adjust<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, target: Spot<'s>, sel: (Pt<'s>, Pt<'s>)) -> Option<Spot<'s>> {
    let field = control(cx, doc);
    if field.is_some() {
        // Выделение поля расширяется только внутри него.
        return same_editor(field, target).then_some(target);
    }
    let outer = match target {
        Spot::Field { el, .. } => Some(el),
        Spot::Doc { pos, .. } => rich_edit::host(cx, pos.0),
    };
    let own = rich_edit::host(cx, sel.0.0);
    let Some(el) = outer.filter(|&o| own.is_none_or(|h| !Gc::ptr_eq(h, o))) else { return Some(target) };
    let parent = el.parent(cx)?;
    let i = index_of(cx, el);
    let pos = if bp_cmp(cx, sel.0, (parent, i)) <= 0 { (parent, i) } else { (parent, i + 1) };
    Some(Spot::Doc { inner: target.inner(), pos, soft_end: false })
}

/// Blink `ExtendSelectionAsDirectional` (так на Windows и Linux): anchor остаётся, при смене стороны к
/// выделению добавляется его слово или абзац.
fn extend_directional<'s>(cx: &mut Scope<'s, '_>, to: Spot<'s>, a: Pt<'s>, f: Pt<'s>, g: Granularity) -> (Pt<'s>, Pt<'s>) {
    let field = to.field().is_some();
    let forward = bp_cmp(cx, a, f) <= 0;
    if bp_cmp(cx, to.pt(), a) < 0 {
        let start = units::start_at(cx, field, to.pt(), g, to.soft_end());
        return (if forward { units::end_at(cx, field, a, g, false) } else { a }, start);
    }
    let start = if forward { a } else { units::start_from_end(cx, field, a, g) };
    (start, units::end_at(cx, field, to.pt(), g, to.soft_end()))
}

/// Новое выделение нажатием (Blink `UpdateSelectionForMouseDownDispatchingSelectStart` после
/// `selectstart`): фаза — по нему, даже если оно прежнее.
fn apply<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, field: Option<Gc<'s, Node>>, a: Pt<'s>, f: Pt<'s>, g: Granularity) {
    selection::set_user(cx, doc, field, a, f, g);
    selection_changed(cx, doc);
}

/// Blink `SelectClosestWordFromMouseEvent` (двойное) и `HandleTripleClick` (тройное нажатие).
fn select_granular<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, spot: Spot<'s>, g: Granularity) {
    // Blink `IsSelectTrailingWhitespaceEnabled`: только Windows.
    let trailing = g == Granularity::Word
        && window_of(cx, doc)
            .and_then(|w| w.profile().map(|p| p.meta.os.family == untra_profile::types::OsFamily::Windows))
            .unwrap_or(false);
    let (a, f) = units::around(cx, spot.field().is_some(), spot.pt(), g, spot.soft_end(), trailing);
    // Обработчик мог удалить узел или укоротить текст: позиции недействительны — выделения нет.
    if select_start(cx, spot, true) && (spot.field().is_some() || (valid(cx, doc, a) && valid(cx, doc, f))) {
        apply(cx, doc, spot.field(), a, f, g);
    }
}

/// Позиция — в дереве документа и в пределах узла.
fn valid<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, p: Pt<'s>) -> bool {
    let mut top = p.0;
    while let Some(up) = top.parent(cx) {
        top = up;
    }
    Gc::ptr_eq(top, doc) && p.1 <= crate::range::node_len(cx, p.0)
}

// ---------- позиция в точке ----------

/// Ссылка (`a`/`area` с `href`, Blink `IsLink`).
fn is_link<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    (el.is_html_element("a") || el.is_html_element("area")) && el.attribute(cx, "href").is_some()
}

/// Ссылка — `n` или предок (Blink `HitTestResult::URLElement`).
fn link_of<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let mut cur = Some(n);
    while let Some(c) = cur {
        if c.is_element() && is_link(cx, c) {
            return Some(c);
        }
        cur = c.parent(cx);
    }
    None
}

/// Вычисленное значение свойства `name` текстом (`getComputedStyle`).
fn keyword(style: &ComputedStyle, name: &str) -> Option<String> {
    untra_style::computed_text(style, PropertyId::from_name(name)?, None)
}

/// Позиция под точкой `x`, `y` в элементе `el` (верхний под точкой).
fn spot_at<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, x: f64, y: f64) -> Spot<'s> {
    if text_edit::is_text_control(cx, el) {
        let (offset, soft_end) = field_offset(cx, el, x, y);
        return Spot::Field { el, offset, soft_end };
    }
    let inner = inner_node(cx, el, x, y);
    if inner.is_text()
        && let Some((off, soft_end)) = text_offset(cx, inner, x, y)
    {
        return Spot::Doc { inner, pos: (inner, off), soft_end };
    }
    // Подложка диалога — бокс без детей: позиция — начало диалога, а не ближайший текст в нём.
    if crate::style::over_backdrop(cx, el, (x, y)) {
        return Spot::Doc { inner: el, pos: (el, 0), soft_end: false };
    }
    let (pos, soft_end) = element_position(cx, el, x, y, 0);
    Spot::Doc { inner: el, pos, soft_end }
}

/// Прямоугольник `(лево, верх, право, низ)` четырёхугольника окна.
type Rect = (f64, f64, f64, f64);

fn rects_of<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Vec<Rect> {
    content_quads(cx, n).map(|q| q.iter().map(|q| (q[0], q[1], q[4], q[5])).collect()).unwrap_or_default()
}

/// Расстояние от точки до прямоугольника: сначала по вертикали, затем по горизонтали
/// (Blink: ближайшая строка, затем ближайший фрагмент в ней).
fn distance(r: Rect, x: f64, y: f64) -> (f64, f64) {
    let dy = if y < r.1 { r.1 - y } else if y >= r.3 { y - r.3 } else { 0.0 };
    let dx = if x < r.0 { r.0 - x } else if x >= r.2 { x - r.2 } else { 0.0 };
    (dy, dx)
}

/// Blink `LayoutBlock::PositionForPoint` без текста под точкой: ближайший ребёнок в потоке
/// (текст — смещение в нём, атомарный элемент — до или после него, блок — рекурсивно), без
/// детей — начало элемента. Второе — конец мягко перенесённой строки.
fn element_position<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, x: f64, y: f64, depth: u32) -> (Pt<'s>, bool) {
    let mut best: Option<((f64, f64), Gc<'s, Node>, Rect)> = None;
    let mut c = el.first_child(cx);
    while let Some(ch) = c {
        c = ch.next_sibling(cx);
        if !(ch.is_text() || ch.is_element()) {
            continue;
        }
        if ch.is_element()
            && crate::style::computed_style(cx, ch)
                .is_some_and(|s| matches!(keyword(s.style(), "position").as_deref(), Some("absolute" | "fixed")))
        {
            continue;
        }
        for r in rects_of(cx, ch) {
            let d = distance(r, x, y);
            if best.is_none_or(|(bd, _, _)| d < bd) {
                best = Some((d, ch, r));
            }
        }
    }
    let Some((_, ch, r)) = best else { return ((el, 0), false) };
    if ch.is_text() {
        let (off, soft_end) = text_offset(cx, ch, x, y).unwrap_or((0, false));
        return ((ch, off), soft_end);
    }
    let atomic = ch.first_child(cx).is_none() || text_edit::is_text_control(cx, ch) || ch.is_html_element("button");
    if atomic || depth > 32 {
        let i = index_of(cx, ch);
        return ((el, if x < (r.0 + r.2) / 2.0 { i } else { i + 1 }), false);
    }
    element_position(cx, ch, x, y, depth + 1)
}

/// Замер текста шрифтом профиля по стилю элемента.
struct Measure {
    style: Arc<ComputedStyle>,
    text: Rc<Option<GfxText>>,
}

impl Measure {
    fn of<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Measure> {
        let view = crate::style::computed_style(cx, el)?;
        let doc = Node::owner_document(el, cx)?;
        let w = window_of(cx, doc)?;
        let text = crate::style::text_measure(w.profile()?);
        Some(Measure { style: view.style().clone(), text })
    }

    fn width(&self, chars: &[char]) -> f64 {
        let s: String = chars.iter().collect();
        match self.text.as_ref() {
            Some(t) => t.width(&s, &self.style).to_f64(),
            None => 0.0,
        }
    }

    /// Ближайшая к `dx` граница графемного кластера в `chars` (Blink `OffsetForPosition` с частью
    /// глифа: за серединой кластера — после него).
    fn offset_at(&self, chars: &[char], dx: f64) -> usize {
        let (mut from, mut prev) = (0, 0.0);
        for k in 1..=chars.len() {
            if k < chars.len() && !units::grapheme_break(chars, k) {
                continue;
            }
            let w = self.width(&chars[..k]);
            if dx < (prev + w) / 2.0 {
                return from;
            }
            (from, prev) = (k, w);
        }
        chars.len()
    }
}

/// Отображённый текст: символы и их смещения UTF-16 в данных; `collapse` — схлопывание
/// пробелов (`white-space-collapse: collapse`).
fn rendered(data: &str, collapse: bool) -> (Vec<char>, Vec<u32>) {
    let (mut chars, mut offs) = (Vec::new(), Vec::new());
    let mut off = 0u32;
    let mut prev_space = false;
    for ch in data.chars() {
        let space = matches!(ch, ' ' | '\t' | '\n' | '\r' | '\x0C');
        if collapse && space {
            if !prev_space {
                chars.push(' ');
                offs.push(off);
            }
        } else {
            chars.push(ch);
            offs.push(off);
        }
        prev_space = space;
        off += ch.len_utf16() as u32;
    }
    offs.push(off);
    (chars, offs)
}

/// Строки текста по прямоугольникам: на строку — самый длинный отрезок до места переноса
/// (пробел, сохранённый `\n`), ширина которого не больше ширины прямоугольника.
fn split_lines(chars: &[char], rects: &[Rect], m: &Measure, collapse: bool) -> Vec<(usize, usize)> {
    let mut out = Vec::with_capacity(rects.len());
    let mut pos = 0;
    for (i, r) in rects.iter().enumerate() {
        let w = r.2 - r.0;
        let last = i + 1 == rects.len();
        let line_end = |start: usize| -> usize {
            let mut end = None;
            let mut first = None;
            for j in start..=chars.len() {
                let brk = j == chars.len() || (collapse && chars[j] == ' ') || (!collapse && chars[j] == '\n');
                if !brk || j == start {
                    continue;
                }
                first.get_or_insert(j);
                if m.width(&chars[start..j]) <= w + 0.5 {
                    end = Some(j);
                } else {
                    break;
                }
                if !collapse && j < chars.len() && chars[j] == '\n' {
                    break;
                }
            }
            end.or(first).unwrap_or(chars.len())
        };
        let mut start = pos;
        if collapse && start < chars.len() && chars[start] == ' ' {
            if i > 0 {
                start += 1;
            } else {
                // Пробел в начале первой строки схлопывается, если без него ширина точнее.
                let keep = line_end(start);
                let skip = line_end(start + 1);
                let err = |s: usize, e: usize| (m.width(&chars[s..e.max(s)]) - w).abs();
                if err(start + 1, skip) < err(start, keep) {
                    start += 1;
                }
            }
        }
        let mut end = if last { chars.len() } else { line_end(start) };
        if last && collapse && end > start && chars[end - 1] == ' ' && m.width(&chars[start..end]) > w + 0.5 {
            end -= 1;
        }
        out.push((start.min(chars.len()), end.max(start).min(chars.len())));
        pos = end;
        if !collapse && pos < chars.len() && chars[pos] == '\n' {
            pos += 1;
        }
    }
    out
}

/// Смещение (UTF-16) в текстовом узле `t` под точкой; точка вне его строк — ближайшая строка.
/// `None` — у текста нет строк. Второе — конец мягко перенесённой строки.
fn text_offset<'s>(cx: &mut Scope<'s, '_>, t: Gc<'s, Node>, x: f64, y: f64) -> Option<(u32, bool)> {
    let rects = rects_of(cx, t);
    let inside = rects.iter().position(|r| distance(*r, x, y) == (0.0, 0.0));
    let line = inside.or_else(|| {
        (0..rects.len()).min_by(|&a, &b| distance(rects[a], x, y).partial_cmp(&distance(rects[b], x, y)).unwrap_or(std::cmp::Ordering::Equal))
    })?;
    let parent = t.parent(cx).filter(|p| p.is_element())?;
    let m = Measure::of(cx, parent)?;
    let collapse = keyword(&m.style, "white-space-collapse").is_none_or(|v| v == "collapse");
    let data = t.data(cx);
    let (chars, offs) = match untra_layout::text_transform::kind(&m.style) {
        None => rendered(&data, collapse),
        // Прямоугольники — от преобразованного текста: меряется он, смещения — обратно в данные.
        Some(tt) => {
            let (shown, source) = untra_layout::text_transform::mapped(&data, tt, ' ');
            let (chars, offs) = rendered(&shown, collapse);
            let starts: Vec<u32> = shown.chars().scan(0, |at, c| {
                let start = *at;
                *at += c.len_utf16() as u32;
                Some(start)
            }).collect();
            let offs = offs.iter().map(|o| source[starts.partition_point(|s| s < o)]).collect();
            (chars, offs)
        }
    };
    let lines = split_lines(&chars, &rects, &m, collapse);
    let (s, e) = lines.get(line).copied()?;
    let k = s + m.offset_at(&chars[s..e], x - rects[line].0);
    Some((offs[k], k == e && e > s && line + 1 < lines.len()))
}

/// Смещение в значении текстового элемента управления под точкой: строка — по высоте строки
/// от верха поля содержимого (`textarea`: строки значения с мягким переносом по ширине поля),
/// символ — по ширине текста от его левого края. Второе — конец мягко перенесённой строки.
fn field_offset<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, x: f64, y: f64) -> (u32, bool) {
    let text = text_edit::editor_text(cx, el);
    let Ok(bm) = box_model(cx, el) else { return (0, false) };
    let Some(m) = Measure::of(cx, el) else { return (0, false) };
    let (cl, ct, cr) = (bm.content[0], bm.content[1], bm.content[2]);
    let password = el.is_html_element("input") && forms::input_type(cx, el) == "password";
    let chars: Vec<char> = if password { text.chars().map(|_| '\u{2022}').collect() } else { text.chars().collect() };
    let mut offs = Vec::with_capacity(chars.len() + 1);
    let mut o = 0u32;
    for ch in text.chars() {
        offs.push(o);
        o += ch.len_utf16() as u32;
    }
    offs.push(o);
    let basis = LayoutUnit::from_f32((cr - cl) as f32);
    let indent = |first, after_break| untra_layout::text_indent(&m.style, first, after_break, basis).to_f64();
    if !el.is_html_element("textarea") {
        return (offs[m.offset_at(&chars, x - cl - indent(true, false))], false);
    }
    let lines = wrap_lines(&chars, &m, cr - cl, &indent);
    let lh = line_height(&m);
    let idx = if lh > 0.0 { ((y - ct) / lh).floor().max(0.0) as usize } else { 0 };
    let (s, e, start) = lines.get(idx.min(lines.len().saturating_sub(1))).copied().unwrap_or((0, chars.len(), 0.0));
    let k = s + m.offset_at(&chars[s..e], x - cl - start);
    (offs[k], k == e && e > s && idx + 1 < lines.len())
}

/// Строки `textarea` (`pre-wrap`): по `\n` и мягкий перенос после пробела (слово длиннее
/// строки — по символам, `overflow-wrap: break-word`); третье — `text-indent` строки
/// (`indent(первая, после разрыва)`).
fn wrap_lines(chars: &[char], m: &Measure, width: f64, indent: &dyn Fn(bool, bool) -> f64) -> Vec<(usize, usize, f64)> {
    let mut out = Vec::new();
    let mut s = 0;
    while s <= chars.len() {
        let hard = chars[s..].iter().position(|&c| c == '\n').map_or(chars.len(), |i| s + i);
        let mut ls = s;
        loop {
            let start = indent(ls == 0, ls == s && s > 0);
            let width = width - start;
            if m.width(&chars[ls..hard]) <= width + 0.5 || hard - ls <= 1 {
                out.push((ls, hard, start));
                break;
            }
            let mut brk = None;
            for j in ls + 1..hard {
                if m.width(&chars[ls..j]) > width + 0.5 {
                    break;
                }
                if chars[j - 1] == ' ' {
                    brk = Some(j);
                }
            }
            let j = match brk {
                Some(j) => j,
                None => (ls + 1..hard).take_while(|&j| m.width(&chars[ls..j]) <= width + 0.5).last().unwrap_or(ls + 1),
            };
            out.push((ls, j, start));
            ls = j;
        }
        s = hard + 1;
    }
    out
}

/// Высота строки: `line-height` в px, `normal` — межстрочный интервал шрифта.
fn line_height(m: &Measure) -> f64 {
    if let Some(v) = keyword(&m.style, "line-height")
        && let Some(px) = v.strip_suffix("px").and_then(|p| p.parse::<f64>().ok())
    {
        return px;
    }
    match m.text.as_ref() {
        Some(t) => t.metrics(&m.style).line_spacing.to_f64(),
        None => 0.0,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ObjectContent, canvas_drawable, is_javascript_url, last_path_component, object_content,
        object_fallback_static, rendered,
    };

    /// `HTMLCanvasElement::CanStartSelection`: только `content=drawable` (без учёта регистра).
    #[test]
    fn canvas_content_drawable() {
        assert!(canvas_drawable(Some("drawable")));
        assert!(canvas_drawable(Some("DrawAble")));
        assert!(!canvas_drawable(None));
        assert!(!canvas_drawable(Some("")));
        assert!(!canvas_drawable(Some(" drawable")));
    }

    /// `HTMLObjectElement::UseFallbackContent` без загрузки: объект не запрашивается и есть
    /// запасное содержимое.
    #[test]
    fn object_fallback_without_request() {
        const F: ObjectContent = ObjectContent::Frame;
        // Нет ни `data`, ни `type`.
        assert!(object_fallback_static("", "", "", true, true, F, false));
        assert!(!object_fallback_static("", "", "", true, false, F, false));
        // Непустой `classid` без апплета Java.
        assert!(object_fallback_static("clsid:1", "", "a.swf", true, true, F, false));
        assert!(object_fallback_static("java:A", "", "a.class", true, true, F, false));
        // `javascript:`, недопустимый URL, тип — апплет Java.
        assert!(object_fallback_static("", "", "JavaScript:void 0", true, true, F, false));
        assert!(object_fallback_static("", "", "http://[", false, true, F, false));
        assert!(object_fallback_static("", "application/x-java-applet", "", true, true, F, false));
        assert!(object_fallback_static("java:A", "application/x-java-vm", "a.class", true, true, F, false));
        // Запрос уходит — итог зависит от загрузки, запасного содержимого нет.
        assert!(!object_fallback_static("", "", "a.html", true, true, F, false));
        assert!(!object_fallback_static("", "image/png", "", true, true, F, false));
    }

    /// `GetObjectContentType`: `kNone` — тип не поддержан ни Chrome, ни плагином профиля;
    /// тип — `type`, без него — по расширению имени файла (`LastPathComponent`).
    #[test]
    fn object_content_type() {
        let pdf: &[&str] = &["application/pdf", "text/pdf"];
        assert_eq!(object_content("", "/a.swf", pdf), ObjectContent::None);
        assert_eq!(object_content("", "/A.SWF/", pdf), ObjectContent::None);
        assert_eq!(object_content("", "/a.swf;x=1", pdf), ObjectContent::None);
        assert_eq!(object_content("application/x-foo", "/a.html", pdf), ObjectContent::None);
        assert_eq!(object_content("", "/a.unknown", pdf), ObjectContent::Frame);
        assert_eq!(object_content("", "/noext", pdf), ObjectContent::Frame);
        assert_eq!(object_content("", "/a.html", pdf), ObjectContent::Frame);
        assert_eq!(object_content("", "/a.svg", pdf), ObjectContent::Frame);
        assert_eq!(object_content("text/csv", "", pdf), ObjectContent::None);
        assert_eq!(object_content("", "/a.png", pdf), ObjectContent::Image);
        assert_eq!(object_content("", "/a.pdf", pdf), ObjectContent::Plugin);
        assert_eq!(object_content("", "/a.pdf", &[]), ObjectContent::None);
        assert_eq!(object_content("video/mp4", "", pdf), ObjectContent::Frame);
        assert_eq!(object_content("", "/a.mp4", pdf), ObjectContent::Frame);
        assert_eq!(object_content("", "/a.m3u8", pdf), ObjectContent::Frame);
        assert_eq!(object_content("", "/a.mpg", pdf), ObjectContent::None);
        assert_eq!(object_content("application/ld+json", "", pdf), ObjectContent::Frame);
        assert_eq!(object_content("image/foo+json", "", pdf), ObjectContent::None);
        assert_eq!(object_content("application/foo+xml", "", pdf), ObjectContent::None);
        assert_eq!(object_content("", "/a.rdf", pdf), ObjectContent::None);
        assert_eq!(object_content("application/x-javascript", "", pdf), ObjectContent::Frame);
        assert_eq!(last_path_component("/a/b/"), "b");
        assert_eq!(last_path_component("/a/b.c;p/"), "b.c");
    }

    /// `RequestObject`: тип без обработчика (`kNone`) или плагин в песочнице — запасное
    /// содержимое; кадр и изображение грузятся.
    #[test]
    fn object_fallback_without_handler() {
        assert!(object_fallback_static("", "", "a.swf", true, true, ObjectContent::None, false));
        assert!(!object_fallback_static("", "", "a.swf", true, false, ObjectContent::None, false));
        assert!(!object_fallback_static("", "application/pdf", "", true, true, ObjectContent::Plugin, false));
        assert!(object_fallback_static("", "application/pdf", "", true, true, ObjectContent::Plugin, true));
        assert!(!object_fallback_static("", "", "a.png", true, true, ObjectContent::Image, true));
    }

    /// `ProtocolIsJavaScript`: ведущие управляющие и пробелы пропускаются, схема без регистра.
    #[test]
    fn javascript_scheme() {
        assert!(is_javascript_url("javascript:x"));
        assert!(is_javascript_url(" \u{1}JAVASCRIPT:"));
        assert!(!is_javascript_url("java script:x"));
        assert!(!is_javascript_url("javascript"));
        assert!(!is_javascript_url("http://javascript:1/"));
    }

    #[test]
    fn collapsed_text_keeps_dom_offsets() {
        let (c, o) = rendered("a  \n b", true);
        assert_eq!(c.iter().collect::<String>(), "a b");
        assert_eq!(o, vec![0, 1, 5, 6]);
        let (c, _) = rendered("a  b", false);
        assert_eq!(c.len(), 4);
    }
}
