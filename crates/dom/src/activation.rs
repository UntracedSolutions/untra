//! HTML «activation behavior» после `click` (DOM «dispatch», шаги 11–12) в порядке Blink 157
//! (`EventDispatcher::DispatchEventPostProcess` при `CleanUpActivationBehavior`): цель
//! активации — первый элемент пути с поведением активации (у всплывающего события); после
//! неотменённого события — её часть «до `DOMActivate`» (фиксация `checkbox`/`radio`, переход
//! по ссылке), затем по пути всплытия обработчики по умолчанию (`DOMActivate` у цели, `label`)
//! и поведение активации каждого элемента с ним, пока `click` не обработан (Blink: элемент,
//! который ничего не сделал, например `<button type=button>`, не останавливает предка `a`).

use crate::events::{Event, EventKind, Target, UiData};
use crate::forms::{self, Saved};
use crate::node::{Node, doc_of, window_of};
use untra_js::{Gc, Scope};

/// Blink `HasActivationBehavior`: `input` (любой), `button`, `summary`, `a`/`area` со ссылкой
/// (`href`), `label` с элементом управления.
pub(crate) fn has_activation<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    if el.is_html_element("input") || el.is_html_element("button") || el.is_html_element("summary") {
        return true;
    }
    if el.is_html_element("a") || el.is_html_element("area") {
        return el.attribute(cx, "href").is_some();
    }
    el.is_html_element("label") && forms::label_control(cx, el).is_some()
}

/// Шаги после рассылки `click` (путь события ещё на месте). `target` — исходная цель (узел),
/// `activation` и `saved` — цель активации и что запомнила её предварительная активация.
pub(crate) fn after_click<'s>(
    cx: &mut Scope<'s, '_>,
    event: Gc<'s, Event>,
    target: Option<Gc<'s, Node>>,
    activation: Option<Gc<'s, Node>>,
    saved: Option<Saved<'s>>,
) {
    if event.canceled(cx) {
        if let (Some(a), Some(s)) = (activation, saved) {
            forms::canceled_activation(cx, a, s);
        }
        return;
    }
    // Blink: обработчики могли изменить, у кого есть поведение активации, — цель ищется
    // заново, если предварительной активации не было.
    let activation = if saved.is_some() { activation } else { find(cx, event) };
    let ui = event.ui(cx);
    let trusted = <Event as untra_bindings::EventMethods<crate::Dom>>::is_trusted(event, cx);
    let mut handled = false;
    if let Some(a) = activation {
        handled = before_dom_activate(cx, a, saved.as_ref(), &ui, trusted);
    }
    if handled {
        return;
    }
    let Some(target) = target else { return };
    let bubbles = event.bubbles(cx);
    let mut i = 0;
    while let Some(node) = event.path_node(cx, i) {
        if i > 0 && !bubbles {
            break;
        }
        i += 1;
        handled = default_handler(cx, node, target, event);
        if !handled {
            handled = if activation.is_some_and(|a| Gc::ptr_eq(a, node)) {
                run(cx, node, target)
            } else if has_activation(cx, node) {
                before_dom_activate(cx, node, None, &ui, trusted) || run(cx, node, target)
            } else {
                false
            };
        }
        if handled {
            break;
        }
    }
}

/// DOM «activation target» по пути события: цель или (у всплывающего) первый предок с
/// поведением активации.
pub(crate) fn find<'s>(cx: &mut Scope<'s, '_>, event: Gc<'s, Event>) -> Option<Gc<'s, Node>> {
    let bubbles = event.bubbles(cx);
    let mut i = 0;
    while let Some(n) = event.path_node(cx, i) {
        if has_activation(cx, n) {
            return Some(n);
        }
        if !bubbles {
            break;
        }
        i += 1;
    }
    None
}

/// Часть поведения активации до `DOMActivate` (Blink `RunActivationBehaviorBeforeDOMActivate`):
/// фиксация отмеченности `checkbox`/`radio` (`input`, `change`) и переход по ссылке `a`/`area`
/// (Blink `IsLinkClick`: левая или средняя кнопка; окно — по кнопке и модификаторам,
/// `NavigationPolicyFromEvent` со сверкой с текущим вводом; `trusted` — событие доверенное).
/// Возврат — `click` обработан.
fn before_dom_activate<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, saved: Option<&Saved<'s>>, ui: &UiData, trusted: bool) -> bool {
    if el.is_html_element("input") {
        let Some(s) = saved else { return false };
        forms::commit_activation(cx, el, s);
        return true;
    }
    if (el.is_html_element("a") || el.is_html_element("area")) && el.attribute(cx, "href").is_some() && matches!(ui.button, 0 | 1) {
        let policy = crate::top_navigation::policy_from_event(ui.button, ui.mods, crate::top_navigation::current_input());
        crate::hyperlink::follow(cx, el, policy, trusted);
        return true;
    }
    false
}

