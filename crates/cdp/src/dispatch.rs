//! Диспетчер одного соединения: JSON-сообщение внутрь — ответ и события наружу. Без ввода-вывода.

use crate::protocol::{browser, target};
use crate::types::*;
use crate::hub::{Hub, TargetEvent};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// Включённые домены сессии: события страничных доменов идут только включившим (как у Chrome).
#[derive(Default, Clone)]
struct SessionState {
    enabled: BTreeSet<String>,
    lifecycle: bool,
    /// Присоединена с `waitForDebuggerOnStart`: цель на паузе до `Runtime.runIfWaitingForDebugger`.
    waiting: bool,
    /// Присоединена `setAutoAttach`, а не `attachToTarget` (`TargetHandler::auto_attached_sessions_`).
    auto: bool,
}

/// Снимок маршрутов страничных событий соединения на момент начала команды: события присоединённых до неё сессий
/// можно писать клиенту, пока команда исполняется (иначе они копятся до ответа — на долгой раскладке это десятки секунд).
/// (ключ состояния, targetId, включённые домены, lifecycle)
type Route = (String, String, BTreeSet<String>, bool);

/// Маршруты соединения: по ним шина решает, что ему адресовано, а [`LiveRoutes`] — что писать, пока соединение у команды.
#[derive(Default)]
struct Routes {
    list: Vec<Route>,
    /// Исполняемые команды, меняющие маршруты: ключ сессии и [`switched`]. Их события уже могут быть нужны: команда
    /// подействовала раньше, чем соединение узнало её итог.
    changing: Vec<(String, String)>,
    /// Сессии с `setDiscoverTargets` и цели, о которых они знают: (ключ, targetId).
    known: BTreeSet<(String, String)>,
    discover: bool,
    /// Исполняется `setDiscoverTargets`.
    discovering: bool,
    /// Новые цели присоединяются с паузой (`setAutoAttach {waitForDebuggerOnStart}`).
    pausing: bool,
}

impl Routes {
    /// Нужно ли страничное событие цели какой-нибудь сессии — сейчас или по итогу исполняемой команды.
    fn may_reach(&self, target: &str, method: &str, params: &Value) -> bool {
        let mut routes = self.list.iter().filter(|(_, t, ..)| t == target);
        if let Some(only) = session_only(params) {
            return routes.any(|(k, ..)| k == only);
        }
        let domain = domain(method);
        routes.any(|(k, _, enabled, lifecycle)| {
            let changing = |what: &str| self.changing.iter().any(|(c, w)| c == k && w == what);
            (always_on(domain) || enabled.contains(domain) || changing(domain)) && (method != LIFECYCLE || *lifecycle || changing(LIFECYCLE))
        })
    }
}

const LIFECYCLE: &str = "Page.lifecycleEvent";

fn domain(method: &str) -> &str {
    method.split_once('.').map_or(method, |(d, _)| d)
}

/// У `Input` и `Tracing` нет `enable`: их события идут без включения.
fn always_on(domain: &str) -> bool {
    matches!(domain, "Input" | "Tracing")
}

/// Что включает или выключает команда: домен или [`LIFECYCLE`]; `None` — маршрутов она не меняет.
fn switched(method: &str) -> Option<&str> {
    match method.split_once('.')? {
        (d, "enable" | "disable") => Some(d),
        ("Page", "setLifecycleEventsEnabled") => Some(LIFECYCLE),
        _ => None,
    }
}

/// Команда, чей ответ может быть отложен (`DevToolsSession::pending_messages_`).
struct OpenCall {
    id: i64,
    /// `sessionId` запроса (им помечается ответ).
    session: Option<String>,
    /// Ключ состояния сессии.
    key: String,
    target: String,
    /// Команда исполнена, ответ отложен.
    later: bool,
}

/// Команды соединения по номеру: начатые и ждущие отложенного ответа.
#[derive(Default)]
struct OpenCalls {
    calls: BTreeMap<u64, OpenCall>,
    /// Погибшие цели: отложенного ответа от них не будет.
    crashed: BTreeSet<String>,
}

impl OpenCalls {
    /// Отложенные ответы, которые событие даёт этому соединению, с ключами их сессий; чужой номер — ни одного.
    fn answer(&mut self, ev: &TargetEvent) -> Vec<(String, String)> {
        match ev {
            TargetEvent::Reply { token, result, .. } => self.calls.remove(token).map(|c| (c.key, reply_text(c.id, result, c.session.as_deref()))).into_iter().collect(),
            TargetEvent::Crashed(target) => {
                self.crashed.insert(target.clone());
                self.calls.extract_if(.., |_, c| c.later && c.target == *target).map(|(_, c)| (c.key.clone(), crashed_text(&c))).collect()
            }
            _ => Vec::new(),
        }
    }

    /// Команда исполнена, её ответ отложен. `Some` — ответа уже не будет: цель погибла.
    fn defer(&mut self, token: u64) -> Option<String> {
        let c = self.calls.get_mut(&token)?;
        if !self.crashed.contains(&c.target) {
            c.later = true;
            return None;
        }
        self.calls.remove(&token).map(|c| crashed_text(&c))
    }
}

fn texts(answers: Vec<(String, String)>) -> Vec<String> {
    answers.into_iter().map(|(_, t)| t).collect()
}

/// Ответ команде погибшей цели (`kTargetCrashedMessage`, `content/browser/devtools/devtools_session.cc`).
fn crashed_text(c: &OpenCall) -> String {
    reply_text(c.id, &Err(CdpError::server("Target crashed")), c.session.as_deref())
}

/// Номера команд, одни на процесс: по ним `Backend` возвращает отложенные ответы через общую шину.
static NEXT_TOKEN: AtomicU64 = AtomicU64::new(1);

fn locked<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(crate) struct LiveRoutes {
    cfg: Arc<Config>,
    /// [`Routes::known`] до команды.
    known: BTreeSet<(String, String)>,
    /// Общий с соединением список: обновляется по окончании каждой команды (включая `*.disable`, `detachFromTarget`),
    /// так что отключённой и отсоединённой сессии события не пишутся.
    routes: Arc<Mutex<Routes>>,
    /// Цели, у которых уже есть отложенное событие: их последующие события идут за ним (порядок внутри цели).
    held: BTreeSet<String>,
    /// Общие с соединением команды, ждущие отложенного ответа.
    open: Arc<Mutex<OpenCalls>>,
    backend: Arc<dyn Backend>,
}

impl LiveRoutes {
    /// Клиент ушёл, а соединение ещё у команды: его сессии закрываются, не дожидаясь её, — стоящая на их паузе цель не
    /// держится. Открытые самой командой закроет [`Connection`]; он закроет повторно и эти. Может ждать страницу.
    pub(crate) fn close_sessions(&self) {
        let sessions: Vec<(String, String)> = locked(&self.routes).list.iter().map(|(key, target, ..)| (key.clone(), target.clone())).collect();
        for (key, target) in sessions {
            self.backend.session_closed(&key, &target);
        }
    }

    /// Ответы, которые событие даёт командам соединения ([`Connection::answer`]).
    pub(crate) fn answer(&self, ev: &TargetEvent) -> Vec<(String, String)> {
        locked(&self.open).answer(ev)
    }

    /// Цели, о которых браузерным сессиям сообщила сама команда: `targetCreated` — среди её сообщений, и события этих целей
    /// идут за ними.
    pub(crate) fn announced(&self) -> BTreeSet<String> {
        locked(&self.routes).known.difference(&self.known).map(|(_, id)| id.clone()).collect()
    }

