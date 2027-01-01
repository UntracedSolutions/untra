//! Мелкие члены, которые вызывают живые страницы: флаги `Document` (`prerendering`,
//! `wasDiscarded`, `webkitHidden`, `designMode`, `fullscreen*`, `xml*`), `contentEditable` и
//! `isContentEditable` (`HTMLElement`), `navigator.scheduling`.
//! Каждый — перенос функции Blink (имена файлов — в комментариях к функциям).

use crate::Dom;
use crate::node::{self, Node};
use crate::window::Window;
use untra_bindings::SchedulingMethods;
use untra_js::{Error, Gc, Scope, Trace, Wrappable, WrapperSlot};

/// Состояние документа, которого нет у остальных узлов (`NodeRare::doc_state`).
#[derive(Default)]
pub(crate) struct DocState {
    /// Blink `Document::design_mode_`.
    design_mode: bool,
    /// Blink `Document::xml_standalone_`: `kStandalone`.
    standalone: bool,
    /// Blink `Document::xml_encoding_` (из объявления XML; у HTML-документа пусто).
    encoding: Option<String>,
    /// У HTML-документа `xmlVersion` — `null` (`ClearXMLVersion`), пока `xmlVersion` не записан.
    version_set: bool,
    /// Blink `kLoadListenerAtCapturePhaseOrAtStyleElement`: у узла документа или его окна был
    /// слушатель `load` на захват; не снимается.
    captured_load: bool,
}

fn doc_state<'s, R>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, f: impl FnOnce(&mut DocState) -> R) -> Option<R> {
    let rare = doc.rare(cx)?;
    Some(rare.doc_state.with(cx, f))
}

/// Blink `Document::AddListenerType(kLoadListenerAtCapturePhaseOrAtStyleElement)`, часть про захват.
/// Часть про сам `style` не хранится: его слушатели смотрят при рассылке ([`load_captured`]).
pub(crate) fn note_captured_load<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) {
    doc.ensure_rare(cx).doc_state.with(cx, |s| s.captured_load = true);
}

/// Признак [`note_captured_load`] документа `doc`.
pub(crate) fn load_captured<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> bool {
    doc_state(cx, doc, |s| s.captured_load).unwrap_or(false)
}

/// Blink `Document::InDesignMode` документа `doc`.
pub(crate) fn design_mode<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> bool {
    doc_state(cx, doc, |s| s.design_mode).unwrap_or(false)
}

/// `core/dom/document.cc:7859` `Document::designMode`.
pub(crate) fn design_mode_name<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> String {
    if design_mode(cx, doc) { "on" } else { "off" }.into()
}

/// `core/dom/document.cc:7863` `Document::setDesignMode`: значения без учёта регистра ASCII,
/// остальные не меняют режим.
pub(crate) fn set_design_mode<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, value: &str) {
    let new = if value.eq_ignore_ascii_case("on") {
        true
    } else if value.eq_ignore_ascii_case("off") {
        false
    } else {
        return;
    };
    doc.ensure_rare(cx).doc_state.with(cx, |s| s.design_mode = new);
}

/// Объявление XML разобрано (`XMLDocumentParser::XMLDocumentParserScope::StartDocument`):
/// версия — только `1.0`, кодировка и `standalone` — как объявлены.
pub(crate) fn set_xml_declaration<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, encoding: Option<String>, standalone: Option<bool>) {
    doc.ensure_rare(cx).doc_state.with(cx, |s| {
        if let Some(v) = standalone {
            s.standalone = v;
        }
        if encoding.is_some() {
            s.encoding = encoding;
        }
    });
}

/// `document.xmlEncoding`.
pub(crate) fn xml_encoding<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<String> {
    doc_state(cx, doc, |s| s.encoding.clone()).flatten()
}

/// `document.xmlVersion`: `null` у HTML-документа, иначе `1.0` (`SupportsXMLVersion`).
pub(crate) fn xml_version<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<String> {
    let set = doc_state(cx, doc, |s| s.version_set).unwrap_or(false);
    (doc.doc_type() != node::DocType::Html || set).then(|| "1.0".to_string())
}

/// `core/dom/document.cc:1980` `Document::setXMLVersion`.
pub(crate) fn set_xml_version<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, version: Option<String>) -> Result<(), Error> {
    let version = version.unwrap_or_default();
    if version != "1.0" {
        return Err(node::dom_err(
            "NotSupportedError",
            format!("This document does not support the XML version '{version}'."),
        ));
    }
    doc.ensure_rare(cx).doc_state.with(cx, |s| s.version_set = true);
    Ok(())
}

