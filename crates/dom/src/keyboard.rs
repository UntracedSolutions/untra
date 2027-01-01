//! Доверенный ввод с клавиатуры (ADR 015 п. 1–2): сырое событие клавиши → цель (элемент в
//! фокусе, иначе `body`, иначе корень; Blink `EventTargetNodeForDocument`) → `keydown`,
//! `keypress`, `keyup` как Blink 157 `KeyboardEventManager::KeyEvent` → действия по умолчанию
//! (`DefaultKeyboardEventHandler`, `Editor::HandleEditingKeyboardEvent` с таблицей
//! `EditingBehavior::InterpretKeyEvent` по ОС профиля, обработчики `input`/`button`/`a`).
//! Правка текста — [`crate::text_edit`]. События создаёт движок — `isTrusted` по построению.
//! Шум и расписание — не здесь (ADR 016, крейт `input`).

use crate::{Dom, Window};
use crate::events::{self, Event, EventKind, Target, UiData};
use crate::node::{Node, window_of};
use crate::pointer::{MOD_ALT, MOD_CTRL, MOD_META, MOD_SHIFT};
use crate::rich_edit;
use crate::text_edit::{self, Move, Unit};
use untra_bindings::{DocumentMethods, EventInit};
use untra_js::{Gc, Scope};
use untra_profile::types::OsFamily;

/// Вид сырого события клавиши (CDP `Input.dispatchKeyEvent.type`, `WebInputEvent::Type`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyAction {
    /// `rawKeyDown`: только `keydown`.
    RawKeyDown,
    /// `keyDown`: `keydown`, затем (не отменён, есть `text`) `keypress`.
    KeyDown,
    /// `keyUp`: `keyup`.
    KeyUp,
    /// `char`: только `keypress`.
    Char,
}

/// Сырое событие клавиши (CDP `Input.dispatchKeyEvent`, ADR 015 п. 1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyInput {
    pub action: KeyAction,
    /// `KeyboardEvent.key` (`key`).
    pub key: String,
    /// `KeyboardEvent.code` (`code`).
    pub code: String,
    /// `keyCode` у `keydown`/`keyup` (`windowsVirtualKeyCode`).
    pub key_code: u32,
    /// Текст клавиши (`text`, до 4 единиц UTF-16); пусто — `keypress` нет.
    pub text: String,
    /// `KeyboardEvent.location` (`location`; `isKeypad` — 3).
    pub location: u32,
    /// Автоповтор (`autoRepeat`) — `KeyboardEvent.repeat`.
    pub repeat: bool,
    /// Биты `MOD_*` (`modifiers`).
    pub modifiers: u16,
    /// Команды редактирования встраивающего (`commands`, Blink
    /// `HandleCurrentKeyboardEvent`): имена без учёта регистра и без `:` в конце.
    pub commands: Vec<String>,
}

/// ОС профиля: от неё — таблица клавиш редактора и фильтр вставки символа.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Os {
    Windows,
    Linux,
}

struct Ctx<'a> {
    input: &'a KeyInput,
    os: Os,
    /// `timeStamp` текущего события клавиши (поиск по набору `select`).
    time: std::cell::Cell<f64>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Down,
    Press,
    Up,
}

/// Доставляет сырое событие клавиши `input` странице окна `window`: документу кадра в фокусе
/// ([`crate::focus::focused_window`], Blink `WebFrameWidgetImpl::FocusedWebLocalFrameInWidget`). Результат — `keydown`
/// страницей не поглощён (Blink: ответ не `kConsumed`, событие уходит браузеру,
/// `RenderWidgetHostImpl::OnKeyboardEventAck`); у прочих событий — `true`.
pub fn dispatch_key<'s>(cx: &mut Scope<'s, '_>, window: Gc<'s, Window>, input: &KeyInput) -> bool {
    // Blink `NavigationPolicyFromCurrentEvent`: клавиша `VKEY_RETURN` — как левая кнопка.
    let button = (input.key_code == 13).then_some(0);
    let _input = crate::top_navigation::InputScope::enter(crate::top_navigation::CurrentInput { button, mods: input.modifiers });
    let page = crate::submission::top(cx, window);
    let window = crate::focus::focused_window(cx, page);
    let doc = window.document(cx);
    let os = match window.profile().map(|p| p.meta.os.family) {
        Some(OsFamily::Windows) => Os::Windows,
        _ => Os::Linux,
    };
    let ctx = Ctx { input, os, time: std::cell::Cell::new(0.0) };
    // Blink `WebFrameWidgetImpl::HandleKeyEvent`: каждое событие клавиши, кроме `char`, снимает
    // подавление `keypress`; `HandleCharEvent` его забирает.
    let suppress = page.suppress_keypress().replace(false);
    // Открытый выпадающий список получает клавиатуру окна вместо страницы.
    if let Some(select) = crate::pointer::page_popup(cx, page) {
        let w = Node::owner_document(select, cx).and_then(|d| window_of(cx, d)).unwrap_or(window);
        popup_key(cx, w, select, input);
        return false;
    }
    let Some(node) = event_target(cx, doc) else { return true };
    match input.action {
        KeyAction::KeyUp => {
            fire(cx, &ctx, Phase::Up, node);
        }
        KeyAction::RawKeyDown | KeyAction::KeyDown => {
            // Blink `KeyboardEventManager::KeyEvent`: нажатие не модификатора и не Escape —
            // активация пользователя до `keydown`.
            if !crate::user_activation::is_modifier_key(&input.key) && input.key != "Escape" {
                crate::user_activation::notify(cx, window);
            }
            if input.modifiers & (MOD_CTRL | MOD_ALT | MOD_META) == 0 {
                crate::user_state::key_down(cx, window);
            }
            // `keydown` отменён или обработан по умолчанию — `keypress` нет; после такого
            // `rawKeyDown` нет и `keypress` следующего `char`.
            // Кадр в фокусе сменился — тоже обработано: новому кадру `keypress` не идёт.
            let passed = fire(cx, &ctx, Phase::Down, node);
            let handled = !passed || !Gc::ptr_eq(crate::focus::focused_window(cx, page), window);
            if input.action == KeyAction::RawKeyDown {
                page.suppress_keypress().set(handled);
                return !handled;
            }
            if handled {
                return false;
            }
            // Фокус мог смениться в обработчиках `keydown`.
            let Some(node) = event_target(cx, doc) else { return true };
            let first = input.text.encode_utf16().next().unwrap_or(0);
            if first == 0 {
                return true;
            }
            fire(cx, &ctx, Phase::Press, node);
        }
        KeyAction::Char => {
            if suppress {
                return true;
            }
            fire(cx, &ctx, Phase::Press, node);
        }
    }
    true
}

