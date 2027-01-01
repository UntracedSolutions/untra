//! Селекторы (DOM «scope-match a selectors string», Selectors Level 4) поверх крейта
//! `selectors`: `querySelector`, `querySelectorAll`, `matches`, `closest`. Разборщик и
//! `SelectorImpl` — общие из `untra-css` (ADR 040); здесь — `selectors::Element` для
//! узла-элемента (его же берёт каскад, `style.rs`). Обход документа — без рекурсии, в порядке
//! документа.

use crate::collections::NodeList;
use crate::node::{Node, Quirks, next_in_tree};
use crate::tree;
use html5ever::ns;
use selectors::attr::{AttrSelectorOperation, CaseSensitivity, NamespaceConstraint};
use selectors::bloom::BloomFilter;
use selectors::context::{
    MatchingContext, MatchingForInvalidation, MatchingMode, NeedsSelectorFlags, QuirksMode,
    SelectorCaches,
};
use selectors::matching::{ElementSelectorFlags, matches_selector, matches_selector_list};
use selectors::parser::SelectorList;
use selectors::{Element, OpaqueElement};
use std::cell::RefCell;
use std::fmt;
use untra_css::{Atom, AttrValue, PseudoClass, PseudoElement, SelectorImpl};
use untra_js::{Gc, Scope};

/// Разбор строки селекторов (DOM «parse a selector») общим разборщиком `css` (ADR 040);
/// `Err` — `SyntaxError`.
pub(crate) fn parse(text: &str) -> Result<SelectorList<SelectorImpl>, ()> {
    untra_css::parse_selector_list(text).ok_or(())
}

// --- selectors::Element для узла ---

pub(crate) type Cx<'a, 's, 'i> = &'a RefCell<&'a mut Scope<'s, 'i>>;

/// Элемент для сопоставления: узел и общая область (заимствуется на время вызова метода).
#[derive(Clone, Copy)]
pub(crate) struct El<'a, 's, 'i> {
    pub(crate) n: Gc<'s, Node>,
    pub(crate) cx: Cx<'a, 's, 'i>,
}

impl fmt::Debug for El<'_, '_, '_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "El({:?})", self.n)
    }
}

impl<'a, 's, 'i> El<'a, 's, 'i> {
    fn with<R>(&self, f: impl FnOnce(&mut Scope<'s, 'i>) -> R) -> R {
        let mut g = self.cx.borrow_mut();
        f(&mut g)
    }

    fn wrap(&self, n: Gc<'s, Node>) -> Self {
        El { n, cx: self.cx }
    }

    fn attr(&self, name: &str) -> Option<String> {
        self.with(|cx| self.n.attribute(cx, name))
    }

    fn is_html(&self, local: &str) -> bool {
        self.n.is_html_element(local)
    }

    fn is_form_control(&self) -> bool {
        ["button", "input", "select", "textarea"].iter().any(|t| self.is_html(t))
    }

    /// HTML: атрибут `required` действует у `select`, `textarea` и `input` с типом, для
    /// которого он определён.
    fn required_applies(&self) -> bool {
        if self.is_html("select") || self.is_html("textarea") {
            return true;
        }
        self.is_html("input")
            && matches!(
                self.input_type().as_str(),
                "" | "text" | "search" | "url" | "tel" | "email" | "password" | "date" | "month" | "week"
                    | "time" | "datetime-local" | "number" | "checkbox" | "radio" | "file"
            )
    }

    fn face(&self) -> bool {
        self.with(|cx| crate::custom_elements::is_face(cx, self.n))
    }

