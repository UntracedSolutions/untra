// Copyright 2020 The Chromium Authors
//
// Use of this source code is governed by a BSD-style license that can be
// found in the Chromium LICENSE file (third_party/chromium-data/LICENSE).
//
// Фокус между кадрами перенесён из Chromium 157.0.8103.78,
// third_party/blink/renderer/core/page/focus_controller.cc (FocusController::SetFocusedElement,
// SetFocusedFrame, FocusedFrameOwnerElement, IsDocumentFocused, AdvanceFocusInDocumentOrder,
// FindFocusableElementDescendingDownIntoFrameDocument).

//! Фокус (HTML «focus update steps») без доверенного ввода: `focus()`/`blur()`, события
//! `focus`/`blur`/`focusin`/`focusout` (`FocusEvent`, `isTrusted` — как у Chrome 157,
//! сверено `./x chrome`), `document.activeElement`. Фокусируемость при `focus()` определяется по
//! атрибутам, виду элемента и инертности (`display: none` из CSS не учитывается); focus fixup
//! ([`clear_if_needed`]) — по боксу и вычисленному стилю, как Blink `Element::IsFocusable`.
//! В фокусе страницы один кадр ([`focused_window`]): ему идёт клавиатура; при смене — `blur` окну
//! прежнего и `focus` окну нового, элемент в фокусе прежнего документа снимается.

use crate::user_state::FocusType;
use crate::events::{self, Event, EventKind, Target};
use crate::node::{Node, window_of};
use crate::{frame_geometry, frames, submission};
use crate::shadow::including_root;
use crate::window::Window;
use html5ever::ns;
use untra_bindings::EventInit;
use untra_js::event_loop::{TaskSource, post_task};
use untra_js::{Gc, Root, Scope};

/// Документ с окном, в котором `el` стоит в дереве (иначе фокус невозможен).
fn live_document<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let root = including_root(cx, el);
    if root.is_document() && window_of(cx, root).is_some() { Some(root) } else { None }
}

/// `el` — в дереве документа `doc`, и у документа есть окно.
fn in_document<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, doc: Gc<'s, Node>) -> bool {
    live_document(cx, el).is_some_and(|d| Gc::ptr_eq(d, doc))
}

fn parse_int(s: &str) -> bool {
    let t = s.trim_start_matches(['\t', '\n', '\x0c', '\r', ' ']);
    let t = t.strip_prefix(['-', '+']).unwrap_or(t);
    let digits: String = t.chars().take_while(char::is_ascii_digit).collect();
    !digits.is_empty() && digits.parse::<i64>().is_ok_and(|v| i32::try_from(v).is_ok() || t.len() < 11)
}

/// HTML «focusable area» элемента (без раскладки): инертный элемент не фокусируем (Blink
/// `Element::IsFocusable` → `IsInert`); стиль читается последним, после дешёвых проверок.
pub(crate) fn focusable<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    focusable_unstyled(cx, el) && !crate::style::is_inert(cx, el)
}

fn focusable_unstyled<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    el.is_element() && live_document(cx, el).is_some() && rendered(cx, el) && supports_focus(cx, el)
}

/// Blink `Element::IsFocusable` (element.cc:9221) для focus fixup: `IsFocusableStyle` — по
/// боксу и вычисленному стилю, затем `SupportsFocus`.
fn focusable_laid_out<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    el.is_element() && live_document(cx, el).is_some() && focusable_style(cx, el) && supports_focus(cx, el)
}

/// Blink `Element::IsFocusableStyle` (element.cc:988): есть бокс — `ComputedStyle::IsFocusable`
/// его стиля; без бокса `display: contents` нефокусируем (`DisplayContentsFocusable` в 157 —
/// experimental); элемент поддерева `canvas` (`IsCanvasOrInCanvasSubtree`, element.cc:1050) —
/// по своему вычисленному стилю, если `canvas` с боксом и фокусируемым стилем; иначе — нет.
fn focusable_style<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    let own = style_facts(cx, el);
    let canvas = match own {
        Some(f) if !f.has_box => canvas_of(cx, el).filter(|&c| !Gc::ptr_eq(c, el)).map(|c| style_facts(cx, c)),
        _ => None,
    };
    is_focusable_style(own, canvas)
}

/// Что `IsFocusableStyle` читает у элемента: бокс и вычисленный стиль.
#[derive(Clone, Copy, Debug)]
struct StyleFacts {
    has_box: bool,
    /// `display: contents`.
    contents: bool,
    /// `visibility: visible`.
    visible: bool,
    inert: bool,
}

/// `None` — стиля нет.
fn style_facts<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<StyleFacts> {
    let has_box = crate::mouse_select::has_layout(cx, el);
    let v = crate::style::computed_style(cx, el)?;
    Some(StyleFacts {
        has_box,
        contents: v.value("display").is_none_or(|d| d == "contents"),
        visible: v.value("visibility").as_deref() == Some("visible"),
        inert: v.style().is_inert(),
    })
}

/// Правило Blink `Element::IsFocusableStyle` над фактами: `own` — элемента, `canvas` — его
/// `canvas` ([`canvas_of`]; `None` — вне поддерева `canvas` или стиль «ensured»).
fn is_focusable_style(own: Option<StyleFacts>, canvas: Option<Option<StyleFacts>>) -> bool {
    // `ComputedStyle::IsFocusable` (computed_style.h:1893).
    let ok = |f: StyleFacts| f.visible && !f.inert && !f.contents;
    match own {
        None => false,
        Some(f) if f.has_box => ok(f),
        Some(f) => ok(f) && matches!(canvas, Some(Some(c)) if c.has_box && ok(c)),
    }
}

