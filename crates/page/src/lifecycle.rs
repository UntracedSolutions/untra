//! Журнал событий жизненного цикла документов кадров (CDP `Page.lifecycleEvent`): точки, где
//! Blink зовёт `InspectorPageAgent::LifecycleEvent` (`probe::DidOpenDocument`,
//! `probe::DomContentLoadedEventFired`, `probe::LoadEventFired`).

use crate::worlds::FrameId;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::Instant;
use untra_dom::{Node, Window};
use untra_js::{Gc, Root, Scope};

/// Предел журнала: старые события уходят первыми.
pub const LIFECYCLE_LOG_ENTRIES: usize = 1000;

/// Событие жизненного цикла документа кадра.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LifecycleEvent {
    pub frame: FrameId,
    /// Документ кадра ([`crate::SubFrame::document`]); у главного кадра — 0.
    pub document: u64,
    pub kind: Lifecycle,
    /// Отметка события (Blink `base::TimeTicks::Now()` в пробе); у тишины сети — её начало.
    pub at: Instant,
}

/// Вид события ([`Lifecycle::name`] — имя CDP).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lifecycle {
    /// `document.open()` (Blink `Document::open` → `FrameLoader::DidExplicitOpen` →
    /// `probe::DidOpenDocument`): CDP `Page.documentOpened` и «init».
    Opened,
    /// После рассылки `DOMContentLoaded` (`Document::FinishedParsing`); у главного кадра ещё
    /// `Page.domContentEventFired`.
    DomContentLoaded,
    /// После рассылки `load` окна (`LocalDOMWindow::DispatchLoadEvent`); у главного кадра ещё
    /// `Page.loadEventFired`.
    Load,
    /// Не больше 2 запросов загрузчика главного кадра 0,5 с (`LocalFrame::NetworkBecameAlmostIdle`,
    /// [`crate::idleness`]); раз на документ.
    NetworkAlmostIdle,
    /// Ни одного запроса 0,5 с (`LocalFrame::NetworkBecameIdle`); раз на документ.
    NetworkIdle,
}

impl Lifecycle {
    pub fn name(self) -> &'static str {
        match self {
            Lifecycle::Opened => "init",
            Lifecycle::DomContentLoaded => "DOMContentLoaded",
            Lifecycle::Load => "load",
            Lifecycle::NetworkAlmostIdle => "networkAlmostIdle",
            Lifecycle::NetworkIdle => "networkIdle",
        }
    }
}

#[derive(Default)]
struct Inner {
    events: VecDeque<LifecycleEvent>,
    /// Окна, чей `load` отложен до конца загрузки кадров-потомков (Blink
    /// `Document::ShouldComplete`), с документом разбора.
    pending: Vec<Pending>,
    /// Задачи браузерного слоя после `load` главного кадра, в порядке подключения (манифест,
    /// ADR 107; иконка вкладки, ADR 102).
    main_load: Vec<MainLoad>,
    /// `load` главного кадра записан, подписчики ещё не вызваны ([`Lifecycles::settle`]).
    main_loaded: bool,
    /// Число записанных событий (с вытесненными): [`crate::Page::activity`].
    pushed: u64,
    /// Журнал сети страницы: `DOMContentLoaded` главного кадра запускает счёт тишины сети
    /// (`Document::FinishedParsing` → `IdlenessDetector::DomContentLoadedEventFired`).
    net: Option<crate::netlog::SharedLog>,
}

type MainLoad = Rc<dyn Fn(&mut Scope<'_, '_>)>;

/// `IdlenessDetector` как `TaskTimeObserver` рендерера.
struct QuietObserver(Lifecycles);

impl untra_js::event_loop::TaskObserver for QuietObserver {
    fn will_process(&self, start: Instant) {
        self.0.network_quiet(start);
    }

    fn did_process(&self, start: Instant, end: Instant) {
        let net = self.0.0.borrow().net.clone();
        if let Some(net) = net {
            crate::netlog::lock(&net).idle.task_done(start, end);
        }
    }
}

struct Pending {
    frame: FrameId,
    number: u64,
    window: Root<Window>,
    document: Root<Node>,
}

/// Общий журнал страницы (поток страницы).
#[derive(Clone, Default)]
pub(crate) struct Lifecycles(Rc<RefCell<Inner>>);

impl Lifecycles {
    pub(crate) fn push(&self, frame: FrameId, document: u64, kind: Lifecycle) {
        self.push_at(frame, document, kind, Instant::now());
    }

    /// Событие с отметкой `at` (тишина сети — её начало).
    pub(crate) fn push_at(&self, frame: FrameId, document: u64, kind: Lifecycle, at: Instant) {
        let mut l = self.0.borrow_mut();
        if kind == Lifecycle::DomContentLoaded
            && frame == FrameId::MAIN
            && let Some(net) = &l.net
        {
            crate::netlog::lock(net).idle.start(at);
        }
        if l.events.len() >= LIFECYCLE_LOG_ENTRIES {
            l.events.pop_front();
        }
        l.events.push_back(LifecycleEvent { frame, document, kind, at });
        l.pushed += 1;
        // Blink `ProgressTracker::ProgressCompleted` → `LocalFrame::UpdateFaviconURL`.
        if kind == Lifecycle::Load && frame == FrameId::MAIN {
            l.main_loaded = true;
        }
    }

