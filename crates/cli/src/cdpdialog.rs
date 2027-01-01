//! Простые диалоги страницы под CDP: события `Page.javascriptDialogOpening`/`javascriptDialogClosed` и
//! `Page.handleJavaScriptDialog` (`content/browser/devtools/protocol/page_handler.cc:624-676`, `:1792-1823`;
//! рассылка — `WebContentsImpl::RunJavaScriptDialog`, `web_contents_impl.cc:9752-9870`).
//!
//! Обработчик ставится на поток страницы при первом `Page.enable` цели: пока у цели есть сессия с включённым
//! `Page`, диалог висит до `handleJavaScriptDialog` (как Chrome с менеджером диалогов, `hasBrowserHandler: true`),
//! скрипт и цикл страницы стоят. Сессий с `Page` нет — диалог подавлен, как в Chrome без обработчиков:
//! `confirm` → `false`, `prompt` → `null`. Навигация главного кадра (`Page.navigate`, `Page.reload`) и закрытие
//! цели закрывают открытый диалог отказом (`TabModalDialogManager::DidStartNavigation`).

use super::*;
use std::collections::{BTreeSet, HashMap};
use std::sync::LazyLock;
use untra_page::dialog::{DialogReply, DialogRequest};

/// Как часто ждущий ответа поток страницы проверяет, жива ли цель.
const ALIVE_POLL: Duration = Duration::from_millis(50);

#[derive(Default)]
struct Slot {
    /// Сессии цели с включённым `Page` (у каждой в Chrome свой `PageHandler`).
    sessions: Mutex<BTreeSet<String>>,
    /// Открытый диалог: канал ответа потоку страницы и сессии, которым он показан (`pending_dialog_` их обработчиков).
    pending: Mutex<Option<(Sender<DialogReply>, BTreeSet<String>)>>,
    /// Обработчик поставлен на поток страницы.
    installed: std::sync::atomic::AtomicBool,
}

/// Ответ на диалог: уходит потоку страницы при `drop`.
struct Answer(Sender<DialogReply>, DialogReply);

impl Drop for Answer {
    fn drop(&mut self) {
        let _ = self.0.send(std::mem::take(&mut self.1));
    }
}

impl Slot {
    /// `PageHandler::Disable` сессии: новые диалоги ей не показываются, открытый остаётся висеть без неё.
    fn forget(&self, session: &str) {
        guard(&self.sessions).remove(session);
        if let Some((_, shown)) = guard(&self.pending).as_mut() {
            shown.remove(session);
        }
    }
}

/// Состояние диалогов целей: (адрес бэкенда, цель).
type Slots = HashMap<(usize, String), Arc<Slot>>;
static SLOTS: LazyLock<Mutex<Slots>> = LazyLock::new(Mutex::default);

/// `NormalizeLineBreaks` (`web_contents_impl.cc`): `\r\n` и `\r` → `\n`.
fn normalize_line_breaks(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n")
}