/// `canvas`, в поддереве которого `el` (Blink флаг `kIsInCanvasSubtree`, `Element::InsertedInto`
/// element.cc:4306: шаг к родителю или хозяину тени, кроме ребёнка хозяина и запасного содержимого
/// занятого слота), и при этом стиль `el` вычислен, а не «ensured» (`IsEnsuredInDisplayNone`:
/// ни один предок до `canvas` не `display: none`). Путь совпадает с `FlatTreeTraversal`.
fn canvas_of<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let mut n = el;
    loop {
        if n.is_html_element("canvas") {
            return Some(n);
        }
        if !Gc::ptr_eq(n, el) && display_of(cx, n).is_none_or(|d| d == "none") {
            return None;
        }
        let p = n.parent(cx)?;
        n = if p.is_shadow_root() {
            crate::shadow::host_of(cx, p)?
        } else if !p.is_element()
            || crate::shadow::root_at(cx, p).is_some()
            || crate::slots::first_assigned(cx, p).is_some()
        {
            return None;
        } else {
            p
        };
    }
}

fn display_of<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<String> {
    crate::style::computed_style(cx, el)?.value("display")
}

/// Blink `Element::SupportsFocus` (element.cc:9228), без стиля.
fn supports_focus<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    // Blink `Element::SupportsFocus`: хозяин с `delegatesFocus` сам фокус не принимает.
    if crate::shadow::delegates_focus(cx, el) {
        return false;
    }
    if el.attribute(cx, "tabindex").is_some_and(|v| parse_int(&v)) {
        return true;
    }
    let Some(q) = el.qual_name() else { return false };
    // SVG `a` — ссылка при `href`/`xlink:href` (Blink `SVGAElement::SupportsFocus`, `IsLink`).
    if q.ns == ns!(svg) && &*q.local == "a" {
        return crate::svg_href(cx, el).is_some();
    }
    if q.ns != ns!(html) {
        return false;
    }
    let disabled = el.attribute(cx, "disabled").is_some();
    match &*q.local {
        "a" => el.attribute(cx, "href").is_some(),
        "button" | "textarea" | "select" => !disabled,
        "input" => {
            !disabled
                && !el.attribute(cx, "type").is_some_and(|t| t.eq_ignore_ascii_case("hidden"))
        }
        "iframe" | "frame" | "object" | "dialog" => true,
        "video" | "audio" => el.attribute(cx, "controls").is_some(),
        _ => matches!(
            el.attribute(cx, "contenteditable").map(|v| v.to_ascii_lowercase()).as_deref(),
            Some("" | "true" | "plaintext-only")
        ),
    }
}

/// Часть `IsFocusableStyle` без стилей: элемент отображается — по плоскому дереву
/// ([`crate::flat_tree::parent`]) он доходит до документа, и ни у него, ни у предков нет
/// атрибута `hidden`. Неназначенный ребёнок хозяина и запасное содержимое занятого слота в
/// плоское дерево не входят — бокса у них нет.
fn rendered<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    let mut n = el;
    loop {
        if n.is_document() {
            return true;
        }
        if n.is_element() && n.is_html_element_any_ns()
            && let Some(h) = n.attribute(cx, "hidden")
                && !h.eq_ignore_ascii_case("until-found") {
                    return false;
                }
        match crate::flat_tree::parent(cx, n) {
            Some(p) => n = p,
            None => return false,
        }
    }
}

/// Blink `Element::IsAutofocusable`.
fn autofocusable<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    el.qual_name().is_some_and(|q| q.ns == ns!(html) || q.ns == ns!(svg)) && el.attribute(cx, "autofocus").is_some()
}

/// Blink `Element::GetFocusableArea` (HTML «get the focusable area»): у хозяина с
/// `delegatesFocus` — элемент в фокусе, если он в тени хозяина (с учётом вложенных), иначе
/// [`focus_delegate`]; у прочих — нет.
pub(crate) fn focusable_area<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    if !crate::shadow::delegates_focus(cx, el) {
        return None;
    }
    if let Some(doc) = crate::node::doc_of(cx, el)
        && let Some(f) = doc.rare(cx).and_then(|r| r.focused.get(cx))
        && crate::shadow::host_including_ancestor(cx, el, f)
    {
        return Some(f);
    }
    focus_delegate(cx, el)
}

/// Проход по элементам теневого корня в порядке его дерева (Blink `ElementTraversal`).
struct Pass {
    root: Root<Node>,
    /// Первый проход — `GetAutofocusDelegate` (только элементы с `autofocus`).
    autofocus: bool,
    cur: Option<Root<Node>>,
}

impl Pass {
    fn new<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>) -> Self {
        let cur = next_element(cx, root, root).map(Root::new);
        Self { root: Root::new(root), autofocus: true, cur }
    }
}

fn next_element<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, root: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let mut cur = crate::node::next_in_tree(cx, n, root);
    while let Some(c) = cur.filter(|c| !c.is_element()) {
        cur = crate::node::next_in_tree(cx, c, root);
    }
    cur
}