/// Клавиша при открытом выпадающем списке `select` — всплывающее окно списка
/// (Blink `WebPagePopupImpl::HandleKeyEvent`): активация пользователя кадра `select` на каждое
/// событие, `keydown`, при необработанном `keyDown` с текстом — `keypress`, `char` — `keypress`;
/// после `rawKeyDown` подавлен `keypress` следующего `char` окна (`suppress_next_keypress_event_`
/// — когда список закрылся).
fn popup_key<'s>(cx: &mut Scope<'s, '_>, window: Gc<'s, Window>, select: Gc<'s, Node>, input: &KeyInput) {
    let first = input.text.encode_utf16().next().map_or(0, u32::from);
    let origin = window.time_origin(cx);
    let time = crate::performance::now_since(cx, origin);
    let key = |down: bool| crate::select_type::Key {
        down,
        key: &input.key,
        key_code: if down { input.key_code } else { first },
        char_code: if down { 0 } else { first },
        mods: input.modifiers,
        time,
    };
    crate::user_activation::notify(cx, window);
    match input.action {
        KeyAction::KeyUp => {}
        KeyAction::RawKeyDown | KeyAction::KeyDown => {
            let handled = crate::select_type::popup_key(cx, select, &key(true));
            if input.action == KeyAction::RawKeyDown {
                crate::submission::top(cx, window).suppress_keypress().set(true);
            } else if !handled && first != 0 && crate::select_type::open_popup(cx, window.document(cx)).is_some() {
                crate::select_type::popup_key(cx, select, &key(false));
            }
        }
        KeyAction::Char => {
            crate::select_type::popup_key(cx, select, &key(false));
        }
    }
}

/// Вставка текста без клавиш (CDP `Input.insertText`, Blink `InputMethodController::CommitText`
/// без композиции) в кадр в фокусе: элемент в фокусе — правимый текстовый элемент управления; `beforeinput`
/// (`insertText`, отменяемое), затем замена выделения и `input`.
pub fn insert_text<'s>(cx: &mut Scope<'s, '_>, window: Gc<'s, Window>, text: &str) {
    let doc = crate::focus::focused_window(cx, window).document(cx);
    let Some(el) = crate::focus::active_element(cx, doc) else { return };
    if text.is_empty() {
        return;
    }
    if let Some(host) = rich_edit::focused_host(cx, el) {
        if rich_edit::has_selection(cx, host)
            && text_edit::before_input(cx, host, "insertText", Some(text.to_string()))
            && text_event(cx, el, text)
        {
            rich_edit::insert_text(cx, host, text, "insertText");
        }
        return;
    }
    if !text_edit::is_editable(cx, el) {
        return;
    }
    if !text_edit::before_input(cx, el, "insertText", Some(text.to_string())) {
        return;
    }
    // `Editor::InsertText` → `HandleTextInputEvent` без исходного события: цель — элемент в
    // фокусе (`EventTargetNodeForDocument`).
    if text_event(cx, el, text) {
        text_input(cx, el, text, 0);
    }
}

