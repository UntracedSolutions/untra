//! `HTMLElement`: атрибуты, которые в IDL Blink не `[Reflect]` (HTML Standard «global
//! attributes»): правила перечислений, значений по умолчанию и наследования.
//! Отражённые (`title`, `lang`, `inert`, `accessKey`, …) даёт генератор (ADR 026).

use crate::Dom;
use crate::element::set_attr_value;
use crate::events;
use crate::node::{self, Node, plain_name};
use html5ever::ns;
use untra_bindings::{
    AttachInternalsOptions, BooleanOrStringOrUnrestrictedDouble, BooleanOrTogglePopoverOptions, HTMLElementMethods, ShowPopoverOptions,
};
use untra_js::{Fallible, Gc, JsObject, Scope};

fn attr<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, name: &str) -> Option<String> {
    n.attribute(cx, name)
}

fn set<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, name: &str, v: &str) {
    set_attr_value(cx, n, plain_name(name), v.to_string());
}

fn remove<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>, name: &str) {
    if let Some(i) = crate::element::find_by_ns(cx, n, None, name) {
        crate::element::remove_attr_quiet(cx, n, i);
    }
}

/// HTML «rules for parsing integers»: `None` — ошибка или выход за `i32`.
pub(crate) fn parse_int(s: &str) -> Option<i32> {
    let t = s.trim_start_matches(['\t', '\n', '\x0c', '\r', ' ']);
    let (neg, rest) = match t.as_bytes().first()? {
        b'-' => (true, &t[1..]),
        b'+' => (false, &t[1..]),
        _ => (false, t),
    };
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    if digits.is_empty() {
        return None;
    }
    let v: i64 = digits.parse().ok()?;
    i32::try_from(if neg { -v } else { v }).ok()
}

/// HTML «disabled» элемента управления формы (как Blink `IsDisabledFormControl`):
/// `button`, `input`, `select`, `textarea`, `fieldset`, `output` — свой атрибут
/// `disabled` или предок `fieldset[disabled]` вне его первого `legend`; `optgroup` — свой
/// атрибут; `option` — свой или родителя-`optgroup`.
pub(crate) fn is_disabled_form_control<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    let Some(q) = el.qual_name() else { return false };
    if q.ns != ns!(html) {
        return false;
    }
    let has = |cx: &mut Scope<'s, '_>, n: Gc<'s, Node>| n.attribute(cx, "disabled").is_some();
    match &*q.local {
        "optgroup" => has(cx, el),
        "option" => has(cx, el) || el.parent(cx).is_some_and(|p| p.is_html_element("optgroup") && has(cx, p)),
        "button" | "input" | "select" | "textarea" | "fieldset" | "output" => {
            if has(cx, el) && !el.is_html_element("output") {
                return true;
            }
            in_disabled_fieldset(cx, el)
        }
        _ if crate::custom_elements::is_face(cx, el) => has(cx, el) || in_disabled_fieldset(cx, el),
        _ => false,
    }
}

/// Предок `fieldset[disabled]` вне его первого `legend`.
fn in_disabled_fieldset<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    let has = |cx: &mut Scope<'s, '_>, n: Gc<'s, Node>| n.attribute(cx, "disabled").is_some();
    let mut child = el;
    let mut cur = el.parent(cx);
    while let Some(p) = cur {
        if p.is_html_element("fieldset") && has(cx, p) {
            let first_legend = first_child_legend(cx, p);
            if !first_legend.is_some_and(|l| Gc::ptr_eq(l, child)) {
                return true;
            }
        }
        child = p;
        cur = p.parent(cx);
    }
    false
}

fn first_child_legend<'s>(cx: &mut Scope<'s, '_>, fieldset: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    let mut c = fieldset.first_child(cx);
    while let Some(n) = c {
        if n.is_html_element("legend") {
            return Some(n);
        }
        c = n.next_sibling(cx);
    }
    None
}