/// Blink `Element::GetFocusDelegate` хозяина с `delegatesFocus`: в его теневом корне сначала
/// `GetAutofocusDelegate` — первый элемент с `autofocus`, сам фокусируемый или с областью
/// фокуса; затем первый потомок, фокусируемый или с областью фокуса. Область вложенного
/// хозяина ищется так же (элемент в фокусе в ней быть не может — он был бы и в тени `host`):
/// вместо рекурсии — стек проходов.
fn focus_delegate<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let root = crate::shadow::root_at(cx, host)?;
    let mut stack = vec![Pass::new(cx, root)];
    while let Some(pass) = stack.last_mut() {
        let Some(n) = pass.cur.as_ref().map(|c| c.get(cx)) else {
            if pass.autofocus {
                let root = pass.root.get(cx);
                pass.autofocus = false;
                pass.cur = next_element(cx, root, root).map(Root::new);
            } else {
                stack.pop();
            }
            continue;
        };
        let root = pass.root.get(cx);
        pass.cur = next_element(cx, n, root).map(Root::new);
        if pass.autofocus && !autofocusable(cx, n) {
            continue;
        }
        if focusable(cx, n) {
            return Some(n);
        }
        if crate::shadow::delegates_focus(cx, n)
            && let Some(r) = crate::shadow::root_at(cx, n)
        {
            stack.push(Pass::new(cx, r));
        }
    }
    None
}

/// Элемент в фокусе (в том числе в теневом дереве), пока он подключён к документу; для страницы —
/// [`crate::shadow::adjusted_focus`].
pub(crate) fn active_element<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let el = doc.rare(cx)?.focused.get(cx)?;
    Gc::ptr_eq(including_root(cx, el), doc).then_some(el)
}

/// Фокус страницы потока (Blink `FocusController`): `blurred` — страница отдала фокус браузеру (`!is_focused_`),
/// `emulated` — CDP `Emulation.setFocusEmulationEnabled` (`is_emulating_focus_`).
#[derive(Clone, Copy, Default)]
struct PageFocus {
    blurred: bool,
    emulated: bool,
}

thread_local! {
    static PAGE: std::cell::Cell<PageFocus> = const { std::cell::Cell::new(PageFocus { blurred: false, emulated: false }) };
}

thread_local! {
    /// Сколько раз на потоке менялся элемент или кадр в фокусе ([`moves`]).
    static MOVES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Номер смены фокуса потока: равные номера — фокус между ними не переходил.
pub(crate) fn moves() -> u64 {
    MOVES.get()
}

/// Страница в фокусе (Blink `FocusController::IsFocused`): браузера или при эмуляции.
fn page_focused() -> bool {
    let p = PAGE.get();
    !p.blurred || p.emulated
}

/// Меняет фокус страницы окна `w`; сменился [`page_focused`] — события ([`focus_has_changed`]).
fn set_page_focus<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, p: PageFocus) {
    let before = page_focused();
    PAGE.set(p);
    if page_focused() != before {
        focus_has_changed(cx, w, !before);
    }
}

impl Window {
    /// Новая страница потока: в фокусе, эмуляция фокуса — `emulated`.
    pub fn reset_page_focus(emulated: bool) {
        PAGE.set(PageFocus { blurred: false, emulated });
    }

    /// CDP `Emulation.setFocusEmulationEnabled` (Blink `FocusController::SetFocusEmulationEnabled`).
    pub fn set_focus_emulated<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, emulated: bool) {
        set_page_focus(cx, this, PageFocus { emulated, ..PAGE.get() });
    }

    /// Ввод возвращает фокус странице, отдавшей его браузеру, до своих событий (Chrome: `RenderWidgetHostImpl::Focus`
    /// перед каждым событием `InputHandler`).
    pub fn return_page_focus<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        set_page_focus(cx, this, PageFocus { blurred: false, ..PAGE.get() });
    }
}

/// Кадр в фокусе страницы: `owner` — владелец, без него — главный или (`none`) никакой.
fn mark_frame<'s>(cx: &mut Scope<'s, '_>, top: Gc<'s, Window>, owner: Option<Gc<'s, Node>>, none: bool) {
    let f = Window::ensure_frames(top, cx);
    f.focus_lost.set(cx, none);
    f.focused_frame.set(cx, owner);
}

/// Фокус уходит из страницы браузеру (Blink `AdvanceFocusInDocumentOrder` → `ChromeClient::TakeFocus`): кадра в
/// фокусе нет и при эмуляции фокуса, страница не в фокусе, пока его не вернёт ввод ([`Window::return_page_focus`]).
fn leave_page<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let top = submission::top(cx, w);
    Window::ensure_frames(top, cx);
    set_focused_frame(cx, top, None);
    set_page_focus(cx, w, PageFocus { blurred: true, ..PAGE.get() });
}

/// Blink `FocusController::FocusHasChanged` и `DispatchEventsOnWindowAndFocusedElement`. Без кадра в фокусе его получает
/// главный, и `focus` его окна приходит дважды, как в Chrome.
fn focus_has_changed<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, focused: bool) {
    if focused && focused_frame(cx, w).is_none() {
        let top = submission::top(cx, w);
        set_focused_frame(cx, top, Some(top));
    }
    let Some(frame) = focused_frame(cx, w).filter(|f| !f.is_closed(cx)) else { return };
    let doc = frame.document(cx);
    if focused {
        events::fire(cx, Target::Window(frame), "focus", false);
        focus_document_element(cx, doc);
        return;
    }
    if let Some(el) = active_element(cx, doc) {
        crate::text_edit::dispatch_change(cx, el);
        fire(cx, "blur", el, None);
        if is_active(cx, doc, el) {
            fire(cx, "focusout", el, None);
        }
    }
    events::fire(cx, Target::Window(frame), "blur", false);
}