    /// `Some(сообщения)` — писать сразу; `None` — отложить до ответа на команду.
    pub(crate) fn route(&mut self, ev: &TargetEvent) -> Option<Vec<String>> {
        if let TargetEvent::Changed(t, attached) = ev {
            let routes = locked(&self.routes);
            // О незнакомой до команды цели сообщает, быть может, она сама (`createTarget`): её сообщения ещё не записаны.
            let of = |known: &BTreeSet<(String, String)>| known.iter().filter(|(_, id)| *id == t.id).cloned().collect::<Vec<_>>();
            let before = of(&self.known);
            let unknown = routes.discover && (before.is_empty() || before != of(&routes.known));
            if routes.discovering || unknown || self.held.contains(&t.id) {
                drop(routes);
                self.held.insert(t.id.clone());
                return None;
            }
            return Some(routes.known.iter().filter(|(_, id)| *id == t.id).map(|(key, _)| changed_message(&self.cfg, t, *attached, key).to_string()).collect());
        }
        let TargetEvent::Page { target, method, params } = ev else {
            match ev {
                TargetEvent::Created(t) => self.held.insert(t.id.clone()),
                TargetEvent::Destroyed(id) => self.held.insert(id.clone()),
                TargetEvent::Reply { target, .. } | TargetEvent::Crashed(target) if !self.held.contains(target) => return Some(texts(locked(&self.open).answer(ev))),
                // Состояние сессии сейчас у браузерной команды.
                TargetEvent::Enabled { target, .. } => self.held.insert(target.clone()),
                _ => false,
            };
            return None;
        };
        if self.held.contains(target) {
            return None;
        }
        let domain = domain(method);
        let wants = |enabled: &BTreeSet<String>, lifecycle: bool| (always_on(domain) || enabled.contains(domain)) && (method != LIFECYCLE || lifecycle);
        let routes = locked(&self.routes);
        if let Some(only) = session_only(params) {
            if routes.list.iter().any(|(k, t, ..)| k == only && t == target) {
                return Some(vec![targeted_text(method, params, only)]);
            }
            drop(routes);
            self.held.insert(target.clone());
            return None;
        }
        let mut out = Vec::new();
        let mut missed = false;
        for (k, _, en, lc) in routes.list.iter().filter(|(_, t, ..)| t == target) {
            if wants(en, *lc) {
                out.push(event_text(method, params, session_id(k)));
            } else {
                missed = true;
            }
        }
        drop(routes);
        // Событие, которое снимок не доставил кому-то из сессий цели (или никому), могло стать нужным по итогам команды
        // (включила домен): оно и все следующие события цели — в отложенные, порядок внутри цели сохраняется.
        if missed || out.is_empty() {
            self.held.insert(target.clone());
            return None;
        }
        Some(out)
    }
}

/// Что делать с сообщением клиента (`Connection::begin`).
pub(crate) enum Step {
    /// Ответ готов без исполнения (ошибка разбора, неизвестная сессия, ответ самого крейта).
    Done(Vec<String>),
    /// Команда браузерной сессии: исполняется с соединением целиком (`Connection::browser_step`).
    Browser(Request),
    /// Команда сессии цели: вызов `Backend` без соединения (`PageCall::run`).
    Page(Box<PageCall>),
}

/// Методы, которые Chrome шлёт агенту страницы мимо очереди главного потока (`ShouldSendOnIO`,
/// `content/browser/devtools/devtools_session.cc:31-48`; отсортированы, как там).
const IO_METHODS: [&str; 13] = [
    "Debugger.getPossibleBreakpoints",
    "Debugger.getScriptSource",
    "Debugger.getStackTrace",
    "Debugger.pause",
    "Debugger.removeBreakpoint",
    "Debugger.resume",
    "Debugger.setBreakpoint",
    "Debugger.setBreakpointByUrl",
    "Debugger.setBreakpointsActive",
    "Emulation.setScriptExecutionDisabled",
    "Page.crash",
    "Performance.getMetrics",
    "Runtime.terminateExecution",
];

/// Команда сессии цели, исполняемая вне цикла соединения (`Backend` может ждать страницу).
pub(crate) struct PageCall {
    id: i64,
    /// `sessionId` запроса (им помечается ответ).
    session: Option<String>,
    /// Ключ состояния сессии (`PAGE_KEY` с номером у страничной точки).
    key: String,
    target: String,
    method: String,
    params: Value,
    /// Состояние сессии до `X.disable` — для отката при ошибке.
    undo: Option<SessionState>,
    /// `Runtime.runIfWaitingForDebugger` снял паузу цели: вызвать `session_resumed`.
    resume: bool,
    /// Номер команды для отложенного ответа; `None` — отложенному ответу прийти неоткуда (нет шины).
    token: Option<u64>,
    /// Команду оборвало закрытие цели: ответа нет (`closeTarget` при занятой странице, съёмка 157).
    cut: bool,
    /// `Backend::page_command_arrived`: до начала исполнения.
    waiting: Option<Arc<dyn std::any::Any + Send + Sync>>,
    backend: Arc<dyn Backend>,
    human: Option<Arc<crate::human::HumanInput>>,
}

impl PageCall {
    /// Очередь, в которой команда ждёт предыдущих: команды сессии идут агенту страницы по одной трубе и исполняются
    /// главным потоком по порядку (`DevToolsSession::FallThrough`/`DispatchToAgent`, `devtools_session.cc:428-461`,
    /// `490-517`). Мимо этой очереди, но по порядку между собой (своя очередь сессии): `Fetch.*` обрабатывает только
    /// браузер, по порядку прихода на потоке UI (`FetchHandler`, ответ по своему обратному вызову,
    /// `content/browser/devtools/protocol/fetch_handler.cc:427-437`); методы `IO_METHODS` идут агенту через поток IO;
    /// `Page.handleJavaScriptDialog` — браузерный `PageHandler` (`page_handler.cc:1792`): скрипт, открывший диалог,
    /// держит очередь сессии до этого ответа.
    /// Следующие команды той же сессии не начинаются, пока эта команда `Fetch.*` не обработана (`Pipe::accept`).
    pub(crate) fn lane(&self) -> String {
        let side = if self.is_fetch() {
            "\u{1}Fetch"
        } else if IO_METHODS.binary_search(&self.method.as_str()).is_ok() {
            "\u{1}IO"
        } else if self.method == "Page.handleJavaScriptDialog" {
            "\u{1}Dialog"
        } else {
            ""
        };
        format!("{}{side}", self.key)
    }

    /// Команда может изменить, каким сессиям цели идут её события (`X.enable`/`X.disable`, `setLifecycleEventsEnabled`):
    /// события, пришедшие сессии за время её исполнения, судятся по состоянию после неё. Не те, чьё место называет бэкенд.
    pub(crate) fn changes_routes(&self) -> bool {
        !(self.token.is_some() && self.backend.marks_enable(&self.method)) && switched(&self.method).is_some()
    }

    /// Команда `FetchHandler` браузера: исполняется в момент прихода, раньше пришедших следом команд сессии.
    pub(crate) fn is_fetch(&self) -> bool {
        self.method.starts_with("Fetch.")
    }

    /// Подействовала при приходе (`Backend::page_command_arrived`) и ещё не начата.
    pub(crate) fn arrived(&self) -> bool {
        self.waiting.is_some()
    }

    /// Исполнение после обрыва соединения: ответа нет, события страницы достаются прочим соединениям.
    pub(crate) fn run_unanswered(mut self, hub: &Hub) {
        if let Some(a) = self.waiting.take()
            && !self.backend.page_command_starts(&self.key, &self.target, &self.method, &self.params, a)
        {
            return;
        }
        let r = self.run();
        self.ended_unanswered(r, hub);
    }

    /// Итог команды, кончившейся после обрыва соединения: событиям страницы ответ не нужен.
    pub(crate) fn ended_unanswered(&self, r: Result<PageReply, CdpError>, hub: &Hub) {
        for (method, params) in r.map(|r| r.after).unwrap_or_default() {
            hub.page(&self.target, method, params);
        }
    }

    /// [`Self::run`] начатой команды: ошибка при уже закрытой цели — не её итог, если соединение узнает о закрытии.
    pub(crate) fn run_started(&mut self) -> Result<PageReply, CdpError> {
        let r = self.run();
        self.cut = r.is_err() && self.backend.announces_closed_targets() && !self.backend.targets().iter().any(|t| t.id == self.target);
        r
    }

    pub(crate) fn target(&self) -> &str {
        &self.target
    }

    /// Ключ сессии (`PAGE_KEY` с номером у страничной точки).
    pub(crate) fn key(&self) -> &str {
        &self.key
    }

