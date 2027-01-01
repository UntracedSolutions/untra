//! Простые диалоги окна `alert`/`confirm`/`prompt` (Blink `LocalDOMWindow::alert/confirm/prompt`,
//! `core/frame/local_dom_window.cc:1539-1650`; `ChromeClient::OpenJavaScript*`, `core/page/chrome_client.cc:57-156`;
//! `ChromeClientImpl`, `chrome_client_impl.cc:165`, `:1072`). Показ и ответ — у хозяина диалогов страницы
//! ([`DialogHost`], ставит `untra-page`): вызов синхронный, скрипт стоит до ответа, как синхронный mojo-вызов
//! Blink. Хозяина нет — диалог подавлен, как у `WebContentsImpl::RunJavaScriptDialog` без обработчиков
//! (`web_contents_impl.cc:9752`): `confirm` → `false`, `prompt` → `null`.

use crate::Window;
use std::cell::RefCell;
use std::rc::{Rc, Weak};
use untra_js::Scope;

/// Вид диалога (`JavaScriptDialogType`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogKind {
    Alert,
    Confirm,
    Prompt,
}

impl DialogKind {
    /// Имя вида — как в CDP `Page.DialogType` и в тексте Blink `UIElementTypeToString`.
    pub fn as_str(self) -> &'static str {
        match self {
            DialogKind::Alert => "alert",
            DialogKind::Confirm => "confirm",
            DialogKind::Prompt => "prompt",
        }
    }
}

/// Запрос диалога: текст уже обрезан (`TruncateDialogMessage`, 10 КиБ).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DialogRequest {
    pub kind: DialogKind,
    pub message: String,
    /// Значение поля `prompt` по умолчанию (у прочих — пусто).
    pub default_prompt: String,
    /// URL документа окна, открывшего диалог.
    pub url: url::Url,
}

/// Ответ на диалог (`JavaScriptDialogCallback`): принят ли и введённый текст (`prompt`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DialogReply {
    pub success: bool,
    pub input: String,
}

/// Хозяин диалогов страницы (`untra-page`): показывает диалог и ждёт ответа, не возвращаясь в цикл событий.
pub trait DialogHost {
    fn run(&self, req: DialogRequest) -> DialogReply;
}

thread_local! {
    static HOST: RefCell<Option<Weak<dyn DialogHost>>> = const { RefCell::new(None) };
}

/// Хозяин диалогов страницы потока (как [`crate::set_top_navigation_host`]); `dom` держит слабо. `None` — снять.
pub fn set_dialog_host(host: Option<&Rc<dyn DialogHost>>) {
    HOST.with_borrow_mut(|h| *h = host.map(Rc::downgrade));
}

fn host() -> Option<Rc<dyn DialogHost>> {
    HOST.with_borrow(|h| h.as_ref().and_then(Weak::upgrade))
}

/// `TruncateDialogMessage` (`chrome_client_impl.cc:165`): первые 10 КиБ единиц UTF-16.
fn truncate(message: &str) -> String {
    const MAX: usize = 10 * 1024;
    let units: Vec<u16> = message.encode_utf16().take(MAX + 1).collect();
    if units.len() <= MAX {
        return message.to_string();
    }
    String::from_utf16_lossy(&units[..MAX])
}

/// `LocalDOMWindow::alert/confirm/prompt` и `ChromeClient::OpenJavaScript*` до вызова хозяина. `None` — диалог не
/// показан (окно без кадра, идёт выгрузка): вызывающий возвращает умолчание.
pub(crate) fn open(this: &Window, cx: &mut Scope<'_, '_>, kind: DialogKind, message: &str, default_prompt: &str) -> Option<DialogReply> {
    if this.is_closed(cx) {
        return None;
    }
    // `CanOpenUIElementIfDuringPageDismissal` → `ShouldOpenUIElementDuringPageDismissal` (`chrome_client_impl.cc:1072`).
    let dismissal = match this.unload_stage(cx) {
        crate::frames::UNLOAD_PAGEHIDE => Some("pagehide"),
        crate::frames::UNLOAD_HIDDEN => Some("unload"),
        _ => None,
    };
    if let Some(d) = dismissal {
        let quoted = if message.is_empty() { String::new() } else { format!("('{message}')") };
        crate::top_navigation::console_error(crate::ConsoleSource::Javascript, format!("Blocked {}{quoted} during {d}.", kind.as_str()));
        return None;
    }
    let req = DialogRequest { kind, message: truncate(message), default_prompt: default_prompt.to_string(), url: this.url(cx) };
    Some(match host() {
        Some(h) => h.run(req),
        None => DialogReply::default(),
    })
}