/// `focus`/`focusin` элементу, уже стоящему в фокусе документа `doc` (Blink `DispatchFocusEvent`).
fn focus_document_element<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) {
    let Some(el) = active_element(cx, doc) else { return };
    fire(cx, "focus", el, None);
    if is_active(cx, doc, el) {
        fire(cx, "focusin", el, None);
    }
}

/// Окно кадра в фокусе страницы окна `w` (Blink `FocusController::focused_frame_`); `None` — ни
/// одного (фокус был у снятого кадра или ушёл браузеру).
fn focused_frame<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Option<Gc<'s, Window>> {
    let top = submission::top(cx, w);
    let Some(f) = top.frames_state(cx) else { return Some(top) };
    match f.focused_frame.get(cx) {
        Some(owner) => frame_window(cx, owner),
        None => (!f.focus_lost.get(cx)).then_some(top),
    }
}

/// Окно кадра, которому идёт клавиатура страницы окна `w` (Blink `FocusedOrMainFrame`).
pub(crate) fn focused_window<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Gc<'s, Window> {
    match focused_frame(cx, w) {
        Some(f) => f,
        None => submission::top(cx, w),
    }
}

/// Blink `FocusController::SetFocusedFrame`: кадр `new` — в фокусе страницы окна `page`, окну
/// прежнего — `blur`, нового — `focus`. Из обработчиков этих событий другой кадр фокуса не
/// получает (`is_changing_focused_frame_`), снять фокус с кадра можно. Страница не в фокусе — нового `focus` нет.
fn set_focused_frame<'s>(cx: &mut Scope<'s, '_>, page: Gc<'s, Window>, new: Option<Gc<'s, Window>>) {
    let old = focused_frame(cx, page);
    let same = match (old, new) {
        (Some(a), Some(b)) => Gc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    };
    let top = submission::top(cx, page);
    // Без кадрового состояния кадр один, и фокус у него.
    let Some(f) = top.frames_state(cx) else { return };
    if same || (f.focus_changing.get(cx) && new.is_some()) {
        return;
    }
    MOVES.set(MOVES.get() + 1);
    f.focus_changing.set(cx, true);
    let focused = page_focused();
    let owner = new.and_then(|w| frame_geometry::owner(cx, w));
    mark_frame(cx, top, owner, new.is_none());
    if let Some(w) = old {
        events::fire(cx, Target::Window(w), "blur", false);
    }
    // Обработчик `blur` мог снять новый кадр: у Blink его `View()` уже нет.
    if let Some(w) = new
        && focused
        && !w.is_closed(cx)
    {
        events::fire(cx, Target::Window(w), "focus", false);
    }
    f.focus_changing.set(cx, false);
}

/// Фокус переходит в документ `doc` (Blink `FocusController::SetFocusedElement` до
/// `Document::SetFocusedElement`): элемент в фокусе документа прежнего кадра снят, кадр `doc` — в
/// фокусе страницы. Обработчик `change`/`blur` снял кадр `doc` — в фокусе страницы никого.
pub(crate) fn enter_document<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) {
    let Some(w) = window_of(cx, doc) else { return };
    let top = submission::top(cx, w);
    let old = focused_frame(cx, w);
    if old.is_some_and(|o| Gc::ptr_eq(o, w)) {
        return;
    }
    if let Some(o) = old {
        let old_doc = o.document(cx);
        clear_focused(cx, old_doc);
    }
    if window_of(cx, doc).is_none() {
        set_focused_frame(cx, top, None);
        return;
    }
    set_focused_frame(cx, w, Some(w));
}

/// `window.focus()` (Blink `DOMWindow::focus` → `FocusController::FocusDocumentView`): кадр окна `w` — в
/// фокусе страницы, элемент прежнего кадра снят, элемент в фокусе нового получает `focus`/`focusin`.
/// Странице, отдавшей фокус браузеру, он фокуса не возвращает.
pub(crate) fn focus_window<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let old = focused_frame(cx, w);
    if w.is_closed(cx) || old.is_some_and(|o| Gc::ptr_eq(o, w)) {
        return;
    }
    if let Some(o) = old {
        let old_doc = o.document(cx);
        clear_focused(cx, old_doc);
    }
    if !w.is_closed(cx) {
        let doc = w.document(cx);
        focus_document_element(cx, doc);
    }
    if !w.is_closed(cx) {
        set_focused_frame(cx, w, Some(w));
    }
}

/// Кадр окна `w` снимается: фокуса страницы и мыши у него больше нет, без событий (Blink
/// `FocusController::FrameDetached`, `EventHandler::Clear`).
pub(crate) fn frame_detached<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let Some(owner) = frame_geometry::owner(cx, w) else { return };
    let is_owner = |n: Option<Gc<'s, Node>>| n.is_some_and(|n| Gc::ptr_eq(n, owner));
    if let Some(p) = w.parent_window(cx).and_then(|p| p.frames_state(cx)) {
        if is_owner(p.capturing.get(cx)) {
            p.capturing.set(cx, None);
        }
        if is_owner(p.mouse_frame.get(cx)) {
            p.mouse_frame.set(cx, None);
        }
    }
    let top = submission::top(cx, w);
    if let Some(f) = top.frames_state(cx)
        && is_owner(f.focused_frame.get(cx))
    {
        mark_frame(cx, top, None, true);
    }
}

