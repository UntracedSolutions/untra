//! Выбор вариантов `<select>` по ссылке снимка (инструмент MCP `select_option`): проверки и
//! поиск вариантов — как Playwright `locator.selectOption` (`InjectedScript.selectOptions`),
//! сам выбор — сырым вводом пользователя (ADR 015, ADR 016), как его делает человек: события
//! доверенные, их порождает поведение `select` по умолчанию в `untra-dom`.
//!
//! - Выпадающий список: щелчок открывает его (страница видит только `mousedown`/`mouseup`/
//!   `click`), клавиши уходят открытому списку, страница их не видит: стрелки
//!   вниз/вверх до цели, Enter подтверждает выбор: `input` и `change` — один раз, если выбор сменился, затем `click`.
//! - Список (`size` > 1 или `multiple`): щелчки по вариантам, в `multiple` второй и далее — с
//!   Control.

use untra_bindings::{
    DOMRectReadOnlyMethods, DocumentMethods, ElementMethods, HTMLCollectionMethods, HTMLLabelElementMethods, HTMLOptionElementMethods,
    HTMLElementMethods, HTMLInputElementMethods, HTMLSelectElementMethods,
};
use untra_dom::{Dom, Node};
use untra_input::{Actor, Button, ClickKind};
use untra_js::{Gc, Scope};
use untra_js_core::glue;

use crate::{InputOutcome, Page};

/// Ошибки — тексты Playwright (`selectOption`: проверки состояния и `selectOptions`).
const NOT_VISIBLE: &str = "element is not visible";
const NOT_ENABLED: &str = "element is not enabled";
const NOT_SELECT: &str = "Element is not a <select> element";
const OPTION_DISABLED: &str = "option being selected is not enabled";
const NOT_FOUND: &str = "did not find some options";

/// Цель выбора, найденная в документе.
struct Plan {
    /// Ссылка снимка на `select`.
    select: u32,
    /// Выпадающий список (Blink `UsesMenuList`: без `multiple` — `size` ≤ 1, с ним — `size` = 1).
    menu_list: bool,
    /// Номера найденных вариантов в `select.options` и ссылки на них.
    chosen: Vec<(i32, u32)>,
}

impl Page {
    /// Выбор в `<select>` ссылки `ref_id` из [`Page::snapshot_refs`] вариантов, у которых
    /// `value` или `label` равны одному из `values` (Playwright `valueOrLabel`). Перед выбором
    /// элемент ссылки должен быть виден, а цель (ссылка или `control` объемлющего `label`) —
    /// не `:disabled`. Без `multiple` выбирается первый подходящий вариант в порядке документа,
    /// с `multiple` — каждый подходящий, и каждое значение должно найтись. Найденный вариант
    /// `:disabled` или ненайденное значение — ошибка без ввода. Затем выбор вводом `actor`
    /// (см. описание модуля); `input` и `change` — от `select` при смене выбора. Не достигнутый
    /// вводом выбор — ошибка. Возврат — как у ввода: запрошенную обработчиками навигацию
    /// доводит вызывающий.
    pub fn select_option(&mut self, actor: &mut Actor, ref_id: u32, values: &[String]) -> Result<InputOutcome, String> {
        let before = self.document_url();
        let plan = self.with_refs(|cx, refs, doc| {
            let node = refs.node(cx, doc, ref_id).ok_or_else(|| format!("node {ref_id} is not in the document"))?;
            let (select, chosen) = find(cx, node, values)?;
            let menu_list = untra_dom::select_uses_menu_list(cx, select);
            if menu_list && chosen.len() > 1 {
                return Err("drop-down with multiple: input can select only one option".into());
            }
            let options = <Node as HTMLSelectElementMethods<Dom>>::options(select, cx);
            let mut found = Vec::new();
            for i in chosen {
                let o = <untra_dom::HtmlCollection as HTMLCollectionMethods<Dom>>::item(options, cx, i).ok_or(NOT_FOUND)?;
                found.push((i32::try_from(i).map_err(|_| NOT_FOUND)?, refs.id_of(cx, o)));
            }
            let chosen = found;
            Ok::<_, String>(Plan { select: refs.id_of(cx, select), menu_list, chosen })
        })?;
        if plan.menu_list {
            let (target, _) = plan.chosen[0];
            self.click(actor, plan.select, Button::Left, ClickKind::Single)?;
            if self.popup_selection(plan.select)?.is_none() {
                return Err(format!("node {ref_id}: the drop-down did not open"));
            }
            if let Err(e) = self.arrows_to(actor, plan.select, target) {
                // Список не остаётся открытым: Escape, как у пользователя.
                self.press_key(actor, "Escape")?;
                return Err(e);
            }
            self.press_key(actor, "Enter")?;
            if self.selected_index(plan.select)? != target {
                return Err(format!("node {ref_id}: input did not reach the requested selection"));
            }
        } else {
            for (k, (_, option)) in plan.chosen.iter().enumerate() {
                if k == 0 {
                    self.click(actor, *option, Button::Left, ClickKind::Single)?;
                } else {
                    self.click_with_modifier(actor, *option, "Control")?;
                }
            }
            let want: Vec<i32> = plan.chosen.iter().map(|c| c.0).collect();
            if self.selected_indices(plan.select)? != want {
                return Err(format!("node {ref_id}: input did not reach the requested selection"));
            }
        }
        let url = self.document_url();
        Ok(InputOutcome { navigated: self.leaves() || url != before, url })
    }