impl HTMLElementMethods<Dom> for Node {
    fn attach_internals<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        _options: Option<AttachInternalsOptions>,
    ) -> Fallible<Gc<'s, crate::internals::ElementInternals>> {
        crate::custom_elements::attach_internals(cx, this)
    }

    /// CSSOM View §7 (Blink `HTMLElement::unclosedOffsetParent`, `LayoutObject::OffsetParent(base)`):
    /// предки из областей дерева, скрытых от элемента, пропускаются (`style::offset_parent`).
    fn offset_parent<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        crate::style::offset_parent(cx, this)
    }
    /// Blink `HTMLElement::offsetTop` (`OffsetTopOrLeft`: сумма через пропущенных предков, `Round`).
    fn offset_top<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> i32 {
        crate::style::offset_top(cx, this)
    }
    /// Blink `HTMLElement::offsetLeft`.
    fn offset_left<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> i32 {
        crate::style::offset_left(cx, this)
    }
    /// Blink `HTMLElement::offsetWidth`: рамка, округление.
    fn offset_width<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> i32 {
        crate::style::element_layout(cx, this, |l, _, _, i| l.offset_size(i).width.round()).unwrap_or(0)
    }
    /// Blink `HTMLElement::offsetHeight`.
    fn offset_height<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> i32 {
        crate::style::element_layout(cx, this, |l, _, _, i| l.offset_size(i).height.round()).unwrap_or(0)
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
    /// HTML `showPopover(options)` (`popover.rs`).
    fn show_popover<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        options: Option<ShowPopoverOptions<'s, Dom>>,
    ) -> Fallible<()> {
        crate::popover::show_popover(cx, this, options.and_then(|o| o.source))
    }
    /// HTML `hidePopover()`.
    fn hide_popover<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Fallible<()> {
        crate::popover::hide_popover(cx, this)
    }
    /// HTML `togglePopover(options)`: логическое — `force`, словарь — `force` и `source`.
    fn toggle_popover<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        options: Option<BooleanOrTogglePopoverOptions<'s, Dom>>,
    ) -> Fallible<bool> {
        let (force, source) = match options {
            None => (None, None),
            Some(BooleanOrTogglePopoverOptions::Boolean(b)) => (Some(b), None),
            Some(BooleanOrTogglePopoverOptions::TogglePopoverOptions(o)) => (o.force, o.base.source),
        };
        crate::popover::toggle_popover(cx, this, force, source)
    }

    node::node_event_handlers!();

    fn inner_text<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        crate::inner_text::inner_text(cx, this)
    }
    fn set_inner_text<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> Fallible<()> {
        crate::inner_text::set_inner_text(cx, this, value);
        Ok(())
    }
    /// Геттер `outerText` совпадает с `innerText`.
    fn outer_text<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        crate::inner_text::inner_text(cx, this)
    }
    fn set_outer_text<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> Fallible<()> {
        crate::inner_text::set_outer_text(cx, this, value)
    }

    /// HTML «translate»: свой атрибут, иначе предок; по умолчанию «да».
    fn translate<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        let mut cur = Some(this);
        while let Some(n) = cur {
            if n.is_element() {
                match attr(cx, n, "translate").map(|v| v.to_ascii_lowercase()).as_deref() {
                    Some("" | "yes") => return true,
                    Some("no") => return false,
                    _ => {}
                }
            }
            cur = n.parent(cx);
        }
        true
    }

    fn set_translate<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: bool) {
        set(cx, this, "translate", if value { "yes" } else { "no" });
    }

    fn dir<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        match attr(cx, this, "dir").map(|v| v.to_ascii_lowercase()) {
            Some(v) if matches!(v.as_str(), "ltr" | "rtl" | "auto") => v,
            _ => String::new(),
        }
    }

    fn set_dir<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        set(cx, this, "dir", &value);
    }

    fn hidden<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<BooleanOrStringOrUnrestrictedDouble> {
        Some(match attr(cx, this, "hidden") {
            None => BooleanOrStringOrUnrestrictedDouble::Boolean(false),
            Some(v) if v.eq_ignore_ascii_case("until-found") => {
                BooleanOrStringOrUnrestrictedDouble::String("until-found".into())
            }
            Some(_) => BooleanOrStringOrUnrestrictedDouble::Boolean(true),
        })
    }

    fn set_hidden<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: Option<BooleanOrStringOrUnrestrictedDouble>) {
        use BooleanOrStringOrUnrestrictedDouble as U;
        match value {
            None | Some(U::Boolean(false)) => remove(cx, this, "hidden"),
            Some(U::Boolean(true)) => set(cx, this, "hidden", ""),
            Some(U::UnrestrictedDouble(x)) => {
                if x != 0.0 && !x.is_nan() {
                    set(cx, this, "hidden", "");
                } else {
                    remove(cx, this, "hidden");
                }
            }
            Some(U::String(s)) => {
                if s.eq_ignore_ascii_case("until-found") {
                    set(cx, this, "hidden", "until-found");
                } else if s.is_empty() {
                    remove(cx, this, "hidden");
                } else {
                    set(cx, this, "hidden", "");
                }
            }
        }
    }

    fn content_editable<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        crate::small_members::content_editable(cx, this)
    }

    fn set_content_editable<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> Fallible<()> {
        crate::small_members::set_content_editable(cx, this, &value)
    }

    fn is_content_editable<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        crate::small_members::is_editable_or_editing_host(cx, this)
    }

    fn draggable<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        match attr(cx, this, "draggable").map(|v| v.to_ascii_lowercase()).as_deref() {
            Some("true") => true,
            Some("false") => false,
            // «auto»: изображения и ссылки с `href` перетаскиваются.
            _ => this.is_html_element("img") || (this.is_html_element("a") && attr(cx, this, "href").is_some()),
        }
    }

    fn set_draggable<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: bool) {
        set(cx, this, "draggable", if value { "true" } else { "false" });
    }

    /// HTML «spellcheck»: свой атрибут `true`/`""` или `false` (без учёта регистра ASCII),
    /// иначе — ближайший предок с таким; нет — по умолчанию «да» (Chrome 157).
    fn spellcheck<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        let mut cur = Some(this);
        while let Some(n) = cur {
            if n.is_element() {
                match attr(cx, n, "spellcheck").map(|v| v.to_ascii_lowercase()).as_deref() {
                    Some("" | "true") => return true,
                    Some("false") => return false,
                    _ => {}
                }
            }
            cur = n.parent(cx);
        }
        true
    }

    /// HTML «click()»: выключенный элемент управления формы — ничего; флаг «click in
    /// progress» не даёт повторного входа; синтетический `click` (`PointerEvent`).
    fn click<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        if is_disabled_form_control(cx, this) {
            return;
        }
        let rare = this.ensure_rare(cx);
        if rare.click_in_progress.get(cx) {
            return;
        }
        rare.click_in_progress.set(cx, true);
        crate::ui_events::fire_click(cx, this, false, 0);
        rare.click_in_progress.set(cx, false);
    }

    fn set_spellcheck<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: bool) {
        set(cx, this, "spellcheck", if value { "true" } else { "false" });
    }

    fn autocapitalize<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        match attr(cx, this, "autocapitalize").map(|v| v.to_ascii_lowercase()).as_deref() {
            Some("none" | "off") => "none",
            Some("on" | "sentences") => "sentences",
            Some("words") => "words",
            Some("characters") => "characters",
            // Неизвестное непустое значение — состояние по умолчанию «sentences».
            Some(v) if !v.is_empty() => "sentences",
            _ => "",
        }
        .into()
    }

    fn set_autocapitalize<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        set(cx, this, "autocapitalize", &value);
    }

    /// HTML «tabindex»: целое из атрибута, иначе 0 у элементов, получающих фокус по
    /// умолчанию (список сверен с Chrome 157), иначе -1.
    fn tab_index<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> i32 {
        if let Some(v) = attr(cx, this, "tabindex").as_deref().and_then(parse_int) {
            return v;
        }
        let focusable = this.qual_name().is_some_and(|q| {
            q.ns == ns!(html)
                && matches!(
                    &*q.local,
                    "a" | "area" | "audio" | "video" | "button" | "frame" | "iframe" | "input" | "object"
                        | "select" | "textarea"
                )
        });
        if focusable { 0 } else { -1 }
    }

    fn set_tab_index<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: i32) {
        set(cx, this, "tabindex", &value.to_string());
    }

    fn focus<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, _options: untra_bindings::FocusOptions) {
        crate::focus::focus_as(cx, this, crate::user_state::FocusType::Script);
        // Blink `Element::UpdateSelectionOnFocus` (`kRestore`): корень правки — каретка.
        if crate::node::doc_of(cx, this).and_then(|d| crate::focus::active_element(cx, d)).is_some_and(|a| Gc::ptr_eq(a, this)) {
            crate::rich_edit::caret_on_focus(cx, this);
        }
    }

    fn blur<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        crate::focus::blur(cx, this);
    }

    fn nonce<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        if let Some(r) = this.rare(cx)
            && let Some(v) = r.nonce.get(cx) {
                return v;
            }
        attr(cx, this, "nonce").unwrap_or_default()
    }

    /// Свойство хранит значение отдельно от атрибута (Blink: `nonce` скрыт от атрибута).
    fn set_nonce<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        this.ensure_rare(cx).nonce.set(cx, Some(value));
    }
}