/// `document.xmlStandalone`.
pub(crate) fn xml_standalone<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> bool {
    doc_state(cx, doc, |s| s.standalone).unwrap_or(false)
}

pub(crate) fn set_xml_standalone<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>, value: bool) {
    doc.ensure_rare(cx).doc_state.with(cx, |s| s.standalone = value);
}

/// `core/fullscreen/fullscreen.cc:1272` `Fullscreen::FullscreenEnabled`: документ с
/// браузинг-контекстом, которому политика разрешений даёт `fullscreen`; полноэкранный режим
/// поддержан (настройка `GetFullscreenSupported` у окна настольного Chrome — всегда).
pub(crate) fn fullscreen_enabled<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> bool {
    match node::window_of(cx, doc) {
        Some(w) => crate::permissions_policy::feature_enabled(cx, &w, "fullscreen"),
        None => false,
    }
}

/// `core/html/html_element.cc:1190` `HTMLElement::contentEditableNormalized`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Editable {
    Inherit,
    True,
    False,
    PlaintextOnly,
}

fn normalized<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Editable {
    match el.attribute(cx, "contenteditable").map(|v| v.to_ascii_lowercase()).as_deref() {
        None => Editable::Inherit,
        Some("" | "true") => Editable::True,
        Some("false") => Editable::False,
        Some("plaintext-only") => Editable::PlaintextOnly,
        Some(_) => Editable::Inherit,
    }
}

/// `HTMLElement::contentEditable`.
pub(crate) fn content_editable<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> String {
    match normalized(cx, el) {
        Editable::Inherit => "inherit",
        Editable::True => "true",
        Editable::False => "false",
        Editable::PlaintextOnly => "plaintext-only",
    }
    .into()
}

/// `HTMLElement::setContentEditable` (`html_element.cc:1222`): `Err` — текст `SyntaxError`.
pub(crate) fn set_content_editable<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, value: &str) -> Result<(), Error> {
    let lower = value.to_ascii_lowercase();
    match lower.as_str() {
        "true" | "false" | "plaintext-only" => {
            crate::element::set_attr_value(cx, el, node::plain_name("contenteditable"), lower);
        }
        "inherit" => {
            if let Some(i) = crate::element::find_by_ns(cx, el, None, "contenteditable") {
                crate::element::remove_attr_quiet(cx, el, i);
            }
        }
        _ => {
            return Err(node::dom_err(
                "SyntaxError",
                format!("The value provided ('{value}') is not one of 'true', 'false', 'plaintext-only', or 'inherit'."),
            ));
        }
    }
    Ok(())
}

/// `core/html/html_element.cc:196` `IsEditableOrEditingHost` (для `isContentEditable`,
/// `isContentEditableForBinding`): по атрибутам и `designMode`, без стиля.
pub(crate) fn is_editable_or_editing_host<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> bool {
    let html = n.is_html_element_any_ns();
    if html {
        let ce = normalized(cx, n);
        if matches!(ce, Editable::True | Editable::PlaintextOnly) {
            return true;
        }
        if crate::shadow::including_root(cx, n).is_document() && node::doc_of(cx, n).is_some_and(|d| design_mode(cx, d)) {
            return true;
        }
        if ce == Editable::False {
            return false;
        }
    }
    let Some(parent) = n.parent(cx) else { return false };
    if !is_editable_or_editing_host(cx, parent) {
        return false;
    }
    if html {
        return true;
    }
    if n.is_element() {
        return n.qual_name().is_some_and(|q| {
            (q.ns == html5ever::ns!(svg) && &*q.local == "svg") || (q.ns == html5ever::ns!(mathml) && &*q.local == "math")
        });
    }
    parent.is_html_element_any_ns()
}

/// `navigator.scheduling` (`core/frame/scheduling.cc`).
#[derive(Trace)]
pub struct Scheduling {
    wrapper: WrapperSlot,
    window: untra_js::Member<Window>,
}

impl Scheduling {
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>, window: Option<Gc<'s, Window>>) -> Gc<'s, Scheduling> {
        let s = Gc::new(cx, Scheduling { wrapper: WrapperSlot::new(), window: untra_js::Member::empty() });
        s.window.set(cx, window);
        s
    }
}

impl Wrappable for Scheduling {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "Scheduling"
    }
}

impl SchedulingMethods<Dom> for Scheduling {
    /// `Scheduling::isInputPending`: окна нет — `false`; ввод, ожидающий в очереди главного
    /// потока (`GetPendingUserInputInfo`), у страницы Untra не накапливается — события ввода
    /// доставляются синхронно вызовом извне, а не из очереди между задачами скрипта.
    fn is_input_pending<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>, _options: untra_bindings::IsInputPendingOptions) -> bool {
        false
    }
}