    /// Стрелки вниз/вверх в открытом выпадающем списке до варианта `target` (не больше числа
    /// вариантов нажатий).
    fn arrows_to(&mut self, actor: &mut Actor, select: u32, target: i32) -> Result<(), String> {
        let mut at = self.open_selection(select)?;
        let steps = self.option_count(select)?;
        for _ in 0..=steps {
            if at == target {
                return Ok(());
            }
            self.press_key(actor, if at < target { "ArrowDown" } else { "ArrowUp" })?;
            let now = self.open_selection(select)?;
            if now == at {
                break;
            }
            at = now;
        }
        Err(format!("node {select}: arrow keys did not reach option {target}"))
    }

    /// Выбранный вариант открытого выпадающего списка (как его видит пользователь).
    fn popup_selection(&mut self, select: u32) -> Result<Option<i32>, String> {
        self.with_select(select, untra_dom::select_popup_selection)
    }

    fn open_selection(&mut self, select: u32) -> Result<i32, String> {
        self.popup_selection(select)?.ok_or_else(|| format!("node {select}: the drop-down closed"))
    }

    fn selected_index(&mut self, select: u32) -> Result<i32, String> {
        self.with_select(select, |cx, s| <Node as HTMLSelectElementMethods<Dom>>::selected_index(s, cx))
    }

    fn option_count(&mut self, select: u32) -> Result<u32, String> {
        self.with_select(select, |cx, s| <Node as HTMLSelectElementMethods<Dom>>::length(s, cx))
    }

    /// Номера выбранных вариантов `select.options` по порядку.
    fn selected_indices(&mut self, select: u32) -> Result<Vec<i32>, String> {
        self.with_select(select, |cx, s| {
            let options = <Node as HTMLSelectElementMethods<Dom>>::options(s, cx);
            let n = <untra_dom::HtmlCollection as HTMLCollectionMethods<Dom>>::length(options, cx);
            (0..n)
                .filter(|&i| {
                    <untra_dom::HtmlCollection as HTMLCollectionMethods<Dom>>::item(options, cx, i)
                        .is_some_and(|o| <Node as HTMLOptionElementMethods<Dom>>::selected(o, cx))
                })
                .filter_map(|i| i32::try_from(i).ok())
                .collect()
        })
    }