/// HTML «Window-reflecting body element event handler set» и `WindowEventHandlers` у
/// `body` и `frameset`: обработчик — окна, чей документ — документ элемента (Chrome 157:
/// `body.onfocus === window.onfocus`); окна нет — `null`, запись — ничего.
macro_rules! window_reflecting_handlers {
    ($($i:ident),*) => {$(
        impl untra_bindings::$i<Dom> for Node {
            fn event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str) -> Option<JsObject<'s>> {
                let w = node_window(cx, this)?;
                <crate::Window as untra_bindings::WindowMethods<Dom>>::event_handler(w, cx, name)
            }
            fn set_event_handler<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, name: &'static str, value: Option<JsObject<'s>>) {
                if let Some(w) = node_window(cx, this) {
                    <crate::Window as untra_bindings::WindowMethods<Dom>>::set_event_handler(w, cx, name, value);
                }
            }
        }
    )*};
}

fn node_window<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Node>) -> Option<Gc<'s, crate::Window>> {
    let doc = Node::owner_document(n, cx)?;
    node::window_of(cx, doc)
}

window_reflecting_handlers!(HTMLBodyElementMethods, HTMLFrameSetElementMethods);

impl untra_bindings::HTMLAnchorElementMethods<Dom> for Node {
    crate::hyperlink::hyperlink_methods!();
    fn rel_list<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::DomTokenList> {
        crate::DomTokenList::rel(cx, this)
    }