    /// Исполнение в `Backend` (блокирующее: навигация, скрипт).
    pub(crate) fn run(&self) -> Result<PageReply, CdpError> {
        if self.method == "Runtime.runIfWaitingForDebugger" {
            if self.resume {
                self.backend.session_resumed(&self.key, &self.target);
            }
            return Ok(PageReply { result: json!({}), ..Default::default() });
        }
        let mut params = std::borrow::Cow::Borrowed(&self.params);
        if let Some(h) = &self.human {
            let plan = h.plan(&self.target, &self.params);
            if let Some(p) = plan.params {
                params = std::borrow::Cow::Owned(p);
            }
            let run = |pre: Vec<(f64, Value)>, last_delay: f64| -> Result<(), CdpError> {
                for (delay, step) in pre {
                    crate::human::pause(delay);
                    self.backend.page_session_command_in(&self.key, &self.target, &self.method, &step)?;
                }
                crate::human::pause(last_delay);
                Ok(())
            };
            run(plan.pre, plan.delay_before_ms)?;
            // Путь уже в странице (наведение могло изменить вёрстку): сдвинутая точка ещё та же цель?
            if let Some(back) = plan.check.and_then(|c| h.recheck(&self.target, &self.params, c)) {
                run(back.pre, back.delay_before_ms)?;
                params = std::borrow::Cow::Borrowed(&self.params);
            }
        }
        let reply = match self.token {
            Some(t) => self.backend.page_session_command_later(&self.key, &self.target, &self.method, &params, t)?,
            None => self.backend.page_session_command_in(&self.key, &self.target, &self.method, &params)?,
        };
        if let Some(h) = &self.human {
            h.done(&self.target, &params);
        }
        Ok(reply)
    }
}

/// Начало ключа состояния соединения страничной точки, дальше его номер: прямые соединения одной цели — разные сессии
/// (`DevToolsSession` у каждого своя), и по ключу `Backend` ведёт их домены, привязки и ожидания.
const PAGE_KEY: &str = "page:";

/// Номера соединений страничных точек, одни на процесс.
static NEXT_PAGE: AtomicU64 = AtomicU64::new(1);

/// `sessionId` сообщений сессии цели; у соединения страничной точки его нет.
fn session_id(key: &str) -> Option<&str> {
    (!key.starts_with(PAGE_KEY)).then_some(key)
}

impl Drop for Connection {
    /// Обрыв соединения разбирает его сессии (как `DevToolsSession` Chrome при закрытии клиента).
    fn drop(&mut self) {
        let mut closed: Vec<(String, String)> = std::mem::take(&mut self.sessions).into_iter().collect();
        if let Some(target) = self.page.take() {
            closed.push((std::mem::take(&mut self.page_key), target));
        }
        let conn = self.conn_id();
        let hub = self.hub.take().map(|(h, _)| h);
        // `session_closed` может ждать поток страницы: в задаче tokio это блокировка рабочего потока (и взаимная с событиями).
        let backend = self.backend.clone();
        let run = move || {
            for (sid, target) in closed {
                backend.session_closed(&sid, &target);
                if let Some(h) = &hub {
                    h.detached(conn, &target, backend.targets().iter().find(|t| t.id == target));
                }
            }
            backend.connection_closed(conn);
        };
        match tokio::runtime::Handle::try_current() {
            Ok(h) => {
                h.spawn_blocking(run);
            }
            Err(_) => run(),
        }
    }
}

pub struct Connection {
    cfg: Arc<Config>,
    backend: Arc<dyn Backend>,
    /// Ключ браузерной сессии (`""` — корневая, без `sessionId`) → (`setDiscoverTargets`, `setAutoAttach`, `waitForDebuggerOnStart`): у каждой свои.
    browser_flags: BTreeMap<String, (bool, bool, bool)>,
    /// Ключи браузерных сессий, вызвавших `Browser.setDownloadBehavior {eventsEnabled: true}`: только им идут `Browser.download*`.
    download_events: BTreeSet<String>,
    /// sessionId → targetId.
    sessions: BTreeMap<String, String>,
    /// sessionId → ключ браузерной сессии, чей `Target.attachedToTarget` её создал (`TargetHandler::frontend_`): её же `detachedFromTarget`.
    owners: BTreeMap<String, String>,
    state: BTreeMap<String, SessionState>,
    closing: bool,
    /// Цели прямого соединения больше нет: сессии цели тоже.
    gone: bool,
    hub: Option<(Arc<Hub>, u64)>,
    /// Соединение страничной точки `/devtools/page/<id>`: команды без `sessionId` идут этой цели.
    page: Option<String>,
    /// Ключ состояния страничной точки (`PAGE_KEY` с номером соединения).
    page_key: String,
    /// (ключ браузерной сессии, targetId), уже присоединённые её `setAutoAttach`: повторное `Created` второго `attachedToTarget` не даёт.
    auto_attached: BTreeSet<(String, String)>,
    /// (ключ браузерной сессии, targetId), о которых ей ушло `targetCreated`: `targetDestroyed` — только о них
    /// (`TargetHandler::reported_hosts_`, `target_handler.cc:1489-1509`).
    reported: BTreeSet<(String, String)>,
    /// События `PageReply::after`: публикуются после записи ответа.
    deferred: Vec<(String, String, Value)>,
    /// `PageReply::until_sent`: отпускаются после записи ответа.
    until_sent: Vec<Arc<dyn std::any::Any + Send + Sync>>,
    /// Человекоподобный `Input.dispatchMouseEvent` (флаг сервера); `None` — как у Chrome.
    human: Option<Arc<crate::human::HumanInput>>,
    /// Маршруты страничных событий: отбор на шине и запись во время команды (`LiveRoutes`).
    live: Arc<Mutex<Routes>>,
    /// Начатые команды сессий целей и ждущие отложенного ответа.
    open: Arc<Mutex<OpenCalls>>,
}

fn wire(cfg: &Config, t: &TargetInfo, attached: bool) -> target::TargetInfo {
    target::TargetInfo {
        target_id: t.id.clone(),
        r#type: t.kind.clone(),
        title: t.title.clone(),
        url: t.url.clone(),
        attached,
        parent_id: None,
        can_access_opener: t.can_access_opener,
        opener_id: t.opener_id.clone(),
        opener_frame_id: None,
        parent_frame_id: None,
        browser_context_id: Some(t.browser_context_id.clone().unwrap_or_else(|| cfg.browser_context_id.clone())),
        subtype: None,
        embedder_data: None,
    }
}

/// `Target.targetInfoChanged` браузерной сессии `key`.
fn changed_message(cfg: &Config, t: &TargetInfo, attached: bool, key: &str) -> Value {
    let mut m = json!({"method": TARGET_INFO_CHANGED, "params": {"targetInfo": wire(cfg, t, attached)}});
    tag(&mut m, key);
    m
}

/// Событие браузерной сессии `key` помечается её `sessionId` (корневая сессия — без него).
fn tag(m: &mut Value, key: &str) {
    if !key.is_empty() {
        m["sessionId"] = json!(key);
    }
}

/// Ключ `params` страничного события `Backend`: событие — только этой сессии цели, независимо от включённых доменов
/// (`Runtime.bindingCalled` у V8 получают добавившие привязку). Клиенту ключ не уходит.
const SESSION_ONLY: &str = "untraSession";

fn session_only(params: &Value) -> Option<&str> {
    params.get(SESSION_ONLY).and_then(Value::as_str)
}

/// Сообщение адресного события сессии с ключом `key`.
fn targeted_text(method: &str, params: &Value, key: &str) -> String {
    let mut params = params.clone();
    if let Some(p) = params.as_object_mut() {
        p.remove(SESSION_ONLY);
    }
    event_text(method, &params, session_id(key))
}

/// Событие страницы без глубокой копии `params` (кадры скриншотов и дерева DOM большие).
fn event_text(method: &str, params: &Value, session: Option<&str>) -> String {
    #[derive(serde::Serialize)]
    struct Ev<'a> {
        method: &'a str,
        params: &'a Value,
        #[serde(rename = "sessionId", skip_serializing_if = "Option::is_none")]
        session_id: Option<&'a str>,
    }
    serde_json::to_string(&Ev { method, params, session_id: session }).expect("Value сериализуется")
}