/// Blink `HTMLAnchorElementBase::DefaultEventHandler` для неотменённого доверенного `auxclick`
/// (`IsLinkClick`: средняя кнопка): ближайшая ссылка `a`/`area` пути от `target` — переход.
pub(crate) fn aux_link_click<'s>(cx: &mut Scope<'s, '_>, target: Gc<'s, Node>, button: i16, mods: u16) {
    let mut cur = Some(target);
    while let Some(el) = cur {
        if (el.is_html_element("a") || el.is_html_element("area")) && el.attribute(cx, "href").is_some() {
            let policy = crate::top_navigation::policy_from_event(button, mods, crate::top_navigation::current_input());
            crate::hyperlink::follow(cx, el, policy, true);
            return;
        }
        cur = el.parent(cx);
    }
}

/// Обработчик по умолчанию узла пути (Blink `DefaultEventHandler`): `label` щёлкает свой элемент
/// управления; у исходной цели — `DOMActivate` (отменён — `click` обработан).
fn default_handler<'s>(cx: &mut Scope<'s, '_>, node: Gc<'s, Node>, target: Gc<'s, Node>, click: Gc<'s, Event>) -> bool {
    let mut handled = node.is_html_element("label") && forms::label_activation(cx, node, Some(target), click);
    if Gc::ptr_eq(node, target) && !fire_dom_activate(cx, node, click) {
        handled = true;
    }
    handled
}

/// Blink `Node::DispatchDOMActivateEvent`: `UIEvent` `DOMActivate`, отменяемое, `bubbles` и
/// `composed` — как у `click`, `detail` — его, `view` — окно документа. Возврат — не отменено.
fn fire_dom_activate<'s>(cx: &mut Scope<'s, '_>, node: Gc<'s, Node>, click: Gc<'s, Event>) -> bool {
    let init = untra_bindings::EventInit { bubbles: click.bubbles(cx), cancelable: true, composed: click.composed(cx) };
    let e = Event::new(cx, EventKind::Ui, "DOMActivate".into(), &init, false);
    let detail = click.ui(cx).detail;
    e.set_ui(cx, UiData { detail, ..UiData::default() });
    let view = doc_of(cx, node).and_then(|d| window_of(cx, d));
    e.set_view(cx, view);
    crate::events::dispatch(cx, Target::Node(node), e, None)
}

/// Поведение активации после `DOMActivate` (Blink `RunActivationBehavior`). Возврат — `click`
/// обработан.
fn run<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, target: Gc<'s, Node>) -> bool {
    if el.is_html_element("button") {
        return match crate::html_dialog::button_activation(cx, el) {
            crate::html_dialog::Activation::Form => true,
            crate::html_dialog::Activation::Done => false,
            crate::html_dialog::Activation::Continue => {
                crate::popover::trigger(cx, el, target);
                false
            }
        };
    }
    if el.is_html_element("input") {
        if forms::button_activation(cx, el) || crate::file_list::activate(cx, el) {
            return true;
        }
        crate::popover::trigger(cx, el, target);
        return false;
    }
    if el.is_html_element("summary") && is_main_summary(cx, el) && !is_clickable_control(cx, el, target) {
        let details = el.parent(cx).expect("у главного summary есть details");
        if details.attribute(cx, "open").is_some() {
            <Node as untra_bindings::ContentAttributes>::remove_content_attribute(details, cx, "open");
        } else {
            crate::element::set_attr_value(cx, details, crate::node::plain_name("open"), String::new());
        }
        return true;
    }
    false
}

/// Blink `HTMLSummaryElement::IsMainSummary`: первый дочерний `summary` родителя `details`.
fn is_main_summary<'s>(cx: &mut Scope<'s, '_>, summary: Gc<'s, Node>) -> bool {
    let Some(details) = summary.parent(cx).filter(|p| p.is_html_element("details")) else { return false };
    let mut cur = details.first_child(cx);
    while let Some(c) = cur {
        if c.is_html_element("summary") {
            return Gc::ptr_eq(c, summary);
        }
        cur = c.next_sibling(cx);
    }
    false
}

/// Blink `Element::IsClickableControl`: цель — элемент управления формы, либо между ней и `this`
/// (не включая) есть элемент с поведением активации, `embed` или `label`.
fn is_clickable_control<'s>(cx: &mut Scope<'s, '_>, this: Gc<'s, Node>, target: Gc<'s, Node>) -> bool {
    if !target.is_element() {
        return false;
    }
    const CONTROLS: [&str; 6] = ["button", "fieldset", "input", "output", "select", "textarea"];
    if CONTROLS.iter().any(|t| target.is_html_element(t)) {
        return true;
    }
    let mut cur = Some(target);
    while let Some(n) = cur {
        if Gc::ptr_eq(n, this) {
            break;
        }
        if has_activation(cx, n) || n.is_html_element("embed") || n.is_html_element("label") {
            return true;
        }
        cur = n.parent(cx);
    }
    false
}

/// HTML «cannot navigate»: документ элемента не полностью активен (нет окна), либо элемент — не
/// `a` и не подключён.
pub(crate) fn cannot_navigate<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    let active = doc_of(cx, el).and_then(|d| window_of(cx, d)).is_some();
    !active || (!el.is_html_element("a") && !crate::shadow::is_connected(cx, el))
}