    /// `text` — `textContent` (Blink `ImplementedAs=textContent`).
    fn text<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        <Node as untra_bindings::NodeMethods<Dom>>::text_content(this, cx).unwrap_or_default()
    }
    fn set_text<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        let _ = <Node as untra_bindings::NodeMethods<Dom>>::set_text_content(this, cx, Some(value));
    }
}

impl untra_bindings::HTMLLinkElementMethods<Dom> for Node {
    fn rel_list<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::DomTokenList> {
        crate::DomTokenList::rel(cx, this)
    }
    fn sizes<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::DomTokenList> {
        crate::DomTokenList::sizes(cx, this)
    }
    fn blocking<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::DomTokenList> {
        crate::DomTokenList::blocking(cx, this)
    }
    fn sheet<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, crate::cssom_sheets::CssStyleSheet>> {
        crate::cssom_sheets::sheet_of(cx, this)
    }
}

impl untra_bindings::HTMLAreaElementMethods<Dom> for Node {
    crate::hyperlink::hyperlink_methods!();
    fn rel_list<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::DomTokenList> {
        crate::DomTokenList::rel(cx, this)
    }
}

impl untra_bindings::HTMLTemplateElementMethods<Dom> for Node {
    fn content<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, Node> {
        crate::template::content(cx, this)
    }
}