    /// Поле ссылки `ref_id` принимает текст ([`Page::fill`]): проверка до ввода — щелчок по чужому элементу
    /// уже действие (кнопка отправит форму, флажок переключится).
    pub(crate) fn check_fillable(&mut self, ref_id: u32) -> Result<(), String> {
        self.with_refs(|cx, refs, doc| {
            let node = refs.node(cx, doc, ref_id).ok_or_else(|| format!("node {ref_id} is not in the document"))?;
            not_fillable(cx, node).map_or(Ok(()), |why| Err(format!("node {ref_id} {why}")))
        })
    }

    fn with_select<R>(&mut self, select: u32, f: impl for<'s> FnOnce(&mut Scope<'s, '_>, Gc<'s, Node>) -> R) -> Result<R, String> {
        self.with_refs(|cx, refs, doc| {
            let s = refs.node(cx, doc, select).ok_or_else(|| format!("node {select} is not in the document"))?;
            Ok(f(cx, s))
        })
    }

    /// Первый элемент документа по CSS-селектору (`document.querySelector`), без JS страницы: `None` — нет, иначе виден ли он
    /// (как в [`Self::select_option`]). Неверный селектор — `Err`.
    pub fn selector_visible(&mut self, selector: &str) -> Result<Option<bool>, String> {
        self.with_refs(|cx, _, doc| match <Node as DocumentMethods<Dom>>::query_selector(doc, cx, selector.to_string()) {
            Ok(found) => Ok(found.map(|el| visible(cx, el))),
            Err(untra_js::Error::Dom { message, .. }) => Err(message),
            Err(e) => Err(format!("{e:?}")),
        })
    }

    /// Счётчик изменений DOM страницы: узлы, атрибуты, текст, состояние полей. Запись прежнего значения не в счёт.
    pub fn dom_version(&self) -> u64 {
        use untra_dom::TreeBump::{Attr, Data, Detach, Form, Insert};
        [Insert, Detach, Attr, Data, Form].into_iter().map(|why| untra_dom::tree_bumps_for_testing(why, true)).sum()
    }

    fn with_refs<R>(
        &mut self,
        f: impl for<'s> FnOnce(&mut Scope<'s, '_>, &mut crate::snapshot::NodeRefs, Gc<'s, Node>) -> Result<R, String>,
    ) -> Result<R, String> {
        let mut refs = std::mem::take(&mut self.refs);
        let r = self.with_scope(|scope, window| {
            let cx = glue::cx(scope);
            let doc = window.get(cx).document(cx);
            f(cx, &mut refs, doc)
        });
        self.refs = refs;
        r
    }
}

pub(crate) fn matches<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, selectors: &str) -> bool {
    <Node as ElementMethods<Dom>>::matches(el, cx, selectors.into()).unwrap_or(false)
}

/// Playwright `isElementVisible`: вычисленная `visibility` — `visible` и непустой
/// `getBoundingClientRect()` (без бокса — пустой; это же условие `checkVisibility()`, которое
/// Playwright проверяет первым; `content-visibility` здесь не проверяется).
fn visible<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    if untra_dom::computed_style(cx, el).and_then(|s| s.value("visibility")).as_deref() != Some("visible") {
        return false;
    }
    let r = <Node as ElementMethods<Dom>>::get_bounding_client_rect(el, cx);
    <untra_dom::DomRect as DOMRectReadOnlyMethods<Dom>>::width(r, cx) > 0.0
        && <untra_dom::DomRect as DOMRectReadOnlyMethods<Dom>>::height(r, cx) > 0.0
}

/// Playwright `retarget(node, 'follow-label')`: вне полей — ближайшая кнопка или роль
/// кнопки/флажка/переключателя; не элемент управления — `control` объемлющего `label`.
pub(crate) fn retarget<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Gc<'s, Node> {
    let mut el = el;
    if !matches(cx, el, "input, textarea, select") {
        let up = <Node as ElementMethods<Dom>>::closest(el, cx, "button, [role=button], [role=checkbox], [role=radio]".into());
        if let Ok(Some(b)) = up {
            el = b;
        }
    }
    let control = "a, input, textarea, button, select, [role=link], [role=button], [role=checkbox], [role=switch], [role=radio]";
    if !matches(cx, el, control)
        && let Ok(Some(label)) = <Node as ElementMethods<Dom>>::closest(el, cx, "label".into())
        && let Some(c) = <Node as HTMLLabelElementMethods<Dom>>::control(label, cx)
    {
        el = c;
    }
    el
}

