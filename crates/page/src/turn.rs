//! Отрезки журналов страницы: исход отложенной команды ([`crate::Page::evaluate_later`]) закрывает отрезок — всё,
//! что журналы накопили до него. V8 шлёт ответ прямо из реакции промиса, между событиями; здесь журналы читают
//! после шага цикла, и место ответа среди событий хранит граница отрезка.

use crate::console::Calls;
use crate::frames::{FrameRecord, Frames, Inner};
use crate::remote::Settled;
use crate::{BindingCall, FileChooserOpening, FrameId, LifecycleEvent, Page};
use std::time::SystemTime;
use untra_dom::Node;
use untra_js::{Root, Scope};
use untra_js_core::glue;

/// Отрезок, закрытый исходом `settled`: события после прошлого отрезка и до исхода.
#[derive(Clone, Debug)]
pub struct Turn {
    /// `location.href` и записи истории документа ([`Page::history_entries`]).
    pub document: (String, (Vec<String>, usize)),
    pub frames: Vec<FrameRecord>,
    pub lifecycle: Vec<LifecycleEvent>,
    pub file_choosers: Vec<FileChooserOpening>,
    pub binding_calls: Vec<BindingCall>,
    /// Последние `seq` записи консоли и `order` исключения отрезка: старшие — после исхода.
    pub console: u64,
    pub order: u64,
    /// Отметка журнала сети ([`crate::NetWatch::changes_until`]).
    pub net: u64,
    pub at: SystemTime,
    pub settled: Settled,
}

/// [`Turn`], как он хранится: узлы полей — корни.
pub(crate) struct Cut {
    document: (String, (Vec<String>, usize)),
    frames: Vec<FrameRecord>,
    lifecycle: Vec<LifecycleEvent>,
    opened: Vec<(Root<Node>, FrameId, bool)>,
    calls: Calls,
    console: u64,
    order: u64,
    net: u64,
    at: SystemTime,
    settled: Settled,
}

impl Inner {
    /// Исход `settled` случился: накопленное журналами — в отрезок перед ним.
    pub(crate) fn close_turn(&self, cx: &mut Scope<'_, '_>, settled: Settled) {
        let log = self.console();
        let (console, order, net, calls) = log.cut(settled.token);
        let cut = Cut {
            document: self.top_history(cx),
            frames: self.take_records(),
            lifecycle: self.lifecycle.take(),
            opened: self.opened.take(),
            calls,
            console,
            order,
            net,
            at: SystemTime::now(),
            settled,
        };
        self.turns.borrow_mut().push_back(cut);
    }
}

impl Frames {
    pub(crate) fn close_turn(&self, cx: &mut Scope<'_, '_>, settled: Settled) {
        self.inner().close_turn(cx, settled);
    }
}

impl Page {
    /// Первый закрытый отрезок. `None` — журналы [`Page::take_frame_events`], [`Page::take_lifecycle_events`],
    /// [`Page::take_file_choosers`] и [`Page::take_binding_calls`] отдают то, что случилось после последнего исхода:
    /// их читают, когда отрезков не осталось. Записи консоли и исключения отрезка — [`Page::console_log_after`] и
    /// [`Page::exceptions_after`] до его `console` и `order`. Журнал сети стоит на отрезке для
    /// [`crate::NetWatch::changes_fenced`] до [`Page::release_turn`].
    pub fn take_turn(&mut self) -> Option<Turn> {
        let cut = self.frames.inner().turns.borrow_mut().pop_front()?;
        Some(Turn {
            document: cut.document,
            frames: cut.frames,
            lifecycle: cut.lifecycle,
            file_choosers: self.openings(cut.opened),
            binding_calls: self.received(cut.calls),
            console: cut.console,
            order: cut.order,
            net: cut.net,
            at: cut.at,
            settled: cut.settled,
        })
    }

    /// Ответ ожидания `token` отправлен: сеть после его исхода открыта для [`crate::NetWatch::changes_fenced`].
    pub fn release_turn(&self, token: u64) {
        crate::netlog::lock(&self.net_log).release(token);
    }

    /// Страница уходит: её ожидания завершаются ошибкой `error` ([`Page::take_turn`]).
    pub fn end_waits(&mut self, error: &str) {
        let frames = self.frames.clone();
        let ended = frames.state().remotes.end_all(error);
        if ended.is_empty() {
            return;
        }
        self.with_scope(|scope, _| {
            for settled in ended {
                frames.close_turn(glue::cx(scope), settled);
            }
        });
    }
}