impl untra_bindings::HTMLScriptElementMethods<Dom> for Node {
    fn blocking<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::DomTokenList> {
        crate::DomTokenList::blocking(cx, this)
    }
    /// HTML: `src` отражает атрибут как URL (у Blink — вручную, ради Trusted Types):
    /// нет атрибута — `""`, ошибка разбора — значение как есть.
    fn src<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        let Some(v) = attr(cx, this, "src") else { return String::new() };
        <Node as untra_bindings::ContentAttributes>::resolve_url(this, cx, &v).unwrap_or(v)
    }
    fn set_src<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> untra_js::Fallible<()> {
        set(cx, this, "src", &value);
        Ok(())
    }
    /// HTML `async`: атрибут или «force async» (Blink `IsAsync`… `FastHasAttribute(async)
    /// || IsForceAsync()`).
    fn async_<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        attr(cx, this, "async").is_some() || crate::script::force_async(cx, this)
    }
    /// Blink `setAsync`: `SetBooleanAttribute`, затем `HandleAsyncAttribute` — снять «force
    /// async» и тогда, когда атрибут не менялся (`false` без атрибута).
    fn set_async<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: bool) {
        if value {
            set(cx, this, "async", "");
        } else {
            remove(cx, this, "async");
        }
        crate::script::attr_changed(cx, this, &node::plain_name("async"));
    }
    /// Blink `HTMLScriptElement::text` — «child text content».
    fn text<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        node::child_text_content(cx, this)
    }
    /// Blink `setText` (Trusted Types без политики — значение как есть) → `setTextContent`.
    fn set_text<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> Fallible<()> {
        <Node as untra_bindings::NodeMethods<Dom>>::set_text_content(this, cx, Some(value))
    }
    /// Blink `scriptTextContentForBinding` — `Node.textContent`.
    fn text_content<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<String> {
        <Node as untra_bindings::NodeMethods<Dom>>::text_content(this, cx)
    }
    fn set_text_content<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: Option<String>) -> Fallible<()> {
        <Node as untra_bindings::NodeMethods<Dom>>::set_text_content(this, cx, value)
    }
    /// Blink `scriptInnerTextForBinding` — `HTMLElement.innerText`.
    fn inner_text<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        crate::inner_text::inner_text(cx, this)
    }
    fn set_inner_text<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> Fallible<()> {
        crate::inner_text::set_inner_text(cx, this, value);
        Ok(())
    }
}

/// Новый HTML-элемент в документе текущего окна (фабрики `Image`, `Audio`).
fn factory_element<'s>(cx: &mut Scope<'s, '_>, local: &str) -> Gc<'s, Node> {
    let el = Node::new_element(cx, crate::document::html_qual(local), Vec::new());
    let doc = crate::document::current_document(cx);
    el.set_owner(cx, doc);
    el
}