/// Ответ на команду без копии `result`.
fn reply_text(id: i64, result: &Result<Value, CdpError>, session: Option<&str>) -> String {
    #[derive(serde::Serialize)]
    struct Reply<'a> {
        id: i64,
        #[serde(skip_serializing_if = "Option::is_none")]
        result: Option<&'a Value>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<Value>,
        #[serde(rename = "sessionId", skip_serializing_if = "Option::is_none")]
        session_id: Option<&'a str>,
    }
    let (result, error) = match result {
        Ok(r) => (Some(r), None),
        Err(e) => (None, Some(e.to_json())),
    };
    serde_json::to_string(&Reply { id, result, error, session_id: session }).expect("Value сериализуется")
}

fn params<T: DeserializeOwned>(v: &Value) -> Result<T, CdpError> {
    let v = if v.is_null() { json!({}) } else { v.clone() };
    serde_json::from_value(v).map_err(|e| CdpError::invalid_params(e.to_string()))
}

impl Connection {
    pub fn new(cfg: Arc<Config>, backend: Arc<dyn Backend>) -> Self {
        Connection { cfg, backend, browser_flags: BTreeMap::new(), download_events: BTreeSet::new(), sessions: BTreeMap::new(), owners: BTreeMap::new(), state: BTreeMap::new(), closing: false, gone: false, hub: None, page: None, page_key: String::new(), deferred: Vec::new(), until_sent: Vec::new(), auto_attached: BTreeSet::new(), reported: BTreeSet::new(), human: None, live: Arc::default(), open: Arc::default() }
    }

    /// Включает человекоподобный `Input.dispatchMouseEvent` для соединения (ADR 016 п. 7).
    pub fn with_human_input(mut self, human: Option<Arc<crate::human::HumanInput>>) -> Self {
        self.human = human;
        self
    }

    /// Подписка на события других соединений: `id` из `Hub::subscribe`.
    pub(crate) fn with_hub(mut self, hub: Arc<Hub>, id: u64) -> Self {
        let (open, live) = (self.open.clone(), self.live.clone());
        hub.only(id, move |ev| match ev {
            TargetEvent::Reply { token, .. } | TargetEvent::Enabled { token, .. } => locked(&open).calls.contains_key(token),
            TargetEvent::Page { target, method, params } => locked(&live).may_reach(target, method, params),
            TargetEvent::Changed(..) => {
                let live = locked(&live);
                live.discover || live.discovering
            }
            _ => true,
        });
        let live = self.live.clone();
        hub.pausing(id, move || locked(&live).pausing);
        // Сессия страничной точки — такая же сессия цели.
        if let Some(t) = self.page.as_deref().and_then(|id| self.find(id)) {
            hub.attached(id, &t);
        }
        self.hub = Some((hub, id));
        self
    }

    /// Соединение страничной точки.
    pub fn for_page(cfg: Arc<Config>, backend: Arc<dyn Backend>, target: String) -> Self {
        let mut c = Self::new(cfg, backend);
        c.page_key = format!("{PAGE_KEY}{}", NEXT_PAGE.fetch_add(1, Ordering::Relaxed));
        c.state.insert(c.page_key.clone(), SessionState::default());
        c.backend.session_opened(&c.page_key, &target);
        c.page = Some(target);
        c.sync_live();
        c
    }

    /// Публикует накопленные `PageReply::after` (вызывать после записи ответа): получат все, включая это соединение.
    pub(crate) fn flush_deferred(&mut self) {
        let evs = std::mem::take(&mut self.deferred);
        if let Some((h, _)) = &self.hub {
            for (target, method, params) in evs {
                h.page(&target, method, params);
            }
        }
        self.until_sent.clear();
    }

    fn publish(&self, ev: TargetEvent) {
        if let Some((h, id)) = &self.hub {
            h.publish(Some(*id), ev);
        }
    }

    /// Снимок маршрутов для событий, приходящих во время команды.
    /// `held` — цели, у которых уже есть отложенные события (их следующие события идут за ними).
    pub(crate) fn live_routes(&self, held: BTreeSet<String>) -> LiveRoutes {
        self.sync_live();
        LiveRoutes { cfg: self.cfg.clone(), known: locked(&self.live).known.clone(), routes: self.live.clone(), held, open: self.open.clone(), backend: self.backend.clone() }
    }

    fn sync_live(&self) {
        let mut routes = Vec::new();
        if let (Some(p), Some(st)) = (&self.page, self.state.get(&self.page_key)) {
            routes.push((self.page_key.clone(), p.clone(), st.enabled.clone(), st.lifecycle));
        }
        for (sid, t) in &self.sessions {
            if let Some(st) = self.state.get(sid) {
                routes.push((sid.clone(), t.clone(), st.enabled.clone(), st.lifecycle));
            }
        }
        // Отсоединённой сессии отложенных ответов не будет (`DevToolsSession` уничтожается вместе с `pending_messages_`).
        locked(&self.open).calls.retain(|_, c| routes.iter().any(|(k, ..)| *k == c.key));
        let discover = |key: &String| self.browser_flags.get(key).is_some_and(|f| f.0);
        let known = self.reported.union(&self.auto_attached).filter(|(key, _)| discover(key)).cloned().collect();
        let mut live = locked(&self.live);
        (live.list, live.known, live.discover) = (routes, known, self.browser_flags.values().any(|f| f.0));
        live.pausing = self.browser_flags.values().any(|f| f.1 && f.2);
    }

    /// Событие другого соединения или страницы → сообщения для отправки.
    pub fn on_event(&mut self, ev: &TargetEvent) -> Vec<String> {
        let mut out = Vec::new();
        match ev {
            TargetEvent::Reply { .. } | TargetEvent::Crashed(_) => return texts(self.answer(ev)),
            TargetEvent::Enabled { .. } => return self.enabled(ev).map(|(_, msgs)| msgs).unwrap_or_default(),
            // В `targets()` цель появляется раньше этого события. Уже закрытая: её `Destroyed` мог пройти до него, и
            // присоединённую сессию никто бы не отсоединил.
            TargetEvent::Created(t) if self.backend.targets().iter().any(|x| x.id == t.id) => self.created(t, &mut out),
            TargetEvent::Created(_) => {}
            TargetEvent::Changed(t, attached) => self.changed(t, *attached, &mut out),
            TargetEvent::Destroyed(id) => {
                self.destroyed(id, &mut out);
                // `DevToolsAgentHostClientImpl::AgentHostClosed` (`devtools_http_handler.cc:360-374`): домен `Inspector`
                // для этого не включают.
                if self.page.as_deref() == Some(id.as_str()) {
                    (self.closing, self.gone) = (true, true);
                    out.push(json!({"method": "Inspector.detached", "params": {"reason": "target_closed"}}));
                }
            }
            TargetEvent::Browser { method, params } => {
                if self.page.is_none() {
                    return std::iter::once("").chain(self.sessions.iter().filter(|(_, t)| **t == self.cfg.browser_id).map(|(s, _)| s.as_str())).filter(|k| self.download_events.contains(*k)).map(|k| event_text(method, params, Some(k).filter(|k| !k.is_empty()))).collect();
                }
            }
            TargetEvent::Page { target, .. } => return self.sessions_of(target).filter_map(|k| self.page_text(k, ev)).collect(),
        }
        out.iter().map(Value::to_string).collect()
    }

    /// Ключи сессий цели: страничная точка, затем присоединённые.
    pub(crate) fn sessions_of<'a>(&'a self, target: &'a str) -> impl Iterator<Item = &'a str> {
        let page = self.target_of(&self.page_key).filter(|p| *p == target).map(|_| self.page_key.as_str());
        page.into_iter().chain(self.sessions.iter().filter(move |(_, t)| *t == target).map(|(s, _)| s.as_str()))
    }

    /// Цель сессии с ключом `key`; `None` — сессии нет.
    pub(crate) fn target_of(&self, key: &str) -> Option<&str> {
        if key == self.page_key { self.page.as_deref().filter(|_| !self.gone) } else { self.sessions.get(key).map(String::as_str) }
    }

    /// Сообщение страничного события сессии `key` его цели; `None` — по состоянию сейчас оно ей не идёт.
    pub(crate) fn page_text(&self, key: &str, ev: &TargetEvent) -> Option<String> {
        let TargetEvent::Page { method, params, .. } = ev else { return None };
        match session_only(params) {
            Some(only) => (only == key).then(|| targeted_text(method, params, key)),
            None => self.wants(key, method).then(|| event_text(method, params, session_id(key))),
        }
    }

