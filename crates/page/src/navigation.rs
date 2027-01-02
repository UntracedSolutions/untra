//! Навигация окна верхнего уровня, начатая страницей ([`untra_dom::TopNavigationHost`]): `dom`
//! отдаёт запрос, страница хранит его до [`crate::Page::take_requested_navigation`] — навигацию
//! своего окна (последняя выигрывает: новая отменяет прежнюю) и очередь новых окон (каждое
//! открывается);
//! исполняет запрос верхний крейт (загрузка нового документа, события CDP). Отказы песочницы и
//! схемы — сообщения консоли уровня `error` в журнал страницы.

use crate::{ConsoleLog, Url};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use untra_dom::{InitiatorKind, NavigationHandling, NavigationTarget, NewWindowDisposition, TopNavigation};

/// Запрошенная страницей навигация окна верхнего уровня ([`crate::Page::take_requested_navigation`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestedNavigation {
    /// URL нового документа; у перезагрузки — URL нынешнего документа.
    pub url: Url,
    pub kind: NavigationKind,
    /// Причина (CDP `Page.ClientNavigationReason`).
    pub reason: NavigationReason,
    /// URL документа окна-инициатора (окно страницы или кадр).
    pub initiator_url: Url,
    /// Происхождение этого документа на момент запроса (Chrome `initiator_origin`): у `about:blank` и `srcdoc` —
    /// унаследованное, у непрозрачного и у документа `file:` — `null` (`untra_dom::Window::origin_text`).
    pub initiator_origin: String,
    /// Тело отправки формы методом `POST`; `None` — `GET`.
    pub post: Option<NavigationPost>,
    /// Без реферера: `rel=noreferrer`, `referrerpolicy` ссылки или политика документа-инициатора —
    /// `no-referrer`. Прочие политики не передаются: поле вместо полной политики — долг SPEC
    /// (навигация верхнего уровня, смена вместе с проводом `untra-cli`).
    pub no_referrer: bool,
    /// Куда (CDP `Page.ClientNavigationDisposition`).
    pub disposition: NavigationDisposition,
    /// `window.name` нового окна (пусто у `_blank` и щелчка с модификатором; у `CurrentTab` — пусто).
    pub window_name: String,
    /// У нового окна будет `window.opener` (без `noopener`/`noreferrer`; у `_blank` — только
    /// с `rel=opener`).
    pub opener: bool,
    /// У инициатора была активация пользователя (`hasUserGesture`).
    pub user_activation: bool,
    /// Тело `post` — из записи истории, перезагрузку начал браузер ([`crate::Request::body_from_history`]); у запросов
    /// страницы, в том числе `location.reload()`, — `false`.
    pub post_from_history: bool,
    /// Сколько просьб нового окна после этой (с жестом или без жеста, как она) не поместилось в очередь
    /// ([`RequestedNavigation::enqueue`]).
    pub skipped: u32,
}

/// Предел очереди просьб новых окон на странице, с жестом и без жеста отдельно: защита памяти, пока просьбы никто не
/// забирает (Chrome открывает или блокирует их сразу).
const MAX_WINDOWS: usize = 256;

impl RequestedNavigation {
    /// Новое окно скрипта (`window.open`) без активации пользователя: Chrome блокирует его (`ShouldBlockPopup`,
    /// `components/blocked_content/popup_blocker.cc`), окна и запроса в сеть нет.
    pub fn is_blocked_popup(&self) -> bool {
        self.disposition != NavigationDisposition::CurrentTab && self.reason == NavigationReason::ScriptInitiated && !self.user_activation
    }

    /// Просьба нового окна — в конец очереди `queue`, где просьб с жестом и просьб без жеста не больше `max` каждых;
    /// лишняя не хранится, а считается в последней такой же ([`Self::skipped`]).
    pub fn enqueue(self, queue: &mut VecDeque<RequestedNavigation>, max: usize) {
        let same = |n: &&mut RequestedNavigation| n.user_activation == self.user_activation;
        if queue.iter_mut().filter(same).count() < max {
            queue.push_back(self);
        } else if let Some(last) = queue.iter_mut().rev().find(same) {
            last.skipped = last.skipped.saturating_add(self.skipped).saturating_add(1);
        }
    }
}

/// Обход истории навигацией.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavigationKind {
    /// Новая запись истории.
    Push,
    /// Замена нынешней записи (`location.replace`, тот же URL, скрипт или форма до `load`).
    Replace,
    /// Перезагрузка (`location.reload()`, `history.go(0)`; CDP `navigationType: reload`).
    Reload,
}

/// Причина навигации (Blink `ClientNavigationReason` → CDP `Page.ClientNavigationReason`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavigationReason {
    /// `anchorClick`.
    AnchorClick,
    /// `formSubmissionGet`.
    FormSubmissionGet,
    /// `formSubmissionPost`.
    FormSubmissionPost,
    /// `scriptInitiated` (`Location`, `window.open` в известное окно).
    ScriptInitiated,
    /// `reload`.
    Reload,
}

impl NavigationReason {
    /// Имя CDP.
    pub fn cdp_name(self) -> &'static str {
        match self {
            NavigationReason::AnchorClick => "anchorClick",
            NavigationReason::FormSubmissionGet => "formSubmissionGet",
            NavigationReason::FormSubmissionPost => "formSubmissionPost",
            NavigationReason::ScriptInitiated => "scriptInitiated",
            NavigationReason::Reload => "reload",
        }
    }
}

