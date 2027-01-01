//! HTML «event handler content attributes» (HTML § 8.1.8.1; Blink `HTMLElement::ParseAttribute`,
//! `HTMLBodyElement`/`HTMLFrameSetElement`/`SVGSVGElement::ParseAttribute`,
//! `JSEventHandlerForContentAttribute`): атрибут `on…` элемента HTML, SVG и MathML задаёт
//! обработчик события элемента, а у `body`, `frameset` и внешнего `svg` часть из них —
//! обработчики окна. Текст хранится сырым и компилируется при первом чтении или вызове.

use crate::events::{self, RawHandler, Target};
use crate::node::{self, Node};
use crate::window::Window;
use html5ever::{QualName, ns};
use untra_js::{Gc, JsObject, Scope, SourceOrigin};

/// Атрибуты-обработчики элементов (Blink `HTMLElement::AttributeNameToEventNameMap`).
const ELEMENT: &[&str] = &[
    "onabort", "onanimationcancel", "onanimationend", "onanimationiteration", "onanimationstart", "onauxclick",
    "onbeforecopy", "onbeforecut", "onbeforefilter", "onbeforeinput", "onbeforepaste", "onbeforetoggle",
    "onblur", "oncancel", "oncanplay", "oncanplaythrough", "onchange", "onclick", "onclose", "oncommand",
    "oncontentvisibilityautostatechange", "oncontextlost", "oncontextmenu", "oncontextrestored", "oncopy",
    "oncuechange", "oncut", "ondblclick", "ondrag", "ondragend", "ondragenter", "ondragleave", "ondragover",
    "ondragstart", "ondrop", "ondurationchange", "onemptied", "onended", "onerror", "onfocus", "onfocusin",
    "onfocusout", "onformdata", "ongotpointercapture", "oninput", "oninstallresult", "oninvalid", "onkeydown",
    "onkeypress", "onkeyup", "onload", "onloadeddata", "onloadedmetadata", "onloadstart",
    "onlostpointercapture", "onmousedown", "onmouseenter", "onmouseleave", "onmousemove", "onmouseout",
    "onmouseover", "onmouseup", "onmousewheel", "onpaste", "onpause", "onplay", "onplaying",
    "onpointercancel", "onpointerdown", "onpointerenter", "onpointerleave", "onpointermove", "onpointerout",
    "onpointerover", "onpointerrawupdate", "onpointerup", "onprogress", "onpromptaction", "onpromptdismiss",
    "onratechange", "onreset", "onresize", "onscroll", "onscrollend", "onseeked", "onseeking",
    "onsecuritypolicyviolation", "onselect", "onselectionchange", "onselectstart", "onslotchange",
    "onscrollsnapchange", "onscrollsnapchanging", "onstalled", "onstream", "onsubmit", "onsuspend",
    "ontimeupdate", "ontoggle", "ontouchcancel", "ontouchend", "ontouchmove", "ontouchstart",
    "ontransitionend", "onvalidationstatuschange", "onvolumechange", "onwaiting", "onwebkitanimationend",
    "onwebkitanimationiteration", "onwebkitanimationstart", "onwebkitfullscreenchange",
    "onwebkitfullscreenerror", "onwebkittransitionend", "onwheel", "onlocation",
];

/// Обработчики окна у `body` (Blink `HTMLBodyElement::ParseAttribute`; `onorientationchange`
/// и `ontimezonechange` на настольной платформе выключены).
const BODY_WINDOW: &[&str] = &[
    "onafterprint", "onbeforeprint", "onload", "onbeforeunload", "onunload", "onpagehide", "onpageshow",
    "onpopstate", "onblur", "onerror", "onfocus", "onhashchange", "onmessage", "onmessageerror", "onresize",
    "onscroll", "onstorage", "ononline", "onoffline", "onlanguagechange",
];

/// Обработчики окна у `frameset` (Blink `HTMLFrameSetElement::ParseAttribute`).
const FRAMESET_WINDOW: &[&str] = &[
    "onafterprint", "onbeforeprint", "onload", "onbeforeunload", "onunload", "onpagehide", "onpageshow",
    "onblur", "onerror", "onfocus", "onfocusin", "onfocusout", "onhashchange", "onmessage", "onresize",
    "onscroll", "onstorage", "ononline", "onoffline", "onpopstate", "onlanguagechange",
];