/// Blink `ExecuteSelectAll` (`EnabledSelectAll`) → `FrameSelection::SelectAll(kUser)` без
/// канонизации (`RemoveVisibleSelectionInDOMSelection` выключен): `select` в фокусе без
/// выпадающего списка (`CanSelectAll`) выбирает все `option` без `selectstart`; иначе корень
/// — внутренний редактор текстового элемента управления в фокусе (`selectstart` у хоста),
/// корень правки (у него же) или `documentElement` (`selectstart` у `body`). Отменённый `selectstart`
/// выделение не меняет; выделенный диапазон в текстовом элементе управления — `select`
/// (`NotifyTextControlOfSelectionChange` → `SelectionChanged(true)`).
fn select_all<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> bool {
    let focused = crate::focus::active_element(cx, doc);
    if let Some(select) = focused.filter(|f| f.is_html_element("select"))
        && !crate::forms::uses_menu_list(cx, select)
    {
        crate::forms::list_box_select_all(cx, select);
        return true;
    }
    let control = focused.filter(|&f| text_edit::is_text_control(cx, f));
    let host = focused.and_then(|f| rich_edit::focused_host(cx, f));
    let (root, start_target) = match (control, host) {
        (Some(c), _) => (c, Some(c)),
        (None, Some(h)) => {
            // `EnabledSelectAll`: пустой корень правки — команда выключена.
            if h.first_child(cx).is_none() {
                return false;
            }
            (h, Some(h))
        }
        (None, None) => {
            let Some(root) = crate::document::document_element(cx, doc) else { return true };
            (root, <Node as DocumentMethods<Dom>>::body(doc, cx))
        }
    };
    if let Some(t) = start_target {
        let init = EventInit { bubbles: true, cancelable: true, composed: false };
        let e = Event::new(cx, EventKind::Event, "selectstart".to_string(), &init, true);
        if !events::dispatch(cx, Target::Node(t), e, None) || !crate::node::root_of(cx, root).is_document() {
            return true;
        }
    }
    if control.is_some() {
        text_edit::select_all(cx, root);
        crate::mouse_select::user_selection_changed(cx, root);
    } else {
        rich_edit::select_all(cx, root);
    }
    true
}

/// Blink `EventHandler::HandleTextInputEvent`: `TextEvent` `textInput` (всплывает, отменяется,
/// `composed`) у `target` — цели исходного `keypress` или элемента в фокусе. Вставка — его
/// действие по умолчанию (`DefaultTextInputEventHandler`); возврат — не отменено.
pub(crate) fn text_event<'s>(cx: &mut Scope<'s, '_>, target: Gc<'s, Node>, data: &str) -> bool {
    let init = EventInit { bubbles: true, cancelable: true, composed: true };
    let e = Event::new(cx, EventKind::Text, "textInput".to_string(), &init, true);
    let view = Node::owner_document(target, cx).and_then(|d| window_of(cx, d));
    e.set_view(cx, view);
    e.set_ui(cx, UiData { data: data.to_string(), ..UiData::default() });
    // Blink `HTMLInputElement::LegacyPreActivationBehavior`: перевод строки в текстовом поле
    // (`TextFieldInputType::ShouldSubmitImplicitly`) — распространение остановлено до фазы
    // захвата: слушатели события не видят, действие по умолчанию (неявная отправка) остаётся.
    if data == "\n" && text_edit::is_text_field(cx, target) {
        <Event as untra_bindings::EventMethods<Dom>>::stop_propagation(e, cx);
    }
    events::dispatch(cx, Target::Node(target), e, None)
}

/// Blink `EventTargetNodeForDocument`.
fn event_target<'s>(cx: &mut Scope<'s, '_>, doc: Gc<'s, Node>) -> Option<Gc<'s, Node>> {
    if let Some(f) = crate::focus::active_element(cx, doc) {
        return Some(f);
    }
    let html = crate::document::document_element(cx, doc)?;
    if html.is_html_element("html") {
        let mut c = html.first_child(cx);
        while let Some(n) = c {
            if n.is_html_element("body") || n.is_html_element("frameset") {
                return Some(n);
            }
            c = n.next_sibling(cx);
        }
    }
    Some(html)
}

/// Создаёт и рассылает событие клавиши фазы `phase` на `target`, затем действия по умолчанию.
/// Возврат — не отменено и не обработано по умолчанию (Blink `DispatchEventResult::kNotCanceled`).
fn fire<'s>(cx: &mut Scope<'s, '_>, ctx: &Ctx, phase: Phase, target: Gc<'s, Node>) -> bool {
    let input = ctx.input;
    let ty = match phase {
        Phase::Down => "keydown",
        Phase::Press => "keypress",
        Phase::Up => "keyup",
    };
    let init = EventInit { bubbles: true, cancelable: true, composed: true };
    let e = Event::new(cx, EventKind::Keyboard, ty.to_string(), &init, true);
    // Blink `KeyboardEvent`: `charCode` — только у `keypress` (первая единица текста), `keyCode`
    // у `keypress` — он же.
    let char_code = if phase == Phase::Press { u32::from(input.text.encode_utf16().next().unwrap_or(0)) } else { 0 };
    let key_code = if phase == Phase::Press { char_code } else { input.key_code };
    e.set_ui(
        cx,
        UiData {
            mods: input.modifiers,
            key: input.key.clone(),
            code: input.code.clone(),
            location: input.location,
            repeat: input.repeat,
            char_code,
            key_code,
            ..UiData::default()
        },
    );
    let view = Node::owner_document(target, cx).and_then(|d| window_of(cx, d));
    e.set_view(cx, view);
    ctx.time.set(<Event as untra_bindings::EventMethods<Dom>>::time_stamp(e, cx));
    if !events::dispatch(cx, Target::Node(target), e, None) {
        return false;
    }
    if default_handlers(cx, ctx, phase, target) {
        return false;
    }
    // Blink `KeyboardEventManager::DefaultEscapeEventHandler` (keyboard_event_manager.cc:618):
    // необработанный `keydown` Escape — стеку наблюдателей закрытия окна.
    if phase == Phase::Down
        && input.key == "Escape"
        && let Some(doc) = Node::owner_document(target, cx)
    {
        crate::top_layer::escape_key(cx, doc, key_code);
    }
    true
}

