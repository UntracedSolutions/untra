//! Теневые корни (DOM «shadow trees»; Blink `Element::attachShadow`, `ShadowRoot`). Корень —
//! узел вида `Fragment` с признаком [`Node::is_shadow_root`]: родителя у него нет, хозяин и
//! корень ссылаются друг на друга через [`ShadowLinks`].
#![forbid(unsafe_code)]

use crate::node::{Node, NodeKind, dom_err, is_valid_custom_element_name, root_of};
use html5ever::ns;
use untra_bindings::{GetHTMLOptions, ShadowRootInit, ShadowRootMethods, ShadowRootMode, SlotAssignmentMode};
use untra_js::{AnyGc, Fallible, Gc, GcCell, JsObject, Member, Scope, Trace};

use crate::{Dom, events};

/// Признаки корня в `Node::shadow` (0 — не теневой корень); неизменны.
pub(crate) const PRESENT: u8 = 1;
pub(crate) const CLOSED: u8 = 1 << 1;
pub(crate) const DELEGATES_FOCUS: u8 = 1 << 2;
pub(crate) const MANUAL: u8 = 1 << 3;
pub(crate) const CLONABLE: u8 = 1 << 4;
pub(crate) const SERIALIZABLE: u8 = 1 << 5;

/// Связь хозяина и корня, состояние слотов (в редких данных узла).
#[derive(Trace)]
pub(crate) struct ShadowLinks {
    /// Корень — у хозяина.
    root: Member<Node>,
    /// Хозяин — у корня.
    host: Member<Node>,
    /// Ручное назначение и ожидающие `slotchange` (`slots.rs`).
    pub(crate) slots: Member<crate::slots::SlotData>,
    /// Корень создан разборщиком из `<template shadowrootmode>` и ещё не взят `attachShadow`
    /// (Blink `ShadowRoot::IsDeclarativeShadowRoot`) — у корня.
    #[no_trace]
    declarative: GcCell<bool>,
    /// `referenceTarget` корня (Blink `ShadowRoot::referenceTarget`; `None` — не задан) — у корня.
    #[no_trace]
    reference_target: GcCell<Option<String>>,
}

pub(crate) fn links<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, ShadowLinks>> {
    n.rare(cx)?.shadow_links.get(cx)
}

pub(crate) fn ensure_links<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Gc<'s, ShadowLinks> {
    let rare = n.ensure_rare(cx);
    if let Some(l) = rare.shadow_links.get(cx) {
        return l;
    }
    let l = Gc::new(
        cx,
        ShadowLinks {
            root: Member::empty(),
            host: Member::empty(),
            slots: Member::empty(),
            declarative: GcCell::new(false),
            reference_target: GcCell::new(None),
        },
    );
    rare.shadow_links.set(cx, Some(l));
    l
}

/// Теневой корень элемента (открытый или закрытый).
pub(crate) fn root_at<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    links(cx, el)?.root.get(cx)
}

/// Хозяин теневого корня; у прочих узлов — `None`.
pub(crate) fn host_of<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    if !n.is_shadow_root() {
        return None;
    }
    links(cx, n)?.host.get(cx)
}

/// DOM «shadow-including root».
pub(crate) fn including_root<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Gc<'s, Node> {
    let mut root = root_of(cx, n);
    while let Some(h) = host_of(cx, root) {
        root = root_of(cx, h);
    }
    root
}

/// Blink `Node::GetTreeScope().RootNode()`: корень дерева — документ или теневой корень; у узла
/// вне них (отсоединённое поддерево) область дерева — его документ.
pub(crate) fn tree_scope_root<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Gc<'s, Node> {
    let r = root_of(cx, n);
    if r.is_document() || r.is_shadow_root() {
        return r;
    }
    Node::owner_document(n, cx).unwrap_or(r)
}

/// DOM «connected» (Blink `Node::isConnected`): корень с учётом теней — документ.
pub(crate) fn is_connected<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> bool {
    including_root(cx, n).is_document()
}