    /// Адресное ли это событие другой сессии: от состояния `key` его доставка не зависит.
    pub(crate) fn never_for(key: &str, ev: &TargetEvent) -> bool {
        matches!(ev, TargetEvent::Page { params, .. } if session_only(params).is_some_and(|only| only != key))
    }

    /// Отложенные ответы, которые даёт событие, с ключами их сессий.
    pub(crate) fn answer(&self, ev: &TargetEvent) -> Vec<(String, String)> {
        locked(&self.open).answer(ev)
    }

    /// Отметка включения ([`TargetEvent::Enabled`]): с этого места события идут сессии; её ключ и накопленное.
    /// `None` — сессии уже нет или команда чужая.
    pub(crate) fn enabled(&mut self, ev: &TargetEvent) -> Option<(String, Vec<String>)> {
        let TargetEvent::Enabled { token, method, events, .. } = ev else { return None };
        let key = locked(&self.open).calls.get(token)?.key.clone();
        let st = self.state.get_mut(&key)?;
        match method.split_once('.') {
            Some((d, "enable")) => {
                st.enabled.insert(d.to_string());
            }
            _ => st.lifecycle = true,
        }
        self.sync_live();
        let msgs = events.iter().map(|(m, p)| event_text(m, p, session_id(&key))).collect();
        Some((key, msgs))
    }

    /// Входит ли событие в повтор, который сессия получает по команде `method` (о нём — [`TargetEvent::Enabled`]).
    pub(crate) fn replays(method: &str, ev: &TargetEvent) -> bool {
        let TargetEvent::Page { method: m, params, .. } = ev else { return false };
        session_only(params).is_none()
            && match method.split_once('.') {
                Some((d, "enable")) => m.split_once('.').is_some_and(|(x, _)| x == d),
                _ => m == LIFECYCLE,
            }
    }

    /// Включил ли ключ домен события (и для `Page.lifecycleEvent` — `setLifecycleEventsEnabled`).
    fn wants(&self, key: &str, method: &str) -> bool {
        let Some(st) = self.state.get(key) else { return false };
        let domain = domain(method);
        (always_on(domain) || st.enabled.contains(domain)) && (method != LIFECYCLE || st.lifecycle)
    }

    /// `TargetHandler::TargetInfoChanged`: сессиям с `setDiscoverTargets`, уже знающим о цели.
    fn changed(&self, t: &TargetInfo, attached: bool, out: &mut Vec<Value>) {
        for (key, _) in self.browser_flags.iter().filter(|(_, f)| f.0) {
            let of = (key.clone(), t.id.clone());
            if self.reported.contains(&of) || self.auto_attached.contains(&of) {
                out.push(changed_message(&self.cfg, t, attached, key));
            }
        }
    }

    fn created(&mut self, t: &TargetInfo, out: &mut Vec<Value>) {
        let keys: Vec<(String, (bool, bool, bool))> = self.browser_flags.iter().map(|(k, f)| (k.clone(), *f)).collect();
        for (key, (discover, auto_attach, wait)) in keys {
            if discover && self.reported.insert((key.clone(), t.id.clone())) {
                let mut m = json!({"method": "Target.targetCreated", "params": target::TargetCreatedEvent { target_info: wire(&self.cfg, t, self.own_session(&t.id)) }});
                tag(&mut m, &key);
                out.push(m);
            }
            if auto_attach {
                self.auto_attach(t, wait, &key, out);
            }
        }
    }

    /// Цель закрыла команда этого соединения. С шиной отсоединение её сессий — по событию, как у закрытой другим
    /// клиентом: готовое у них уходит до него.
    fn closed(&mut self, t: TargetInfo, out: &mut Vec<Value>) {
        match &self.hub {
            Some((h, _)) => h.close_target(t),
            None => {
                if self.own_session(&t.id) {
                    self.changed(&t, false, out);
                }
                self.destroyed(&t.id, out);
            }
        }
    }

    /// Цель, которую закрывает команда браузерной сессии. Такая команда отвечает раньше отсоединения сессий и всего, что
    /// стало у них готовым после её прихода: цель закрывается отдельной задачей (`RenderFrameHostImpl::DispatchBeforeUnload`,
    /// `render_frame_host_impl.cc:12130-12143`; съёмка 157).
    pub(crate) fn closes(&self, req: &Request) -> Option<String> {
        match req.method.as_deref()? {
            target::CloseTargetParams::METHOD => req.params.get("targetId").and_then(Value::as_str).map(str::to_string),
            "Page.close" => match &req.session_id {
                Some(s) => self.sessions.get(s).cloned(),
                None => self.page.clone(),
            },
            _ => None,
        }
    }

    fn destroyed(&mut self, id: &str, out: &mut Vec<Value>) {
        self.auto_attached.retain(|(_, t)| t != id);
        let gone: Vec<String> = self.sessions.iter().filter(|(_, t)| *t == id).map(|(s, _)| s.clone()).collect();
        let mut closed = Vec::new();
        for s in gone {
            self.sessions.remove(&s);
            self.state.remove(&s);
            closed.push((s.clone(), id.to_string()));
            let owner = self.owners.remove(&s).unwrap_or_default();
            // Владелец мог уйти раньше (его сессия разобрана) — события на его `sessionId` уже не идут.
            let mut m = json!({"method": "Target.detachedFromTarget", "params": {"sessionId": s, "targetId": id}});
            tag(&mut m, &owner);
            out.push(m);
        }
        for key in self.browser_flags.keys() {
            if self.reported.remove(&(key.clone(), id.to_string())) {
                let mut m = json!({"method": "Target.targetDestroyed", "params": {"targetId": id}});
                tag(&mut m, key);
                out.push(m);
            }
        }
        self.close_sessions(closed, out);
    }

    /// Сессии уже сняты с учёта: маршруты обновляются до вызова бэкенда (он может ждать поток страницы),
    /// и события, пришедшие за это время, закрытым сессиям не пишутся.
    fn close_sessions(&self, closed: Vec<(String, String)>, out: &mut Vec<Value>) {
        if closed.is_empty() {
            return;
        }
        self.sync_live();
        for (s, t) in closed {
            self.backend.session_closed(&s, &t);
            if t == self.cfg.browser_id {
                continue;
            }
            let info = self.find(&t);
            let last = match &self.hub {
                Some((h, id)) => h.detached(*id, &t, info.as_ref()),
                None => !self.own_session(&t),
            };
            if let Some(info) = info.filter(|_| last) {
                self.changed(&info, false, out);
            }
        }
    }

    /// Разбор браузерной сессии `key` вместе с владеемым ею (`DevToolsSession` уничтожает дочерние сессии, а с ними
    /// `TargetHandler`): без `detachedFromTarget` — фронтенда у них больше нет. Возвращает снятые (sessionId, targetId).
    fn drop_owned(&mut self, key: &str) -> Vec<(String, String)> {
        let mut closed = Vec::new();
        let mut keys = vec![key.to_string()];
        while let Some(k) = keys.pop() {
            self.browser_flags.remove(&k);
            self.download_events.remove(&k);
            self.auto_attached.retain(|(o, _)| *o != k);
            self.reported.retain(|(o, _)| *o != k);
            let owned: Vec<String> = self.owners.iter().filter(|(_, o)| **o == k).map(|(s, _)| s.clone()).collect();
            for s in owned {
                self.owners.remove(&s);
                self.state.remove(&s);
                if let Some(t) = self.sessions.remove(&s) {
                    if t == self.cfg.browser_id {
                        keys.push(s.clone());
                    }
                    closed.push((s, t));
                }
            }
        }
        closed
    }

    /// Ключ и цель сессии страницы, приславшей команду (`key` — её `sessionId`, пустой у страничной точки); `None` — сессия
    /// браузерная.
    fn page_session(&self, key: &str) -> Option<(String, String)> {
        let key = if key.is_empty() { &self.page_key } else { key };
        self.target_of(key).filter(|t| *t != self.cfg.browser_id).map(|t| (key.to_string(), t.to_string()))
    }