/// Обработчики по умолчанию по пути от цели вверх (Blink `EventDispatcher::
/// DispatchEventPostProcess`); возврат — обработано.
fn default_handlers<'s>(cx: &mut Scope<'s, '_>, ctx: &Ctx, phase: Phase, target: Gc<'s, Node>) -> bool {
    let mut cur = Some(target);
    while let Some(n) = cur {
        if n.is_element() && element_default(cx, ctx, phase, n, Gc::ptr_eq(n, target)) {
            return true;
        }
        cur = n.parent(cx);
    }
    false
}

fn element_default<'s>(cx: &mut Scope<'s, '_>, ctx: &Ctx, phase: Phase, el: Gc<'s, Node>, is_target: bool) -> bool {
    if el.is_html_element("input") {
        return input_default(cx, ctx, phase, el, is_target);
    }
    // Blink `HTMLSelectElement::DefaultEventHandler`.
    if el.is_html_element("select") && phase != Phase::Up {
        let input = ctx.input;
        let first = input.text.encode_utf16().next().map_or(0, u32::from);
        let key = crate::select_type::Key {
            down: phase == Phase::Down,
            key: &input.key,
            key_code: if phase == Phase::Down { input.key_code } else { first },
            char_code: if phase == Phase::Down { 0 } else { first },
            mods: input.modifiers,
            time: ctx.time.get(),
        };
        if crate::select_type::key_default(cx, el, &key) {
            return true;
        }
    }
    if el.is_html_element("button")
        && let Some(handled) = keyboard_activation(cx, ctx, phase, el)
    {
        return handled;
    }
    // Blink `HTMLAnchorElementBase::DefaultEventHandler`: Enter на ссылке в фокусе (без повтора).
    if (el.is_html_element("a") || el.is_html_element("area"))
        && el.attribute(cx, "href").is_some()
        && phase == Phase::Down
        && ctx.input.key == "Enter"
        && !ctx.input.repeat
        && is_focused(cx, el)
    {
        simulated_click(cx, el, ctx.input.modifiers);
        return true;
    }
    is_target && node_default(cx, ctx, phase, el)
}

fn is_focused<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    let Some(doc) = crate::node::doc_of(cx, el) else { return false };
    crate::focus::active_element(cx, doc).is_some_and(|f| Gc::ptr_eq(f, el))
}

fn key_active<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> bool {
    let Some(doc) = crate::node::doc_of(cx, el) else { return false };
    doc.rare(cx).and_then(|r| r.key_active.get(cx)).is_some_and(|a| Gc::ptr_eq(a, el))
}

fn set_key_active<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, on: bool) {
    let Some(doc) = crate::node::doc_of(cx, el) else { return };
    doc.ensure_rare(cx).key_active.set(cx, on.then_some(el));
    crate::rendering::pseudo_state_changed(cx, doc);
}

/// Blink `HTMLElement::HandleKeyboardActivation` (`button`): `Some` — событие разобрано
/// элементом (дальше по его цепочке не идёт), внутри — обработано ли по умолчанию.
fn keyboard_activation<'s>(cx: &mut Scope<'s, '_>, ctx: &Ctx, phase: Phase, el: Gc<'s, Node>) -> Option<bool> {
    let input = ctx.input;
    match phase {
        // Без «обработано»: `keypress` рассылается.
        Phase::Down if input.key == " " => {
            set_key_active(cx, el, true);
            Some(false)
        }
        Phase::Press => match input.text.encode_utf16().next() {
            Some(0x0D) => {
                simulated_click(cx, el, input.modifiers);
                Some(true)
            }
            Some(0x20) => Some(true),
            _ => None,
        },
        Phase::Up if input.key == " " => {
            click_if_active(cx, el, input.modifiers);
            Some(true)
        }
        _ => None,
    }
}

/// Blink `InputTypeView::DispatchSimulatedClickIfActive`.
fn click_if_active<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, mods: u16) {
    if key_active(cx, el) {
        set_key_active(cx, el, false);
        simulated_click(cx, el, mods);
    }
}