/// Почему в элемент не ввести текст; `None` — можно. Цель — как у Playwright `fill` (`retarget` через `label`; поле
/// ввода, `textarea`, правимый элемент; не `:disabled` и не `readonly`), но без типов, значение которых Playwright
/// ставит скриптом (`date`, `range`, `color`…): вставка текста пользователем их не меняет.
fn not_fillable<'s>(cx: &mut Scope<'s, '_>, node: Gc<'s, Node>) -> Option<String> {
    if !node.is_element() {
        return Some("is not an element".into());
    }
    let el = retarget(cx, node);
    let input = el.is_html_element("input");
    if input {
        let kind = <Node as HTMLInputElementMethods<Dom>>::type_(el, cx);
        if !matches!(kind.as_str(), "text" | "search" | "tel" | "url" | "email" | "password" | "number") {
            return Some(format!("is an <input type={kind}>, not a text field"));
        }
    }
    if input || el.is_html_element("textarea") {
        if matches(cx, el, ":disabled") {
            return Some("is disabled".into());
        }
        return el.attribute(cx, "readonly").map(|_| "is read-only".into());
    }
    if matches(cx, el, "[contenteditable], [contenteditable] *") && <Node as HTMLElementMethods<Dom>>::is_content_editable(el, cx) {
        return None;
    }
    let tag = <Node as ElementMethods<Dom>>::local_name(el, cx);
    Some(format!("is a <{tag}>, not a text field"))
}

/// Проверки и поиск вариантов Playwright `selectOptions`.
/// Возврат — `select` и номера найденных вариантов в `select.options`.
fn find<'s>(cx: &mut Scope<'s, '_>, node: Gc<'s, Node>, values: &[String]) -> Result<(Gc<'s, Node>, Vec<u32>), String> {
    if values.is_empty() {
        return Err("values is empty: input cannot clear the selection".into());
    }
    if !node.is_element() {
        return Err(NOT_SELECT.into());
    }
    if !visible(cx, node) {
        return Err(NOT_VISIBLE.into());
    }
    let select = retarget(cx, node);
    if matches(cx, select, ":disabled") {
        return Err(NOT_ENABLED.into());
    }
    if !select.is_html_element("select") {
        return Err(NOT_SELECT.into());
    }
    let multiple = select.attribute(cx, "multiple").is_some();
    let options = <Node as HTMLSelectElementMethods<Dom>>::options(select, cx);
    let n = <untra_dom::HtmlCollection as HTMLCollectionMethods<Dom>>::length(options, cx);
    let mut remaining: Vec<&str> = values.iter().map(String::as_str).collect();
    let mut chosen = Vec::new();
    for i in 0..n {
        let Some(o) = <untra_dom::HtmlCollection as HTMLCollectionMethods<Dom>>::item(options, cx, i) else { continue };
        let value = <Node as HTMLOptionElementMethods<Dom>>::value(o, cx);
        let label = <Node as HTMLOptionElementMethods<Dom>>::label(o, cx);
        let hit = |v: &&str| *v == value || *v == label;
        if !remaining.iter().any(hit) {
            continue;
        }
        if matches(cx, o, ":disabled") {
            return Err(OPTION_DISABLED.into());
        }
        chosen.push(i);
        if !multiple {
            remaining.clear();
            break;
        }
        remaining.retain(|v| !hit(v));
    }
    if !remaining.is_empty() {
        return Err(NOT_FOUND.into());
    }
    Ok((select, chosen))
}