/// Следующий после `n` узел поддерева `root` в DOM «shadow-including tree order» (Blink
/// `ContainerNode::NotifyNodeInsertedInternal`): за хозяином — содержимое его теневого корня
/// (сам корень не выдаётся), затем дети хозяина.
pub(crate) fn next_including<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, root: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    if let Some(c) = root_at(cx, n).and_then(|r| r.first_child(cx)) {
        return Some(c);
    }
    if let Some(c) = n.first_child(cx) {
        return Some(c);
    }
    let mut cur = n;
    loop {
        if Gc::ptr_eq(cur, root) {
            return None;
        }
        if let Some(s) = cur.next_sibling(cx) {
            return Some(s);
        }
        let p = cur.parent(cx)?;
        if Gc::ptr_eq(p, root) {
            return None;
        }
        cur = match host_of(cx, p) {
            // Содержимое корня пройдено — дети хозяина.
            Some(h) => match h.first_child(cx) {
                Some(c) => return Some(c),
                None => h,
            },
            None => p,
        };
    }
}

/// Хозяин с `delegatesFocus` (Blink `Element::IsShadowHostWithDelegatesFocus`).
pub(crate) fn delegates_focus<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    root_at(cx, el).is_some_and(|r| r.shadow & DELEGATES_FOCUS != 0)
}

/// Blink `TreeScope::AdjustedFocusedElement`: элемент в фокусе, видимый из корня или документа `scope`;
/// без него — владелец кадра, в котором фокус страницы.
pub(crate) fn adjusted_focus<'s>(cx: &mut Scope<'s, '_>, scope: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let doc = if scope.is_document() { scope } else { Node::owner_document(scope, cx)? };
    let mut el = crate::focus::active_element(cx, doc).or_else(|| crate::focus::focused_frame_owner(cx, doc))?;
    loop {
        let root = root_of(cx, el);
        if Gc::ptr_eq(root, scope) {
            return Some(el);
        }
        el = host_of(cx, root)?;
    }
}

/// DOM «retarget `a` against `b`» (Blink `TreeScope::Retarget`): `a` или хозяин теневого корня,
/// в котором он лежит, — ближайший к `a`, чьё дерево видно из `b`.
pub(crate) fn retarget<'s>(cx: &mut Scope<'s, '_>, mut a: Gc<'s, Node>, b: Gc<'s, Node>) -> Gc<'s, Node> {
    loop {
        let root = root_of(cx, a);
        let Some(host) = host_of(cx, root) else { return a };
        if host_including_ancestor(cx, root, b) {
            return a;
        }
        a = host;
    }
}

/// DOM «host-including inclusive ancestor» по теневым корням: `a` — предок `n`.
pub(crate) fn host_including_ancestor<'s>(cx: &mut Scope<'s, '_>, a: Gc<'s, Node>, n: Gc<'s, Node>) -> bool {
    let mut cur = Some(n);
    while let Some(x) = cur {
        if Gc::ptr_eq(x, a) {
            return true;
        }
        cur = match x.parent(cx) {
            Some(p) => Some(p),
            None => host_of(cx, x),
        };
    }
    false
}

thread_local! {
    /// Создавался ли теневой корень (Blink `Document::MayContainShadowRoots`, на поток): до
    /// первого корня хуки слотов во вставке, удалении и смене атрибутов ничего не делают.
    static ATTACHED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Был ли создан хоть один теневой корень.
pub(crate) fn any() -> bool {
    ATTACHED.with(std::cell::Cell::get)
}

fn attach<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>, flags: u8) -> Gc<'s, Node> {
    ATTACHED.with(|a| a.set(true));
    let doc = Node::owner_document(host, cx);
    let root = Node::new_shadow_root(cx, doc, flags | PRESENT);
    ensure_links(cx, host).root.set(cx, Some(root));
    ensure_links(cx, root).host.set(cx, Some(host));
    // Плоское дерево хозяина сменилось: дети хозяина уходят из него (Blink `Element::AttachShadowRoot`
    // → `SetNeedsStyleRecalc`, `ReattachLayoutTree`): стили и раскладка — по новой версии. У
    // отсоединённого хозяина стиля нет (Blink `InActiveDocument`): сдвигается только версия дерева.
    let edit = if is_connected(cx, host) {
        crate::node::bump_version()
    } else {
        crate::node::bump_dirty(cx, crate::node::TreeBump::Other, host, crate::node::StyleDirt::State(&[]))
    };
    crate::rendering::host_changed(cx, host, edit);
    root
}