/// Чей обработчик задаёт атрибут.
#[derive(Clone, Copy)]
enum Owner {
    Element,
    Window,
    Document,
}

fn find(table: &[&'static str], local: &str) -> Option<&'static str> {
    table.iter().copied().find(|n| *n == local)
}

/// Имя обработчика и его владелец для атрибута `local` элемента `el`.
fn route<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, local: &str) -> Option<(&'static str, Owner)> {
    let q = el.qual_name()?;
    if q.ns != ns!(html) && q.ns != ns!(svg) && q.ns != ns!(mathml) {
        return None;
    }
    if el.is_html_element("body") {
        if let Some(n) = find(BODY_WINDOW, local) {
            return Some((n, Owner::Window));
        }
        if local == "onselectionchange" {
            return Some(("onselectionchange", Owner::Document));
        }
    } else if el.is_html_element("frameset") {
        if let Some(n) = find(FRAMESET_WINDOW, local) {
            return Some((n, Owner::Window));
        }
    } else if q.ns == ns!(svg) && &*q.local == "svg" {
        // Blink `SVGSVGElement::ParseAttribute`: `unload`/`resize`/`scroll` — только у внешнего
        // `svg`; `abort` и `error` — окна всегда.
        let outer = matches!(local, "onunload" | "onresize" | "onscroll") && nearest_viewport(cx, el).is_none();
        if outer || matches!(local, "onabort" | "onerror") {
            return find(ELEMENT, local).or(find(BODY_WINDOW, local)).map(|n| (n, Owner::Window));
        }
    }
    find(ELEMENT, local).map(|n| (n, Owner::Element))
}

/// SVG `nearestViewportElement`: ближайший предок `svg`, `symbol`, `foreignObject`, `image`.
fn nearest_viewport<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let mut cur = el.parent(cx);
    while let Some(p) = cur {
        if p.qual_name()
            .is_some_and(|q| q.ns == ns!(svg) && matches!(&*q.local, "svg" | "symbol" | "foreignObject" | "image"))
        {
            return Some(p);
        }
        cur = p.parent(cx);
    }
    None
}

/// Атрибут `name` элемента `el` записан или снят (HTML «attribute change steps» атрибутов
/// `on…`; Blink `ParseAttribute`). `line` — строка (с 1) разборщика документа элемента у
/// элемента от разборщика (см. [`raw`]).
pub(crate) fn attr_changed<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, name: &QualName, line: Option<u32>) {
    crate::link_colors::attr_changed(cx, el, name);
    crate::range_input::attr_changed(cx, el, name);
    if name.ns != ns!() || !name.local.starts_with("on") {
        return;
    }
    let Some((handler, owner)) = route(cx, el, &name.local) else { return };
    let Some(doc) = node::doc_of(cx, el) else { return };
    let raw = match el.attribute(cx, &name.local) {
        Some(body) => {
            // Blink `JSEventHandlerForContentAttribute::Create`: без контекста исполнения
            // документа или при выключенных скриптах обработчика нет (атрибут снимает прежний).
            node::execution_window(cx, doc)
                .filter(|w| crate::frames::about_to_execute_script(cx, *w))
                .map(|w| raw(cx, w, doc, body, line))
        }
        None => None,
    };
    match owner {
        Owner::Element => set(cx, el, handler, raw),
        Owner::Document => set(cx, doc, handler, raw),
        // Blink `Document::SetWindowAttributeEventListener`: окна документа нет — ничего.
        Owner::Window => {
            let Some(w) = node::window_of(cx, doc) else { return };
            // Blink `AddEventListenerInternal`: `unload` — только при включённой возможности
            // политики (ADR 036 п. 3); прежнего обработчика тогда нет.
            if handler == "onunload" && raw.is_some() && !crate::permissions_policy::unload_enabled(cx, &w) {
                return;
            }
            let list = Target::Window(w).listeners(cx);
            events::set_raw_handler(cx, &list, handler, raw);
        }
    }
}

/// Все атрибуты нового элемента (разборщик, `cloneNode`): Blink `ParserSetAttributes`/
/// `CloneAttributesFrom` вызывают `AttributeChanged` для каждого.
pub(crate) fn element_created<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, line: Option<u32>) {
    let names: Vec<QualName> = el.with_attrs(cx, |a| a.iter().map(|x| x.name.clone()).collect());
    for n in &names {
        attr_changed(cx, el, n, line);
    }
    crate::frames::sandbox_attr_set(cx, el);
    crate::subresources::element_created(cx, el);
}