    fn disabled(&self) -> bool {
        if self.face() {
            return self.with(|cx| crate::html_element::is_disabled_form_control(cx, self.n));
        }
        if self.is_html("option") || self.is_html("optgroup") {
            // Свой атрибут, `optgroup`-родитель, выключенный `select`-владелец.
            if self.with(|cx| crate::html_element::is_disabled_form_control(cx, self.n)) {
                return true;
            }
            let sel = self.with(|cx| {
                let p = self.n.parent(cx)?;
                if p.is_html_element("select") {
                    return Some(p);
                }
                let g = p.parent(cx)?;
                g.is_html_element("select").then_some(g)
            });
            return sel.is_some_and(|s| self.wrap(s).disabled());
        }
        let own = (self.is_form_control() || self.is_html("optgroup") || self.is_html("option") || self.is_html("fieldset"))
            && self.attr("disabled").is_some();
        if own {
            return true;
        }
        if !(self.is_form_control() || self.is_html("fieldset")) {
            return false;
        }
        // Потомок отключённого `fieldset` (кроме содержимого его первого `legend`).
        let mut child = self.n;
        loop {
            let Some(p) = self.with(|cx| child.parent(cx)) else { return false };
            if p.is_html_element("fieldset") && self.with(|cx| p.attribute(cx, "disabled")).is_some() {
                let first_legend = self.with(|cx| {
                    crate::node::first_child_where(cx, p, |c| c.is_html_element("legend"))
                });
                if !first_legend.is_some_and(|l| Gc::ptr_eq(l, child)) {
                    return true;
                }
            }
            child = p;
        }
    }

    fn input_type(&self) -> String {
        self.attr("type").map(|t| t.to_ascii_lowercase()).unwrap_or_default()
    }

    fn read_write(&self) -> bool {
        if self.is_html("textarea") {
            return self.attr("readonly").is_none() && !self.disabled();
        }
        if self.is_html("input") {
            let ty = self.input_type();
            let text_like = matches!(
                ty.as_str(),
                "" | "text" | "search" | "url" | "tel" | "email" | "password" | "date" | "month"
                    | "week" | "time" | "datetime-local" | "number"
            );
            return text_like && self.attr("readonly").is_none() && !self.disabled();
        }
        // `contenteditable` (в том числе унаследованный).
        let mut cur = Some(self.n);
        while let Some(n) = cur {
            if n.is_element() {
                match self.with(|cx| n.attribute(cx, "contenteditable")).map(|v| v.to_ascii_lowercase()).as_deref() {
                    Some("" | "true" | "plaintext-only") => return true,
                    Some("false") => return false,
                    _ => {}
                }
            }
            cur = self.with(|cx| n.parent(cx));
        }
        false
    }

    fn lang(&self) -> Option<String> {
        let mut cur = Some(self.n);
        while let Some(n) = cur {
            if n.is_element()
                && let Some(l) = self.with(|cx| n.attribute(cx, "lang")) {
                    return Some(l);
                }
            cur = self.with(|cx| n.parent(cx));
        }
        None
    }

    fn dir(&self) -> &'static str {
        let mut cur = Some(self.n);
        while let Some(n) = cur {
            if n.is_element() {
                match self.with(|cx| n.attribute(cx, "dir")).map(|v| v.to_ascii_lowercase()).as_deref() {
                    Some("ltr") => return "ltr",
                    Some("rtl") => return "rtl",
                    _ => {}
                }
            }
            cur = self.with(|cx| n.parent(cx));
        }
        "ltr"
    }
}

impl<'a, 's, 'i> Element for El<'a, 's, 'i> {
    type Impl = SelectorImpl;

    fn opaque(&self) -> OpaqueElement {
        OpaqueElement::new(&*self.n)
    }

    fn parent_element(&self) -> Option<Self> {
        let p = self.with(|cx| self.n.parent(cx))?;
        p.is_element().then(|| self.wrap(p))
    }

    fn parent_node_is_shadow_root(&self) -> bool {
        self.with(|cx| self.n.parent(cx)).is_some_and(|p| p.is_shadow_root())
    }

    /// Хозяин теневого корня, в котором лежит элемент (Blink `OwnerShadowHost`).
    fn containing_shadow_host(&self) -> Option<Self> {
        self.with(|cx| {
            let root = crate::node::root_of(cx, self.n);
            crate::shadow::host_of(cx, root)
        })
        .map(|h| self.wrap(h))
    }

