//! Trusted Types (Blink `core/trustedtypes`): `window.trustedTypes` (`TrustedTypePolicyFactory`),
//! политики (`TrustedTypePolicy`) и значения `TrustedHTML`, `TrustedScript`, `TrustedScriptURL`.
//!
//! Проверки мест вставки (Blink `TrustedTypesCheckFor…`) идут только при CSP
//! `require-trusted-types-for`; директива разбирается (`csp.rs`), но не применяется (SPEC,
//! долг) — значение Trusted Types в таком месте даёт свою строку, иное — `ToString`
//! (генератор: `StrKind::Trusted`), как у Chrome без CSP.

use crate::Dom;
use crate::window::Window;
use untra_bindings::{
    TrustedHTMLMethods, TrustedScriptMethods, TrustedScriptURLMethods, TrustedTypePolicyFactoryMethods,
    TrustedTypePolicyMethods, TrustedTypePolicyOptions,
};
use untra_js::{
    Error, Fallible, Gc, JsFunction, JsValue, Member, Scope, Trace, TracedRef, Wrappable, WrapperSlot,
};

/// Вид значения Trusted Types (Blink `SpecificTrustedType`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Html,
    Script,
    ScriptUrl,
}

impl Kind {
    /// Имя интерфейса (Blink `getTrustedTypeName`).
    fn name(self) -> &'static str {
        match self {
            Kind::Html => "TrustedHTML",
            Kind::Script => "TrustedScript",
            Kind::ScriptUrl => "TrustedScriptURL",
        }
    }
}

/// `TrustedHTML`, `TrustedScript`, `TrustedScriptURL`: строка, созданная политикой.
#[derive(Trace)]
pub struct TrustedValue {
    wrapper: WrapperSlot,
    #[no_trace]
    kind: Kind,
    #[no_trace]
    data: String,
}

impl TrustedValue {
    fn new<'s>(cx: &mut Scope<'s, '_>, kind: Kind, data: String) -> Gc<'s, TrustedValue> {
        Gc::new(cx, TrustedValue { wrapper: WrapperSlot::new(), kind, data })
    }
}

impl Wrappable for TrustedValue {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        self.kind.name()
    }
}

impl TrustedHTMLMethods<Dom> for TrustedValue {
    fn to_string<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.data.clone()
    }
    fn to_json<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.data.clone()
    }
}

impl TrustedScriptMethods<Dom> for TrustedValue {
    fn to_string<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.data.clone()
    }
    fn to_json<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.data.clone()
    }
}

impl TrustedScriptURLMethods<Dom> for TrustedValue {
    fn to_string<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.data.clone()
    }
    fn to_json<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.data.clone()
    }
}

/// `TrustedTypePolicy`: имя и колбэки `TrustedTypePolicyOptions`.
#[derive(Trace)]
pub struct Policy {
    wrapper: WrapperSlot,
    #[no_trace]
    name: String,
    create_html: TracedRef,
    create_script: TracedRef,
    create_script_url: TracedRef,
}

impl Wrappable for Policy {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "TrustedTypePolicy"
    }
}

impl Policy {
    /// Blink `TrustedTypePolicy::create…Internal` и `create…`: колбэк `(input, ...args)` с
    /// `this` = `undefined`, исход `DOMString?`; `null`/`undefined` — пустая строка.
    fn create<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        kind: Kind,
        input: String,
        args: Vec<JsValue<'s>>,
    ) -> Fallible<Gc<'s, TrustedValue>> {
        let (slot, member) = match kind {
            Kind::Html => (&this.create_html, "createHTML"),
            Kind::Script => (&this.create_script, "createScript"),
            Kind::ScriptUrl => (&this.create_script_url, "createScriptURL"),
        };
        let Some(f) = slot.get(cx).and_then(JsValue::as_function) else {
            let name = &this.name;
            return Err(Error::Type(format!(
                "Policy {name}'s TrustedTypePolicyOptions did not specify a '{member}' member."
            )));
        };
        let mut call = Vec::with_capacity(args.len() + 1);
        call.push(JsValue::string(cx, &input));
        call.extend(args);
        let undefined = JsValue::undefined(cx);
        let out = f.call(cx, undefined, &call).map_err(|e| Error::value(cx, e))?;
        let data = if out.is_null() || out.is_undefined() {
            String::new()
        } else {
            out.to_string(cx).map_err(|e| Error::value(cx, e))?
        };
        Ok(TrustedValue::new(cx, kind, data))
    }
}