/// Blink `FocusController::IsDocumentFocused` (страница активна всегда): страница в фокусе, кадр в фокусе —
/// кадр документа `doc` или его потомок.
pub(crate) fn is_document_focused<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> bool {
    let Some(w) = window_of(cx, doc) else { return false };
    if !page_focused() {
        return false;
    }
    let mut cur = focused_frame(cx, w);
    while let Some(f) = cur {
        if Gc::ptr_eq(f, w) {
            return true;
        }
        cur = f.parent_window(cx);
    }
    false
}

/// Владелец в документе `doc` кадра, в котором (или в потомке которого) фокус страницы (Blink
/// `FocusController::FocusedFrameOwnerElement`).
pub(crate) fn focused_frame_owner<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let w = window_of(cx, doc)?;
    let mut f = focused_frame(cx, w)?;
    while let Some(p) = f.parent_window(cx) {
        if Gc::ptr_eq(p, w) {
            return frame_geometry::owner(cx, f);
        }
        f = p;
    }
    None
}

/// Окно кадра элемента `iframe`/`frame` (Blink `HTMLFrameElementBase::ContentFrame`).
fn frame_window<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Gc<'s, Window>> {
    if !el.is_html_element("iframe") && !el.is_html_element("frame") {
        return None;
    }
    frames::content_window(cx, el)
}

/// Blink `HTMLFrameElementBase::SetFocused(false)`: кадр снятого с фокуса владельца теряет фокус.
fn frame_element_blurred<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    if let Some(w) = frame_window(cx, el)
        && focused_frame(cx, w).is_some_and(|f| Gc::ptr_eq(f, w))
    {
        set_focused_frame(cx, w, None);
    }
}

fn fire<'s>(cx: &mut Scope<'s, '_>, ty: &str, target: Gc<'s, Node>, related: Option<Gc<'s, Node>>) {
    // Blink `HTMLSelectElement::DispatchBlurEvent`: `DidBlur` до `blur`.
    if ty == "blur" {
        crate::select_type::did_blur(cx, target);
    }
    let bubbles = ty == "focusin" || ty == "focusout";
    let e = Event::new(
        cx,
        EventKind::Focus,
        ty.to_string(),
        &EventInit { bubbles, cancelable: false, composed: true },
        true,
    );
    e.set_ui(cx, crate::events::UiData::default());
    let view = Node::owner_document(target, cx).and_then(|d| window_of(cx, d));
    e.set_view(cx, view);
    e.set_related(cx, related.map(Into::into));
    events::dispatch(cx, Target::Node(target), e, None);
}

/// [`focus_as`] от мыши (нажатие, щелчок по `label`).
pub(crate) fn focus<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    focus_as(cx, el, FocusType::Mouse);
}

/// HTML «focusing steps» для `el`; `ty` — вход `:focus-visible`.
pub(crate) fn focus_as<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, ty: FocusType) {
    if !focusable(cx, el) {
        // Blink `HTMLLabelElement::Focus`: фокус — элементу метки.
        if el.is_html_element("label") {
            if let Some(c) = crate::forms::label_target(cx, el) {
                focus_as(cx, c, ty);
            }
            return;
        }
        // Blink `Element::Focus`, шаг 1 «focusing steps»: фокус — области фокуса хозяина.
        if live_document(cx, el).is_some()
            && let Some(t) = focusable_area(cx, el)
            && focusable(cx, t)
        {
            focus_as(cx, t, ty);
        }
        return;
    }
    let Some(doc) = live_document(cx, el) else { return };
    enter_document(cx, doc);
    set_focused_element(cx, doc, Some(el), ty);
}

/// Blink `Document::SetFocusedElement` (document.cc): прежний элемент снят с фокуса до `change`, `blur` и
/// `focusout`, в их обработчиках `activeElement` — уже не он. Обработчик поставил фокус сам — `new`
/// его не получает; элемент, ушедший из документа или ставший нефокусируемым, — тоже. У страницы, отдавшей
/// фокус браузеру, событий фокуса нет.
fn set_focused_element<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, mut new: Option<Gc<'s, Node>>, ty: FocusType) {
    if let Some(n) = new
        && !in_document(cx, n, doc)
    {
        return;
    }
    let old = active_element(cx, doc);
    if let Some(o) = old {
        if new.is_some_and(|n| Gc::ptr_eq(n, o)) {
            return;
        }
        MOVES.set(MOVES.get() + 1);
        doc.ensure_rare(cx).focused.set(cx, None);
        crate::rendering::pseudo_state_changed(cx, doc);
        // `SetFocused(false)`: `change` правки (`TextControlElement`), фокус кадра владельца.
        crate::text_edit::dispatch_change(cx, o);
        frame_element_blurred(cx, o);
        if document_page_focused(cx, doc) {
            fire(cx, "blur", o, new);
            if active_element(cx, doc).is_some() {
                new = None;
            }
            fire(cx, "focusout", o, new);
        }
        if active_element(cx, doc).is_some() {
            return;
        }
    }
    let Some(el) = new else { return };
    if !in_document(cx, el, doc) || (old.is_some() && (!focusable(cx, el) || lost_focusability(cx, doc, el))) {
        return;
    }
    MOVES.set(MOVES.get() + 1);
    doc.ensure_rare(cx).focused.set(cx, Some(el));
    crate::radio_group::focused(cx, doc, el);
    crate::user_state::focused(cx, doc, ty);
    crate::rendering::pseudo_state_changed(cx, doc);
    // Blink `Document::SetFocusedElement` → `UpdateSelectionOnFocus` до `focus`: выделение
    // кадра переходит во внутренний редактор текстового элемента управления
    // (`RestoreCachedSelection`/`select()` или точка нажатия) — `selectionchange` у элемента.
    if crate::text_edit::is_text_control(cx, el) {
        crate::forms::schedule_selectionchange(cx, el);
    }
    // Blink `HTMLFrameElementBase::SetFocused(true)`: фокус страницы — у кадра элемента.
    if let Some(w) = frame_window(cx, el) {
        set_focused_frame(cx, w, Some(w));
        if !is_active(cx, doc, el) {
            return;
        }
    }
    if !document_page_focused(cx, doc) {
        return;
    }
    fire(cx, "focus", el, old);
    // Обработчик мог перенести фокус: тогда `focusin` не рассылается.
    if !is_active(cx, doc, el) {
        return;
    }
    fire(cx, "focusin", el, old);
    if !is_active(cx, doc, el) {
        return;
    }
    // Blink `UpdateSelectionOnFocus`: выделение кадра — в поле (восстановленное выделение).
    crate::text_edit::frame_selection_changed(cx, el);
}