    /// Идентификатор соединения для `Backend::browser_command_in`/`connection_closed` (0 — вне сервера, без `Hub`).
    fn conn_id(&self) -> u64 {
        self.hub.as_ref().map_or(0, |(_, id)| *id)
    }

    /// После `Browser.close` и гибели цели прямого соединения: всё отправлено, соединение закрывают.
    pub fn closing(&self) -> bool {
        self.closing
    }

    /// Соединение кончается по `Browser.close`, а не с гибелью своей цели.
    pub(crate) fn quits(&self) -> bool {
        self.closing && !self.gone
    }

    /// `sessionId`, как у Chrome (`DevToolsSession` — `base::UnguessableToken`): случайные 32 шестнадцатеричных знака в верхнем
    /// регистре из ОС (ADR 055); источник тот же, что у идентификаторов целей. Отказ источника на старте сервера уже
    /// выявлен выбором `browserId`.
    fn session_id(&mut self) -> String {
        crate::random_target_id().expect("OS random source")
    }

    /// Цель с `attached` на сейчас: сессии любого соединения, а у браузерной цели и без шины — свои.
    fn wire(&self, t: &TargetInfo) -> target::TargetInfo {
        let attached = match &self.hub {
            Some((h, _)) if t.id != self.cfg.browser_id => h.is_attached(&t.id),
            _ => self.own_session(&t.id),
        };
        wire(&self.cfg, t, attached)
    }

    /// Есть ли у цели сессия этого соединения.
    fn own_session(&self, id: &str) -> bool {
        self.page.as_deref() == Some(id) || self.sessions.values().any(|s| s == id)
    }

    fn find(&self, id: &str) -> Option<TargetInfo> {
        self.backend.targets().into_iter().find(|t| t.id == id)
    }

    /// `BrowserHandler::FindBrowserContext`: умолчательный или созданный бэкендом контекст; иначе `Response::InvalidParams`
    /// (текст в `message`, без `data`). Умолчательный по явному id принимается, как в `Backend::create_page` у `untra-cli`.
    fn find_context(&self, id: &str) -> Result<(), CdpError> {
        if id == self.cfg.browser_context_id || self.backend.browser_contexts().iter().any(|c| c == id) {
            return Ok(());
        }
        Err(CdpError::new(-32602, format!("Failed to find browser context for id {id}")))
    }

    /// `TargetHandler::Session::Attach`: `attachedToTarget` уходит только браузерной сессии `key`, что присоединяет (пустой ключ — корневая).
    fn attach(&mut self, t: &TargetInfo, wait: bool, key: &str, out: &mut Vec<Value>) -> String {
        let sid = self.session_id();
        let alone = !self.own_session(&t.id);
        self.sessions.insert(sid.clone(), t.id.clone());
        self.owners.insert(sid.clone(), key.to_string());
        self.state.insert(sid.clone(), SessionState { waiting: wait, ..Default::default() });
        self.sync_live();
        self.backend.session_opened(&sid, &t.id);
        if wait {
            self.backend.session_paused(&sid, &t.id);
        }
        // `DevToolsAgentHostImpl::AttachInternal`: о первой сессии цели `NotifyAttached` сообщает раньше `attachedToTarget`.
        if self.hub.as_ref().map_or(alone, |(h, id)| h.attached(*id, t)) {
            self.changed(t, true, out);
        }
        let info = wire(&self.cfg, t, true);
        let mut m = json!({"method": "Target.attachedToTarget", "params": target::AttachedToTargetEvent {
            session_id: sid.clone(), target_info: info, waiting_for_debugger: wait}});
        tag(&mut m, key);
        out.push(m);
        sid
    }

    /// `TargetHandler::AutoAttach`: цель, ещё не присоединённая этим `setAutoAttach`.
    fn auto_attach(&mut self, t: &TargetInfo, wait: bool, key: &str, out: &mut Vec<Value>) {
        if t.kind == "page" && self.auto_attached.insert((key.to_string(), t.id.clone())) {
            let sid = self.attach(t, wait, key, out);
            if let Some(st) = self.state.get_mut(&sid) {
                st.auto = true;
            }
        }
    }

    /// `TargetHandler::Session::Detach`: сессия, присоединённая браузерной сессией `key`.
    fn detach(&mut self, session: String, key: &str, out: &mut Vec<Value>) {
        let target = self.sessions.remove(&session).unwrap_or_default();
        self.state.remove(&session);
        self.owners.remove(&session);
        self.auto_attached.retain(|(o, t)| !(o == key && *t == target));
        let mut closed = vec![(session.clone(), target.clone())];
        if target == self.cfg.browser_id {
            closed.extend(self.drop_owned(&session));
        }
        let mut m = json!({"method": "Target.detachedFromTarget", "params": {"sessionId": session, "targetId": target}});
        tag(&mut m, key);
        out.push(m);
        self.close_sessions(closed, out);
    }

    /// Обрабатывает одно текстовое сообщение; возвращает сообщения для отправки по порядку (события, затем ответ).
    /// Без сервера: команда сессии цели исполняется здесь же, синхронно (сервер исполняет её вне соединения, `begin`).
    pub fn handle(&mut self, text: &str) -> Vec<String> {
        match self.begin(text) {
            Step::Done(v) => v,
            Step::Browser(req) => self.browser_step(req),
            Step::Page(mut call) => {
                if let Some(v) = self.launch(&mut call) {
                    return v;
                }
                let r = call.run();
                self.finish(*call, r)
            }
        }
    }

    /// Разбор сообщения (`DevToolsSession::DispatchProtocolMessage`, `devtools_session.cc:287-377`): ошибки разбора и
    /// неизвестной сессии — ответ сразу; команда браузерной сессии — `Step::Browser` (исполняется с соединением целиком);
    /// команда сессии цели — `Step::Page` (исполняется без соединения: ответ может прийти позже следующих команд).
    pub(crate) fn begin(&mut self, text: &str) -> Step {
        let req: Request = match serde_json::from_str(text) {
            Ok(r) => r,
            Err(_) => {
                return Step::Done(vec![json!({"error": CdpError::new(-32700, "Message must be a valid JSON.").to_json()}).to_string()]);
            }
        };
        let Some(id) = req.id else {
            return Step::Done(vec![json!({"error": CdpError::new(-32600, "Message must have integer 'id' property").to_json()}).to_string()]);
        };
        let Some(method) = req.method.as_deref() else {
            return Step::Done(vec![json!({"id": id, "error": CdpError::new(-32600, "Message must have string 'method' property").to_json()}).to_string()]);
        };
        let (key, target) = match &req.session_id {
            Some(sid) => match self.sessions.get(sid).cloned() {
                Some(target) if target == self.cfg.browser_id => return Step::Browser(req),
                Some(target) => (sid.clone(), target),
                None => return Step::Done(vec![reply_text(id, &Err(CdpError::new(-32001, "Session with given id not found.")), Some(sid))]),
            },
            None => match self.page.clone() {
                Some(target) => (self.page_key.clone(), target),
                None => return Step::Browser(req),
            },
        };
        // `Target.setAutoAttach` сессии цели — пустой ответ (вложенных целей у страницы нет).
        if method == target::SetAutoAttachParams::METHOD {
            let r = params::<target::SetAutoAttachParams>(&req.params).map(|_| json!({}));
            return Step::Done(vec![reply_text(id, &r, req.session_id.as_deref())]);
        }
        // `Page.close` меняет цели соединения: исполняется с соединением целиком, как `Target.closeTarget`. Поведение
        // загрузок ставит процесс браузера (`BrowserHandler` есть и у сессии страницы): очереди страницы оно не ждёт.
        // Там же `Browser.close` (`headless_devtools_session.cc:37-38`, `browser_handler.cc:76-81`) и `Browser.getVersion`
        // (`render_frame_devtools_agent_host.cc:421`, `browser_handler.cc:129`).
        if matches!(
            method,
            browser::CloseParams::METHOD | browser::GetVersionParams::METHOD | "Page.close" | "Browser.setDownloadBehavior" | "Page.setDownloadBehavior"
        ) {
            return Step::Browser(req);
        }
        let human = self.human.clone().filter(|_| method == "Input.dispatchMouseEvent");
        let waiting = self.backend.page_command_arrived(&target, method, &req.params);
        Step::Page(Box::new(PageCall {
            id,
            session: req.session_id.clone(),
            key,
            target,
            method: method.to_string(),
            params: req.params,
            undo: None,
            resume: false,
            token: None,
            cut: false,
            waiting,
            backend: self.backend.clone(),
            human,
        }))
    }