/// Blink `HTMLInputElement::DefaultEventHandler` (клавиатурная часть).
fn input_default<'s>(cx: &mut Scope<'s, '_>, ctx: &Ctx, phase: Phase, el: Gc<'s, Node>, is_target: bool) -> bool {
    if crate::html_element::is_disabled_form_control(cx, el) {
        return false;
    }
    let input = ctx.input;
    let ty = crate::forms::input_type(cx, el);
    let checkable = matches!(ty, "checkbox" | "radio");
    let clickable = matches!(ty, "submit" | "reset" | "button" | "image");
    // `HandleKeydownEvent` вида типа.
    if phase == Phase::Down && input.key == " " && (checkable || clickable) {
        set_key_active(cx, el, true);
    }
    if phase == Phase::Down && ty == "radio" && crate::radio_group::arrow(cx, el, &input.key, input.modifiers) {
        return true;
    }
    if phase == Phase::Down && ty == "range" && crate::range_input::key_down(cx, el, &input.key) {
        return true;
    }
    if is_target && crate::date_edit::is_date(cx, el) {
        let press = phase == Phase::Press;
        let handled = phase != Phase::Up && crate::date_edit::key(cx, el, input, press, ctx.time.get());
        // `FieldDidChangeValueByKeyboard` — после каждого события клавиши.
        text_edit::dispatch_change(cx, el);
        if handled {
            return true;
        }
    }
    let text_field = text_edit::is_text_field(cx, el);
    // У текстовых полей правка — раньше собственной обработки `keydown`/`keypress`.
    if text_field && phase != Phase::Up && is_target && node_default(cx, ctx, phase, el) {
        return true;
    }
    let first = input.text.encode_utf16().next();
    match phase {
        Phase::Press if checkable && first == Some(0x20) => return true,
        Phase::Press if clickable && input.key == "Enter" => {
            simulated_click(cx, el, input.modifiers);
            return true;
        }
        Phase::Press if clickable && input.key == " " => return true,
        Phase::Up if input.key == " " && ty == "radio" => {
            if crate::forms::checked(cx, el) {
                set_key_active(cx, el, false);
            } else {
                click_if_active(cx, el, input.modifiers);
                return true;
            }
        }
        Phase::Up if input.key == " " && (ty == "checkbox" || clickable) => {
            click_if_active(cx, el, input.modifiers);
            return true;
        }
        _ => {}
    }
    // `InputTypeView::ShouldSubmitImplicitly`: `keypress` с `charCode` `\r`.
    if phase == Phase::Press && first == Some(0x0D) {
        implicit_submission(cx, el, input.modifiers);
        return true;
    }
    !text_field && is_target && node_default(cx, ctx, phase, el)
}

/// Неявная отправка формы из поля `el` (Blink `HTMLInputElement::DefaultEventHandler` при
/// `ShouldSubmitImplicitly`): сперва `change` при правке, затем `HTMLFormElement::SubmitImplicitly`.
pub(crate) fn implicit_submission<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, mods: u16) {
    text_edit::dispatch_change(cx, el);
    let Some(form) = crate::forms::form_owner(cx, el) else { return };
    let trigger = text_edit::is_text_field(cx, el);
    let mut button = None;
    let mut blocked = false;
    let mut fields = 0;
    crate::forms::each_listed(cx, form, |cx, n| {
        if crate::forms::is_submit_button(cx, n) {
            if !crate::html_element::is_disabled_form_control(cx, n) {
                button = Some(n);
                return false;
            }
            if trigger {
                blocked = true;
                return false;
            }
        } else if text_edit::is_text_field(cx, n) {
            fields += 1;
        }
        true
    });
    if let Some(b) = button {
        simulated_click(cx, b, mods);
    } else if !blocked && trigger && fields == 1 {
        crate::forms::prepare_submission(cx, form, None);
    }
}

/// Blink `EventDispatcher::DispatchSimulatedClick` из клавиатуры: только доверенный `click`
/// (`PointerEvent`, `pointerId` −1, без координат), модификаторы исходного события.
pub(crate) fn simulated_click<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, mods: u16) {
    if crate::html_element::is_disabled_form_control(cx, el) {
        return;
    }
    let rare = el.ensure_rare(cx);
    if rare.click_in_progress.get(cx) {
        return;
    }
    rare.click_in_progress.set(cx, true);
    crate::ui_events::fire_click(cx, el, true, mods);
    rare.click_in_progress.set(cx, false);
}

/// Blink `Node::DefaultEventHandler` → `KeyboardEventManager::DefaultKeyboardEventHandler`.
fn node_default<'s>(cx: &mut Scope<'s, '_>, ctx: &Ctx, phase: Phase, target: Gc<'s, Node>) -> bool {
    match phase {
        Phase::Down => {
            if editor_key(cx, ctx, phase, target) {
                return true;
            }
            if ctx.input.key == "Tab" {
                return tab(cx, ctx, target);
            }
            false
        }
        Phase::Press => editor_key(cx, ctx, phase, target),
        Phase::Up => false,
    }
}

/// Blink `KeyboardEventManager::DefaultTabEventHandler`.
fn tab<'s>(cx: &mut Scope<'s, '_>, ctx: &Ctx, target: Gc<'s, Node>) -> bool {
    let m = ctx.input.modifiers;
    if m & (MOD_CTRL | MOD_META | MOD_ALT) != 0 {
        return false;
    }
    let forward = m & MOD_SHIFT == 0;
    if crate::date_edit::tab(cx, target, forward) {
        return true;
    }
    let Some(doc) = crate::node::doc_of(cx, target) else { return false };
    crate::focus::advance(cx, doc, forward);
    if !forward && let Some(el) = crate::focus::active_element(cx, doc) {
        crate::date_edit::enter_backward(cx, el);
    }
    true
}