    fn is_pseudo_element(&self) -> bool {
        false
    }

    fn prev_sibling_element(&self) -> Option<Self> {
        self.with(|cx| tree::previous_element_sibling(cx, self.n)).map(|n| self.wrap(n))
    }

    fn next_sibling_element(&self) -> Option<Self> {
        self.with(|cx| tree::next_element_sibling(cx, self.n)).map(|n| self.wrap(n))
    }

    fn first_element_child(&self) -> Option<Self> {
        self.with(|cx| tree::first_element_child(cx, self.n)).map(|n| self.wrap(n))
    }

    fn is_html_element_in_html_document(&self) -> bool {
        self.n.qual_name().is_some_and(|q| q.ns == ns!(html))
    }

    fn has_local_name(&self, local_name: &Atom) -> bool {
        // Элементы не-HTML (SVG) в HTML-документе: имя из селектора как есть или в нижнем
        // регистре (как Blink: `CIRCLE` находит `circle`, `linearGradient` — `linearGradient`).
        self.n.qual_name().is_some_and(|q| {
            *q.local == *local_name.as_str() || (q.ns != ns!(html) && *q.local == *local_name.as_str().to_ascii_lowercase())
        })
    }

    fn has_namespace(&self, namespace: &Atom) -> bool {
        self.n.qual_name().is_some_and(|q| *q.ns == *namespace.as_str())
    }

    fn is_same_type(&self, other: &Self) -> bool {
        match (self.n.qual_name(), other.n.qual_name()) {
            (Some(a), Some(b)) => a.local == b.local && a.ns == b.ns,
            _ => false,
        }
    }

    fn attr_matches(
        &self,
        ns_constraint: &NamespaceConstraint<&Atom>,
        local_name: &Atom,
        operation: &AttrSelectorOperation<&AttrValue>,
    ) -> bool {
        self.with(|cx| {
            self.n.with_attrs(cx, |attrs| {
                if !attrs.could_have(local_name.as_str()) {
                    return false;
                }
                attrs.iter().any(|a| {
                    if *a.name.local != *local_name.as_str() {
                        return false;
                    }
                    let ns_ok = match ns_constraint {
                        NamespaceConstraint::Any => true,
                        NamespaceConstraint::Specific(ns) => *a.name.ns == *ns.as_str(),
                    };
                    ns_ok && operation.eval_str(&a.value)
                })
            })
        })
    }