impl TrustedTypePolicyMethods<Dom> for Policy {
    fn name<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.name.clone()
    }
    fn create_html<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        input: String,
        args: Vec<JsValue<'s>>,
    ) -> Fallible<Gc<'s, TrustedValue>> {
        Policy::create(this, cx, Kind::Html, input, args)
    }
    fn create_script<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        input: String,
        args: Vec<JsValue<'s>>,
    ) -> Fallible<Gc<'s, TrustedValue>> {
        Policy::create(this, cx, Kind::Script, input, args)
    }
    fn create_script_url<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        input: String,
        args: Vec<JsValue<'s>>,
    ) -> Fallible<Gc<'s, TrustedValue>> {
        Policy::create(this, cx, Kind::ScriptUrl, input, args)
    }
}

/// `TrustedTypePolicyFactory` окна (Blink `LocalDOMWindow::GetTrustedTypesForWorld`).
#[derive(Trace)]
pub struct Factory {
    wrapper: WrapperSlot,
    /// Окно-владелец; у фабрики воркера пусто, и закрытость не проверяется (Blink проверяет
    /// только наличие `GetExecutionContext()`, а у воркера после `close()` он живёт до конца задачи).
    window: Member<Window>,
    /// Политика `default` (Blink `policy_map_` — другие имена важны только CSP).
    default: Member<Policy>,
    empty_html: Member<TrustedValue>,
    empty_script: Member<TrustedValue>,
}

impl Wrappable for Factory {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "TrustedTypePolicyFactory"
    }
}

impl Factory {
    /// Новая фабрика окна `w`: `emptyHTML` и `emptyScript` — по объекту на фабрику.
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Gc<'s, Factory> {
        let f = Self::empty(cx);
        f.window.set(cx, Some(w));
        f
    }

    /// Фабрика воркера (Blink `WorkerGlobalScope::GetTrustedTypes`).
    pub(crate) fn for_worker<'s>(cx: &mut Scope<'s, '_>) -> Gc<'s, Factory> {
        Self::empty(cx)
    }

    fn empty<'s>(cx: &mut Scope<'s, '_>) -> Gc<'s, Factory> {
        let f = Gc::new(
            cx,
            Factory {
                wrapper: WrapperSlot::new(),
                window: Member::empty(),
                default: Member::empty(),
                empty_html: Member::empty(),
                empty_script: Member::empty(),
            },
        );
        let html = TrustedValue::new(cx, Kind::Html, String::new());
        f.empty_html.set(cx, Some(html));
        let script = TrustedValue::new(cx, Kind::Script, String::new());
        f.empty_script.set(cx, Some(script));
        f
    }

    fn is_kind<'s>(cx: &mut Scope<'s, '_>, v: JsValue<'s>, kind: Kind) -> bool {
        v.downcast::<TrustedValue>(cx).is_some_and(|t| t.kind == kind)
    }
}

/// Blink `GetPropertyTypeVector`: свойства элементов, которые принимают Trusted Types.
const PROPERTIES: &[(Option<&str>, &str, Kind)] = &[
    (Some("embed"), "src", Kind::ScriptUrl),
    (Some("iframe"), "srcdoc", Kind::Html),
    (Some("object"), "codeBase", Kind::ScriptUrl),
    (Some("object"), "data", Kind::ScriptUrl),
    (Some("script"), "innerText", Kind::Script),
    (Some("script"), "src", Kind::ScriptUrl),
    (Some("script"), "text", Kind::Script),
    (Some("script"), "textContent", Kind::Script),
    (None, "innerHTML", Kind::Html),
    (None, "outerHTML", Kind::Html),
];

const HTML_NS: &str = "http://www.w3.org/1999/xhtml";
const SVG_NS: &str = "http://www.w3.org/2000/svg";

