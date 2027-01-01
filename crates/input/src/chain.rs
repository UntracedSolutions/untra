//! Ожидаемая цепочка событий DOM для сырого ввода, как у Chrome (ADR 015 п. 2): эталон порядка
//! для `page`-маршрутизатора и тестов. Цели и действия по умолчанию здесь не моделируются;
//! все события доверенные (`isTrusted`) по построению.
use crate::persona::Platform;
use crate::schedule::{Button, MOD_ALT, MOD_CTRL, MOD_META, RawEvent, RawKind};

/// Событие DOM в цепочке; `t_ms` — время устройства порождающего сырого события.
#[derive(Clone, Debug, PartialEq)]
pub struct DomEvent {
    pub t_ms: f64,
    pub kind: &'static str,
    pub is_trusted: bool,
    /// `inputType` у `beforeinput`/`input`.
    pub input_type: Option<&'static str>,
}

/// Контекст, влияющий на цепочку.
#[derive(Clone, Copy, Debug, Default)]
pub struct ChainContext {
    /// Фокус в редактируемом поле (`beforeinput`/`input` при наборе).
    pub editable_focus: bool,
    /// Цель `mousedown` получает фокус мышью (фокусируема и ещё не в фокусе); у Blink любая кнопка.
    pub focus_target: bool,
    /// Фокус уже был у другого элемента: перед `focus` идут `blur` и `focusout`.
    pub blur_previous: bool,
    /// `contextmenu` на нажатии (Linux) или на отпускании (Windows).
    pub contextmenu_on_down: bool,
    /// Платформа: на Windows AltGr (Ctrl+Alt)+символ вводит текст.
    pub platform: Platform,
}

/// Сочетание — команда, а не ввод текста. Ctrl, Meta и Alt + символ —
/// команда; Windows AltGr (Ctrl+Alt) вводит текст.
pub(crate) fn is_command(modifiers: u8, platform: Platform) -> bool {
    let alt = modifiers & MOD_ALT != 0;
    let ctrl = modifiers & MOD_CTRL != 0;
    let meta = modifiers & MOD_META != 0;
    if platform == Platform::Windows && ctrl && alt && !meta {
        return false;
    }
    ctrl || meta || alt
}

/// Порядок событий для расписания. Состояние (последняя нажатая кнопка, число нажатий) —
/// из самого расписания.
pub fn expected_chain(events: &[RawEvent], ctx: ChainContext) -> Vec<DomEvent> {
    let mut out = Vec::new();
    // Все нажатия расписания — в одну цель: уже сфокусированная, она не фокусируется снова.
    let mut focused = false;
    let mut push_typed = |t_ms: f64, kind: &'static str, input_type: Option<&'static str>| {
        out.push(DomEvent {
            t_ms,
            kind,
            is_trusted: true,
            input_type,
        });
    };
    for e in events {
        let t = e.t_ms;
        match &e.kind {
            RawKind::MouseMove { .. } => {
                push_typed(t, "pointermove", None);
                push_typed(t, "mousemove", None);
            }
            RawKind::MouseDown { button, .. } => {
                push_typed(t, "pointerdown", None);
                push_typed(t, "mousedown", None);
                // `EventHandler::HandleMousePressEvent` -> `HandleMouseFocus`: любая кнопка,
                // если `mousedown` не отменён; порядок Blink: blur, focusout, focus, focusin.
                // Без фокусируемой цели прежний фокус всё равно снимается (SetFocusedElement(nullptr)).
                if !focused && (ctx.focus_target || ctx.blur_previous) {
                    focused = true;
                    if ctx.blur_previous {
                        push_typed(t, "blur", None);
                        push_typed(t, "focusout", None);
                    }
                    if ctx.focus_target {
                        push_typed(t, "focus", None);
                        push_typed(t, "focusin", None);
                    }
                }
                if *button == Button::Right && ctx.contextmenu_on_down {
                    push_typed(t, "contextmenu", None);
                }
            }
            RawKind::MouseUp {
                button,
                click_count,
                ..
            } => {
                push_typed(t, "pointerup", None);
                push_typed(t, "mouseup", None);
                match button {
                    Button::Left => {
                        push_typed(t, "click", None);
                        if *click_count == 2 {
                            push_typed(t, "dblclick", None);
                        }
                    }
                    Button::Middle => push_typed(t, "auxclick", None),
                    Button::Right => {
                        push_typed(t, "auxclick", None);
                        if !ctx.contextmenu_on_down {
                            push_typed(t, "contextmenu", None);
                        }
                    }
                }
            }
            RawKind::Wheel { .. } => push_typed(t, "wheel", None),
            RawKind::KeyDown { key, modifiers, .. } => {
                push_typed(t, "keydown", None);
                // Ctrl, Meta или Alt + символ — команда: ни `keypress`, ни ввода.
                let command = is_command(*modifiers, ctx.platform);
                let single = key.chars().count() == 1;
                let prints = (single && !command) || key == "Enter";
                if prints {
                    push_typed(t, "keypress", None);
                }
                if !ctx.editable_focus {
                    continue;
                }
                let word = modifiers & MOD_CTRL != 0;
                let input_type = match key.as_str() {
                    "Backspace" if word => Some("deleteWordBackward"),
                    "Backspace" => Some("deleteContentBackward"),
                    "Delete" if word => Some("deleteWordForward"),
                    "Delete" => Some("deleteContentForward"),
                    "Enter" if !command => Some("insertLineBreak"),
                    _ if single && !command => Some("insertText"),
                    _ => None,
                };
                if let Some(ty) = input_type {
                    push_typed(t, "beforeinput", Some(ty));
                    push_typed(t, "input", Some(ty));
                }
            }
            RawKind::KeyUp { .. } => push_typed(t, "keyup", None),
        }
    }
    out
}