    fn match_non_ts_pseudo_class(
        &self,
        pc: &PseudoClass,
        context: &mut MatchingContext<SelectorImpl>,
    ) -> bool {
        match pc {
            PseudoClass::Checked => {
                let box_ = self.is_html("input") && matches!(self.input_type().as_str(), "checkbox" | "radio");
                let opt = self.is_html("option");
                self.with(|cx| {
                    (box_ && crate::forms::checked(cx, self.n))
                        || (opt
                            && <crate::node::Node as untra_bindings::HTMLOptionElementMethods<crate::Dom>>::selected(
                                self.n, cx,
                            ))
                })
            }
            // `kPseudoListBox` (`selector_checker.cc`): `select` со списком, `!UsesMenuList()`.
            PseudoClass::ListBox => {
                self.is_html("select") && self.with(|cx| !crate::forms::uses_menu_list(cx, self.n))
            }
            // `selector_checker.cc` `kPseudoDialogInTopLayer`, `kPseudoPopoverInTopLayer`,
            // `kPseudoModal`, `kPseudoPopoverOpen`.
            PseudoClass::DialogInTopLayer => self.with(|cx| crate::top_layer::dialog_in_top_layer(cx, self.n)),
            PseudoClass::PopoverInTopLayer => self.with(|cx| crate::top_layer::popover_in_top_layer(cx, self.n)),
            PseudoClass::Modal => self.is_html("dialog") && self.with(|cx| crate::top_layer::is_modal(cx, self.n)),
            PseudoClass::PopoverOpen => self.with(|cx| crate::top_layer::popover_open(cx, self.n)),
            // `kPseudoOpen`: `open` у `dialog` и `details`, видимый список `select`; выбора
            // цвета и даты у полей нет.
            PseudoClass::Open => {
                if self.is_html("dialog") || self.is_html("details") {
                    self.with(|cx| self.n.with_attribute(cx, "open", |v| v.is_some()))
                } else {
                    self.is_html("select") && self.with(|cx| crate::select_type::popup_is_open(cx, self.n))
                }
            }
            // Полноэкранного элемента нет (Fullscreen API не реализован).
            PseudoClass::Fullscreen => false,
            PseudoClass::Default => self.with(|cx| crate::forms::is_default(cx, self.n)),
            PseudoClass::Indeterminate => self.with(|cx| crate::forms::is_indeterminate(cx, self.n)),
            PseudoClass::PlaceholderShown => self.with(|cx| crate::forms::placeholder_shown(cx, self.n)),
            PseudoClass::Disabled => self.disabled(),
            PseudoClass::Enabled => {
                (self.is_form_control() || self.is_html("optgroup") || self.is_html("option") || self.is_html("fieldset") || self.face())
                    && !self.disabled()
            }
            PseudoClass::Link | PseudoClass::AnyLink => self.is_link(),
            PseudoClass::Required => self.required_applies() && self.attr("required").is_some(),
            PseudoClass::Optional => {
                self.is_form_control() && !(self.required_applies() && self.attr("required").is_some())
            }
            PseudoClass::ReadWrite => self.read_write(),
            PseudoClass::ReadOnly => self.n.qual_name().is_some_and(|q| q.ns == ns!(html)) && !self.read_write(),
            PseudoClass::Defined => self.with(|cx| crate::custom_elements::is_defined(cx, self.n)),
            // Цель документа (Blink `Document::CssTarget`).
            PseudoClass::Target => self.with(|cx| {
                crate::node::doc_of(cx, self.n)
                    .and_then(|d| crate::document::css_target(cx, d))
                    .is_some_and(|t| Gc::ptr_eq(t, self.n))
            }),
            PseudoClass::Never(name) => crate::user_state::by_name(name)
                .is_some_and(|s| self.with(|cx| crate::user_state::matches(cx, self.n, s))),
            // `:host-context()` (Blink `CheckPseudoHost`, selector_checker.cc:3581): только хозяин
            // области правил; аргумент — у него или его предка по плоскому дереву, в их обычном
            // контексте (не как хозяин без признаков).
            PseudoClass::HostContext(sel) => {
                if context.shadow_host() != Some(self.opaque()) {
                    return false;
                }
                context.with_featureless(false, |context| {
                    context.with_shadow_host(None::<Self>, |context| {
                        let mut cur = Some(self.n);
                        while let Some(n) = cur {
                            if matches_selector(sel, 0, None, self.wrap(n), context) {
                                return true;
                            }
                            cur = self.with(|cx| crate::flat_tree::parent(cx, n)).filter(|p| p.is_element());
                        }
                        false
                    })
                })
            }
            // `:active-view-transition-type()` не поддержан (долг SPEC); `:state()` — из `ElementInternals.states`.
            PseudoClass::State(name) => self.with(|cx| {
                crate::custom_elements::internals_of(cx, self.n).is_some_and(|i| i.has_state(cx, name.as_ref()))
            }),
            PseudoClass::ActiveViewTransitionType(_) => false,
            PseudoClass::WebkitAny(list) => {
                list.iter().any(|s| matches_selector(s, 0, None, *self, context))
            }
            PseudoClass::Lang(ranges) => match self.lang() {
                Some(l) => {
                    let l = l.to_ascii_lowercase();
                    ranges.iter().any(|r| {
                        let r = r.to_ascii_lowercase();
                        r == "*" || l == r || l.strip_prefix(r.as_str()).is_some_and(|rest| rest.starts_with('-'))
                    })
                }
                None => false,
            },
            PseudoClass::Dir(d) => self.dir() == d.as_str(),
        }
    }

