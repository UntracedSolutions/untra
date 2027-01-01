//! Порядок сообщений сессий цели. Очередь у каждой сессии своя (Blink `DevToolsSession::notification_queue_`,
//! `devtools_session.cc:403-480`): команда одной сессии сообщений другой не держит.

use crate::hub::{Backlog, Charge, TargetEvent};
use std::collections::HashMap;
use std::sync::Arc;

/// Сообщение, ждущее ответа команды, меняющей маршруты событий сессии.
pub(crate) enum Item {
    /// При приходе событие сессии не шло: решает состояние после команды.
    Event(Arc<TargetEvent>),
    Text(String),
}

/// Сообщение и его место в неотправленном соединения.
pub(crate) type Waiting = (Item, Charge);

#[derive(Default)]
struct Queue {
    /// Исполняемые команды сессии, меняющие её маршруты (`PageCall::changes_routes`).
    commands: usize,
    items: Vec<Waiting>,
    /// Событий среди `items` (ответы пределом не ограничены: их не больше, чем команд).
    events: usize,
}

/// Куда ушло событие.
pub(crate) enum Put {
    /// Писать сейчас.
    Now(String),
    /// Ждёт в очереди сессии или сессии не нужно.
    Kept,
    /// Очередь сессии полна.
    Lost,
}

/// Очереди сессий с исполняемой командой, меняющей маршруты; у прочих сессий всё пишется сразу.
pub(crate) struct Held {
    queues: HashMap<String, Queue>,
    backlog: Backlog,
}

impl Held {
    pub(crate) fn new(backlog: Backlog) -> Held {
        Held { queues: HashMap::new(), backlog }
    }

    pub(crate) fn block(&mut self, key: &str) {
        self.queues.entry(key.to_string()).or_default().commands += 1;
    }

    /// Команда сессии закончена; `Some` — она была последней, очередь отдаётся.
    pub(crate) fn unblock(&mut self, key: &str) -> Option<Vec<Waiting>> {
        let q = self.queues.get_mut(key)?;
        q.commands -= 1;
        if q.commands > 0 {
            return None;
        }
        self.remove(key)
    }

    /// Сессии больше нет.
    pub(crate) fn remove(&mut self, key: &str) -> Option<Vec<Waiting>> {
        self.queues.remove(key).map(|q| q.items)
    }

    /// Сессии, которых больше нет, с их очередями.
    pub(crate) fn take_gone(&mut self, alive: impl Fn(&str) -> bool) -> Vec<(String, Vec<Waiting>)> {
        self.queues.extract_if(|k, _| !alive(k)).map(|(k, q)| (k, q.items)).collect()
    }

    /// Сессии с непустой очередью.
    pub(crate) fn waiting(&self) -> impl Iterator<Item = &str> {
        self.queues.iter().filter(|(_, q)| !q.items.is_empty()).map(|(k, _)| k.as_str())
    }

    /// Событие сессии `key`; `text` — оно ей идёт по состоянию сейчас. `bytes` — размер события, `max` — предел
    /// событий в очереди.
    pub(crate) fn event(&mut self, key: &str, ev: &Arc<TargetEvent>, bytes: usize, text: Option<String>, max: usize) -> Put {
        let Some(q) = self.queues.get_mut(key) else { return text.map_or(Put::Kept, Put::Now) };
        let (item, bytes) = match text {
            Some(t) if q.items.is_empty() => return Put::Now(t),
            Some(t) => {
                let n = t.len();
                (Item::Text(t), n)
            }
            None => (Item::Event(ev.clone()), bytes),
        };
        if q.events >= max || !self.backlog.admits(ev, bytes) {
            return Put::Lost;
        }
        q.events += 1;
        q.items.push((item, self.backlog.hold(bytes)));
        Put::Kept
    }

    /// Ответ или событие самой команды; `Some` — писать сейчас.
    pub(crate) fn text(&mut self, key: &str, text: String) -> Option<String> {
        match self.queues.get_mut(key) {
            Some(q) if !q.items.is_empty() => {
                let charge = self.backlog.hold(text.len());
                q.items.push((Item::Text(text), charge));
                None
            }
            _ => Some(text),
        }
    }

    /// Убрать события, о которых ещё не решено, если `covered`: они случились до включения и вошли в его повтор.
    pub(crate) fn forget(&mut self, key: &str, covered: impl Fn(&TargetEvent) -> bool) {
        let Some(q) = self.queues.get_mut(key) else { return };
        let before = q.items.len();
        q.items.retain(|i| !matches!(i, (Item::Event(e), _) if covered(e)));
        q.events -= before - q.items.len();
    }
}
