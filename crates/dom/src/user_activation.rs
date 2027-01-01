//! Активация пользователя (HTML «user activation», Blink `UserActivationState`): доверенное
//! нажатие кнопки мыши (`EventHandler::HandleMousePressEvent`) и клавиши, кроме модификаторов
//! и Escape (`KeyboardEventManager::KeyEvent`), активируют окно и его предков
//! (`LocalFrame::NotifyUserActivation` → `NotifyUserActivationInFrameTree`) на 5 с часов цикла
//! событий (`kActivationLifespan`) и навсегда — липкая (HTML «sticky activation», Blink
//! `HasBeenActive`); навигация окна верхнего уровня и новое окно гасят временную во всём дереве
//! кадров (`FrameLoader::StartNavigation`, `CreateNewWindow` → `ConsumeTransientUserActivation`),
//! липкая остаётся.

use crate::{Dom, Window};
use untra_bindings::UserActivationMethods;
use untra_js::{Member, Trace, Wrappable, WrapperSlot};
use std::time::Duration;
use untra_js::event_loop;
use untra_js::{Gc, Scope};

/// Blink `kActivationLifespan`.
const LIFESPAN: Duration = Duration::from_secs(5);

/// Blink `LocalFrame::NotifyUserActivation`: окно и предки активны до `сейчас + 5 с` и
/// получают липкую активацию.
pub(crate) fn notify<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let until = event_loop::now(cx) + LIFESPAN;
    let mut cur = Some(w);
    while let Some(x) = cur {
        x.activation_expiry().set(Some(until));
        x.activation_sticky().set(true);
        // Blink `Frame::NotifyUserActivationInFrame` → `LocalFrame::SetHadUserInteraction(true)`.
        let doc = x.document(cx);
        crate::top_layer::had_user_interaction(cx, doc);
        cur = x.parent_window(cx);
    }
}

/// HTML «sticky activation» окна `w` (Blink `LocalFrame::HasStickyUserActivation`).
pub(crate) fn has_sticky<'s>(w: Gc<'s, Window>) -> bool {
    w.activation_sticky().get()
}

/// HTML «transient activation» окна `w`.
pub(crate) fn has_transient<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> bool {
    match w.activation_expiry().get() {
        Some(until) => event_loop::now(cx) < until,
        None => false,
    }
}

/// HTML «consume user activation»: временная — у всех окон дерева кадров вершины `w`.
pub(crate) fn consume<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let top = crate::submission::top(cx, w);
    let mut cur = Some(top);
    while let Some(x) = cur {
        x.activation_expiry().set(None);
        cur = crate::submission::next_frame(cx, x, top);
    }
}

/// Blink `ui::KeycodeConverter::IsDomKeyForModifier`: клавиша-модификатор не активирует.
pub(crate) fn is_modifier_key(key: &str) -> bool {
    matches!(
        key,
        "Accel" | "Alt" | "AltGraph" | "CapsLock" | "Control" | "Fn" | "FnLock" | "Hyper" | "Meta" | "NumLock"
            | "ScrollLock" | "Shift" | "Super" | "Symbol" | "SymbolLock" | "ShiftLevel5"
    )
}

/// `UserActivation` (`navigator.userActivation`): живой вид на состояние активации окна
/// (Blink `UserActivation`: `isActive` — `HasTransientUserActivation`, `hasBeenActive` —
/// `HasStickyUserActivation`).
#[derive(Trace)]
pub struct UserActivation {
    wrapper: WrapperSlot,
    window: Member<Window>,
}

impl UserActivation {
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>, window: Gc<'s, Window>) -> Gc<'s, UserActivation> {
        let u = Gc::new(cx, UserActivation { wrapper: WrapperSlot::new(), window: Member::empty() });
        u.window.set(cx, Some(window));
        u
    }
}

impl Wrappable for UserActivation {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "UserActivation"
    }
}

impl UserActivationMethods<Dom> for UserActivation {
    fn has_been_active<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.window.get(cx).is_some_and(has_sticky)
    }
    fn is_active<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> bool {
        this.window.get(cx).is_some_and(|w| has_transient(cx, w))
    }
}
