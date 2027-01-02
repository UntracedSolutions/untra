//! `SVGElement` и `MathMLElement` (Blink 157: `core/svg/svg_element.idl`,
//! `core/mathml/mathml_element.idl`): миксины `ElementCSSInlineStyle` (`style`) и
//! `HTMLOrSVGOrMathMLElement` (`dataset`, `nonce`, `autofocus`, `tabIndex`, `focus`, `blur`) —
//! те же реализации, что у `HTMLElement`; обработчики `GlobalEventHandlers` и
//! `DocumentAndElementEventHandlers` — слушатели узла. У `SVGElement` ещё `className`
//! (`SVGAnimatedString` атрибута `class`). `ownerSVGElement` и `viewportElement` ждут
//! интерфейса `SVGSVGElement` (его в срезе нет).
//!
//! `svg_element.cc` Blink — LGPL, его код не переносится: поведение — по SVG 2 («SVGAnimatedString») и сверено с Chrome 157.

use crate::Dom;
use crate::events;
use crate::node::{self, Node};
use html5ever::{QualName, local_name, ns};
use untra_bindings::{HTMLElementMethods, MathMLElementMethods, SVGAnimatedStringMethods, SVGElementMethods};
use untra_js::{Fallible, Gc, JsObject, Member, Scope, Trace, Wrappable, WrapperSlot};

/// Элемент пространства SVG с локальным именем `local`.
fn is_svg(n: &Node, local: &str) -> bool {
    n.qual_name().is_some_and(|q| q.ns == ns!(svg) && &*q.local == local)
}

/// `tabIndex` (`HTMLOrSVGOrMathMLElement`, Blink `Element::tabIndex`): целое из атрибута
/// `tabindex`, иначе значение по умолчанию: 0 у SVG `a` (HTML «tabindex», Blink
/// `SVGAElement::DefaultTabIndex`), иначе -1 (`MathMLAnchorElement` в Chrome 157 выключен).
fn tab_index<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> i32 {
    if let Some(v) = el.attribute(cx, "tabindex").as_deref().and_then(crate::html_element::parse_int) {
        return v;
    }
    if is_svg(&el, "a") { 0 } else { -1 }
}

impl SVGElementMethods<Dom> for Node {
    fn class_name<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, SvgAnimatedString> {
        SvgAnimatedString::class_name(cx, this)
    }

    fn dataset<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::dataset::DomStringMap> {
        crate::dataset::DomStringMap::get(cx, this)
    }
    fn style<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::cssom::CssStyleDeclaration> {
        crate::cssom::CssStyleDeclaration::inline(cx, this)
    }
    fn attribute_style_map<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::typed_om::StylePropertyMap> {
        crate::cssom::CssStyleDeclaration::style_map(cx, this)
    }
    fn nonce<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        <Node as HTMLElementMethods<Dom>>::nonce(this, cx)
    }
    fn set_nonce<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        <Node as HTMLElementMethods<Dom>>::set_nonce(this, cx, value);
    }
    fn tab_index<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> i32 {
        tab_index(cx, this)
    }
    fn set_tab_index<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: i32) {
        <Node as HTMLElementMethods<Dom>>::set_tab_index(this, cx, value);
    }
    fn focus<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, options: untra_bindings::FocusOptions) {
        <Node as HTMLElementMethods<Dom>>::focus(this, cx, options);
    }
    fn blur<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        <Node as HTMLElementMethods<Dom>>::blur(this, cx);
    }

    node::node_event_handlers!();
}

impl MathMLElementMethods<Dom> for Node {
    fn dataset<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::dataset::DomStringMap> {
        crate::dataset::DomStringMap::get(cx, this)
    }
    fn style<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::cssom::CssStyleDeclaration> {
        crate::cssom::CssStyleDeclaration::inline(cx, this)
    }
    fn attribute_style_map<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::typed_om::StylePropertyMap> {
        crate::cssom::CssStyleDeclaration::style_map(cx, this)
    }
    fn nonce<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        <Node as HTMLElementMethods<Dom>>::nonce(this, cx)
    }
    fn set_nonce<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        <Node as HTMLElementMethods<Dom>>::set_nonce(this, cx, value);
    }
    fn tab_index<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> i32 {
        tab_index(cx, this)
    }
    fn set_tab_index<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: i32) {
        <Node as HTMLElementMethods<Dom>>::set_tab_index(this, cx, value);
    }
    fn focus<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, options: untra_bindings::FocusOptions) {
        <Node as HTMLElementMethods<Dom>>::focus(this, cx, options);
    }
    fn blur<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        <Node as HTMLElementMethods<Dom>>::blur(this, cx);
    }

    node::node_event_handlers!();
}

/// `SVGAnimatedString` атрибута элемента (сейчас — только `className` ↔ `class`): анимаций
/// SMIL нет, `animVal` равно `baseVal`.
#[derive(Trace)]
pub struct SvgAnimatedString {
    wrapper: WrapperSlot,
    element: Member<Node>,
}

impl Wrappable for SvgAnimatedString {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "SVGAnimatedString"
    }
}

impl SvgAnimatedString {
    /// `className` — `[SameObject]` по SVG 2: один объект на элемент, в его редких данных.
    fn class_name<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Gc<'s, SvgAnimatedString> {
        let rare = el.ensure_rare(cx);
        if let Some(s) = rare.svg_class_name.get(cx) {
            return s;
        }
        let s = Gc::new(cx, SvgAnimatedString { wrapper: WrapperSlot::new(), element: Member::empty() });
        s.element.set(cx, Some(el));
        rare.svg_class_name.set(cx, Some(s));
        s
    }

    fn el<'s>(&self, cx: &mut Scope<'s, '_>) -> Gc<'s, Node> {
        self.element.get(cx).expect("у SVGAnimatedString есть элемент")
    }
}

impl SVGAnimatedStringMethods<Dom> for SvgAnimatedString {
    /// Базовое значение — значение атрибута, без него — пустая строка (начальное `SVGString`).
    fn base_val<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        let el = this.el(cx);
        el.attribute(cx, "class").unwrap_or_default()
    }

    /// Запись базового значения меняет атрибут `class` в обход уведомлений об атрибуте (Blink
    /// `SVGElement::BaseValueChanged`: «baseVal bypasses attribute notifications», атрибут
    /// синхронизируется лениво через `kBySynchronizationOfLazyAttribute`) — без записей
    /// `MutationObserver` и реакций пользовательских элементов; стиль и классы — заново.
    /// Проверка Trusted Types у Blink — только для `href` у `script`, к `class` не относится.
    fn set_base_val<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> Fallible<()> {
        let el = this.el(cx);
        let name = QualName::new(None, ns!(), local_name!("class"));
        let old = el.with_attrs(cx, |a| match a.iter_mut().find(|x| x.name == name) {
            Some(x) => Some(std::mem::replace(&mut x.value, value)),
            None => {
                a.push(node::Attr { name: name.clone(), value });
                None
            }
        });
        node::class_changed(cx, el);
        let edit = node::bump_version();
        crate::rendering::attr_changed(cx, el, &name, old.as_deref(), edit);
        Ok(())
    }

    fn anim_val<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        Self::base_val(this, cx)
    }
}