/// Где откроется документ (Blink `NavigationPolicy`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavigationDisposition {
    /// Эта вкладка.
    CurrentTab,
    /// Новая вкладка на переднем плане (`target=_blank`, Ctrl/⌘+Shift+щелчок).
    NewForegroundTab,
    /// Новая фоновая вкладка (Ctrl/⌘+щелчок, средняя кнопка).
    NewBackgroundTab,
    /// Новое окно (Shift+щелчок).
    NewWindow,
    /// Разделённый вид (Ctrl/⌘+Alt+щелчок).
    SplitView,
}

impl NavigationDisposition {
    /// Имя CDP (`Page.ClientNavigationDisposition`: `currentTab`, `newTab`, `newWindow`).
    pub fn cdp_name(self) -> &'static str {
        match self {
            NavigationDisposition::CurrentTab => "currentTab",
            NavigationDisposition::NewForegroundTab | NavigationDisposition::NewBackgroundTab | NavigationDisposition::SplitView => "newTab",
            NavigationDisposition::NewWindow => "newWindow",
        }
    }
}

/// Тело `POST` отправки формы.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NavigationPost {
    pub body: Vec<u8>,
    /// `Content-Type` (`application/x-www-form-urlencoded`, `text/plain`, `multipart/form-data; boundary=…`).
    pub content_type: String,
}

/// Хозяин навигации страницы.
pub(crate) struct TopNavigations {
    /// Навигация своего окна (`CurrentTab`).
    current: RefCell<Option<RequestedNavigation>>,
    /// Новые окна в порядке запроса.
    windows: RefCell<VecDeque<RequestedNavigation>>,
    console: ConsoleLog,
    /// Число запросов (с заменёнными): [`crate::Page::activity`].
    requested: Cell<u64>,
}

impl TopNavigations {
    pub(crate) fn new(console: ConsoleLog) -> Self {
        TopNavigations { current: RefCell::new(None), windows: RefCell::new(VecDeque::new()), console, requested: Cell::new(0) }
    }

    /// Сначала новые окна (по порядку), затем навигация своего окна.
    pub(crate) fn take(&self) -> Option<RequestedNavigation> {
        self.windows.borrow_mut().pop_front().or_else(|| self.current.borrow_mut().take())
    }

    pub(crate) fn requested(&self) -> u64 {
        self.requested.get()
    }

    /// Запрошен переход текущего окна.
    pub(crate) fn has_current(&self) -> bool {
        self.current.borrow().is_some()
    }

    pub(crate) fn has(&self) -> bool {
        self.current.borrow().is_some() || !self.windows.borrow().is_empty()
    }
}

impl untra_dom::TopNavigationHost for TopNavigations {
    fn request(&self, nav: TopNavigation) {
        let nav = convert(nav);
        // Blink `SecurityOrigin::CanDisplay`: локальный ресурс открывает только локальный документ.
        if nav.url.scheme() == "file" && nav.initiator_url.scheme() != "file" {
            let url = untra_url::without_userinfo(nav.url.as_str()).into_owned();
            return self.console_error(untra_dom::ConsoleSource::Security, format!("Not allowed to load local resource: {url}"));
        }
        self.requested.set(self.requested.get() + 1);
        if nav.disposition == NavigationDisposition::CurrentTab {
            *self.current.borrow_mut() = Some(nav);
        } else {
            nav.enqueue(&mut self.windows.borrow_mut(), MAX_WINDOWS);
        }
    }

    fn console_error(&self, source: untra_dom::ConsoleSource, message: String) {
        self.console.push_browser(source, "error", message);
    }
}

fn convert(nav: TopNavigation) -> RequestedNavigation {
    let kind = match nav.handling {
        NavigationHandling::Push => NavigationKind::Push,
        NavigationHandling::Replace => NavigationKind::Replace,
        NavigationHandling::Reload => NavigationKind::Reload,
    };
    let reason = match (nav.handling, nav.initiator.kind) {
        (NavigationHandling::Reload, _) => NavigationReason::Reload,
        (_, InitiatorKind::Link) => NavigationReason::AnchorClick,
        (_, InitiatorKind::Form) if nav.post.is_some() => NavigationReason::FormSubmissionPost,
        (_, InitiatorKind::Form) => NavigationReason::FormSubmissionGet,
        (_, InitiatorKind::Script) => NavigationReason::ScriptInitiated,
    };
    let (disposition, window_name, opener) = match nav.target {
        NavigationTarget::Current => (NavigationDisposition::CurrentTab, String::new(), false),
        NavigationTarget::New { name, opener, disposition } => {
            let d = match disposition {
                NewWindowDisposition::ForegroundTab => NavigationDisposition::NewForegroundTab,
                NewWindowDisposition::BackgroundTab => NavigationDisposition::NewBackgroundTab,
                NewWindowDisposition::Window => NavigationDisposition::NewWindow,
                NewWindowDisposition::SplitView => NavigationDisposition::SplitView,
            };
            (d, name, opener)
        }
    };
    RequestedNavigation {
        url: nav.url,
        kind,
        reason,
        initiator_url: nav.initiator.frame_url,
        initiator_origin: nav.initiator.frame_origin,
        post: nav.post.map(|p| NavigationPost { body: p.body, content_type: p.content_type }),
        no_referrer: nav.referrer_policy == Some("no-referrer"),
        disposition,
        window_name,
        opener,
        user_activation: nav.user_activation,
        post_from_history: false,
        skipped: 0,
    }
}