/// Blink `Element::CanAttachShadowRoot`.
fn can_attach(el: &Node) -> bool {
    el.qual_name().is_some_and(valid_host_name)
}

/// Имя, с которым элемент может быть хозяином (Blink `Element::CanAttachShadowRoot`).
pub(crate) fn valid_host_name(q: &html5ever::QualName) -> bool {
    // Blink `ShadowRootNamespaceCheck` выключен: пространство имён не проверяется.
    matches!(
        &*q.local,
        "article" | "aside" | "blockquote" | "body" | "div" | "footer" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
            | "header" | "main" | "nav" | "p" | "section" | "span"
    ) || (q.ns == ns!(html) && is_valid_custom_element_name(&q.local))
}

/// `referenceTarget` корня (Blink `ShadowRoot::referenceTarget`).
pub(crate) fn reference_target<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>) -> Option<String> {
    links(cx, root)?.reference_target.with(cx, |t| t.clone())
}

/// Blink `ShadowRoot::setReferenceTarget` (shadow_root.cc:560): смена элемента-цели —
/// `ReferenceTargetChanged` (:597). Blink им будит наблюдателей `id` хозяина: владелец формы
/// по `form=` (`ListedElement::ResetFormOwner`, а с ним `form.elements`), `list` поля
/// (`ListAttributeTargetChanged`, `:has-datalist`). У нас владелец формы, `list`, `control` и
/// `labels` вычисляются при чтении, а кэши живых коллекций и стилей держатся на версии дерева —
/// её и сдвигаем (как запись атрибута).
pub(crate) fn set_reference_target<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>, target: Option<String>) {
    if target.is_none() && links(cx, root).is_none() {
        return;
    }
    if reference_target(cx, root) == target {
        return;
    }
    if let Some(id) = &target {
        crate::collections::form_names::owned_by_id(id);
    }
    let before = reference_target_element(cx, root);
    let owner = before.and_then(|b| shadow_reference_target_or_self(cx, b));
    ensure_links(cx, root).reference_target.set(cx, target);
    let after = reference_target_element(cx, root);
    let same = match (before, after) {
        (Some(a), Some(b)) => Gc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    };
    if !same {
        let edit = crate::node::bump_retargeted();
        if let Some(f) = owner {
            crate::collections::form_names::past_owner_left(cx, f);
        }
        if let Some(a) = after {
            crate::collections::form_names::past_owner_joined(cx, a);
        }
        crate::rendering::element_state_changed(cx, root, edit);
    }
}

/// Blink `ShadowRoot::referenceTargetElement`: элемент корня с `id` — `referenceTarget`.
fn reference_target_element<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let id = reference_target(cx, root)?;
    crate::document::element_by_id(cx, root, &id)
}

/// Blink `Element::GetShadowReferenceTarget`: цель ссылки на хозяина `el` — элемент
/// `referenceTarget` его теневого корня (вглубь по вложенным корням); `None` — цели нет.
pub(crate) fn shadow_reference_target<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let root = root_at(cx, el)?;
    let target = reference_target_element(cx, root)?;
    Some(shadow_reference_target(cx, target).unwrap_or(target))
}