    fn match_pseudo_element(&self, _pe: &PseudoElement, _context: &mut MatchingContext<SelectorImpl>) -> bool {
        false
    }

    fn apply_selector_flags(&self, flags: ElementSelectorFlags) {
        untra_style::Styles::mark(selectors::Element::opaque(self), flags);
    }

    fn is_link(&self) -> bool {
        (self.is_html("a") || self.is_html("area")) && self.attr("href").is_some()
    }

    fn is_html_slot_element(&self) -> bool {
        self.is_html("slot")
    }

    fn assigned_slot(&self) -> Option<Self> {
        self.with(|cx| crate::slots::assigned_slot(cx, self.n)).map(|s| self.wrap(s))
    }

    fn has_id(&self, id: &Atom, case_sensitivity: CaseSensitivity) -> bool {
        self.with(|cx| {
            self.n.with_attribute(cx, "id", |v| {
                v.is_some_and(|v| case_sensitivity.eq(v.as_bytes(), id.as_str().as_bytes()))
            })
        })
    }

    fn has_class(&self, name: &Atom, case_sensitivity: CaseSensitivity) -> bool {
        self.with(|cx| self.n.with_attrs(cx, |attrs| attrs.has_class(name.as_str(), case_sensitivity)))
    }

    fn has_custom_state(&self, _name: &Atom) -> bool {
        false
    }

    fn imported_part(&self, _name: &Atom) -> Option<Atom> {
        None
    }

    fn is_part(&self, _name: &Atom) -> bool {
        false
    }

    fn add_element_unique_hashes(&self, _filter: &mut BloomFilter) -> bool {
        false
    }

    fn is_empty(&self) -> bool {
        self.with(|cx| {
            let mut c = self.n.first_child(cx);
            while let Some(ch) = c {
                if ch.is_element() || (ch.is_text() && !ch.data(cx).is_empty()) {
                    return false;
                }
                c = ch.next_sibling(cx);
            }
            true
        })
    }

    fn is_root(&self) -> bool {
        self.with(|cx| self.n.parent(cx)).is_some_and(|p| p.is_document())
    }
}

/// Режим причуд документа узла.
pub(crate) fn quirks_of<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> QuirksMode {
    let doc = crate::node::doc_of(cx, n);
    match doc.map_or(Quirks::No, |d| d.quirks(cx)) {
        Quirks::No => QuirksMode::NoQuirks,
        Quirks::Limited => QuirksMode::LimitedQuirks,
        Quirks::Full => QuirksMode::Quirks,
    }
}

/// Результат поиска: первый элемент или все (в статический `NodeList`).
pub(crate) enum Found<'s> {
    First(Option<Gc<'s, Node>>),
    All(Gc<'s, NodeList>),
}

/// DOM «scope-match a selectors string» от корня `root` (документ, фрагмент или элемент):
/// потомки `root` в порядке документа. `all` — собрать все, иначе первый.
pub(crate) fn query<'s>(
    cx: &mut Scope<'s, '_>,
    root: Gc<'s, Node>,
    text: &str,
    all: bool,
) -> Result<Found<'s>, ()> {
    let list = parse(text)?;
    let quirks = quirks_of(cx, root);
    let out = NodeList::new_static(cx);
    let cell = RefCell::new(&mut *cx);
    let mut caches = SelectorCaches::default();
    let bloom: Option<&BloomFilter> = None;
    let mut ctx = MatchingContext::new(
        MatchingMode::Normal,
        bloom,
        &mut caches,
        quirks,
        NeedsSelectorFlags::No,
        MatchingForInvalidation::No,
    );
    if root.is_element() {
        ctx.scope_element = Some(OpaqueElement::new(&*root));
    }
    let mut first = None;
    let mut cur = next_in_tree(&mut cell.borrow_mut(), root, root);
    while let Some(n) = cur {
        if n.is_element() {
            let el = El { n, cx: &cell };
            if matches_selector_list(&list, el, &mut ctx) {
                if all {
                    out.push_static(&mut cell.borrow_mut(), n);
                } else {
                    first = Some(n);
                    break;
                }
            }
        }
        cur = next_in_tree(&mut cell.borrow_mut(), n, root);
    }
    Ok(if all { Found::All(out) } else { Found::First(first) })
}