impl untra_bindings::HTMLImageElementMethods<Dom> for Node {
    fn factory_image<'s>(
        cx: &mut Scope<'s, '_>,
        width: Option<u32>,
        height: Option<u32>,
    ) -> untra_js::Fallible<Gc<'s, Node>> {
        let el = factory_element(cx, "img");
        if let Some(w) = width {
            set(cx, el, "width", &w.to_string());
        }
        if let Some(h) = height {
            set(cx, el, "height", &h.to_string());
        }
        Ok(el)
    }

    /// Blink `HTMLImageElement::width`: размер блока содержимого раскладки; без бокса — атрибут
    /// (целое без знака), иначе собственная ширина изображения при плотности 1.
    fn width<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        content_box(cx, this).map_or_else(|| attr_or_natural(cx, this, "width").0, |b| b.0)
    }

    fn set_width<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: u32) {
        crate::forms::set_unsigned_attr(cx, this, "width", value);
    }

    /// Blink `HTMLImageElement::height`.
    fn height<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        content_box(cx, this).map_or_else(|| attr_or_natural(cx, this, "height").1, |b| b.1)
    }

    fn set_height<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: u32) {
        crate::forms::set_unsigned_attr(cx, this, "height", value);
    }

    /// Blink `naturalWidth`: `DensityCorrectedIntrinsicDimensions`, нет изображения — 0.
    fn natural_width<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        crate::image_size::natural_dimensions(cx, this, None).map_or(0, |d| d.0)
    }

    fn natural_height<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        crate::image_size::natural_dimensions(cx, this, None).map_or(0, |d| d.1)
    }

    /// Blink `ImageLoader::ImageComplete`.
    fn complete<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        crate::image_size::image_complete(cx, this)
    }

    /// Blink `HTMLImageElement::currentSrc`.
    fn current_src<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        crate::subresources::current_src(cx, this)
    }

    /// Blink `HTMLImageElement::x`: левый край рамки в координатах документа без преобразований,
    /// целая часть (`LayoutUnit::ToInt`); без бокса — 0.
    fn x<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> i32 {
        crate::style::element_layout(cx, this, |l, _, _, i| l.border_box(i).map_or(0, |r| r.offset.left.to_int())).unwrap_or(0)
    }

    fn y<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> i32 {
        crate::style::element_layout(cx, this, |l, _, _, i| l.border_box(i).map_or(0, |r| r.offset.top.to_int())).unwrap_or(0)
    }

    fn decode<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> untra_js::Fallible<untra_js::JsPromise<'s>> {
        crate::subresources::decode(cx, this)
    }
}

/// Блок содержимого бокса `img` (Blink `LayoutBoxWidth`/`LayoutBoxHeight`: `PhysicalContentBoxRect`,
/// округление); `None` — у элемента нет бокса.
fn content_box<'s>(cx: &mut Scope<'s, '_>, img: Gc<'s, Node>) -> Option<(u32, u32)> {
    crate::style::element_layout(cx, img, |l, _, scroll, i| {
        let b = l.box_model(scroll, i)?;
        let w = b.border_box.size.width - b.border.left - b.border.right - b.padding.left - b.padding.right;
        let h = b.border_box.size.height - b.border.top - b.border.bottom - b.padding.top - b.padding.bottom;
        Some((w.round().max(0) as u32, h.round().max(0) as u32))
    })
    .flatten()
}

/// Без бокса (Blink `width()`/`height()`): целое без знака из атрибута, иначе собственные
/// размеры изображения при плотности 1 (`DensityCorrectedNaturalSize(1)`).
fn attr_or_natural<'s>(cx: &mut Scope<'s, '_>, img: Gc<'s, Node>, name: &str) -> (u32, u32) {
    if let Some(v) = img.attribute(cx, name).and_then(|v| crate::forms::non_negative_int(&v)) {
        return (v, v);
    }
    crate::image_size::natural_dimensions(cx, img, Some(1.0)).unwrap_or((0, 0))
}

impl untra_bindings::HTMLAudioElementMethods<Dom> for Node {
    fn factory_audio<'s>(cx: &mut Scope<'s, '_>, src: Option<String>) -> untra_js::Fallible<Gc<'s, Node>> {
        let el = factory_element(cx, "audio");
        set(cx, el, "preload", "auto");
        if let Some(src) = src {
            set(cx, el, "src", &src);
        }
        Ok(el)
    }
}

/// `HTMLBaseElement.href` (Blink `HTMLBaseElement::href`/`setHref`): геттер — атрибут относительно
/// запасного базового URL документа (не `<base>`, который этот элемент и задаёт), запрос в
/// UTF-8 как у Blink; нет атрибута — URL документа; не разобрался — атрибут без пробелов HTML по краям.
impl untra_bindings::HTMLBaseElementMethods<Dom> for Node {
    fn href<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        let doc = crate::node::doc_of(cx, this);
        let Some(raw) = this.attribute(cx, "href") else {
            return match doc {
                Some(d) => <Node as untra_bindings::DocumentMethods<Dom>>::url(d, cx),
                None => crate::node::ABOUT_BLANK.to_owned(),
            };
        };
        let raw = raw.trim_matches(|c: char| matches!(c, ' ' | '\t' | '\n' | '\x0C' | '\r'));
        let Some(doc) = doc else { return raw.to_owned() };
        let fallback = crate::node::fallback_base_url(cx, doc);
        // Blink (html_base_element.cc:81-85): при валидной кодировке документа (всегда) —
        // `KURL(base, s)` без кодировки, то есть запрос в UTF-8.
        let url = untra_url::Url::join(&fallback, raw);
        if url.is_valid() { url.as_str().to_owned() } else { raw.to_owned() }
    }
    fn set_href<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        crate::element::set_attr_value(cx, this, crate::node::plain_name("href"), value);
    }
}