    /// Начало исполнения команды сессии цели (её очередь дошла до неё): отключение домена действует с этого момента.
    /// `Some` — исполнять нечего: сессию успели разобрать, пока команда ждала очереди, и ответа нет (`~DevToolsSession`,
    /// `devtools_session.cc:150-161`). Подействовавшая при приходе (навигация, остановка) исполняется и тогда: браузер
    /// Chrome начал её сразу; ответа ей тоже нет.
    pub(crate) fn launch(&mut self, call: &mut PageCall) -> Option<Vec<String>> {
        let arrived = call.waiting.take();
        let acted = arrived.is_some();
        let outdated = arrived.is_some_and(|a| !self.backend.page_command_starts(&call.key, &call.target, &call.method, &call.params, a));
        if self.target_of(&call.key).is_none() {
            return (outdated || !acted).then(Vec::new);
        }
        if outdated {
            return Some(vec![reply_text(call.id, &Ok(json!({})), call.session.as_deref())]);
        }
        if call.method == "Runtime.runIfWaitingForDebugger" {
            call.resume = self.state.get_mut(&call.key).is_some_and(|st| std::mem::take(&mut st.waiting));
            return None;
        }
        // Отключение действует с момента команды: события, что страница шлёт, пока она исполняется, отключённой
        // сессии не пишутся (маршруты сверяются при записи). При ошибке команды состояние возвращается.
        if let Some(what) = switched(&call.method) {
            locked(&self.live).changing.push((call.key.clone(), what.to_string()));
        }
        call.undo = self.apply_disable(&call.key, &call.method, &call.params);
        if self.hub.is_some() {
            let token = NEXT_TOKEN.fetch_add(1, Ordering::Relaxed);
            let open = OpenCall { id: call.id, session: call.session.clone(), key: call.key.clone(), target: call.target.clone(), later: false };
            locked(&self.open).calls.insert(token, open);
            call.token = Some(token);
        }
        None
    }

    /// Итог команды сессии цели: состояние сессии, события `PageReply` до ответа, ответ (отложенный — не здесь).
    pub(crate) fn finish(&mut self, call: PageCall, r: Result<PageReply, CdpError>) -> Vec<String> {
        let mut out = Vec::new();
        let later = call.token.filter(|_| r.as_ref().is_ok_and(|r| r.later));
        let result = match r {
            Err(e) => {
                if let Some(st) = call.undo
                    && let Some(cur) = self.state.get_mut(&call.key)
                {
                    *cur = st;
                }
                Err(e)
            }
            Ok(reply) => {
                self.until_sent.extend(reply.until_sent);
                for (m, ev) in reply.events {
                    let mut msg = serde_json::Map::new();
                    msg.insert("method".into(), Value::String(m));
                    msg.insert("params".into(), ev);
                    if let Some(sid) = session_id(&call.key) {
                        msg.insert("sessionId".into(), json!(sid));
                    }
                    out.push(Value::Object(msg).to_string());
                }
                for (m, params) in reply.after {
                    self.deferred.push((call.target.clone(), m, params));
                }
                if let Some(st) = self.state.get_mut(&call.key) {
                    match call.method.split_once('.') {
                        Some((d, "enable")) => {
                            st.enabled.insert(d.to_string());
                        }
                        Some((d, "disable")) => {
                            st.enabled.remove(d);
                        }
                        Some(("Page", "setLifecycleEventsEnabled")) => st.lifecycle = call.params.get("enabled").and_then(Value::as_bool).unwrap_or(false),
                        _ => {}
                    }
                }
                Ok(reply.result)
            }
        };
        self.sync_live();
        if let Some(what) = switched(&call.method) {
            let mut live = locked(&self.live);
            if let Some(i) = live.changing.iter().position(|(k, w)| *k == call.key && w == what) {
                live.changing.swap_remove(i);
            }
        }
        // Сессию отсоединили или цель закрыли, пока команда шла: ни событий, ни ответа.
        if call.cut || self.target_of(&call.key).is_none() {
            return Vec::new();
        }
        match (later, call.token) {
            (Some(t), _) => out.extend(locked(&self.open).defer(t)),
            (None, t) => {
                if let Some(t) = t {
                    locked(&self.open).calls.remove(&t);
                }
                out.push(reply_text(call.id, &result, call.session.as_deref()));
            }
        }
        out
    }

    /// Команда браузерной сессии (корневой или `attachToBrowserTarget`): события, затем ответ.
    pub(crate) fn browser_step(&mut self, req: Request) -> Vec<String> {
        let mut out = Vec::new();
        let (Some(id), Some(method)) = (req.id, req.method.as_deref()) else { return Vec::new() };
        let key = req.session_id.as_deref().unwrap_or("");
        let first = self.closes(&req).is_some();
        locked(&self.live).discovering = method == target::SetDiscoverTargetsParams::METHOD;
        let result = self.browser_command(key, method, &req.params, &mut out);
        self.sync_live();
        locked(&self.live).discovering = false;
        let mut v: Vec<String> = out.into_iter().map(|m| m.to_string()).collect();
        let reply = reply_text(id, &result, req.session_id.as_deref());
        v.insert(if first { 0 } else { v.len() }, reply);
        v
    }

    /// `X.disable` и `Page.setLifecycleEventsEnabled {enabled: false}` снимают подписку до исполнения команды;
    /// возвращает прежнее состояние сессии для отката при ошибке.
    fn apply_disable(&mut self, key: &str, method: &str, p: &Value) -> Option<SessionState> {
        let off = match method.split_once('.') {
            Some((d, "disable")) => Some(Some(d)),
            Some(("Page", "setLifecycleEventsEnabled")) if p.get("enabled").and_then(Value::as_bool) != Some(true) => Some(None),
            _ => None,
        }?;
        let st = self.state.get_mut(key)?;
        let old = st.clone();
        match off {
            Some(d) => {
                st.enabled.remove(d);
            }
            None => st.lifecycle = false,
        }
        self.sync_live();
        Some(old)
    }

