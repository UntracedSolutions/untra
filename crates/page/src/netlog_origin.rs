//! Кто начал запрос — для журнала сессии ([`crate::NetJournal`]): кадр или воркер и место в скрипте.
//! Вызывается на потоке страницы или воркера до [`crate::ResourceLoader::start`]; без журнала — ничего.

use crate::loader::Reply;
use crate::netlog_journal::{Initiator, NetSource};
use std::cell::Cell;
use untra_dom::Window;
use untra_js::{Gc, Scope};
use untra_js_core::{glue, v8};

/// Кто начал запрос ([`Reply`] несёт это журналу).
#[derive(Clone, Debug, Default)]
pub(crate) struct NetOrigin {
    pub(crate) source: NetSource,
    pub(crate) initiator: Initiator,
    /// Запрос `EventSource`: ответ разбирается на события.
    pub(crate) event_source: bool,
}

thread_local! {
    /// Номер воркера этого потока, если журнал ведётся.
    static WORKER: Cell<Option<u64>> = const { Cell::new(None) };
}

/// Поток — воркер `number` ([`crate::ConsoleMessage::worker`]).
pub(crate) fn enter_worker(number: u64) {
    WORKER.set(Some(number));
}

/// Источник запросов потока без контекста: воркер или страница.
pub(crate) fn of_thread() -> NetSource {
    WORKER.get().map_or(NetSource::Page, NetSource::Worker)
}

/// Отмечает на `reply`, что запрос начат в окне `window` (`None` — окно текущего контекста). Есть
/// скрипт на стеке — начал он (Blink `BuildInitiatorObject`), иначе `idle` и адрес `from`, без него — документ окна.
/// Уже отмеченное не меняется.
pub(crate) fn mark<'s>(cx: &mut Scope<'s, '_>, window: Option<Gc<'s, Window>>, idle: &'static str, from: Option<&url::Url>, reply: Reply) -> Reply {
    if reply.has_origin() {
        return reply;
    }
    let mut source = of_thread();
    let mut document = None;
    if source == NetSource::Page {
        let Some((log, frames)) = crate::console::page() else { return reply };
        if !log.net_journaled() {
            return reply;
        }
        let window = window.or_else(|| untra_js::current_global(cx).and_then(|g| g.downcast::<Window>()));
        if let Some(w) = window {
            document = Some(w.url(cx));
            let frame = frames.frame_of(cx, w);
            if frame != crate::FrameId::MAIN {
                source = NetSource::Frame(frame.get());
            }
        }
    }
    let initiator = script(cx).unwrap_or_else(|| Initiator { kind: idle, url: from.or(document.as_ref()).map(|u| u.as_str().to_owned()), line: None, column: None });
    reply.with_origin(NetOrigin { source, initiator, event_source: false })
}

/// Место верхнего кадра стека скрипта; `None` — скрипт не исполняется. V8 вычисляет его для сообщения об ошибке
/// без своего места (`Isolate::CreateMessage`, `ComputeLocation`); значение и страница не затрагиваются.
fn script(cx: &mut Scope<'_, '_>) -> Option<Initiator> {
    let scope = glue::pin(cx);
    let none = v8::undefined(scope).into();
    let m = v8::Exception::create_message(scope, none);
    let place = |n: usize| u32::try_from(n).ok();
    let line = m.get_line_number(scope).filter(|n| *n > 0)?;
    let url = m.get_script_resource_name(scope).filter(|n| n.is_string()).map(|n| n.to_rust_string_lossy(scope)).filter(|u| !u.is_empty());
    Some(Initiator { kind: "script", url, line: place(line), column: place(m.get_start_column() + 1) })
}