/// Интерфейсы HTML-элементов без своих реализованных членов (ADR 028): отражённые
/// атрибуты — генератор, остальное — заглушки.
macro_rules! no_members {
    ($($i:ident),* $(,)?) => { $(impl untra_bindings::$i<Dom> for Node {})* };
}
no_members!(
    XMLDocumentMethods,
    HTMLBRElementMethods,
    HTMLCameraElementMethods,
    HTMLCredentialElementMethods,
    HTMLDListElementMethods,
    HTMLDataElementMethods,
    HTMLDataListElementMethods,
    HTMLDetailsElementMethods,
    HTMLDirectoryElementMethods,
    HTMLDivElementMethods,
    HTMLEmbedElementMethods,
    HTMLFencedFrameElementMethods,
    HTMLFontElementMethods,
    HTMLFrameElementMethods,
    HTMLGeolocationElementMethods,
    HTMLHRElementMethods,
    HTMLHeadElementMethods,
    HTMLHeadingElementMethods,
    HTMLHtmlElementMethods,
    HTMLInstallElementMethods,
    HTMLLIElementMethods,
    HTMLLoginElementMethods,
    HTMLMapElementMethods,
    HTMLMarqueeElementMethods,
    HTMLMenuBarElementMethods,
    HTMLMenuElementMethods,
    HTMLMenuItemElementMethods,
    HTMLMenuListElementMethods,
    HTMLMetaElementMethods,
    HTMLMicrophoneElementMethods,
    HTMLModElementMethods,
    HTMLOListElementMethods,
    HTMLOptGroupElementMethods,
    HTMLParagraphElementMethods,
    HTMLParamElementMethods,
    HTMLPersistentWidgetElementMethods,
    HTMLPictureElementMethods,
    HTMLPreElementMethods,
    HTMLQuoteElementMethods,
    HTMLSelectedContentElementMethods,
    HTMLSourceElementMethods,
    HTMLSpanElementMethods,
    HTMLSubMenuElementMethods,
    HTMLTableCaptionElementMethods,
    HTMLTableColElementMethods,
    HTMLTimeElementMethods,
    HTMLUListElementMethods,
    HTMLUnknownElementMethods,
    HTMLUserMediaElementMethods,
);
impl untra_bindings::HTMLTitleElementMethods<Dom> for Node {
    /// Blink `HTMLTitleElement::text`: только дети-`Text`.
    fn text<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        crate::node::child_text_content(cx, this)
    }
    fn set_text<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) {
        crate::tree::replace_all_with_text(cx, this, value);
    }
}
impl untra_bindings::SVGScriptElementMethods<Dom> for Node {}
impl untra_bindings::SVGAElementMethods<Dom> for Node {
    fn rel_list<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::DomTokenList> {
        crate::DomTokenList::rel(cx, this)
    }
}

/// `iframe` (ADR 036): окно и документ его кадра.
impl untra_bindings::HTMLIFrameElementMethods<Dom> for Node {
    fn content_window<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, crate::Window>> {
        crate::frames::content_window(cx, this)
    }
    fn content_document<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Node>> {
        crate::frames::content_document(cx, this)
    }
    fn sandbox<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::DomTokenList> {
        crate::DomTokenList::sandbox(cx, this)
    }
    fn feature_policy<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, crate::FeaturePolicy> {
        crate::FeaturePolicy::get(cx, this)
    }
}
