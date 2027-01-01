//! `DOMStringMap` (`HTMLElement.dataset`, HTML §3.2.6.6): отображение атрибутов
//! `data-*` элемента на свойства в верблюжьей записи; один объект на элемент.

use crate::Dom;
use crate::element::{self, valid_attr_name};
use crate::node::{Node, dom_err, plain_name};
use untra_bindings::{DOMStringMapMethods, Intercept};
use untra_js::{Fallible, Gc, Member, Scope, Trace, Wrappable, WrapperSlot};

#[derive(Trace)]
pub struct DomStringMap {
    wrapper: WrapperSlot,
    element: Member<Node>,
}

impl Wrappable for DomStringMap {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "DOMStringMap"
    }
}

impl DomStringMap {
    /// `[SameObject]`: объект создаётся при первом чтении и живёт в редких данных элемента.
    pub(crate) fn get<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Gc<'s, DomStringMap> {
        let rare = el.ensure_rare(cx);
        if let Some(m) = rare.dataset.get(cx) {
            return m;
        }
        let m = Gc::new(cx, DomStringMap { wrapper: WrapperSlot::new(), element: Member::empty() });
        m.element.set(cx, Some(el));
        rare.dataset.set(cx, Some(m));
        m
    }

    fn el<'s>(&self, cx: &mut Scope<'s, '_>) -> Gc<'s, Node> {
        self.element.get(cx).expect("у DOMStringMap есть элемент")
    }

    /// Пары «имя свойства — значение» в порядке атрибутов (HTML «name-value pairs»).
    fn pairs<'s>(&self, cx: &mut Scope<'s, '_>) -> Vec<(String, String)> {
        let el = self.el(cx);
        el.with_attrs(cx, |attrs| {
            attrs
                .iter()
                .filter(|a| a.name.ns == html5ever::ns!())
                .filter_map(|a| {
                    let rest = a.name.local.strip_prefix("data-")?;
                    if rest.chars().any(|c| c.is_ascii_uppercase()) {
                        return None;
                    }
                    Some((attr_to_prop(rest), a.value.clone()))
                })
                .collect()
        })
    }
}

/// Остаток имени атрибута после `data-` → имя свойства: `-` перед строчной буквой
/// ASCII убирается, буква переводится в верхний регистр.
fn attr_to_prop(rest: &str) -> String {
    let mut out = String::with_capacity(rest.len());
    let mut it = rest.chars().peekable();
    while let Some(c) = it.next() {
        if c == '-' && it.peek().is_some_and(char::is_ascii_lowercase) {
            out.push(it.next().expect("есть следующий").to_ascii_uppercase());
        } else {
            out.push(c);
        }
    }
    out
}

/// Имя свойства → имя атрибута: прописная буква ASCII → `-` и строчная; `data-` в начале.
fn prop_to_attr(name: &str) -> String {
    let mut out = String::from("data-");
    for c in name.chars() {
        if c.is_ascii_uppercase() {
            out.push('-');
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

impl DOMStringMapMethods<Dom> for DomStringMap {
    fn supported_names<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Vec<String> {
        let mut seen: Vec<String> = Vec::new();
        for (n, _) in this.pairs(cx) {
            if !seen.contains(&n) {
                seen.push(n);
            }
        }
        seen
    }

    fn named_get<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) -> Option<String> {
        this.pairs(cx).into_iter().find(|(n, _)| *n == name).map(|(_, v)| v)
    }

    /// Обычный именованный сеттер WebIDL: перехватывает любое имя.
    fn named_set<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String, value: String) -> Fallible<Intercept> {
        let mut prev = None;
        for c in name.chars() {
            if prev == Some('-') && c.is_ascii_lowercase() {
                return Err(dom_err("SyntaxError", format!("'{name}' is not a valid property name.")));
            }
            prev = Some(c);
        }
        let attr = prop_to_attr(&name);
        if !valid_attr_name(&attr) {
            return Err(dom_err(
                "InvalidCharacterError",
                format!("'{attr}' is not a valid attribute name."),
            ));
        }
        let el = this.el(cx);
        element::set_attr_value(cx, el, plain_name(&attr), value);
        Ok(Intercept::Intercepted)
    }

    fn named_delete<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: String) {
        if !this.pairs(cx).iter().any(|(n, _)| *n == name) {
            return;
        }
        let el = this.el(cx);
        if let Some(i) = element::find_by_ns(cx, el, None, &prop_to_attr(&name)) {
            element::remove_attr_quiet(cx, el, i);
        }
    }
}
