//! Пространство имён `CSS` (CSSOM §6.6, Blink `DOMWindowCSS`): `escape`, `supports` и фабрики
//! чисел Typed OM (`CSSUnitValues`).

use crate::Dom;
use crate::node::{self, Quirks};
use crate::typed_om::StyleValue;
use untra_bindings::{CSSMethods, PropertyDefinition};
use untra_css::{self as css, Unit};
use untra_js::{Fallible, Gc, Scope, Trace, Wrappable, WrapperSlot};

/// Тип пространства имён `CSS` для `DomTypes`: экземпляров нет, операции — без получателя.
#[derive(Trace)]
pub struct CssNamespace {
    wrapper: WrapperSlot,
}

impl Wrappable for CssNamespace {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "CSS"
    }
}

/// Признаки платформы окна текущего контекста (профиль; без окна — хост).
pub(crate) fn enabled<'s>(cx: &mut Scope<'s, '_>) -> impl Fn(&str) -> bool + use<> {
    let platform = node::current_window(cx)
        .and_then(|w| w.profile().map(|p| crate::style::platform_of(p)))
        .unwrap_or_else(untra_bindings::Platform::host);
    move |name: &str| untra_bindings::runtime_enabled(name, platform)
}

/// Blink `css_unit_values.h`: фабрики `CSS.px()` и прочих единиц.
macro_rules! unit_factories {
    ($($name:ident: $unit:expr,)*) => {
        $(
            fn $name<'s>(cx: &mut Scope<'s, '_>, value: f64) -> Gc<'s, StyleValue> {
                StyleValue::unit(cx, value, $unit)
            }
        )*
    };
}

impl CSSMethods<Dom> for CssNamespace {
    unit_factories! {
        number: Unit::Number,
        percent: Unit::Percent,
        em: Unit::Length("em"),
        rem: Unit::Length("rem"),
        ex: Unit::Length("ex"),
        rex: Unit::Length("rex"),
        ch: Unit::Length("ch"),
        rch: Unit::Length("rch"),
        ic: Unit::Length("ic"),
        ric: Unit::Length("ric"),
        lh: Unit::Length("lh"),
        rlh: Unit::Length("rlh"),
        cap: Unit::Length("cap"),
        rcap: Unit::Length("rcap"),
        vw: Unit::Length("vw"),
        vh: Unit::Length("vh"),
        vi: Unit::Length("vi"),
        vb: Unit::Length("vb"),
        vmin: Unit::Length("vmin"),
        vmax: Unit::Length("vmax"),
        svw: Unit::Length("svw"),
        svh: Unit::Length("svh"),
        svi: Unit::Length("svi"),
        svb: Unit::Length("svb"),
        svmin: Unit::Length("svmin"),
        svmax: Unit::Length("svmax"),
        lvw: Unit::Length("lvw"),
        lvh: Unit::Length("lvh"),
        lvi: Unit::Length("lvi"),
        lvb: Unit::Length("lvb"),
        lvmin: Unit::Length("lvmin"),
        lvmax: Unit::Length("lvmax"),
        dvw: Unit::Length("dvw"),
        dvh: Unit::Length("dvh"),
        dvi: Unit::Length("dvi"),
        dvb: Unit::Length("dvb"),
        dvmin: Unit::Length("dvmin"),
        dvmax: Unit::Length("dvmax"),
        cqw: Unit::Length("cqw"),
        cqh: Unit::Length("cqh"),
        cqi: Unit::Length("cqi"),
        cqb: Unit::Length("cqb"),
        cqmin: Unit::Length("cqmin"),
        cqmax: Unit::Length("cqmax"),
        cm: Unit::Length("cm"),
        mm: Unit::Length("mm"),
        in_: Unit::Length("in"),
        pt: Unit::Length("pt"),
        pc: Unit::Length("pc"),
        px: Unit::Length("px"),
        q: Unit::Length("q"),
        deg: Unit::Angle("deg"),
        grad: Unit::Angle("grad"),
        rad: Unit::Angle("rad"),
        turn: Unit::Angle("turn"),
        s: Unit::Time("s"),
        ms: Unit::Time("ms"),
        hz: Unit::Frequency("hz"),
        k_hz: Unit::Frequency("khz"),
        dpi: Unit::Resolution("dpi"),
        dpcm: Unit::Resolution("dpcm"),
        dppx: Unit::Resolution("dppx"),
        x: Unit::Resolution("x"),
        fr: Unit::Flex,
    }

    /// Blink `DOMWindowCSS::supports(property, value)`: разбор в стандартном режиме.
    fn supports<'s>(cx: &mut Scope<'s, '_>, property: String, value: String) -> bool {
        let enabled = enabled(cx);
        let ctx = css::Context { enabled: &enabled, ua_sheet: false, quirks: false };
        css::supports_property(&property, &value, &ctx)
    }

    /// Blink `DOMWindowCSS::supports(conditionText)`: `CSSParser::ParseSupportsCondition`
    /// (режим стандартный и в документе с quirks).
    fn supports_2<'s>(cx: &mut Scope<'s, '_>, condition_text: String) -> bool {
        let enabled = enabled(cx);
        let ctx = css::Context { enabled: &enabled, ua_sheet: false, quirks: false };
        css::supports_condition(&condition_text, &ctx)
    }

    /// Blink `PropertyRegistration::registerProperty`. Разбор — в режиме `ElementSheet` документа,
    /// `url()` начального значения — от его базового адреса.
    fn register_property<'s>(cx: &mut Scope<'s, '_>, definition: PropertyDefinition) -> Fallible<()> {
        let syntax_err = |msg: &str| Err(node::dom_err("SyntaxError", msg));
        let PropertyDefinition { inherits, initial_value, name, syntax } = definition;
        if !css::is_valid_variable_name(&name) {
            return syntax_err("Custom property names must start with '--'.");
        }
        let Some(window) = node::current_window(cx) else { return Ok(()) };
        let doc = window.document(cx);
        if crate::style::is_registered(cx, doc, &name) {
            return Err(node::dom_err("InvalidModificationError", "The name provided has already been registered."));
        }
        let Some(syntax) = css::Syntax::parse(&syntax) else {
            return syntax_err("The syntax provided is not a valid custom property syntax.");
        };
        let initial = match initial_value {
            Some(text) => {
                let enabled = enabled(cx);
                let quirks = doc.quirks(cx) == Quirks::Full;
                let ctx = css::Context { enabled: &enabled, ua_sheet: false, quirks };
                let Some(value) = syntax.parse_value(&text, false, &ctx) else {
                    return syntax_err("The initial value provided does not parse for the given syntax.");
                };
                if !value.is_computationally_independent(&ctx) {
                    return syntax_err("The initial value provided is not computationally independent.");
                }
                Some(value)
            }
            None if !syntax.is_universal() => {
                return syntax_err("An initial value must be provided if the syntax is not '*'");
            }
            None => None,
        };
        let registration = untra_style::Registration { syntax, inherits, initial };
        crate::style::register_property(cx, doc, name, registration);
        Ok(())
    }

    /// Blink `DOMWindowCSS::escape` → `SerializeIdentifier`.
    fn escape<'s>(_cx: &mut Scope<'s, '_>, ident: String) -> String {
        let mut out = String::with_capacity(ident.len());
        css::serialize_identifier(&ident, &mut out);
        out
    }
}