fn guard<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl CdpBackend {
    fn dialog_slot(&self, target: &str) -> Arc<Slot> {
        let me = std::ptr::from_ref(self) as usize;
        let mut slots = guard(&SLOTS);
        // Цели, которых больше нет, — вон (обработчик их потока завершится вместе с ним).
        let live: BTreeSet<String> = self.lock().pages.keys().cloned().collect();
        slots.retain(|(b, t), _| *b != me || live.contains(t));
        slots.entry((me, target.to_string())).or_default().clone()
    }

    /// Команды диалогов до общей очереди цели (`gate`): `handleJavaScriptDialog` отвечает, пока поток страницы стоит в
    /// диалоге. `None` — команда идёт дальше обычным путём (`Page.enable`/`disable`/`navigate`/`reload`).
    pub(super) fn dialog_command(&self, session: &str, target: &str, method: &str, p: &Value) -> Option<Result<PageReply, CdpError>> {
        if !matches!(method, "Page.enable" | "Page.disable" | "Page.navigate" | "Page.reload" | "Page.handleJavaScriptDialog") {
            return None;
        }
        let slot = self.dialog_slot(target);
        match method {
            "Page.enable" => {
                guard(&slot.sessions).insert(session.to_string());
                if !slot.installed.swap(true, std::sync::atomic::Ordering::SeqCst) {
                    self.install_dialog_handler(target, &slot);
                }
                None
            }
            // `PageHandler::Disable`: менеджер диалогов есть — открытый диалог остаётся висеть, но эта сессия им
            // больше не распоряжается.
            "Page.disable" => {
                slot.forget(session);
                None
            }
            "Page.navigate" | "Page.reload" => {
                self.close_dialog(target, &slot, false, String::new());
                None
            }
            "Page.handleJavaScriptDialog" => Some(self.handle_dialog(session, target, &slot, p)),
            _ => None,
        }
    }

    /// Сессия закрыта (detach, обрыв соединения) без `Page.disable`.
    pub(super) fn dialog_session_closed(&self, session: &str, target: &str) {
        self.dialog_slot(target).forget(session);
    }

    /// `PageHandler::HandleJavaScriptDialog`.
    fn handle_dialog(&self, session: &str, target: &str, slot: &Slot, p: &Value) -> Result<PageReply, CdpError> {
        let accept = match p.get("accept") {
            Some(Value::Bool(b)) => *b,
            Some(_) => return Err(de_error("accept", "boolean value expected")),
            None => return Err(de_error("accept", "mandatory field missing")),
        };
        let prompt = match p.get("promptText") {
            None => None,
            Some(Value::String(s)) => Some(s.clone()),
            Some(_) => return Err(de_error("promptText", "string value expected")),
        };
        if !guard(&slot.pending).as_ref().is_some_and(|(_, shown)| shown.contains(session)) {
            return Err(CdpError::new(-32602, "No dialog is showing"));
        }
        // Без `promptText` колбэк DevTools получает пустую строку (`prompt_override`), и принятый `prompt` даёт "".
        // Скрипт продолжается после записи ответа: следующий его диалог не обгоняет ответ на этот.
        let answer = self.take_dialog(target, slot, accept, prompt.unwrap_or_default());
        Ok(PageReply { result: json!({}), until_sent: answer.map(|a| Arc::new(a) as _), ..Default::default() })
    }

    /// Закрывает открытый диалог цели: `javascriptDialogClosed` и сразу ответ потоку страницы.
    fn close_dialog(&self, target: &str, slot: &Slot, success: bool, input: String) {
        drop(self.take_dialog(target, slot, success, input));
    }

    /// Снимает открытый диалог цели: `javascriptDialogClosed` (до ответа команды, как `DidCloseJavaScriptDialog`
    /// внутри `pending_dialog_.Run`); поток страницы получит ответ, когда отпущен [`Answer`].
    fn take_dialog(&self, target: &str, slot: &Slot, success: bool, input: String) -> Option<Answer> {
        let (tx, _) = guard(&slot.pending).take()?;
        self.emit(target, "Page.javascriptDialogClosed", json!({"frameId": target, "result": success, "userInput": input}));
        Some(Answer(tx, DialogReply { success, input }))
    }

    /// Обработчик диалогов на потоке страницы цели. Цель процесса движка — без обработчика (диалоги подавлены).
    fn install_dialog_handler(&self, target: &str, slot: &Arc<Slot>) {
        let Ok(Host::Thread(tx)) = self.host(target) else { return };
        let (me, slot, target) = (self.me.clone(), slot.clone(), target.to_string());
        let job = move |_: &mut FullPage| {
            untra_page::dialog::set_dialog_handler(Some(Box::new(move |req: &DialogRequest| run_dialog(&me, &slot, &target, req))));
        };
        let _ = tx.send(Job::Run(Box::new(job)));
    }
}

/// Показ диалога на потоке страницы: событие сессиям с `Page` и ожидание ответа. `None` — показать некому.
fn run_dialog(me: &Weak<CdpBackend>, slot: &Slot, target: &str, req: &DialogRequest) -> Option<DialogReply> {
    let shown = guard(&slot.sessions).clone();
    if shown.is_empty() {
        return None;
    }
    let b = me.upgrade()?;
    let (tx, rx) = channel();
    // Новый диалог при висящем (из другого потока его быть не может) — прежний закрыт отказом.
    *guard(&slot.pending) = Some((tx, shown));
    b.emit(
        target,
        "Page.javascriptDialogOpening",
        json!({
            "url": req.url.as_str(),
            "frameId": target,
            "message": normalize_line_breaks(&req.message),
            "type": req.kind.as_str(),
            "hasBrowserHandler": true,
            "defaultPrompt": req.default_prompt,
        }),
    );
    drop(b);
    loop {
        match rx.recv_timeout(ALIVE_POLL) {
            Ok(r) => return Some(r),
            Err(RecvTimeoutError::Disconnected) => return Some(DialogReply::default()),
            Err(RecvTimeoutError::Timeout) => {
                // Цель закрыта (`close_page`) — диалог закрыт отказом, поток страницы идёт к `Job::Close`.
                let alive = me.upgrade().is_some_and(|b| b.lock().pages.contains_key(target));
                if !alive {
                    guard(&slot.pending).take();
                    return Some(DialogReply::default());
                }
            }
        }
    }
}