    /// Счёт тишины сети главного кадра по журналу сети страницы.
    pub(crate) fn watch_network(&self, net: &crate::netlog::SharedLog) {
        self.0.borrow_mut().net = Some(net.clone());
    }

    /// `WillProcessTask` детектора тишины главного кадра: наступившая тишина — в журнал.
    pub(crate) fn network_quiet(&self, now: Instant) {
        let Some(net) = self.0.borrow().net.clone() else { return };
        let fired = crate::netlog::lock(&net).idle.check(now);
        for (almost, at) in fired {
            self.push_at(FrameId::MAIN, 0, if almost { Lifecycle::NetworkAlmostIdle } else { Lifecycle::NetworkIdle }, at);
        }
    }

    /// Задача разбора главного документа закончена ([`crate::idleness::Idleness::parse_done`]).
    pub(crate) fn parse_done(&self, now: Instant) {
        if let Some(net) = self.0.borrow().net.clone() {
            crate::netlog::lock(&net).idle.parse_done(now);
        }
    }

    /// Наблюдатель задач цикла для детектора тишины (держит журнал: снимается в `release_isolate`).
    pub(crate) fn task_observer(&self) -> Rc<dyn untra_js::event_loop::TaskObserver> {
        Rc::new(QuietObserver(self.clone()))
    }

    /// Через сколько проверить тишину сети ([`crate::idleness::Idleness::due`]).
    pub(crate) fn network_due(&self, now: Instant) -> Option<std::time::Duration> {
        let net = self.0.borrow().net.clone()?;
        crate::netlog::lock(&net).idle.due(now)
    }

    /// Начала тишины сети главного кадра (`IdlenessDetector::GetNetworkAlmostIdleTime`/`GetNetworkIdleTime`).
    pub(crate) fn network_times(&self) -> (Option<Instant>, Option<Instant>) {
        match self.0.borrow().net.clone() {
            Some(net) => crate::netlog::lock(&net).idle.times(),
            None => (None, None),
        }
    }

    /// Получатель `load` главного кадра (браузерный слой).
    pub(crate) fn on_main_load(&self, f: impl Fn(&mut Scope<'_, '_>) + 'static) {
        self.0.borrow_mut().main_load.push(Rc::new(f));
    }

    /// `load` окна `window` кадра `frame` (документ `number`) отложен; предел — как у журнала (старые уходят).
    pub(crate) fn defer<'s>(&self, cx: &mut Scope<'s, '_>, frame: FrameId, number: u64, window: Gc<'s, Window>) {
        let document = Root::new(window.document(cx));
        let mut l = self.0.borrow_mut();
        if l.pending.len() >= LIFECYCLE_LOG_ENTRIES {
            l.pending.remove(0);
        }
        l.pending.push(Pending { frame, number, window: Root::new(window), document });
    }

    /// Отложенный `load` кадра `frame` не наступит: кадр снят (Blink `FrameLoader::Detach` без
    /// `DispatchLoadEvent`), разбор прерван или документ открыт заново; корень окна — не держать.
    pub(crate) fn forget(&self, frame: FrameId) {
        self.0.borrow_mut().pending.retain(|p| p.frame != frame);
    }

    #[cfg(test)]
    pub(crate) fn pending(&self) -> usize {
        self.0.borrow().pending.len()
    }

    /// Отложенные `load`, которые уже разосланы, — в журнал по порядку
    /// откладывания; окна с другим документом — из ожидания.
    pub(crate) fn settle(&self, cx: &mut Scope<'_, '_>) {
        let pending = std::mem::take(&mut self.0.borrow_mut().pending);
        let mut left = Vec::new();
        for p in pending {
            let doc = p.document.get(cx);
            let window = p.window.get(cx);
            if !Gc::ptr_eq(window.document(cx), doc) {
                continue;
            }
            if window.load_dispatched(cx) {
                self.push(p.frame, p.number, Lifecycle::Load);
            } else {
                left.push(p);
            }
        }
        // Пока шла проверка, могли отложиться новые: они после прежних.
        let mut l = self.0.borrow_mut();
        left.append(&mut l.pending);
        l.pending = left;
        let fire = std::mem::take(&mut l.main_loaded);
        let subs = if fire { l.main_load.clone() } else { Vec::new() };
        drop(l);
        // Подписчики — замыкания, не задачи: вызов сразу за `load`, как `UpdateFaviconURL`.
        for f in subs {
            f(cx);
        }
    }

    pub(crate) fn pushed(&self) -> u64 {
        self.0.borrow().pushed
    }

    pub(crate) fn take(&self) -> Vec<LifecycleEvent> {
        self.0.borrow_mut().events.drain(..).collect()
    }
}

/// Кадр исполнителя и журнал страницы.
#[derive(Clone)]
pub(crate) struct Track {
    pub(crate) frame: FrameId,
    /// Номер документа кадра ([`LifecycleEvent::document`]).
    pub(crate) document: u64,
    pub(crate) log: Lifecycles,
}