/// Blink `Element::GetShadowReferenceTargetOrSelf`: без `referenceTarget` — сам `el`; с ним —
/// его цель (вглубь), `None` — `id` цели в корне нет.
pub(crate) fn shadow_reference_target_or_self<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let Some(root) = root_at(cx, el) else { return Some(el) };
    if reference_target(cx, root).is_none() {
        return Some(el);
    }
    let target = reference_target_element(cx, root)?;
    shadow_reference_target_or_self(cx, target)
}

/// Корень создан разборщиком и ещё не взят `attachShadow` (Blink `IsDeclarativeShadowRoot`).
pub(crate) fn is_declarative<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>) -> bool {
    links(cx, root).is_some_and(|l| l.declarative.get(cx))
}

/// Blink `Element::AttachDeclarativeShadowRoot` из разборщика (`flags` — признаки корня по
/// атрибутам шаблона): `None` — корня нет (элемент не годится хозяином или корень уже есть).
pub(crate) fn attach_declarative<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>, flags: u8) -> Option<Gc<'s, Node>> {
    if !can_attach(&host) || crate::custom_elements::shadow_disabled(cx, host) || root_at(cx, host).is_some() {
        return None;
    }
    let root = attach(cx, host, flags);
    ensure_links(cx, root).declarative.set(cx, true);
    Some(root)
}

/// Blink `Element::attachShadow`.
pub(crate) fn attach_shadow<'s>(cx: &mut Scope<'s, '_>, host: Gc<'s, Node>, init: &ShadowRootInit<'s, Dom>) -> Fallible<Gc<'s, Node>> {
    if !can_attach(&host) {
        return Err(dom_err("NotSupportedError", "This element does not support attachShadow"));
    }
    if crate::custom_elements::shadow_disabled(cx, host) {
        return Err(dom_err("NotSupportedError", "attachShadow() is disabled by disabledFeatures static field."));
    }
    // Blink `ErrorMessageForAttachShadow`, `AttachShadowRootInternal`: декларативный корень с тем же
    // режимом отдаётся снова — без детей, признаки прежние, больше не декларативный.
    if let Some(root) = root_at(cx, host) {
        if !is_declarative(cx, root) {
            return Err(dom_err(
                "NotSupportedError",
                "Shadow root cannot be created on a host which already hosts a shadow tree.",
            ));
        }
        if root.is_closed_root() != (init.mode == ShadowRootMode::Closed) {
            return Err(dom_err(
                "NotSupportedError",
                "The requested mode does not match the existing declarative shadow root's mode",
            ));
        }
        crate::tree::replace_all(cx, root, None);
        ensure_links(cx, root).declarative.set(cx, false);
        return Ok(root);
    }
    let mut flags = 0;
    let mut set = |on: bool, bit: u8| {
        if on {
            flags |= bit;
        }
    };
    set(init.mode == ShadowRootMode::Closed, CLOSED);
    set(init.delegates_focus == Some(true), DELEGATES_FOCUS);
    set(init.slot_assignment == Some(SlotAssignmentMode::Manual), MANUAL);
    set(init.clonable == Some(true), CLONABLE);
    set(init.serializable == Some(true), SERIALIZABLE);
    let root = attach(cx, host, flags);
    crate::custom_elements::shadow_attached(cx, host);
    set_reference_target(cx, root, init.reference_target.clone().flatten());
    Ok(root)
}

/// Blink `Element::OpenShadowRoot`.
pub(crate) fn open_root<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    root_at(cx, el).filter(|r| r.shadow & CLOSED == 0)
}

/// DOM «clone a node», шаг теневого корня: `clonable` — копия корня с детьми у копии хозяина.
pub(crate) fn clone_root<'s>(cx: &mut Scope<'s, '_>, src: Gc<'s, Node>, copy: Gc<'s, Node>) {
    let Some(from) = root_at(cx, src).filter(|r| r.shadow & CLONABLE != 0) else { return };
    let to = attach(cx, copy, from.shadow);
    // Blink: «declarative» копии — как у исходного корня.
    if is_declarative(cx, from) {
        ensure_links(cx, to).declarative.set(cx, true);
    }
    let target = reference_target(cx, from);
    set_reference_target(cx, to, target);
    let doc = Node::owner_document(to, cx);
    let mut c = from.first_child(cx);
    while let Some(ch) = c {
        let cc = crate::tree::clone_into(cx, ch, doc, true, false);
        crate::node::insert(cx, to, cc, None);
        c = ch.next_sibling(cx);
    }
}