    fn browser_command(&mut self, key: &str, method: &str, p: &Value, out: &mut Vec<Value>) -> Result<Value, CdpError> {
        match method {
            browser::GetVersionParams::METHOD => Ok(json!(browser::GetVersionReturns {
                protocol_version: "1.3".into(),
                product: self.cfg.product.clone(),
                revision: self.cfg.revision.clone(),
                user_agent: self.cfg.user_agent.clone(),
                js_version: self.cfg.v8_version.clone(),
            })),
            browser::CloseParams::METHOD => {
                self.closing = true;
                Ok(json!({}))
            }
            target::SetDiscoverTargetsParams::METHOD => {
                let a: target::SetDiscoverTargetsParams = params(p)?;
                self.browser_flags.entry(key.to_string()).or_default().0 = a.discover;
                if a.discover {
                    for t in self.backend.targets() {
                        if self.reported.insert((key.to_string(), t.id.clone())) {
                            let mut m = json!({"method": "Target.targetCreated", "params": target::TargetCreatedEvent { target_info: self.wire(&t) }});
                            tag(&mut m, key);
                            out.push(m);
                        }
                    }
                } else {
                    self.reported.retain(|(o, _)| o != key);
                }
                Ok(json!({}))
            }
            target::SetAutoAttachParams::METHOD => {
                let a: target::SetAutoAttachParams = params(p)?;
                let f = self.browser_flags.entry(key.to_string()).or_default();
                f.1 = a.auto_attach;
                f.2 = a.wait_for_debugger_on_start;
                // До списка целей: объявленная после него уже ждёт это соединение ([`Hub::announce`]).
                self.sync_live();
                if a.auto_attach {
                    for t in self.backend.targets() {
                        if !self.sessions.values().any(|s| *s == t.id) {
                            // Пауза — только у целей, созданных после команды (`browser_devtools_agent_host.cc:160-168`).
                            self.auto_attach(&t, false, key, out);
                        }
                    }
                } else {
                    // `TargetHandler::SetAutoAttachInternal`: присоединённые этой командой сессии отсоединяются, задержки сняты.
                    let of = |s: &&String| self.owners.get(*s).is_some_and(|o| o == key) && self.state.get(*s).is_some_and(|st| st.auto);
                    let auto: Vec<String> = self.sessions.keys().filter(of).cloned().collect();
                    for s in auto {
                        self.detach(s, key, out);
                    }
                }
                Ok(json!({}))
            }
            target::GetTargetsParams::METHOD => {
                let infos: Vec<target::TargetInfo> = self.backend.targets().iter().map(|t| self.wire(t)).collect();
                Ok(json!(target::GetTargetsReturns { target_infos: infos }))
            }
            target::GetTargetInfoParams::METHOD => {
                let a: target::GetTargetInfoParams = params(p)?;
                let t = match a.target_id {
                    Some(id) => self.find(&id).ok_or_else(|| CdpError::server("No target with given id found"))?,
                    None => TargetInfo { id: self.cfg.browser_id.clone(), kind: "browser".into(), ..Default::default() },
                };
                Ok(json!(target::GetTargetInfoReturns { target_info: self.wire(&t) }))
            }
            // Как `TargetHandler::GetBrowserContexts`: созданные контексты, умолчательный — отдельным полем.
            target::GetBrowserContextsParams::METHOD => Ok(json!(target::GetBrowserContextsReturns {
                browser_context_ids: self.backend.browser_contexts(),
                default_browser_context_id: Some(self.cfg.browser_context_id.clone()),
            })),
            target::AttachToTargetParams::METHOD => {
                let a: target::AttachToTargetParams = params(p)?;
                if a.flatten != Some(true) {
                    return Err(CdpError::server("Only flatten sessions are supported"));
                }
                let t = self.find(&a.target_id).ok_or_else(|| CdpError::server("No target with given id found"))?;
                let sid = self.attach(&t, false, key, out);
                Ok(json!(target::AttachToTargetReturns { session_id: sid }))
            }
            target::DetachFromTargetParams::METHOD => {
                let a: target::DetachFromTargetParams = params(p)?;
                // `TargetHandler::FindSession`: ищет только среди сессий, присоединённых этой браузерной сессией.
                let mine = |s: &String| self.owners.get(s).is_some_and(|o| o == key);
                let session_id = match (a.session_id, a.target_id) {
                    (Some(sid), _) => {
                        if !self.sessions.contains_key(&sid) || !mine(&sid) {
                            return Err(CdpError::invalid_params("No session with given id"));
                        }
                        sid
                    }
                    (None, Some(t)) => {
                        let mut found = self.sessions.iter().filter(|(s, st)| **st == t && mine(s)).map(|(s, _)| s.clone());
                        let first = found.next().ok_or_else(|| CdpError::invalid_params("No session for given target id"))?;
                        if found.next().is_some() {
                            return Err(CdpError::server("Multiple sessions attached, specify id."));
                        }
                        first
                    }
                    (None, None) => return Err(CdpError::invalid_params("Session id must be specified")),
                };
                self.detach(session_id, key, out);
                Ok(json!({}))
            }
            target::CreateTargetParams::METHOD => {
                let a: target::CreateTargetParams = params(p)?;
                let t = self.backend.create_page(&a.url, a.browser_context_id.as_deref()).map_err(CdpError::server)?;
                self.publish(TargetEvent::Created(t.clone()));
                self.created(&t, out);
                Ok(json!(target::CreateTargetReturns { target_id: t.id }))
            }
            target::CloseTargetParams::METHOD => {
                let a: target::CloseTargetParams = params(p)?;
                let t = self.find(&a.target_id).ok_or_else(|| CdpError::invalid_params("No target with given id found"))?;
                let ok = self.backend.close_page(&a.target_id);
                if ok {
                    self.closed(t, out);
                }
                Ok(json!(target::CloseTargetReturns { success: ok }))
            }
            // `PageHandler::Close` (`page_handler.cc:759`): `DispatchBeforeUnload(TAB_CLOSE)` и успех; обработчиков `beforeunload`
            // у цели нет, закрытие — как `Target.closeTarget`: отсоединение и уничтожение уходят и без `Hub`.
            "Page.close" => {
                let target = if key.is_empty() { self.page.clone() } else { self.sessions.get(key).cloned() };
                let Some(t) = target.and_then(|t| self.find(&t)).filter(|t| self.backend.close_page(&t.id)) else {
                    return Err(CdpError::server("Not attached to an active page"));
                };
                self.closed(t, out);
                Ok(json!({}))
            }
            // `TargetHandler::ActivateTarget` (`target_handler.cc:1283`): неизвестная цель — InvalidParams; окон нет, активировать нечего.
            target::ActivateTargetParams::METHOD => {
                let a: target::ActivateTargetParams = params(p)?;
                if self.find(&a.target_id).is_none() {
                    return Err(CdpError::invalid_params("No target with given id found"));
                }
                Ok(json!({}))
            }
            // `BrowserHandler::SetDownloadBehavior` и `PageHandler::SetDownloadBehavior` (`browser_handler.cc:558-627`,
            // `page_handler.cc:1844-1862`). Поведение хранит и файл загрузки сохраняет бэкенд; живёт оно, пока жива сессия
            // страницы, а у браузерной — это подключение.
            "Browser.setDownloadBehavior" | "Page.setDownloadBehavior" => {
                let session = self.page_session(key);
                let browser = method == "Browser.setDownloadBehavior";
                if !browser && session.is_none() {
                    return Err(CdpError::not_found(method));
                }
                // `FindBrowserContext` идёт первым, до проверок поведения.
                if let Some(ctx) = p.get("browserContextId").and_then(Value::as_str).filter(|_| browser) {
                    self.find_context(ctx)?;
                }
                let behavior = p.get("behavior").and_then(Value::as_str).ok_or_else(|| CdpError::invalid_params("behavior: string value expected"))?;
                if !matches!(behavior, "deny" | "default" | "allow" | "allowAndName") {
                    return Err(CdpError::invalid_params("behavior: unknown value"));
                }
                if matches!(behavior, "allow" | "allowAndName") && p.get("downloadPath").and_then(Value::as_str).is_none() {
                    return Err(CdpError::new(-32602, "downloadPath not provided"));
                }
                let events = p.get("eventsEnabled").and_then(Value::as_bool).unwrap_or(false);
                // События своей страницы сессия получает как события включённого домена `Browser`.
                if let Some((key, target)) = session {
                    let reply = self.backend.page_session_command_in(&key, &target, method, p)?;
                    if let Some(st) = self.state.get_mut(&key).filter(|_| browser) {
                        if events {
                            st.enabled.insert("Browser".into());
                        } else {
                            st.enabled.remove("Browser");
                        }
                    }
                    return Ok(reply.result);
                }
                if events {
                    self.download_events.insert(key.to_string());
                } else {
                    self.download_events.remove(key);
                }
                // Поведение и каталог хранит бэкенд (он сохраняет файл загрузки); ответ бэкенда не нужен.
                let _ = self.backend.browser_command_in(self.conn_id(), "Browser.setDownloadBehavior", p);
                Ok(json!({}))
            }
            // `Session::Attach` для браузерной цели: `attachedToTarget` (тип `browser`) уходит вызвавшей сессии до ответа.
            target::AttachToBrowserTargetParams::METHOD => {
                let sid = self.session_id();
                self.sessions.insert(sid.clone(), self.cfg.browser_id.clone());
                self.owners.insert(sid.clone(), key.to_string());
                self.state.insert(sid.clone(), SessionState::default());
                let t = TargetInfo { id: self.cfg.browser_id.clone(), kind: "browser".into(), ..Default::default() };
                let mut info = self.wire(&t);
                info.attached = true;
                let mut m = json!({"method": "Target.attachedToTarget", "params": target::AttachedToTargetEvent {
                    session_id: sid.clone(), target_info: info, waiting_for_debugger: false}});
                tag(&mut m, key);
                out.push(m);
                Ok(json!(target::AttachToBrowserTargetReturns { session_id: sid }))
            }
            m => self.backend.browser_command_in(self.conn_id(), m, p),
        }
    }
}