/// Blink `TrustedTypePolicyFactory::getPropertyType` (`FindEntryInAttributeTypeVector` по
/// таблице свойств): имя элемента — в нижнем регистре, пустое пространство имён — HTML; строка
/// `script` из таблицы Blink с `href` — у SVG, остальные — у HTML; `*` — у любого элемента.
fn property_type(tag: &str, property: &str, ns: &str) -> Option<Kind> {
    let tag = tag.to_ascii_lowercase();
    let ns = if ns.is_empty() { HTML_NS } else { ns };
    if tag == "script" && property == "href" && ns == SVG_NS {
        return Some(Kind::ScriptUrl);
    }
    PROPERTIES.iter().find_map(|(el, p, k)| {
        let el_ok = match el {
            Some(e) => *e == tag && ns == HTML_NS,
            None => true,
        };
        (el_ok && *p == property).then_some(*k)
    })
}

impl TrustedTypePolicyFactoryMethods<Dom> for Factory {
    fn create_policy<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        policy_name: String,
        policy_options: Option<TrustedTypePolicyOptions<'s>>,
    ) -> Fallible<Gc<'s, Policy>> {
        if this.window.get(cx).is_some_and(|w| w.is_closed(cx)) {
            return Err(Error::Dom { name: "InvalidStateError", message: "The document is detached.".into() });
        }
        if policy_name == "default" && this.default.get(cx).is_some() {
            return Err(Error::Type(format!("Policy with name \"{policy_name}\" already exists.")));
        }
        let p = Gc::new(
            cx,
            Policy {
                wrapper: WrapperSlot::new(),
                name: policy_name,
                create_html: TracedRef::empty(),
                create_script: TracedRef::empty(),
                create_script_url: TracedRef::empty(),
            },
        );
        if let Some(o) = policy_options {
            let set = |cx: &mut Scope<'s, '_>, slot: &TracedRef, f: Option<JsFunction<'s>>| {
                slot.set(cx, f.map(JsValue::from));
            };
            set(cx, &p.create_html, o.create_html);
            set(cx, &p.create_script, o.create_script);
            set(cx, &p.create_script_url, o.create_script_url);
        }
        if p.name == "default" {
            this.default.set(cx, Some(p));
        }
        Ok(p)
    }
    fn is_html<'s>(_this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, checked_object: JsValue<'s>) -> bool {
        Factory::is_kind(cx, checked_object, Kind::Html)
    }
    fn is_script<'s>(_this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, checked_object: JsValue<'s>) -> bool {
        Factory::is_kind(cx, checked_object, Kind::Script)
    }
    fn is_script_url<'s>(_this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, checked_object: JsValue<'s>) -> bool {
        Factory::is_kind(cx, checked_object, Kind::ScriptUrl)
    }
    fn empty_html<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, TrustedValue> {
        this.empty_html.get(cx).expect("emptyHTML создан с фабрикой")
    }
    fn empty_script<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, TrustedValue> {
        this.empty_script.get(cx).expect("emptyScript создан с фабрикой")
    }
    fn get_property_type<'s>(
        _this: Gc<'s, Self>,
        _cx: &mut Scope<'s, '_>,
        tag_name: String,
        property: String,
        element_ns: Option<String>,
    ) -> Option<String> {
        let ns = element_ns.unwrap_or_default();
        property_type(&tag_name, &property, &ns).map(|k| k.name().to_owned())
    }
    fn default_policy<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Policy>> {
        this.default.get(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn property_types() {
        assert_eq!(property_type("DIV", "innerHTML", ""), Some(Kind::Html));
        assert_eq!(property_type("svg", "outerHTML", SVG_NS), Some(Kind::Html));
        assert_eq!(property_type("SCRIPT", "src", ""), Some(Kind::ScriptUrl));
        assert_eq!(property_type("script", "src", SVG_NS), None);
        assert_eq!(property_type("script", "href", SVG_NS), Some(Kind::ScriptUrl));
        assert_eq!(property_type("script", "href", ""), None);
        assert_eq!(property_type("object", "codebase", ""), None);
        assert_eq!(property_type("iframe", "srcdoc", HTML_NS), Some(Kind::Html));
        assert_eq!(property_type("div", "src", ""), None);
    }
}