/// Страница документа `doc` в фокусе ([`page_focused`]).
fn document_page_focused<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> bool {
    window_of(cx, doc).is_none() || page_focused()
}

/// `el` — в фокусе документа `doc`.
fn is_active<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, el: Gc<'s, Node>) -> bool {
    active_element(cx, doc).is_some_and(|a| Gc::ptr_eq(a, el))
}

/// `HTMLElement.blur()` (Blink `Element::blur`): снимает фокус, если `el` — элемент в фокусе,
/// видимый из его дерева (хозяин — когда фокус в его тени).
pub(crate) fn blur<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    let Some(doc) = live_document(cx, el) else { return };
    let scope = crate::node::root_of(cx, el);
    if !crate::shadow::adjusted_focus(cx, scope).is_some_and(|a| Gc::ptr_eq(a, el)) {
        return;
    }
    enter_document(cx, doc);
    clear_focused(cx, doc);
}

/// Снимает фокус с элемента документа `doc` (Blink `Document::ClearFocusedElement`).
pub(crate) fn clear_focused<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) {
    set_focused_element(cx, doc, None, FocusType::Script);
}

/// Перед удалением `node` из дерева: если в его поддереве фокус, снимается с событиями
/// `blur`/`focusout` (Chrome рассылает их до отсоединения). `children_only` — удаляются только
/// дети `node` (Blink `RemoveFocusedElementOfSubtree(node, true)`): фокус на самом `node` остаётся.
/// Затем снимаются `:hover` и `:active` поддерева ([`crate::user_state::removed`]).
pub(crate) fn before_remove<'s>(cx: &mut Scope<'s, '_>, node: Gc<'s, Node>, children_only: bool) {
    blur_removed(cx, node, children_only);
    crate::user_state::removed(cx, node, children_only);
}

fn blur_removed<'s>(cx: &mut Scope<'s, '_>, node: Gc<'s, Node>, children_only: bool) {
    let Some(doc) = crate::node::doc_of(cx, node) else { return };
    let Some(f) = doc.rare(cx).and_then(|r| r.focused.get(cx)) else { return };
    if (children_only && Gc::ptr_eq(f, node)) || !crate::shadow::host_including_ancestor(cx, node, f) || !Gc::ptr_eq(including_root(cx, f), doc) {
        return;
    }
    clear_focused(cx, doc);
    // Обработчик вернул фокус внутрь удаляемого: он снимается молча, правка забывается.
    let Some(r) = doc.rare(cx) else { return };
    if let Some(n) = r.focused.get(cx)
        && !(children_only && Gc::ptr_eq(n, node))
        && crate::shadow::host_including_ancestor(cx, node, n)
    {
        crate::text_edit::clear_edit(cx, n);
        r.focused.set(cx, None);
        crate::rendering::pseudo_state_changed(cx, doc);
    }
}

/// После смены атрибута `el` в фокусе, переставшего быть фокусируемым: `disabled` и `hidden` снимают фокус
/// задачей (Blink `ClearFocusedElementTimerFired`), `tabindex` и прочие — сразу (`Element::ParseAttribute`).
pub(crate) fn after_attr_change<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) {
    let Some(doc) = crate::node::doc_of(cx, el) else { return };
    if !is_active(cx, doc, el) || focusable(cx, el) {
        return;
    }
    if el.attribute(cx, "disabled").is_some() || el.attribute(cx, "hidden").is_some() {
        clear_later(cx, doc);
    } else {
        clear_focused(cx, doc);
    }
}

thread_local! {
    /// Идёт проверка [`clear_if_needed`]: стиль элемента в фокусе считается тем же входом.
    static FIXUP_CHECK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// После раскладки (Blink `LocalFrameView::UpdateStyleAndLayout` → `ClearFocusedElementIfNeeded`,
/// local_frame_view.cc:3698, document.cc:3261): вызывают конец `layout_with` и шаг стиля кадра
/// (`rendering::update_the_rendering`; у Blink раскладка — в каждом кадре). Элемент в фокусе
/// перестал быть фокусируемым по боксу и вычисленному стилю ([`focusable_laid_out`]) — задача
/// снимает с него фокус, если он и тогда нефокусируем (`ClearFocusedElementTimerFired` →
/// `blur()`); пока задача стоит, новых не ставится.
pub(crate) fn clear_if_needed<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) {
    if FIXUP_CHECK.with(std::cell::Cell::get) {
        return;
    }
    let Some(el) = active_element(cx, doc) else { return };
    if lost_focusability(cx, doc, el) {
        clear_later(cx, doc);
    }
}

