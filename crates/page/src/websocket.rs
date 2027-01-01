//! Соединения `WebSocket` страницы и воркеров: объект DOM ([`untra_dom::WebSocket`]) просит
//! соединение у загрузчика страницы ([`ResourceLoader::websocket`]: сеть встраивателя — общий
//! клиент с пулом, прокси и TLS-профилем), сообщения консоли — в журнал страницы.

use crate::ResourceLoader;
use crate::console::{ConsoleLog, ConsoleMessage, WorkerConsole};
use std::sync::Arc;
use untra_dom::{ConsoleSource, WebSocketCommands, WebSocketConnector, WebSocketEvent, WebSocketEvents, WebSocketRequest};

/// Журнал консоли контекста.
pub(crate) enum Console {
    Page(ConsoleLog),
    /// Журнал воркеров страницы и номер воркера.
    Worker(WorkerConsole, u64),
}

pub(crate) struct Connector {
    pub(crate) loader: Option<Arc<dyn ResourceLoader>>,
    pub(crate) console: Console,
}

impl WebSocketConnector for Connector {
    fn connect(&self, request: WebSocketRequest, events: WebSocketEvents) -> WebSocketCommands {
        match &self.loader {
            Some(l) => l.websocket(request, events),
            None => {
                events.send(WebSocketEvent::Fail("Error in connection establishment: net::ERR_FAILED".into()));
                Box::new(|_| {})
            }
        }
    }

    fn console(&self, level: &'static str, source: ConsoleSource, text: String) {
        match &self.console {
            Console::Page(log) => log.push_browser(source, level, text),
            Console::Worker(log, worker) => {
                let mut msg = ConsoleMessage::browser(level, source.log_name(), text, None, None);
                msg.worker = Some(*worker);
                log.push(msg);
            }
        }
    }
}