/// Blink `Editor::HandleKeyboardEvent`: команды встраивающего, затем
/// `HandleEditingKeyboardEvent`; возврат — обработано.
fn editor_key<'s>(cx: &mut Scope<'s, '_>, ctx: &Ctx, phase: Phase, target: Gc<'s, Node>) -> bool {
    let input = ctx.input;
    // `RenderFrameImpl::HandleCurrentKeyboardEvent`: до первой неисполненной команды.
    let mut executed = false;
    for c in &input.commands {
        if !execute(cx, ctx, target, c.trim_end_matches(':')) {
            break;
        }
        executed = true;
    }
    if executed {
        return true;
    }
    let name = interpret(ctx, phase);
    if phase == Phase::Down {
        if name.is_empty() || is_text_insertion(name) {
            return false;
        }
        return execute(cx, ctx, target, name);
    }
    if !name.is_empty() && execute(cx, ctx, target, name) {
        return true;
    }
    if !should_insert_character(ctx) {
        return false;
    }
    let Some(doc) = crate::node::doc_of(cx, target) else { return false };
    let Some(focused) = crate::focus::active_element(cx, doc) else { return false };
    if let Some(host) = rich_edit::focused_host(cx, focused) {
        if !rich_edit::has_selection(cx, host) {
            return false;
        }
        if text_edit::before_input(cx, target, "insertText", Some(input.text.clone()))
            && text_event(cx, target, &input.text)
        {
            rich_edit::insert_text(cx, host, &input.text, "insertText");
        }
        return true;
    }
    if !text_edit::is_editable(cx, focused) {
        return false;
    }
    if !text_edit::before_input(cx, target, "insertText", Some(input.text.clone())) {
        return true;
    }
    // `Editor::InsertText` → `HandleTextInputEvent`: цель — цель `keypress`.
    if text_event(cx, target, &input.text) {
        text_input(cx, focused, &input.text, input.modifiers);
    }
    true
}

/// Действие по умолчанию `textInput` ([`text_event`]; Blink `HTMLInputElement::
/// DefaultEventHandler`/`Editor::HandleTextEvent`).
fn text_input<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, text: &str, mods: u16) {
    if text == "\n" {
        // `TextFieldInputType::ShouldSubmitImplicitly`: перевод строки в поле — отправка.
        if text_edit::is_text_field(cx, el) {
            implicit_submission(cx, el, mods);
        } else {
            text_edit::insert(cx, el, "\n", "insertLineBreak", false);
        }
        return;
    }
    text_edit::insert(cx, el, text, "insertText", true);
}

/// Blink `EditingBehavior::ShouldInsertCharacter`.
fn should_insert_character(ctx: &Ctx) -> bool {
    let units: Vec<u16> = ctx.input.text.encode_utf16().collect();
    if units.len() > 1 {
        return true;
    }
    let Some(&ch) = units.first() else { return false };
    if ch < 0x20 {
        return false;
    }
    let m = ctx.input.modifiers;
    match ctx.os {
        Os::Linux => m & MOD_CTRL == 0,
        Os::Windows => true,
    }
}

fn is_text_insertion(name: &str) -> bool {
    matches!(name, "InsertTab" | "InsertBacktab" | "InsertNewline" | "InsertLineBreak")
}