/// `Element.matches`.
pub(crate) fn matches<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, text: &str) -> Result<bool, ()> {
    let list = parse(text)?;
    let quirks = quirks_of(cx, el);
    let cell = RefCell::new(&mut *cx);
    let mut caches = SelectorCaches::default();
    let mut ctx = MatchingContext::new(
        MatchingMode::Normal,
        None,
        &mut caches,
        quirks,
        NeedsSelectorFlags::No,
        MatchingForInvalidation::No,
    );
    ctx.scope_element = Some(OpaqueElement::new(&*el));
    Ok(matches_selector_list(&list, El { n: el, cx: &cell }, &mut ctx))
}

/// `Element.closest`: ближайший предок-элемент (или сам) по селектору.
pub(crate) fn closest<'s>(
    cx: &mut Scope<'s, '_>,
    el: Gc<'s, Node>,
    text: &str,
) -> Result<Option<Gc<'s, Node>>, ()> {
    let list = parse(text)?;
    let quirks = quirks_of(cx, el);
    let cell = RefCell::new(&mut *cx);
    let mut caches = SelectorCaches::default();
    let mut ctx = MatchingContext::new(
        MatchingMode::Normal,
        None,
        &mut caches,
        quirks,
        NeedsSelectorFlags::No,
        MatchingForInvalidation::No,
    );
    ctx.scope_element = Some(OpaqueElement::new(&*el));
    let mut cur = Some(el);
    while let Some(n) = cur {
        if n.is_element() && matches_selector_list(&list, El { n, cx: &cell }, &mut ctx) {
            return Ok(Some(n));
        }
        cur = n.parent(&mut cell.borrow_mut());
    }
    Ok(None)
}


pub(crate) fn syntax_error(text: &str) -> untra_js::Error {
    if text.is_empty() {
        return crate::node::dom_err("SyntaxError", "The provided selector is empty.");
    }
    crate::node::dom_err("SyntaxError", format!("'{text}' is not a valid selector."))
}

/// `querySelector`/`querySelectorAll` для `Document`, `DocumentFragment`, `Element`.
macro_rules! query_selector_methods {
    () => {
        fn query_selector<'s>(
            this: Gc<'s, Self>,
            cx: &mut Scope<'s, '_>,
            selectors: String,
        ) -> untra_js::Fallible<Option<Gc<'s, Node>>> {
            match crate::selectors::query(cx, this, &selectors, false) {
                Ok(crate::selectors::Found::First(n)) => Ok(n),
                Ok(crate::selectors::Found::All(_)) => Ok(None),
                Err(()) => Err(crate::selectors::syntax_error(&selectors)),
            }
        }

        fn query_selector_all<'s>(
            this: Gc<'s, Self>,
            cx: &mut Scope<'s, '_>,
            selectors: String,
        ) -> untra_js::Fallible<Gc<'s, crate::collections::NodeList>> {
            match crate::selectors::query(cx, this, &selectors, true) {
                Ok(crate::selectors::Found::All(l)) => Ok(l),
                Ok(crate::selectors::Found::First(_)) => unreachable!("поиск всех"),
                Err(()) => Err(crate::selectors::syntax_error(&selectors)),
            }
        }
    };
}
pub(crate) use query_selector_methods;