/// Сырой обработчик: URL — документа окна контекста исполнения (Blink `context->Url()`),
/// строка — с 0 (`ScriptController::EventHandlerPosition`: позиция активного разборщика
/// документа окна, без разборщика — `TextPosition::MinimumPosition`, 0). Строка разборщика
/// элемента `line` — его, только когда документ элемента `doc` и есть документ окна; разборщик
/// другого документа (фрагмент, `DOMParser`) позиции не даёт.
fn raw<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, doc: Gc<'s, Node>, body: String, line: Option<u32>) -> RawHandler {
    let wdoc = w.document(cx);
    let line = line.filter(|_| Gc::ptr_eq(doc, wdoc)).or_else(|| crate::parser::current_line(cx, wdoc));
    RawHandler { body, url: w.kurl(cx).as_str().to_owned(), line: line.map_or(0, |l| l.saturating_sub(1)) }
}

fn set<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, handler: &'static str, raw: Option<RawHandler>) {
    let rare = match raw {
        Some(_) => n.ensure_rare(cx),
        None => match n.rare(cx) {
            Some(r) => r,
            None => return,
        },
    };
    events::set_raw_handler(cx, &rare.listeners, handler, raw);
}

/// Blink `JSEventHandlerForContentAttribute::GetCompiledHandler`: функция из текста
/// обработчика `name` цели `target`, скомпилированная в контексте окна документа цели (Blink
/// `ToV8Context(execution_context_of_event_target)` и `v8::Context::Scope`), а не в текущем.
/// `None` — значение `null`: у документа нет окна, контекст окна снят, синтаксическая ошибка
/// (сообщена в контексте окна).
pub(crate) fn compile<'s>(
    cx: &mut Scope<'s, '_>,
    target: Target<'s>,
    name: &str,
    body: &str,
    url: &str,
    line: u32,
) -> Option<JsObject<'s>> {
    let (doc, element) = match target {
        Target::Node(n) if n.is_document() => (n, None),
        Target::Node(n) => (node::doc_of(cx, n)?, Some(n)),
        Target::Window(w) => (w.document(cx), None),
        _ => return None,
    };
    // Blink `Document::AllowInlineEventHandler`: нужен `domWindow` документа.
    let window = node::window_of(cx, doc)?;
    let realm = untra_js::to_js(cx, window);
    untra_js::with_context_of(cx, realm, |cx| {
        let svg = element.is_some_and(|e| e.qual_name().is_some_and(|q| q.ns == ns!(svg)));
        let event = if svg { "evt" } else { "event" };
        // `OnErrorEventHandler` — только обработчик `onerror` окна (из `body`, `frameset`, `svg`).
        let params: &[&str] = if name == "onerror" && matches!(target, Target::Window(_)) {
            &[event, "source", "lineno", "colno", "error"]
        } else {
            &[event]
        };
        let mut scopes = Vec::new();
        if let Some(el) = element {
            scopes.push(untra_js::to_js(cx, doc));
            if let Some(form) = form_owner(cx, el) {
                scopes.push(untra_js::to_js(cx, form));
            }
            scopes.push(untra_js::to_js(cx, el));
        }
        let origin = SourceOrigin { url, line, column: 0 };
        match untra_js::compile_function(cx, name, body, params, &scopes, origin) {
            Ok(f) => Some(JsObject::from(f)),
            Err(c) => {
                // Blink: `TryCatch` с `SetVerbose(true)` — ошибка сообщается, значение `null`.
                if !c.value().is_undefined() {
                    untra_js::event_loop::report_caught(cx, c);
                }
                None
            }
        }
    })
    .flatten()
}

/// Blink `HTMLElement::formOwner`: у элементов формы — владелец формы, у `img` — ближайшая
/// форма-предок (`HTMLImageElement::ResetFormOwner`), у прочих — нет.
fn form_owner<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    if crate::forms::listed(el) || crate::custom_elements::is_face(cx, el) {
        return crate::forms::form_owner(cx, el);
    }
    if !el.is_html_element("img") {
        return None;
    }
    let mut cur = el.parent(cx);
    while let Some(p) = cur {
        if p.is_html_element("form") {
            return Some(p);
        }
        cur = p.parent(cx);
    }
    None
}