/// Blink `EditingBehavior::InterpretKeyEvent` (горизонтальное письмо): имя команды по
/// `keyCode` у `keydown`, по `charCode` у `keypress`; пусто — нет.
fn interpret(ctx: &Ctx, phase: Phase) -> &'static str {
    const C: u16 = MOD_CTRL;
    const S: u16 = MOD_SHIFT;
    const A: u16 = MOD_ALT;
    const M: u16 = MOD_META;
    let input = ctx.input;
    let mods = input.modifiers & (C | S | A | M);
    if phase == Phase::Press {
        let ch = input.text.encode_utf16().next().unwrap_or(0);
        return match (ch, mods) {
            (0x09, 0) => "InsertTab",
            (0x09, S) => "InsertBacktab",
            (0x0D, 0) => "InsertNewline",
            (0x0D, S) => "InsertLineBreak",
            _ => "",
        };
    }
    let vk = input.key_code;
    let os = ctx.os;
    // Порядок как в таблице Blink: повтор ключа заменяет прежнюю запись.
    let table: &[(u32, u16, &str, bool)] = &[
        (0x25, 0, "MoveLeft", true),
        (0x25, S, "MoveLeftAndModifySelection", true),
        (0x25, C, "MoveWordLeft", true),
        (0x25, C | S, "MoveWordLeftAndModifySelection", true),
        (0x27, 0, "MoveRight", true),
        (0x27, S, "MoveRightAndModifySelection", true),
        (0x27, C, "MoveWordRight", true),
        (0x27, C | S, "MoveWordRightAndModifySelection", true),
        (0x26, 0, "MoveUp", true),
        (0x26, S, "MoveUpAndModifySelection", true),
        (0x21, S, "MovePageUpAndModifySelection", true),
        (0x28, 0, "MoveDown", true),
        (0x28, S, "MoveDownAndModifySelection", true),
        (0x22, S, "MovePageDownAndModifySelection", true),
        (0x26, C, "MoveParagraphBackward", true),
        (0x28, C, "MoveParagraphForward", true),
        (0x26, C | S, "MoveParagraphBackwardAndModifySelection", true),
        (0x28, C | S, "MoveParagraphForwardAndModifySelection", true),
        (0x21, 0, "MovePageUp", true),
        (0x22, 0, "MovePageDown", true),
        (0x24, 0, "MoveToBeginningOfLine", true),
        (0x24, S, "MoveToBeginningOfLineAndModifySelection", true),
        (0x24, C, "MoveToBeginningOfDocument", true),
        (0x24, C | S, "MoveToBeginningOfDocumentAndModifySelection", true),
        (0x23, 0, "MoveToEndOfLine", true),
        (0x23, S, "MoveToEndOfLineAndModifySelection", true),
        (0x23, C, "MoveToEndOfDocument", true),
        (0x23, C | S, "MoveToEndOfDocumentAndModifySelection", true),
        (0x08, 0, "DeleteBackward", true),
        (0x08, S, "DeleteBackward", true),
        (0x2E, 0, "DeleteForward", true),
        (0x08, C, "DeleteWordBackward", true),
        (0x2E, C, "DeleteWordForward", true),
        (0x08, C | S, "DeleteToBeginningOfLine", os == Os::Linux),
        (0x42, C, "ToggleBold", true),
        (0x49, C, "ToggleItalic", true),
        (0x55, C, "ToggleUnderline", true),
        (0x1B, 0, "Cancel", true),
        (0xBE, C, "Cancel", true),
        (0x09, 0, "InsertTab", true),
        (0x09, S, "InsertBacktab", true),
        (0x0D, 0, "InsertNewline", true),
        (0x0D, C, "InsertNewline", true),
        (0x0D, A, "InsertNewline", true),
        (0x0D, A | S, "InsertNewline", true),
        (0x0D, S, "InsertLineBreak", true),
        (0x2D, C, "Copy", true),
        (0x2D, S, "Paste", true),
        (0x2E, S, "Cut", true),
        (0x43, C, "Copy", true),
        (0x56, C, "Paste", true),
        (0x56, C | S, "PasteAndMatchStyle", true),
        (0x58, C, "Cut", true),
        (0x41, C, "SelectAll", true),
        (0x5A, C, "Undo", true),
        (0x5A, C | S, "Redo", true),
        (0x59, C, "Redo", true),
        (0x08, A, "Undo", os == Os::Windows),
        (0x08, A | S, "Redo", os == Os::Windows),
        (0x2D, 0, "OverWrite", true),
    ];
    let found = table.iter().rev().find(|(k, m, _, on)| *on && *k == vk && *m == mods).map(|e| e.2);
    if let Some(name) = found {
        return name;
    }
    match (input.key.as_str(), mods) {
        ("Copy", 0) => "Copy",
        ("Cut", 0) => "Cut",
        ("Paste", 0) => "Paste",
        _ => "",
    }
}