/// Ставит задачу, снимающую фокус с элемента, если он и тогда нефокусируем; вторая не ставится.
fn clear_later<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) {
    if crate::top_layer::swap_focus_fixup(cx, doc, true) {
        return;
    }
    let doc = Root::new(doc);
    post_task(cx, TaskSource::UserInteraction, move |cx| {
        let doc = doc.get(cx);
        crate::top_layer::swap_focus_fixup(cx, doc, false);
        if let Some(el) = active_element(cx, doc)
            && (!focusable(cx, el) || lost_focusability(cx, doc, el))
        {
            clear_focused(cx, doc);
        }
        Ok(())
    });
}

/// `el` в фокусе нефокусируем по раскладке ([`focusable_laid_out`]). Документ без раскладки (нет
/// профиля или окна просмотра) не проверяется: у Blink без жизненного цикла кадра нет и
/// `ClearFocusedElementIfNeeded`. Раскладка, запущенная проверкой, сама её не повторяет.
fn lost_focusability<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, el: Gc<'s, Node>) -> bool {
    let Some(w) = window_of(cx, doc) else { return false };
    if w.profile().is_none() || crate::Window::viewport_size(w, cx).is_none() {
        return false;
    }
    FIXUP_CHECK.with(|c| c.set(true));
    let lost = !focusable_laid_out(cx, el);
    FIXUP_CHECK.with(|c| c.set(false));
    lost
}

/// Фокусируемость `el` со стилем и боксом (Blink `Element::IsFocusable` с обновлением раскладки);
/// в документе без раскладки — без них.
pub(crate) fn focusable_by_layout<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    focusable(cx, el) && !crate::node::doc_of(cx, el).is_some_and(|doc| lost_focusability(cx, doc, el))
}

/// `dialog` фокусируем и без правила о диалогах (Blink `Element::SupportsFocus`): `tabindex`
/// или `contenteditable`.
fn own_focus_support<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    el.attribute(cx, "tabindex").is_some_and(|v| parse_int(&v))
        || matches!(
            el.attribute(cx, "contenteditable").map(|v| v.to_ascii_lowercase()).as_deref(),
            Some("" | "true" | "plaintext-only")
        )
}

/// Blink `RadioInputType::IsKeyboardFocusableSlow` у неотмеченной кнопки: в группе нет отмеченной,
/// доступной с клавиатуры, и последней в фокусе была не другая кнопка.
fn radio_takes_tab<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    if let Some(c) = crate::radio_group::checked_button(cx, el)
        && tab_index(cx, c).is_some()
    {
        return false;
    }
    crate::radio_group::last_focused(cx, el).is_none_or(|l| Gc::ptr_eq(l, el))
}

/// Фокусируемость с клавиатуры (Blink `IsKeyboardFocusable`): фокусируемый элемент с
/// `tabIndex` ≥ 0; у неотмеченной радиокнопки — ещё и [`radio_takes_tab`].
fn tab_index<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<i32> {
    if !focusable(cx, el) {
        return None;
    }
    let t = el.attribute(cx, "tabindex").and_then(|v| crate::html_element::parse_int(&v)).unwrap_or(0);
    if t < 0 {
        return None;
    }
    // Blink `HTMLDialogElement::IsKeyboardFocusableSlow`: сам по себе диалог принимает фокус
    // только из скрипта и мыши.
    if el.is_html_element("dialog") && !own_focus_support(cx, el) {
        return None;
    }
    if el.is_html_element("input")
        && crate::forms::input_type(cx, el) == "radio"
        && !crate::forms::checked(cx, el)
        && !radio_takes_tab(cx, el)
    {
        return None;
    }
    Some(t)
}

/// Ключ порядка последовательной навигации: положительный `tabindex` по возрастанию, затем
/// нулевой; внутри — порядок дерева.
fn order_key(t: i32) -> i64 {
    if t > 0 { i64::from(t) } else { i64::MAX }
}

/// Blink `FocusController::AdvanceFocusInDocumentOrder` (Tab/Shift+Tab) от документа `doc`:
/// следующий (`forward`) или предыдущий элемент порядка табуляции от элемента в фокусе (без
/// фокуса — с края документа); кончился документ кадра — дальше от владельца в документе
/// родителя, найден `iframe` — внутрь его документа. У текстового поля выделяется всё значение
/// (`SelectionBehaviorOnFocus::kReset`). Элемента нет — фокус снимается и уходит браузеру ([`leave_page`]).
pub(crate) fn advance<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, forward: bool) {
    let page = window_of(cx, doc).map(|w| submission::top(cx, w));
    let (mut scope, mut from) = (doc, active_element(cx, doc));
    let mut next = loop {
        let found = next_in_document(cx, scope, from, forward);
        if found.is_some() {
            break found;
        }
        let Some(owner) = window_of(cx, scope).and_then(|w| frame_geometry::owner(cx, w)) else { break None };
        let Some(parent) = live_document(cx, owner) else { break None };
        (scope, from) = (parent, Some(owner));
    };
    // Blink `FindFocusableElementDescendingDownIntoFrameDocument`.
    while let Some(w) = next.and_then(|el| frame_window(cx, el)) {
        let inner = w.document(cx);
        let Some(el) = next_in_document(cx, inner, None, forward) else { break };
        next = Some(el);
    }
    let Some(el) = next else {
        clear_focused(cx, doc);
        if let Some(w) = page {
            leave_page(cx, w);
        }
        return;
    };
    // Фокусируемого внутри нет — в фокусе сам кадр, а не его владелец.
    if frame_window(cx, el).is_some() {
        clear_focused(cx, doc);
        // Обработчик `blur` мог снять кадр: в фокусе страницы никого (`SetFocusedFrame(nullptr)`).
        let inner = frame_window(cx, el);
        if let Some(w) = inner.or(page) {
            set_focused_frame(cx, w, inner);
        }
        return;
    }
    focus_as(cx, el, FocusType::Keyboard);
    if live_document(cx, el).is_some_and(|d| is_active(cx, d, el)) {
        if crate::text_edit::is_text_field(cx, el) {
            crate::text_edit::select_all(cx, el);
        } else {
            crate::rich_edit::caret_on_focus(cx, el);
        }
    }
}