/// Blink `ShadowRoot::SetInnerHTMLInternal`: разбор в контексте хозяина, дети корня заменяются.
fn set_html<'s>(cx: &mut Scope<'s, '_>, root: Gc<'s, Node>, html: &str, shadows: bool) {
    let ctx = host_of(cx, root).unwrap_or(root);
    let frag = crate::element::fragment_in(cx, ctx, html, crate::script::Created::Fragment, shadows);
    crate::tree::replace_all_with_node(cx, root, frag);
}

impl Node {
    pub(crate) fn is_shadow_root(&self) -> bool {
        matches!(self.kind, NodeKind::Fragment) && self.shadow != 0
    }

    pub(crate) fn is_closed_root(&self) -> bool {
        self.shadow & CLOSED != 0
    }

    /// Ручное назначение слотов (`slotAssignment: "manual"`).
    pub(crate) fn is_manual(&self) -> bool {
        self.shadow & MANUAL != 0
    }
}

impl ShadowRootMethods<Dom> for Node {
    /// `DocumentOrShadowRoot.styleSheets` теневого корня: таблицы только этого дерева.
    fn style_sheets<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::cssom_sheets::StyleSheetList> {
        crate::cssom_sheets::style_sheets(cx, this)
    }

    fn element_from_point<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, x: f64, y: f64) -> Option<Gc<'s, Node>> {
        crate::node_geometry::element_from_point(cx, this, x, y)
    }

    fn elements_from_point<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, x: f64, y: f64) -> Vec<AnyGc<'s>> {
        crate::node_geometry::elements_from_point(cx, this, x, y)
    }

    fn get_animations<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<AnyGc<'s>> {
        crate::animations::animations(cx, this, true)
    }

    fn active_element<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        adjusted_focus(cx, this)
    }

    crate::node::node_event_handlers!();
    crate::cssom_sheets::adopted_methods!();

    fn mode<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> ShadowRootMode {
        if this.shadow & CLOSED != 0 { ShadowRootMode::Closed } else { ShadowRootMode::Open }
    }

    fn host<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Node> {
        host_of(cx, this).unwrap_or(this)
    }

    fn inner_html<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        crate::element::serialize_html(cx, this, false)
    }

    /// HTML: контекст разбора — хозяин.
    fn set_inner_html<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> Fallible<()> {
        set_html(cx, this, &value, false);
        Ok(())
    }

    /// Blink `ContainerNode::getHTML`.
    fn get_html<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, options: GetHTMLOptions<'s>) -> Fallible<String> {
        Ok(crate::element::get_html(cx, this, &options))
    }

    /// Blink `ShadowRoot::setHTMLUnsafe`: как `innerHTML`, но с декларативными корнями.
    fn set_html_unsafe<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, html: String) -> Fallible<()> {
        set_html(cx, this, &html, true);
        Ok(())
    }

    fn delegates_focus<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        this.shadow & DELEGATES_FOCUS != 0
    }

    fn slot_assignment<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> SlotAssignmentMode {
        if this.shadow & MANUAL != 0 { SlotAssignmentMode::Manual } else { SlotAssignmentMode::Named }
    }

    fn serializable<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        this.shadow & SERIALIZABLE != 0
    }

    fn clonable<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> bool {
        this.shadow & CLONABLE != 0
    }

    fn reference_target<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<String> {
        reference_target(cx, this)
    }

    fn set_reference_target<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: Option<String>) {
        set_reference_target(cx, this, value);
    }
}