/// Исполнение команды редактора `name` из клавиатуры (Blink `EditorCommand::Execute`,
/// `EditorCommandSource::kMenuOrKeyBinding`): возврат — команда разрешена и исполнена.
/// Нереализованные команды не исполняются (`false`).
fn execute<'s>(cx: &mut Scope<'s, '_>, ctx: &Ctx, target: Gc<'s, Node>, name: &str) -> bool {
    let Some(doc) = crate::node::doc_of(cx, target) else { return false };
    let lower = name.to_ascii_lowercase();
    if lower == "selectall" {
        return select_all(cx, doc);
    }
    match lower.as_str() {
        "undo" | "redo" => return crate::undo::execute(cx, doc, lower == "redo"),
        "copy" | "cut" | "paste" | "pasteandmatchstyle" => return crate::clipboard_commands::execute(cx, doc, &lower),
        _ => {}
    }
    let Some(el) = crate::focus::active_element(cx, doc) else { return false };
    if let Some(host) = rich_edit::focused_host(cx, el) {
        return execute_rich(cx, target, host, &lower);
    }
    let (base, extend) = match lower.strip_suffix("andmodifyselection") {
        Some(b) => (b, true),
        None => (lower.as_str(), false),
    };
    let mv = match base {
        "moveleft" | "movebackward" => Some(Move::Left),
        "moveright" | "moveforward" => Some(Move::Right),
        "movewordleft" | "movewordbackward" => Some(Move::WordLeft),
        "movewordright" | "movewordforward" => Some(Move::WordRight),
        "moveup" => Some(Move::Up),
        "movedown" => Some(Move::Down),
        "movetobeginningofline" | "movetoleftendofline" => Some(Move::LineStart),
        "movetoendofline" | "movetorightendofline" => Some(Move::LineEnd),
        "moveparagraphbackward" => Some(Move::ParagraphBackward),
        "moveparagraphforward" => Some(Move::ParagraphForward),
        "movetobeginningofparagraph" => Some(Move::LineStart),
        "movetoendofparagraph" => Some(Move::LineEnd),
        "movetobeginningofdocument" => Some(Move::DocStart),
        "movetoendofdocument" => Some(Move::DocEnd),
        _ => None,
    };
    if let Some(mv) = mv {
        // `EnabledInEditableTextOrCaretBrowsing`: в текстовом элементе управления (и только
        // для чтения); просмотр с кареткой выключен.
        if !text_edit::is_text_control(cx, el) {
            return false;
        }
        text_edit::move_caret(cx, el, mv, extend);
        // Blink `FrameSelection::Modify` → `NotifyTextControlOfSelectionChange(kUser)`.
        crate::mouse_select::user_selection_changed(cx, el);
        return true;
    }
    if extend {
        return false;
    }
    let delete = match base {
        "deletebackward" => Some((false, Unit::Char, "deleteContentBackward")),
        "deleteforward" => Some((true, Unit::Char, "deleteContentForward")),
        "deletewordbackward" => Some((false, Unit::Word, "deleteWordBackward")),
        "deletewordforward" => Some((true, Unit::Word, "deleteWordForward")),
        "deletetobeginningofline" => Some((false, Unit::Line, "deleteSoftLineBackward")),
        "deletetoendofline" => Some((true, Unit::Line, "deleteSoftLineForward")),
        _ => None,
    };
    if let Some((forward, unit, input_type)) = delete {
        if !text_edit::is_editable(cx, el) {
            return false;
        }
        // Blink `InputTypeFromCommandType` (`get_deletion_input_type`) и `DeleteWithDirection`:
        // непустое выделение удаляется целиком — тип по направлению, не по единице.
        let (start, end, _) = text_edit::selection(cx, el);
        let input_type = match (start != end, forward) {
            (true, true) => "deleteContentForward",
            (true, false) => "deleteContentBackward",
            (false, _) => input_type,
        };
        if text_edit::before_input(cx, el, input_type, None) {
            text_edit::delete(cx, el, forward, unit, input_type);
        }
        return true;
    }
    match base {
        "insertnewline" | "insertlinebreak" => {
            if !text_edit::is_editable(cx, el) {
                return false;
            }
            // `ExecuteInsertNewline`/`ExecuteInsertLineBreak` → `HandleTextInputEvent("\n")`.
            if text_edit::before_input(cx, el, "insertLineBreak", None) && text_event(cx, target, "\n") {
                text_input(cx, el, "\n", ctx.input.modifiers);
            }
            true
        }
        // Blink `ExecuteInsertTab` — `HandleTextInputEvent("\t")`: у команды нет типа ввода
        // (`InputTypeFromCommandType` — `kNone`), поэтому `beforeinput` нет.
        "inserttab" => {
            if !text_edit::is_editable(cx, el) {
                return false;
            }
            if text_event(cx, target, "\t") {
                text_input(cx, el, "\t", ctx.input.modifiers);
            }
            true
        }
        _ => false,
    }
}

/// Команды редактора в `contenteditable` (`rich_edit.rs`): удаление символа, перевод строки и
/// абзац, табуляция, «выделить всё». Движение каретки и удаление слова/строки здесь не
/// исполняются (нужна раскладка строк).
fn execute_rich<'s>(cx: &mut Scope<'s, '_>, key_target: Gc<'s, Node>, host: Gc<'s, Node>, name: &str) -> bool {
    if !rich_edit::has_selection(cx, host) {
        return false;
    }
    let plain = rich_edit::mode(cx, host) == Some(rich_edit::Mode::Plain);
    match name {
        "deletebackward" | "deleteforward" => {
            let forward = name == "deleteforward";
            let input_type = if forward { "deleteContentForward" } else { "deleteContentBackward" };
            let target = rich_edit::command_target(cx, host);
            if text_edit::before_input(cx, target, input_type, None) {
                rich_edit::delete(cx, host, forward, input_type);
            }
            true
        }
        // Blink `ExecuteInsertNewline`: богатая правка — абзац, иначе перевод строки.
        "insertnewline" if !plain => {
            let target = rich_edit::command_target(cx, host);
            if text_edit::before_input(cx, target, "insertParagraph", None) && text_event(cx, key_target, "\n") {
                rich_edit::insert_paragraph(cx, host);
            }
            true
        }
        "insertnewline" | "insertlinebreak" => {
            let target = rich_edit::command_target(cx, host);
            if text_edit::before_input(cx, target, "insertLineBreak", None) && text_event(cx, key_target, "\n") {
                rich_edit::insert_line_break(cx, host);
            }
            true
        }
        // Как в текстовом элементе управления: `beforeinput` у `InsertTab` нет.
        "inserttab" => {
            if text_event(cx, key_target, "\t") {
                rich_edit::insert_text(cx, host, "\t", "insertText");
            }
            true
        }
        _ => false,
    }
}