/// Следующий (`forward`) или предыдущий от `current` элемент порядка табуляции документа `doc`;
/// без `current` — с края.
fn next_in_document<'s>(
    cx: &mut Scope<'s, '_>,
    doc: Gc<'s, Node>,
    current: Option<Gc<'s, Node>>,
    forward: bool,
) -> Option<Gc<'s, Node>> {
    // Ключи порядка и место элемента в списке (`Gc` в `Vec` запрещён).
    let elems = Gc::new(cx, crate::mutation::NodeBag { v: untra_js::MemberVec::new() });
    let mut list: Vec<(i64, usize, usize)> = Vec::new();
    let mut cur_pos: Option<(i64, usize)> = None;
    let mut i = 0usize;
    let mut n = crate::node::next_in_tree(cx, doc, doc);
    while let Some(e) = n {
        if e.is_element() {
            let is_cur = current.is_some_and(|c| Gc::ptr_eq(c, e));
            let t = tab_index(cx, e);
            if let Some(t) = t {
                list.push((order_key(t), i, elems.v.len(cx)));
                elems.v.push(cx, e);
            }
            if is_cur {
                // Элемент в фокусе вне порядка (`tabindex` < 0) — его место как у нулевого.
                cur_pos = Some((t.map_or(i64::MAX, order_key), i));
            }
            i += 1;
        }
        n = crate::node::next_in_tree(cx, e, doc);
    }
    list.sort_by_key(|&(k, idx, _)| (k, idx));
    match cur_pos {
        Some(p) if forward => list.iter().find(|&&(k, idx, _)| (k, idx) > p),
        Some(p) => list.iter().rev().find(|&&(k, idx, _)| (k, idx) < p),
        None if forward => list.first(),
        None => list.last(),
    }
    .and_then(|e| elems.v.get(cx, e.2))
}

#[cfg(test)]
mod tests {
    use super::{StyleFacts, is_focusable_style};

    const SHOWN: StyleFacts = StyleFacts { has_box: true, contents: false, visible: true, inert: false };
    /// Без бокса, свой стиль обычный: потомок `display: none`/`canvas`, элемент `display: none`.
    const NO_BOX: StyleFacts = StyleFacts { has_box: false, ..SHOWN };

    /// Элемент с боксом: фокусируем, пока стиль `ComputedStyle::IsFocusable` (WPT
    /// html/interaction/focus/processing-model/focus-fixup-rule-one-no-dialogs.html `#button6`
    /// — `visibility: hidden`, Chrome PASS; inert/dynamic-inert-on-focused-element.html).
    #[test]
    fn boxed_element_follows_style() {
        assert!(is_focusable_style(Some(SHOWN), None));
        assert!(!is_focusable_style(Some(StyleFacts { visible: false, ..SHOWN }), None));
        assert!(!is_focusable_style(Some(StyleFacts { inert: true, ..SHOWN }), None));
        assert!(!is_focusable_style(None, None));
    }

    /// Без бокса и вне `canvas` — нефокусируем (WPT css/selectors/focus-display-none-001.html);
    /// `display: contents` — тоже (`DisplayContentsFocusable` в 157 — experimental).
    #[test]
    fn no_box_outside_canvas() {
        assert!(!is_focusable_style(Some(NO_BOX), None));
        assert!(!is_focusable_style(Some(StyleFacts { contents: true, ..NO_BOX }), None));
    }

    /// Запасное содержимое `canvas` (WPT inert/inert-canvas-fallback-content.html): обычное
    /// фокусируемо, инертное — нет; `canvas` без бокса или с нефокусируемым стилем — нет.
    #[test]
    fn canvas_fallback() {
        assert!(is_focusable_style(Some(NO_BOX), Some(Some(SHOWN))));
        assert!(!is_focusable_style(Some(StyleFacts { inert: true, ..NO_BOX }), Some(Some(SHOWN))));
        assert!(!is_focusable_style(Some(StyleFacts { contents: true, ..NO_BOX }), Some(Some(SHOWN))));
        assert!(!is_focusable_style(Some(NO_BOX), Some(Some(NO_BOX))));
        assert!(!is_focusable_style(Some(NO_BOX), Some(Some(StyleFacts { visible: false, ..SHOWN }))));
        assert!(!is_focusable_style(Some(NO_BOX), Some(None)));
    }
}
