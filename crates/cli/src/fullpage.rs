//! Страница полного режима для инструментов MCP (`untra mcp`): та же загрузка, что у
//! `untra run <url>` (`Page::load_url` с `NetLoader`, профиль сервера, сроки и пределы
//! `run`), но страница остаётся текущей до следующего `navigate` или `close`. Живёт на
//! потоке страницы `untra-mcp` (изолят не `Send`).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use untra_input::{Button, ClickKind};
use untra_mcp::{Clicked, ConsoleEntry, ConsoleLog, Dialog, ElementState, Evaluated, InputMode, Navigated, NetRecord, PageBackend, REF_ATTR, Scrolled, Shot, ShotFormat, ShotOptions, SnapNode, SnapshotTree, TabRequest};
use untra_page::{
    Automation, CacheMode, CallArg, ContextEvent, ContextId, CookieStore, DeviceMetrics, Emulation, ExecutionContext, FrameId, LifecycleEvent, LoadOptions, Page, PermissionOverride, PermissionOverrides, RefNode, Request, Remote, RemoteError, RemoteId, RemoteOptions, ResourceLoader, RunLimits,
    IdleReason, PrintError, PrintParams, RunOutcome, Rgba, ScreenshotError, ScreenshotParams, ScriptId, SnapNode as PageNode, StorageNamespace, Url,
};
use untra_page::{FrameEvent, FrameRecord};
use untra_profile::Profile;
use untra_profile::agent::AgentOverride;

use crate::IDLE_TASKS;
use crate::jobs::Bell;
use crate::show::Sight;
use crate::netloader::{NameRedirect, NetLoader, TabLoader};
use crate::pageop::{BindingRec, Bytes, ConsoleBatch, DownloadRec, FileChooser, LaterEvaluation, LaterTo, Life, LogRec, SettledRec, ThrownRec, Turn};

/// Цикл событий после ввода: таймеры, наблюдатели, навигация, начатая страницей.
const INPUT_SETTLE: Duration = Duration::from_millis(300);

/// Предел шага [`FullPage::run_ready`], когда очередь пуста, и сколько таких шагов: готов ли таймер, при открытом запросе
/// снаружи не видно.
const READY_STEP: Duration = Duration::from_millis(1);
const READY_STEPS: u32 = 3;
/// Кругов [`FullPage::run_ready`]: стоявшее в очереди; таймеры, срок которых уже был (в очередь они встают на первом шаге
/// первого круга); задача, чьё место занял кадр: голодающий идёт раньше очереди.
const READY_ROUNDS: u32 = 3;
/// Навигация из готовых задач ([`FullPage::take_navigation`]): таймер не дальше `READY_SLICE` — готовая задача, дольше
/// `READY_WAIT` их ряд не исполняется.
const READY_SLICE: Duration = Duration::from_millis(2);
const READY_WAIT: Duration = Duration::from_millis(50);
/// Изолированный мир собственных скриптов инструмента (`Page.getLayoutMetrics`).
pub(crate) const INTERNAL_WORLD: &str = "untra-internal";
/// Срок навигации: как `--timeout-ms` по умолчанию у `untra run`.
const NAVIGATION_TIMEOUT: Duration = Duration::from_millis(crate::TIMEOUT_MS);

/// Кадр потока экрана ([`FullPage::screencast_frame`]): закодированная картинка, хеш пикселей (для пропуска повторов),
/// размер окна просмотра и прокрутка в DIP.
pub struct CastFrame {
    pub data: crate::pageop::Bytes,
    pub hash: u64,
    pub width: f64,
    pub height: f64,
    pub scroll_x: f64,
    pub scroll_y: f64,
}

/// Замеры страницы для `Performance.getMetrics` ([`FullPage::metrics`]).
pub struct PageMetrics {
    pub at: Instant,
    /// Раскладок за время, пока домен сессии включён.
    pub layouts: u64,
    pub heap_used: u64,
    pub heap_total: u64,
    pub navigation_start: Option<Instant>,
}

/// Счёт раскладок сессии: копится, пока домен `Performance` включён, и выключение его не обнуляет
/// (`InspectorPerformanceAgent::layout_count_`).
#[derive(Default)]
struct LayoutTally {
    done: u64,
    /// Показание [`Page::layout_count`] при включении; `None` — домен выключен.
    since: Option<u64>,
}

/// Кому идёт консоль страниц вкладки.
#[derive(Clone)]
enum ConsoleReader {
    /// `untra mcp`: копится до [`FullPage::read_console`].
    Items(Rc<RefCell<crate::pageop::capture::ConsoleTap>>),
    /// `untra fetch`.
    Session(crate::collect::Tap),
}

impl ConsoleReader {
    fn read(&self, page: &mut Page) {
        match self {
            ConsoleReader::Items(t) => t.borrow_mut().read(page),
            ConsoleReader::Session(t) => t.read(page),
        }
    }
}

pub struct FullPage {
    page: Option<Page>,
    /// Окно `--show`, которому страница показывает себя.
    sight: Option<Sight>,
    /// Звонок очереди заданий потока страницы ([`FullPage::pump_between`]).
    bell: Option<Arc<Bell>>,
    /// Сессия ввода страницы (ADR 016): персона и шум — из зерна профиля; со страницей сменяется. С ней — конец
    /// последнего действия: время до следующего часы сессии узнают отсюда (`Actor::elapse`).
    actor: Option<(untra_input::Actor, Instant)>,
    loader: Arc<dyn ResourceLoader>,
    /// Повтор навигации, отвергнутой из-за имени в сертификате ([`FullPage::set_name_redirect`]).
    names: Option<Arc<dyn NameRedirect>>,
    /// Заголовки сессий CDP в запросах и журнал сокетов (`cdpws.rs`); загрузчик страницы — под его обёрткой.
    tap: Arc<crate::cdpws::Tap>,
    cookies: Arc<dyn CookieStore>,
    /// История иконок сессии (как cookies): общая для её страниц.
    favicons: untra_page::FaviconHistory,
    /// `localStorage` сессии сервера (профиль, как cookies загрузчика): общее для всех страниц
    /// фабрики, у другого сервера — своё.
    local_storage: StorageNamespace,
    /// `sessionStorage` вкладки: сессия — одна вкладка, переживает навигации.
    session_storage: StorageNamespace,
    profile: Arc<Profile>,
    /// Срок сторожа скриптов (`--script-timeout-ms`); `None` — выключен.
    script_timeout: Option<Duration>,
    /// Переопределения DevTools (ADR 059) без страницы или между страницами: действуют с первого скрипта следующей.
    emulation: Emulation,
    /// Замены прав вкладки (`Browser.setPermission`): переходят к каждой следующей странице.
    permissions: PermissionOverrides,
    /// `Network.enable` включён: журнал страниц хранит тела ответов (`Network.getResponseBody`).
    keep_bodies: bool,
    /// Скрипты нового документа и миры вкладки, пока страницы нет (между страницами их несёт `Page::automation`).
    automation: Automation,
    /// Контексты главного кадра, объявленные клиенту: номер CDP → контекст страницы и имя мира.
    ctxs: BTreeMap<u64, (ContextId, Option<String>, u64)>,
    /// Скрипты нового документа по номеру CDP (`identifier`).
    scripts: BTreeMap<u64, ScriptId>,
    /// Сессии с `Runtime.enable`: события контекстов и консоль клиенту шлются, пока есть хоть одна.
    runtime_sessions: BTreeSet<String>,
    /// Что из журналов консоли текущей страницы уже отдано.
    seen: Seen,
    /// Начало текущего документа ([`crate::gate::Passed::started`]).
    started: Instant,
    /// Сессии с `Log.enable`: пока есть хоть одна, отрезки несут сообщения браузера.
    log_sessions: BTreeSet<String>,
    /// Сессии, включавшие `Performance`: их счёт раскладок.
    layout_tallies: BTreeMap<String, LayoutTally>,
    /// Собранные отрезки журналов по номерам: лежат, пока получатель их не подтвердит ([`FullPage::take_turns`]).
    turns: VecDeque<(u64, Turn)>,
    /// Номер последнего собранного отрезка.
    turn_last: u64,
    /// Отрезки забирают: без этого уход со страницы их не собирает.
    turns_taken: bool,
    /// `Emulation.setDefaultBackgroundColorOverride`: базовый цвет снимков вкладки; `None` — белый.
    background: Option<Rgba>,
    /// История сеанса вкладки для `back`/`forward`/`reload` MCP ([`PageBackend::traverse`]).
    history: TabHistory,
    /// Отметки журналов ушедших страниц вкладки ([`FullPage::activity`]): сквозная отметка не повторяется при смене страницы.
    activity_base: u64,
    /// Документ, который сменила открытая страница.
    left_document: Option<u64>,
    /// Запросы страницы на новые вкладки, ещё не отданные владельцу вкладок ([`PageBackend::take_tab_requests`]).
    popups: std::collections::VecDeque<untra_page::RequestedNavigation>,
    /// Загрузки ушедших документов, ещё не отданные ([`FullPage::take_downloads`]).
    downloads: Vec<untra_page::RequestedDownload>,
    /// Отданные тела `blob:` по номерам, пока их не дочитали ([`FullPage::read_download`]); переживают смену документа.
    bodies: BTreeMap<u64, untra_page::DownloadBody>,
    /// Номер последнего тела.
    last_body: u64,
    /// Следующая навигация без ответа (ошибка сети, срок) оставляет прежнюю страницу (`gate.rs`): так — у инструментов
    /// MCP; клиент CDP получает пустой документ на месте страницы ошибки Chrome.
    keep_page: bool,
    /// Диалоги страницы, не названные ни одним ответом действия.
    dialogs: Rc<RefCell<Vec<Dialog>>>,
    /// Обработчик, собирающий [`Self::dialogs`], стоит.
    hears_dialogs: bool,
    /// Сбор ([`FullPage::set_capture`], [`FullPage::capture_to`]): журнал запросов сессии и чтение консоли.
    net_journal: Option<untra_page::NetJournal>,
    console_reader: Option<ConsoleReader>,
}

/// Сколько диалогов хранится до ответа действия и сколько символов текста у каждого.
const DIALOGS: usize = 8;
const DIALOG_CHARS: usize = 200;

/// Сколько просьб новых вкладок, с жестом и без жеста отдельно, хранится до ответа действия.
const POPUPS: usize = 8;

/// Просьба новой вкладки для владельца вкладок. Без активации пользователя Chrome её блокирует: `ShouldBlockPopup`
/// (`components/blocked_content/popup_blocker.cc`) при настройке сайта `POPUPS` не `ALLOW` (так по умолчанию) и
/// `user_gesture == false` отвечает `kNoGesture`.
pub(crate) fn tab_request(nav: untra_page::RequestedNavigation) -> TabRequest {
    TabRequest {
        url: nav.url.to_string(),
        background: nav.disposition == untra_page::NavigationDisposition::NewBackgroundTab,
        blocked: !nav.user_activation,
        skipped: nav.skipped,
        request: Box::new(nav),
    }
}

/// Предел записей истории сеанса вкладки (Chrome 157 `kMaxSessionHistoryEntries`).
const MAX_TAB_ENTRIES: usize = 50;

/// Запись истории сеанса вкладки (Chrome `NavigationEntry`).
#[derive(Clone, Debug, PartialEq)]
struct TabEntry {
    url: String,
    /// Запись адресной строки (инструмент `navigate`): переход к ней по истории — с активацией пользователя; у записи
    /// от ссылки, формы или скрипта — без (`navigation_controller_impl.cc:2402`, как `Page.navigateToHistoryEntry`).
    typed: bool,
    /// Документ зафиксирован методом `POST`: переход к записи по истории — только из кэша (`LOAD_ONLY_FROM_CACHE`,
    /// `navigation_request.cc:333-337`).
    post: bool,
}

/// Как навигация меняет историю сеанса вкладки.
#[derive(Clone, Copy, Debug)]
enum Commit {
    /// Новая запись: записи после текущей отбрасываются.
    Push { typed: bool, post: bool },
    /// Замена текущей (`location.replace`).
    Replace { typed: bool, post: bool },
    /// Документ загружен для записи `i` (переход по истории, перезагрузка): запись остаётся, адрес — новый.
    At(usize),
}

/// История сеанса вкладки: записи документов по порядку. Записи текущего документа (с `doc_start`) ведёт его
/// `History` (`pushState`, фрагменты); перед обходом они сверяются с ним ([`TabHistory::sync`]).
#[derive(Default)]
struct TabHistory {
    entries: Vec<TabEntry>,
    current: usize,
    /// Первая запись текущего документа.
    doc_start: usize,
    /// Снимок истории документа при последней сверке: URL записей и номер активной.
    dom: (Vec<String>, usize),
}

impl TabHistory {
    /// Новый документ зафиксирован по адресу `url`.
    fn commit(&mut self, url: &str, how: Commit) {
        let entry = history_url(url).to_string();
        match how {
            Commit::At(i) if i < self.entries.len() => {
                self.current = i;
                self.entries[i].url = entry;
            }
            Commit::Replace { typed, post } if !self.entries.is_empty() => {
                self.entries[self.current] = TabEntry { url: entry, typed, post };
            }
            Commit::Push { typed, post } | Commit::Replace { typed, post } => self.push(TabEntry { url: entry, typed, post }),
            Commit::At(_) => self.push(TabEntry { url: entry, typed: true, post: false }),
        }
        self.doc_start = self.current;
        self.dom = (vec![url.to_string()], 0);
    }

    fn push(&mut self, e: TabEntry) {
        let keep = if self.entries.is_empty() { 0 } else { self.current + 1 };
        self.entries.truncate(keep);
        self.entries.push(e);
        // Предел: старейшие записи отбрасываются.
        let extra = self.entries.len().saturating_sub(MAX_TAB_ENTRIES);
        self.entries.drain(..extra);
        self.current = self.entries.len() - 1;
    }

    /// Сверка записей текущего документа с его `History` (`urls`, номер активной `idx`): то же число записей —
    /// замена (`replaceState`) или обход внутри документа, записи других документов остаются; иначе документ
    /// добавил запись (`pushState`, фрагмент) — записи после неё отброшены, как в Chrome.
    fn sync(&mut self, urls: Vec<String>, idx: usize) {
        if self.entries.is_empty() || urls.is_empty() || (urls == self.dom.0 && idx == self.dom.1) {
            return;
        }
        if urls.len() == self.dom.0.len() {
            for (i, u) in urls.iter().enumerate() {
                if let Some(e) = self.entries.get_mut(self.doc_start + i) {
                    e.url.clone_from(u);
                }
            }
        } else {
            let base = self.entries[self.doc_start].clone();
            self.entries.truncate(self.doc_start);
            self.entries.extend(urls.iter().enumerate().map(|(i, u)| TabEntry { url: u.clone(), typed: base.typed, post: i == 0 && base.post }));
            let extra = self.entries.len().saturating_sub(MAX_TAB_ENTRIES);
            self.entries.drain(..extra);
            self.doc_start = self.doc_start.saturating_sub(extra);
        }
        self.current = (self.doc_start + idx).min(self.entries.len() - 1);
        self.dom = (urls, idx);
    }
}

/// Контекст кадра для CDP (`Runtime.ExecutionContextDescription`).
#[derive(Clone)]
pub struct Ctx {
    pub id: u64,
    pub origin: String,
    /// Имя изолированного мира; `None` — главный мир.
    pub world: Option<String>,
    /// Кадр контекста (`FrameId::get`; главный — 0).
    pub frame: u64,
}

/// Событие контекстов кадров и (с журналом кадров) самих вложенных кадров, в порядке страницы.
#[derive(Clone)]
pub enum CtxEv {
    Created(Ctx),
    Destroyed(u64),
    Frame(FrameEv),
}

/// Вложенный кадр для CDP (`Page.Frame`; `untra_page::SubFrame` с номерами кадров).
#[derive(Clone)]
pub struct FrameInfo {
    pub id: u64,
    pub parent: u64,
    pub url: String,
    pub origin: String,
    pub mime: String,
    pub name: String,
    pub document: u64,
    pub navigating: bool,
}

impl From<untra_page::SubFrame> for FrameInfo {
    fn from(f: untra_page::SubFrame) -> Self {
        FrameInfo { id: f.id.get(), parent: f.parent.get(), url: f.url, origin: f.origin, mime: f.mime_type, name: f.name, document: f.document, navigating: f.navigating }
    }
}

/// Событие вложенного кадра (`untra_page::FrameEvent`); у фиксации документа — кадр после неё.
#[derive(Clone)]
pub enum FrameEv {
    Attached { frame: u64, parent: u64 },
    StartedLoading(u64),
    Navigated(FrameInfo),
    Detached(u64),
}

/// Команда `Emulation.*`, которую `page` поддерживает.
pub enum EmuOp {
    SetMetrics(DeviceMetrics),
    ClearMetrics,
    Media(String, Vec<(String, String)>),
    Touch(bool, Option<i32>),
    Focus(bool),
    /// `Emulation.setScriptExecutionDisabled`.
    Scripts(bool),
    /// `Emulation.setTimezoneOverride`; `None` — снятие.
    Timezone(Option<String>),
    /// `Emulation.setUserAgentOverride`, `Network.setUserAgentOverride`; `None` — снятие.
    Agent(Option<Arc<AgentOverride>>),
}

/// Начало ошибки [`FullPage::emulate`]: начальный документ вкладки не создался, команда до страницы не дошла.
pub(crate) const NO_PAGE: &str = "the page was not created: ";

/// `Network.setCacheDisabled` целей: состояние по сессиям CDP и итог для загрузчика цели.
/// У Chrome флаг живёт в двух местах. Документы (навигации): браузерный `NetworkHandler`
/// (`network_handler.cc:2293`), `Network.disable` флаг НЕ трогает (`:1461-1474`), но обработчик без
/// `enabled()` пропускается (`devtools_instrumentation.cc:1709-1715`) — флаг хранится и снова
/// действует после `Network.enable`. Подресурсы: агент blink (`inspector_network_agent.cc:1566-1573`);
/// `Network.disable` сбрасывает его (`:2433`), без включённого агента он не действует.
#[derive(Default)]
pub(crate) struct CacheOverride {
    nav: std::sync::atomic::AtomicBool,
    sub: std::sync::atomic::AtomicBool,
    sessions: std::sync::Mutex<BTreeMap<String, SessionCache>>,
}

/// Состояние сессии: `Network` включён, флаг браузера (документы), флаг blink (подресурсы).
#[derive(Default, Clone, Copy)]
pub(crate) struct SessionCache {
    pub(crate) enabled: bool,
    pub(crate) browser: bool,
    pub(crate) blink: bool,
}

impl CacheOverride {
    /// Меняет состояние сессии и пересчитывает итог.
    pub(crate) fn update(&self, session: &str, f: impl FnOnce(&mut SessionCache)) {
        let mut s = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        f(s.entry(session.to_string()).or_default());
        self.recount(&s);
    }

    /// Сессия закрыта: её обработчики разобраны, флаги пропадают (`~NetworkHandler`).
    pub(crate) fn close(&self, session: &str) {
        let mut s = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        s.remove(session);
        self.recount(&s);
    }

    fn recount(&self, s: &BTreeMap<String, SessionCache>) {
        use std::sync::atomic::Ordering::SeqCst;
        self.nav.store(s.values().any(|c| c.enabled && c.browser), SeqCst);
        self.sub.store(s.values().any(|c| c.enabled && c.blink), SeqCst);
    }

    /// Обход кэша для запроса: документ — флаг браузера, остальное — флаг blink.
    pub(crate) fn bypass(&self, navigation: bool) -> bool {
        use std::sync::atomic::Ordering::SeqCst;
        if navigation { self.nav.load(SeqCst) } else { self.sub.load(SeqCst) }
    }
}

/// Загрузчик цели: при выключенном кэше запрос — `BypassCache` (`LOAD_BYPASS_CACHE`: не читать,
/// писать; снимает `VALIDATE_CACHE` и прочие флаги кэша, `devtools_instrumentation.cc:1797-1801`).
pub(crate) struct CacheSwitch {
    inner: Arc<dyn ResourceLoader>,
    pub(crate) state: CacheOverride,
    /// `Fetch.*` и `Network.setBlockedURLs`: блок и пауза запроса до загрузки (`cdpfetch`).
    pub(crate) fetch: crate::cdpfetch::FetchState,
    /// `Network.setExtraHTTPHeaders` по сессиям цели.
    pub(crate) extra: crate::cdpws::Sessions,
    /// `setUserAgentOverride` по сессиям цели.
    pub(crate) agents: crate::cdpws::Agents,
    /// Отвод потока страницы (кладёт поток страницы при создании `FullPage`): бэкенд читает журнал сокетов и ставит
    /// заголовки, не ожидая шага страницы.
    pub(crate) tap: std::sync::OnceLock<Arc<crate::cdpws::Tap>>,
}

impl CacheSwitch {
    pub(crate) fn new(inner: Arc<dyn ResourceLoader>, hub: Arc<std::sync::OnceLock<Arc<untra_cdp::Hub>>>) -> CacheSwitch {
        CacheSwitch { inner, state: CacheOverride::default(), fetch: crate::cdpfetch::FetchState::new(hub), extra: Default::default(), agents: Default::default(), tap: Default::default() }
    }

    /// Запрос идёт в загрузчик цели (с обходом кэша, если он выключен).
    pub(crate) fn forward(&self, mut request: Request, reply: untra_page::Reply) {
        if self.state.bypass(matches!(request.mode, untra_page::RequestMode::Navigate)) {
            request.cache = CacheMode::BypassCache;
        }
        crate::cdpws::resume(self.tap.get(), request, |r| self.inner.start(r, reply));
    }
}

impl ResourceLoader for CacheSwitch {
    fn start(&self, request: Request, reply: untra_page::Reply) {
        if let Some((request, reply)) = self.fetch.intercept(request, reply) {
            self.forward(request, reply);
        }
    }

    fn websocket(
        &self,
        request: untra_page::WebSocketRequest,
        events: untra_page::WebSocketEvents,
    ) -> untra_page::WebSocketCommands {
        self.inner.websocket(request, events)
    }

    fn net_watch(&self, watch: &untra_page::NetWatch) {
        self.inner.net_watch(watch);
    }
}

impl FullPage {
    /// Применяет команду к текущей странице, а при её отсутствии — к отложенным переопределениям.
    pub fn emulate(&mut self, op: EmuOp) -> Result<(), String> {
        // Знает ли пояс ICU, отвечает страница, а с неизвестным не создалась бы следующая: откладывать нельзя.
        if matches!(op, EmuOp::Timezone(Some(_))) {
            self.ensure_page().map_err(|e| format!("{NO_PAGE}{e}"))?;
        }
        if let EmuOp::Agent(a) = &op {
            self.tap.set_agent(a.clone());
        }
        if let Some(p) = self.page.as_mut() {
            return match op {
                EmuOp::SetMetrics(m) => p.set_device_metrics_override(m),
                EmuOp::Touch(on, n) => p.set_touch_emulation(on, n),
                EmuOp::ClearMetrics => {
                    p.clear_device_metrics_override();
                    Ok(())
                }
                EmuOp::Media(t, f) => {
                    p.set_emulated_media(&t, f);
                    Ok(())
                }
                EmuOp::Focus(on) => {
                    p.set_focus_emulation(on);
                    Ok(())
                }
                EmuOp::Scripts(off) => {
                    p.set_script_execution_disabled(off);
                    Ok(())
                }
                EmuOp::Timezone(z) => p.set_timezone_override(z.as_deref()),
                EmuOp::Agent(a) => {
                    p.set_agent_override(a);
                    Ok(())
                }
            };
        }
        let e = &mut self.emulation;
        match op {
            EmuOp::SetMetrics(m) => {
                m.validate()?;
                e.device_metrics = Some(m);
            }
            EmuOp::ClearMetrics => e.device_metrics = None,
            EmuOp::Media(t, f) => {
                e.media_type = t;
                e.media_features = f;
            }
            EmuOp::Touch(on, n) => {
                let n = n.unwrap_or(1);
                if !(1..=16).contains(&n) {
                    return Err("Touch points must be between 1 and 16".into());
                }
                e.touch_points = on.then_some(n as u32);
            }
            EmuOp::Focus(on) => e.focus = on,
            EmuOp::Scripts(off) => e.script_disabled = off,
            EmuOp::Timezone(z) => e.timezone = z,
            EmuOp::Agent(a) => e.agent = a,
        }
        Ok(())
    }

    /// Ставит пояс `id` и отдаёт ID действующего переопределения: псевдоним прежнего его не меняет.
    pub fn set_timezone(&mut self, id: String) -> Result<Option<String>, String> {
        self.emulate(EmuOp::Timezone(Some(id)))?;
        Ok(self.page.as_ref().and_then(|p| p.emulation().timezone.clone()))
    }
}

impl FullPage {
    /// `Emulation.setDefaultBackgroundColorOverride`: действует на следующие снимки, переживает навигации.
    pub fn set_default_background(&mut self, color: Option<Rgba>) {
        self.background = color;
    }

    /// Чего не дождался последний снимок: вид и адрес ([`Page::screenshot_unloaded`]).
    pub fn unloaded(&self) -> Vec<(String, String)> {
        let list = self.page.as_ref().map_or(&[][..], Page::screenshot_unloaded);
        list.iter().map(|u| (u.kind.to_string(), u.url.clone())).collect()
    }

    /// `Page.captureScreenshot`: страница создаётся, если её нет; базовый цвет — из переопределения вкладки.
    pub fn screenshot(&mut self, mut params: ScreenshotParams) -> Result<Vec<u8>, ScreenshotError> {
        self.ensure_page().map_err(ScreenshotError::Raster)?;
        params.background_override = self.background;
        match self.page.as_mut() {
            Some(p) => p.capture_screenshot(params),
            None => Err(ScreenshotError::NoLayout),
        }
    }

    /// `Page.printToPDF` (`cdpprint.rs`): PDF главного кадра.
    pub fn print_pdf(&mut self, params: PrintParams) -> Result<Vec<u8>, PrintError> {
        self.ensure_page().map_err(|_| PrintError::Failed)?;
        match self.page.as_mut() {
            Some(p) => p.print_to_pdf(params),
            None => Err(PrintError::Failed),
        }
    }

    /// Кадр потока `Page.startScreencast` (`cdpscreencast.rs`): снимок окна просмотра, уменьшенный под `max_*`
    /// (`DetermineSnapshotSize`, `page_handler.cc:196`: масштаб не больше 1, по меньшей из сторон), с размером окна и
    /// прокруткой в DIP. `Ok(None)` — картинка та же, что у кадра с хешем `last`, или окно пусто (Chrome: `surface_size.IsEmpty()`,
    /// `page_handler.cc:1916`). Окно и плотность — из профиля с переопределением DevTools, как у раскладки страницы.
    pub fn screencast_frame(&mut self, mut params: ScreenshotParams, max_width: i32, max_height: i32, last: Option<u64>, encode: bool) -> Result<Option<CastFrame>, ScreenshotError> {
        use std::hash::{DefaultHasher, Hash, Hasher};
        self.ensure_page().map_err(ScreenshotError::Raster)?;
        let orig = &self.profile.screen;
        let screen = match self.page.as_ref().and_then(|p| p.emulation().device_metrics.as_ref()) {
            Some(m) => m.apply(orig),
            None => orig.clone(),
        };
        let (dsf, w, h) = (screen.device_pixel_ratio, f64::from(screen.window.inner_width), f64::from(screen.window.inner_height));
        let (surface_w, surface_h) = ((w * dsf).round(), (h * dsf).round());
        if surface_w < 1.0 || surface_h < 1.0 {
            return Ok(None);
        }
        let mut scale: f64 = 1.0;
        if max_width > 0 {
            scale = scale.min(f64::from(max_width) / surface_w);
        }
        if max_height > 0 {
            scale = scale.min(f64::from(max_height) / surface_h);
        }
        params.scale = scale;
        params.background_override = self.background;
        let page = self.page.as_mut().ok_or(ScreenshotError::NoLayout)?;
        let pixels = page.capture_screenshot_pixels(params)?;
        // Прокрутка — чтением без JS: у Chrome кадр экрана контекстов исполнения не создаёт. Она входит в хеш: прокрутка
        // даёт новый кадр композитора и новые метаданные, даже если пиксели те же.
        let (x, y) = page.window_scroll();
        let mut hasher = DefaultHasher::new();
        (pixels.width, pixels.height, &pixels.rgba, x, y).hash(&mut hasher);
        let hash = hasher.finish();
        if last == Some(hash) {
            return Ok(None);
        }
        let (scroll_x, scroll_y) = (f64::from(x), f64::from(y));
        if !encode {
            return Ok(Some(CastFrame { data: crate::pageop::Bytes(Vec::new()), hash, width: w, height: h, scroll_x, scroll_y }));
        }
        let data = crate::pageop::Bytes(page.capture_screenshot(params)?);
        Ok(Some(CastFrame { data, hash, width: w, height: h, scroll_x, scroll_y }))
    }

    pub fn new(
        loader: Arc<NetLoader>,
        local_storage: StorageNamespace,
        favicons: untra_page::FaviconHistory,
        profile: Arc<Profile>,
        script_timeout: Option<Duration>,
    ) -> FullPage {
        let cookies = loader.cookie_store();
        let loader = Arc::new(TabLoader::new(loader));
        let mut page = FullPage::with_parts(loader.clone(), cookies, local_storage, favicons, profile, script_timeout);
        page.set_name_redirect(loader);
        page
    }

    /// Страницы этой вкладки показываются в окне `--show`.
    pub(crate) fn set_sight(&mut self, sight: Option<Sight>) {
        self.sight = sight;
    }

    /// Очередь заданий потока этой страницы.
    pub(crate) fn set_bell(&mut self, bell: Arc<Bell>) {
        self.bell = Some(bell);
    }

    /// Отрезок цикла событий между заданиями: как `pump`, но пришедшее задание прерывает ожидание
    /// доставок. Сон до срока таймера или кадра оно не прерывает: ждать до конца отрезка.
    pub(crate) fn pump_between(&mut self, wait: Duration) {
        let bell = self.bell.clone();
        self.pump_slice(wait, bell.as_deref());
    }

    fn pump_slice(&mut self, wait: Duration, bell: Option<&Bell>) {
        let early = self.sight.as_ref().is_some_and(Sight::wake);
        if let Some(page) = self.page.as_mut() {
            // Разбудило окно, а не работа страницы: без окна этого отрезка не было бы.
            if early && page.next_work().is_none_or(|due| !due.is_zero()) {
                page.serve_watch();
                if let Some(s) = &self.sight {
                    s.looked();
                }
                return;
            }
            let limits = RunLimits { max_tasks: IDLE_TASKS, max_time: wait };
            match bell {
                Some(bell) => _ = bell.during(page.waker(), |stop| page.run_until_idle_or(limits, stop)),
                None => _ = page.run_until_idle(limits),
            }
        }
    }

    /// Навигации этой вкладки, отвергнутые из-за имени в сертификате, повторяются на соседнем имени `www`. Без этого —
    /// ошибка (`untra cdp`: вторую навигацию ведёт `CdpBackend` со своими событиями).
    pub(crate) fn set_name_redirect(&mut self, names: Arc<dyn NameRedirect>) {
        self.names = Some(names);
    }

    /// Страница с любым загрузчиком и хранилищем cookies (процесс движка: оба — у брокера).
    pub fn with_parts(
        loader: Arc<dyn ResourceLoader>,
        cookies: Arc<dyn CookieStore>,
        local_storage: StorageNamespace,
        favicons: untra_page::FaviconHistory,
        profile: Arc<Profile>,
        script_timeout: Option<Duration>,
    ) -> FullPage {
        let tap = Arc::new(crate::cdpws::Tap::default());
        tap.install();
        FullPage {
            page: None,
            sight: None,
            bell: None,
            actor: None,
            loader: Arc::new(crate::cdpws::TapLoader::new(loader, tap.clone())),
            names: None,
            tap,
            cookies,
            favicons,
            local_storage,
            session_storage: StorageNamespace::new(),
            profile,
            script_timeout,
            emulation: Emulation::NONE,
            permissions: PermissionOverrides::default(),
            keep_bodies: false,
            automation: Automation::default(),
            ctxs: BTreeMap::new(),
            scripts: BTreeMap::new(),
            runtime_sessions: BTreeSet::new(),
            seen: Seen::default(),
            started: Instant::now(),
            log_sessions: BTreeSet::new(),
            layout_tallies: BTreeMap::new(),
            turns: VecDeque::new(),
            turn_last: 0,
            turns_taken: false,
            background: None,
            history: TabHistory::default(),
            activity_base: 0,
            left_document: None,
            popups: Default::default(),
            downloads: Vec::new(),
            bodies: BTreeMap::new(),
            last_body: 0,
            keep_page: false,
            dialogs: Rc::default(),
            hears_dialogs: false,
            net_journal: None,
            console_reader: None,
        }
    }

    /// Запросы страниц идут в журнал сессии `journal`, а консоль копится до [`FullPage::read_console`].
    pub(crate) fn set_capture(&mut self, journal: untra_page::NetJournal) {
        self.net_journal = Some(journal);
        self.console_reader = Some(ConsoleReader::Items(Rc::default()));
    }

    /// То же для `untra fetch`: журнал — у сеанса `tap`, записи консоли уходят в него же.
    pub(crate) fn capture_to(&mut self, tap: crate::collect::Tap) {
        self.net_journal = Some(tap.session.journal.clone());
        self.console_reader = Some(ConsoleReader::Session(tap));
    }

    pub(crate) fn has_journal(&self) -> bool {
        self.net_journal.is_some()
    }

    /// Цепочки запросов прежней страницы, начатые после запроса `first`: отправленное, пока её сменяла открытая (`pagehide`).
    pub(crate) fn sent_while_leaving(&self, first: u64) -> Vec<u64> {
        let (Some(journal), Some(document)) = (&self.net_journal, self.left_document) else { return Vec::new() };
        journal.changes_since(0).1.iter().filter(|r| r.document == document && r.chain > first).map(|r| r.chain).collect()
    }

    /// Консоль страниц вкладки с прошлого вызова, у ушедших — тоже.
    pub(crate) fn read_console(&mut self) -> Vec<untra_mcp::ConsoleItem> {
        let Some(ConsoleReader::Items(tap)) = &self.console_reader else { return Vec::new() };
        let mut tap = tap.borrow_mut();
        if let Some(p) = self.page.as_mut() {
            tap.read(p);
        }
        tap.take()
    }

    /// Замены прав вкладки целиком: страница видит их сразу, её `PermissionStatus` получают `change`.
    pub fn set_permissions(&mut self, list: Vec<PermissionOverride>) {
        self.permissions.replace(list);
        if let Some(p) = self.page.as_mut() {
            p.permission_overrides_changed();
        }
    }

    fn options(&self) -> LoadOptions {
        LoadOptions {
            script_timeout: self.script_timeout,
            profile: Some(self.profile.clone()),
            loader: Some(self.loader.clone()),
            navigation_timeout: Some(NAVIGATION_TIMEOUT),
            cookies: Some(self.cookies.clone()),
            local_storage: Some(self.local_storage.clone()),
            session_storage: Some(self.session_storage.clone()),
            emulation: Some(self.emulation.clone()),
            permission_overrides: Some(self.permissions.clone()),
            keep_response_bodies: self.keep_bodies,
            net_journal: self.net_journal.clone(),
            favicons: Some(self.favicons.clone()),
            watch: self.sight.as_ref().filter(|s| s.open()).map(|s| {
                s.renew();
                s.watch.clone()
            }),
            ..LoadOptions::default()
        }
    }

    /// Учёт контекста страницы; служебный мир инструмента ([`INTERNAL_WORLD`]) клиенту не объявляется ни в одном кадре.
    fn track(&mut self, c: &ExecutionContext) -> Option<Ctx> {
        if c.world.as_deref() == Some(INTERNAL_WORLD) {
            return None;
        }
        self.ctxs.insert(c.id.get(), (c.id, c.world.clone(), c.frame.get()));
        Some(Ctx { id: c.id.get(), origin: c.origin.clone(), world: c.world.clone(), frame: c.frame.get() })
    }

    /// Хранение тел ответов в журнале сети (`Network.enable`/`disable`): у текущей и следующих страниц.
    pub fn set_keep_bodies(&mut self, on: bool) {
        self.keep_bodies = on;
        if let Some(p) = self.page.as_mut() {
            p.set_keep_response_bodies(on);
        }
    }

    /// Снимок истории сессии документа: URL записей и номер активной (нативно, без скриптов).
    pub fn history_entries(&mut self) -> Option<(Vec<String>, usize)> {
        self.page.as_mut().map(Page::history_entries)
    }

    /// Отметка журнала сети текущей страницы (документ и ревизия) и записи, изменённые после отметки `seen`; отметка
    /// чужого документа — с начала. `None` — все записи, без событий `EventSource`. Без страницы — пусто.
    pub fn net_entries(&self, seen: Option<(u64, u64)>, until: Option<u64>) -> ((u64, u64), Vec<untra_page::NetEntry>) {
        let Some(w) = self.page.as_ref().map(Page::network_watch) else { return Default::default() };
        let document = w.document();
        let since = seen.filter(|s| s.0 == document).map_or(0, |s| s.1);
        let (rev, mut entries) = until.map_or_else(|| w.changes_fenced(since), |u| w.changes_until(since, u));
        if seen.is_none() {
            entries.iter_mut().for_each(|e| e.events.clear());
        }
        ((document, rev), entries)
    }

    /// Текущий URL документа (`location.href`); без страницы — `None`.
    pub fn document_url(&mut self) -> Option<String> {
        self.page.as_mut().map(|p| p.document_url().to_string())
    }

    /// `Runtime.enable` сессии: отрезки случившегося до включения (как [`Self::take_turns`]) — прочим сессиям; ей — живые
    /// контексты страницы в порядке создания (главный мир, затем миры) и весь буфер консоли и исключений без превью
    /// (`V8RuntimeAgentImpl::enable`: буфер целиком каждой сессии).
    pub fn enable_runtime(&mut self, session: &str, acked: u64) -> ((u64, Vec<Turn>), Vec<Ctx>, ConsoleBatch) {
        if self.runtime_sessions.is_empty() && let Some(p) = self.page.as_mut() {
            p.force_main_worlds();
        }
        let before = self.take_turns(acked, true);
        let live = self.snapshot_contexts();
        self.set_runtime_events(session, true);
        let context = self.main_context();
        let mut all = Seen::default();
        let (console, thrown) = match self.page.as_mut() {
            Some(p) => all.runtime(p, NOW, false),
            None => Default::default(),
        };
        // Всё это отдано: прочим сессиям — отрезками, этой — сейчас.
        (self.seen.console, self.seen.thrown) = (self.seen.console.max(all.console), self.seen.thrown.max(all.thrown));
        (before, live, ConsoleBatch { console, thrown, context, bindings: Vec::new() })
    }

    /// Зафиксированный документ вкладки одним снимком: живые контексты (при `Runtime.enable`) и подкадры. События
    /// прежнего документа и уже вошедшие в снимок — сняты.
    fn committed(&mut self) -> Committed {
        let live = self.snapshot_contexts();
        Committed { contexts: (!self.runtime_sessions.is_empty()).then_some(live), frames: self.frame_tree(), at: self.started }
    }

    fn snapshot_contexts(&mut self) -> Vec<Ctx> {
        if self.ensure_page().is_err() {
            return Vec::new();
        }
        let Some(p) = self.page.as_mut() else { return Vec::new() };
        let live = p.enable_context_events();
        p.enable_frame_events();
        let _ = p.take_frame_events();
        self.ctxs.clear();
        live.iter().filter_map(|c| self.track(c)).collect()
    }

    /// События контекстов и кадров по записям журнала страницы. Без `Runtime.enable` контексты учитываются, но клиенту
    /// не отдаются.
    fn context_events(&mut self, records: Vec<FrameRecord>) -> Vec<CtxEv> {
        let Some(p) = self.page.as_mut() else { return Vec::new() };
        let tree = if records.iter().any(|r| matches!(r, FrameRecord::Frame(FrameEvent::Navigated(_)))) { p.subframes() } else { Vec::new() };
        let mut out = Vec::new();
        for r in records {
            match r {
                FrameRecord::Context(ContextEvent::Created(c)) => out.extend(self.track(&c).map(CtxEv::Created)),
                FrameRecord::Context(ContextEvent::Destroyed(id)) => {
                    if self.ctxs.remove(&id.get()).is_some() {
                        out.push(CtxEv::Destroyed(id.get()));
                    }
                }
                FrameRecord::Frame(FrameEvent::Attached { frame, parent }) => out.push(CtxEv::Frame(FrameEv::Attached { frame: frame.get(), parent: parent.get() })),
                FrameRecord::Frame(FrameEvent::StartedLoading(f)) => out.push(CtxEv::Frame(FrameEv::StartedLoading(f.get()))),
                // Кадр снят до разбора журнала: его документ уже не описать (снятие — следом).
                FrameRecord::Frame(FrameEvent::Navigated(f)) => {
                    out.extend(tree.iter().find(|s| s.id == f).map(|s| CtxEv::Frame(FrameEv::Navigated(s.clone().into()))));
                }
                FrameRecord::Frame(FrameEvent::Detached(f)) => out.push(CtxEv::Frame(FrameEv::Detached(f.get()))),
            }
        }
        // События контекстов — после `Runtime.enable`; события кадров (домен `Page`) — всегда.
        out.retain(|e| !self.runtime_sessions.is_empty() || matches!(e, CtxEv::Frame(_)));
        out
    }

    /// Вложенные кадры текущей страницы в порядке прикрепления (`Page.getFrameTree`).
    pub fn frame_tree(&mut self) -> Vec<FrameInfo> {
        self.page.as_mut().map(|p| p.subframes().into_iter().map(FrameInfo::from).collect()).unwrap_or_default()
    }

    /// `DOM.getFrameOwner`: `backendNodeId` элемента-владельца кадра `frame`.
    pub fn frame_owner(&mut self, frame: u64) -> Result<u32, String> {
        let p = self.page.as_mut().ok_or("Frame with the given id was not found.")?;
        let id = Self::frame_id(p, frame).ok_or("Frame with the given id was not found.")?;
        p.frame_owner(id)
    }

    /// Кадр страницы по номеру (`FrameId::get`).
    fn frame_id(p: &mut Page, frame: u64) -> Option<FrameId> {
        let main = p.main_frame();
        if main.get() == frame { Some(main) } else { p.subframes().into_iter().map(|s| s.id).find(|f| f.get() == frame) }
    }

    /// `Runtime.enable`/`Runtime.disable`: включает или снимает отправку событий контекстов.
    pub fn set_runtime_events(&mut self, session: &str, on: bool) {
        if on {
            self.runtime_sessions.insert(session.to_string());
        } else {
            self.runtime_sessions.remove(session);
        }
        match self.page.as_mut() {
            Some(p) => p.set_runtime(session, on),
            None => self.automation.set_runtime(session, on),
        }
    }

    /// Начальный пустой документ вкладки: изолированный мир или `runImmediately` до первой навигации.
    fn ensure_page(&mut self) -> Result<(), String> {
        if self.page.is_none() {
            let automation = std::mem::take(&mut self.automation);
            let mut page = Page::load_with_automation(b"", self.options(), automation)?;
            // Журнал кадров — с создания: иначе кадр, добавленный первым скриптом клиента, не объявляется.
            page.enable_frame_events();
            self.page = Some(page);
            self.activity_base += 1;
        }
        Ok(())
    }

    /// Навигация верхнего уровня и живые контексты новой страницы (после `executionContextsCleared`).
    /// Без `Runtime.enable` контексты учитываются, но не возвращаются (`None`: событий нет).
    /// `user_activation` и `cache` — вид навигации (`Page.navigate`: без активации, кэш по умолчанию;
    /// `Page.reload`: проверка кэша или мимо него). Третье — события жизненного цикла нового документа.
    pub fn navigate_cdp(
        &mut self,
        url: &Url,
        wait: Duration,
        user_activation: bool,
        cache: CacheMode,
    ) -> Result<CdpNavigated, String> {
        let (nav, statuses) = self.navigate_with(url, wait, user_activation, cache)?;
        let how = match cache {
            CacheMode::Default => Commit::Push { typed: user_activation, post: false },
            CacheMode::ValidateCache | CacheMode::BypassCache | CacheMode::NoStore => Commit::At(self.history.current),
        };
        self.history.commit(&nav.url, how);
        let committed = self.committed();
        let events = self.take_lifecycle();
        let events = self.page.as_mut().map(|p| lives(p, events)).unwrap_or_default();
        Ok((nav, committed, events, statuses))
    }

    /// Отрезки журналов страницы: снимает подтверждённые (номер не больше `acked`), с `collect` добавляет новое и отдаёт
    /// все неподтверждённые с номером последнего. Ответ, не дошедший до получателя, повторит следующий вызов.
    /// Записи консоли и исключения — с превью; без `Runtime.enable` их курсоры стоят: при включении отдаются
    /// накопленные (как буфер V8 inspector). Вызовы привязок и исходы ожиданий отдаются всегда.
    pub fn take_turns(&mut self, acked: u64, collect: bool) -> (u64, Vec<Turn>) {
        self.turns_taken = true;
        self.acknowledge(acked);
        if collect {
            self.collect();
        }
        (self.turns.back().map_or(acked, |t| t.0), self.turns.iter().map(|t| t.1.clone()).collect())
    }

    /// Отрезки до номера `acked` получены и разосланы.
    fn acknowledge(&mut self, acked: u64) {
        while let Some((_, t)) = self.turns.pop_front_if(|(n, _)| *n <= acked) {
            if let (Some(p), Some(s)) = (self.page.as_ref(), &t.settled) {
                p.release_turn(s.token);
            }
        }
    }

    /// Накопленное журналами — в отрезки: по исходу ожидания на отрезок, остаток — последним.
    fn collect(&mut self) {
        loop {
            let context = self.main_context();
            let on = On { context, runtime: !self.runtime_sessions.is_empty(), log: !self.log_sessions.is_empty() };
            let Some(p) = self.page.as_mut() else { return };
            p.enable_frame_events();
            let cut = p.take_turn();
            let last = cut.is_none();
            let (mut turn, frames) = read_turn(p, &mut self.seen, on, cut);
            turn.frames = self.context_events(frames);
            self.push_turn(turn);
            if last {
                return;
            }
        }
    }

    fn push_turn(&mut self, turn: Turn) {
        self.turn_last += 1;
        self.turns.push_back((self.turn_last, turn));
    }

    fn main_context(&self) -> Option<u64> {
        self.ctxs.iter().find(|(_, (_, w, f))| w.is_none() && *f == FrameId::MAIN.get()).map(|(id, _)| *id)
    }

    /// `Log.enable` сессии: отрезки — как у [`Self::enable_runtime`], ей — всё накопленное с начала страницы (Blink
    /// `LogAgent::enable` пересылает хранилище только своей сессии).
    pub fn enable_log(&mut self, session: &str, acked: u64) -> ((u64, Vec<Turn>), Vec<LogRec>) {
        let before = self.take_turns(acked, true);
        self.log_sessions.insert(session.to_string());
        let mut all = Seen::default();
        let log = self.page.as_ref().map(|p| all.browser(p, NOW)).unwrap_or_default();
        self.seen.log = self.seen.log.max(all.log);
        (before, log)
    }

    pub fn disable_log(&mut self, session: &str) {
        self.log_sessions.remove(session);
    }

    #[cfg(test)]
    pub(crate) fn listens(&self, session: &str) -> bool {
        self.runtime_sessions.contains(session) || self.log_sessions.contains(session)
    }

    /// `Performance.enable`/`disable` сессии (`InspectorPerformanceAgent`): повтор ничего не меняет.
    pub fn set_performance(&mut self, session: &str, on: bool) {
        let now = Page::layout_count();
        if on {
            self.layout_tallies.entry(session.to_string()).or_default().since.get_or_insert(now);
        } else if let Some(t) = self.layout_tallies.get_mut(session)
            && let Some(since) = t.since.take()
        {
            t.done += now - since;
        }
    }

    /// `InspectorPerformanceAgent::getMetrics` включённой сессии: то, что движок знает точно.
    pub fn metrics(&mut self, session: &str) -> Result<PageMetrics, String> {
        self.ensure_page()?;
        let at = Instant::now();
        let layouts = self.layout_tallies.get(session).map_or(0, |t| t.done + t.since.map_or(0, |s| Page::layout_count() - s));
        let page = self.current()?;
        let heap = page.heap_stats();
        Ok(PageMetrics { at, layouts, heap_used: heap.v8_used as u64, heap_total: heap.v8_total as u64, navigation_start: page.navigation_start() })
    }

    /// Сессия инструмента закрыта: её привязки и подписки `Runtime` и `Log` сняты.
    pub fn close_session(&mut self, session: &str) {
        self.runtime_sessions.remove(session);
        self.log_sessions.remove(session);
        self.layout_tallies.remove(session);
        match self.page.as_mut() {
            Some(p) => p.close_session(session),
            None => self.automation.close_session(session),
        }
    }

    /// `Runtime.addBinding`; без страницы привязка по номеру контекста невозможна, прочие получит первая.
    pub fn add_binding(&mut self, session: &str, name: &str, context: Option<u64>, context_name: Option<&str>) -> Result<(), String> {
        const NO_CONTEXT: &str = "Cannot find execution context with given executionContextId";
        let only = match context {
            None => None,
            Some(id) => Some(self.ctxs.get(&id).map(|c| c.0).ok_or_else(|| NO_CONTEXT.to_string())?),
        };
        // Функция ставится и в уже существующий документ вкладки — начальный пустой тоже (`Runtime.enable` не нужен).
        self.ensure_page()?;
        self.page.as_mut().ok_or("no page")?.add_binding(session, name, only, context_name)
    }

    pub fn remove_binding(&mut self, session: &str, name: &str) {
        match self.page.as_mut() {
            Some(p) => p.remove_binding(session, name),
            None => self.automation.remove_binding(session, name),
        }
    }

    /// События жизненного цикла документов с прошлого вызова.
    pub fn take_lifecycle(&mut self) -> Vec<LifecycleEvent> {
        self.page.as_mut().map(Page::take_lifecycle_events).unwrap_or_default()
    }

    /// Запрос навигации верхнего окна, начатый страницей (`Page::take_requested_navigation`).
    pub fn take_navigation(&mut self) -> Option<untra_page::RequestedNavigation> {
        let page = self.page.as_mut()?;
        // Отправка формы и `location` из таймера нулевой задержки планируются задачей: даём исполниться готовым задачам.
        // Открытый сокет, идущую загрузку и дальний таймер не ждём: их навигацию исполнит цикл страницы.
        let end = Instant::now() + READY_WAIT;
        while !page.has_requested_navigation() && Instant::now() < end && page.known_work().is_some_and(|due| due <= READY_SLICE) {
            page.run_until_idle(RunLimits { max_tasks: IDLE_TASKS, max_time: READY_SLICE });
        }
        page.take_requested_navigation()
    }

    /// Загрузки, запрошенные страницей вкладки с прошлого вызова, по порядку, вместе с загрузками ушедших документов.
    pub fn take_downloads(&mut self) -> Vec<DownloadRec> {
        let mut all = std::mem::take(&mut self.downloads);
        if let Some(p) = self.page.as_mut() {
            all.extend(p.take_requested_downloads());
        }
        all.into_iter()
            .map(|d| {
                let blob = match d.source {
                    untra_page::DownloadSource::Blob(Some(body)) => {
                        self.last_body += 1;
                        let mime = body.content_type().to_string();
                        self.bodies.insert(self.last_body, body);
                        Some((self.last_body, mime))
                    }
                    _ => None,
                };
                DownloadRec {
                    url: d.url,
                    name: d.suggested_name,
                    frame: d.frame.get(),
                    initiator_url: d.initiator_url,
                    initiator_origin: d.initiator_origin,
                    referrer: d.referrer,
                    user_activation: d.user_activation,
                    blob,
                }
            })
            .collect()
    }

    /// Следующий кусок тела `id`; `true` — последний. После него и после ошибки тела больше нет.
    pub fn read_download(&mut self, id: u64) -> Result<(Bytes, bool), String> {
        let body = self.bodies.get_mut(&id).ok_or("no such download body")?;
        let mut out = Vec::new();
        let r = body.fill(&mut out, DOWNLOAD_CHUNK);
        if !matches!(r, Ok(false)) {
            self.bodies.remove(&id);
        }
        r.map(|end| (Bytes(out), end)).map_err(|e| format!("blob read failed: {e:?}"))
    }

    pub fn drop_download(&mut self, id: u64) {
        self.bodies.remove(&id);
    }

    /// `Page.createIsolatedWorld` для кадра `frame` (`FrameId::get`): номер контекста.
    pub fn create_world(&mut self, frame: u64, name: &str, grant: bool) -> Result<u64, String> {
        self.ensure_page()?;
        let p = self.page.as_mut().ok_or("no page")?;
        let frame = Self::frame_id(p, frame).ok_or("No frame for given id found")?;
        let id = p.create_isolated_world(frame, name, grant)?;
        self.ctxs.insert(id.get(), (id, Some(name.to_string()), frame.get()));
        Ok(id.get())
    }

    /// `Page.addScriptToEvaluateOnNewDocument`; `immediately` (`runImmediately`) — ещё и в текущем документе:
    /// в главном мире или в мире `world` (создаётся, если его нет; страница создаётся, если её нет).
    pub fn add_script(&mut self, source: &str, world: Option<&str>, immediately: bool) -> Result<u64, String> {
        let world = world.filter(|w| !w.is_empty());
        if immediately {
            self.ensure_page()?;
        }
        let id = match self.page.as_mut() {
            Some(p) => p.add_script_to_evaluate_on_new_document(source, world),
            None => self.automation.add_script(source, world),
        };
        self.scripts.insert(id.get(), id);
        if immediately {
            let ctx = match world {
                None => self.page.as_ref().ok_or("no page")?.main_context(),
                Some(w) => match self.ctxs.values().find(|(_, n, f)| n.as_deref() == Some(w) && *f == FrameId::MAIN.get()) {
                    Some((c, ..)) => *c,
                    None => {
                        let p = self.page.as_mut().ok_or("no page")?;
                        let frame = p.main_frame();
                        let c = p.create_isolated_world(frame, w, false)?;
                        self.ctxs.insert(c.get(), (c, Some(w.to_string()), frame.get()));
                        c
                    }
                },
            };
            if let Some(p) = self.page.as_mut() {
                let _ = p.evaluate_json_in_world(ctx, source, false);
            }
        }
        Ok(id.get())
    }

    pub fn remove_script(&mut self, id: u64) -> Result<(), String> {
        let sid = self.scripts.remove(&id).ok_or("Script not found")?;
        match self.page.as_mut() {
            Some(p) => p.remove_script_to_evaluate_on_new_document(sid),
            None if self.automation.remove_script(sid) => Ok(()),
            None => Err("Script not found".into()),
        }
    }

    /// Контекст для удалённых объектов: `context` (номер CDP) или контекст дескриптора `this` (контекст, дескриптор);
    /// без обоих у `evaluate` (`need_one` ложно) — главный мир.
    fn remote_ctx(&mut self, context: Option<u64>, this: Option<(u64, RemoteId)>, need_one: bool) -> Result<ContextId, RemoteError> {
        let fail = |m: &str| RemoteError::Failed(m.into());
        match (context, this) {
            (Some(_), Some(_)) => Err(fail("ObjectId must not be specified together with executionContextId")),
            (None, None) if need_one => Err(fail("Either ObjectId or executionContextId must be specified")),
            (Some(c), None) => self.ctxs.get(&c).map(|(id, ..)| *id).ok_or_else(|| fail("Cannot find context with specified id")),
            (None, Some((c, h))) => {
                let owner = self.page.as_ref().and_then(|p| p.remote_context(h)).ok_or_else(|| fail("Could not find object with given id"))?;
                if owner.get() != c {
                    return Err(fail("Cannot find context with specified id"));
                }
                Ok(owner)
            }
            (None, None) => {
                self.ensure_page().map_err(RemoteError::Failed)?;
                Ok(self.current().map_err(RemoteError::Failed)?.main_context())
            }
        }
    }

    /// `Page.getLayoutMetrics`: размеры окна просмотра, прокрутка и область содержимого из живой страницы
    /// (окно — после `Emulation.setDeviceMetricsOverride`), в CSS-пикселях; множитель — `devicePixelRatio`.
    pub fn layout_metrics(&mut self) -> Result<serde_json::Value, String> {
        self.ensure_page()?;
        let frame = self.current()?.main_frame();
        let world = self.current()?.create_isolated_world(frame, INTERNAL_WORLD, false)?;
        const SRC: &str = "(()=>{const d=document.documentElement,v=window.visualViewport;return {dpr:window.devicePixelRatio,\
cw:window.innerWidth,ch:window.innerHeight,px:Math.round(window.scrollX),py:Math.round(window.scrollY),\
sw:d.scrollWidth,sh:d.scrollHeight,vx:v.offsetLeft,vy:v.offsetTop,vpx:v.pageLeft,vpy:v.pageTop,vw:v.width,vh:v.height,vs:v.scale}})()";
        match self.current()?.evaluate_json_in_world(world, SRC, false)? {
            untra_page::Evaluated::Json(j) => serde_json::from_str(&j).map_err(|e| e.to_string()),
            untra_page::Evaluated::Opaque(o) => Err(o),
        }
    }

    /// CDP `Runtime.evaluate`: результат значением или дескриптором; второй элемент — номер контекста.
    pub fn evaluate_remote(&mut self, context: Option<u64>, expression: &str, opts: &RemoteOptions) -> (Result<Remote, RemoteError>, u64) {
        match self.remote_ctx(context, None, false) {
            Ok(ctx) => (self.current().map_err(RemoteError::Failed).and_then(|p| p.evaluate_remote(ctx, expression, opts)), ctx.get()),
            Err(e) => (Err(e), 0),
        }
    }

    /// [`FullPage::evaluate_remote`] с превью объекта-результата (`generatePreview`).
    pub fn evaluate_preview(&mut self, context: Option<u64>, expression: &str, opts: &RemoteOptions) -> (Result<Remote, RemoteError>, u64) {
        match self.remote_ctx(context, None, false) {
            Ok(ctx) => (self.current().map_err(RemoteError::Failed).and_then(|p| p.evaluate_remote_preview(ctx, expression, opts, true)), ctx.get()),
            Err(e) => (Err(e), 0),
        }
    }

    /// [`FullPage::call_remote`] с превью объекта-результата (`generatePreview`).
    pub fn call_preview(
        &mut self,
        context: Option<u64>,
        this: Option<(u64, RemoteId)>,
        function: &str,
        args: &[CallArg],
        opts: &RemoteOptions,
    ) -> (Result<Remote, RemoteError>, u64) {
        match self.remote_ctx(context, this, true) {
            Ok(ctx) => (
                self.current().map_err(RemoteError::Failed).and_then(|p| p.call_on_preview(ctx, this.map(|t| t.1), function, args, opts, true)),
                ctx.get(),
            ),
            Err(e) => (Err(e), 0),
        }
    }

    /// CDP `Runtime.getProperties` дескриптора `handle` контекста `ctx`.
    pub fn get_properties(&mut self, ctx: u64, handle: RemoteId, query: untra_page::PropertyQuery) -> Result<untra_page::Properties, RemoteError> {
        self.remote_ctx(None, Some((ctx, handle)), true)?;
        self.current().map_err(RemoteError::Failed)?.get_properties(handle, query)
    }

    /// CDP `Runtime.callFunctionOn`: `this` — дескриптор или глобальный объект контекста.
    pub fn call_remote(
        &mut self,
        context: Option<u64>,
        this: Option<(u64, RemoteId)>,
        function: &str,
        args: &[CallArg],
        opts: &RemoteOptions,
    ) -> (Result<Remote, RemoteError>, u64) {
        match self.remote_ctx(context, this, true) {
            Ok(ctx) => (self.current().map_err(RemoteError::Failed).and_then(|p| p.call_on(ctx, this.map(|t| t.1), function, args, opts)), ctx.get()),
            Err(e) => (Err(e), 0),
        }
    }

    /// `Runtime.evaluate` с `awaitPromise`, не ждущая промис: `None` — исход придёт в [`Turn::settled`].
    pub(crate) fn evaluate_later(&mut self, context: Option<u64>, expression: &str, opts: &RemoteOptions, to: &LaterTo) -> LaterEvaluation {
        let ctx = self.remote_ctx(context, None, false);
        self.later(ctx, |p, ctx| p.evaluate_later(ctx, expression, opts, to.preview, to.into()))
    }

    /// `Runtime.callFunctionOn` с `awaitPromise` — как [`FullPage::evaluate_later`].
    pub(crate) fn call_later(
        &mut self,
        context: Option<u64>,
        this: Option<(u64, RemoteId)>,
        function: &str,
        args: &[CallArg],
        opts: &RemoteOptions,
        to: &LaterTo,
    ) -> LaterEvaluation {
        let ctx = self.remote_ctx(context, this, true);
        self.later(ctx, |p, ctx| p.call_on_later(ctx, this.map(|t| t.1), function, args, opts, to.preview, to.into()))
    }

    /// `Runtime.awaitPromise` промиса `promise` (контекст, дескриптор).
    pub(crate) fn await_later(&mut self, promise: (u64, RemoteId), opts: &RemoteOptions, to: &LaterTo) -> LaterEvaluation {
        let ctx = self.remote_ctx(None, Some(promise), true);
        self.later(ctx, |p, _| p.await_later(promise.1, opts, to.preview, to.into()))
    }

    fn later(
        &mut self,
        ctx: Result<ContextId, RemoteError>,
        f: impl FnOnce(&mut Page, ContextId) -> Option<Result<Remote, RemoteError>>,
    ) -> LaterEvaluation {
        match ctx.and_then(|c| Ok((c, self.current().map_err(RemoteError::Failed)?))) {
            Ok((c, p)) => (f(p, c), c.get()),
            Err(e) => (Some(Err(e)), 0),
        }
    }

    /// `backendNodeId` узла дескриптора (`DOM.describeNode`).
    pub fn backend_node_id(&mut self, ctx: u64, handle: RemoteId) -> Result<u32, String> {
        let p = self.page.as_mut().ok_or("Could not find object with given id")?;
        match p.remote_context(handle) {
            Some(c) if c.get() == ctx => p.remote_backend_node_id(handle),
            Some(_) => Err("Cannot find context with specified id".into()),
            None => Err("Could not find object with given id".into()),
        }
    }

    /// `DOM.resolveNode`: дескриптор узла `backend` в контексте `context` (без него — главный).
    pub fn resolve_node(&mut self, backend: u32, context: Option<u64>, group: Option<&str>) -> (Result<Remote, RemoteError>, u64) {
        match self.remote_ctx(context, None, false) {
            Ok(ctx) => (self.current().map_err(RemoteError::Failed).and_then(|p| p.resolve_backend_node(backend, ctx, group)), ctx.get()),
            Err(e) => (Err(e), 0),
        }
    }

    /// CDP `Runtime.releaseObject`.
    pub fn release_remote(&mut self, ctx: u64, handle: RemoteId) -> Result<(), RemoteError> {
        let fail = |m: &str| RemoteError::Failed(m.into());
        let p = self.page.as_mut().ok_or_else(|| fail("Could not find object with given id"))?;
        match p.remote_context(handle) {
            None => return Err(fail("Could not find object with given id")),
            Some(c) if c.get() != ctx => return Err(fail("Cannot find context with specified id")),
            Some(_) => {}
        }
        p.release(handle);
        Ok(())
    }

    /// CDP `Runtime.releaseObjectGroup`.
    pub fn release_remote_group(&mut self, group: &str) {
        if let Some(p) = self.page.as_mut() {
            p.release_group(group);
        }
    }

    /// Отметка журналов вкладки ([`Page::activity`]) сквозь смену страниц: растёт и тогда, когда новая страница
    /// набрала столько же, сколько прежняя.
    pub fn activity(&self) -> u64 {
        self.activity_base + self.page.as_ref().map_or(0, |p| p.activity()) + self.tap.count()
    }

    pub(crate) fn tap(&self) -> Arc<crate::cdpws::Tap> {
        self.tap.clone()
    }

    /// `Network.setExtraHTTPHeaders` и включённость журнала сокетов (`cdpws.rs`).
    pub fn set_tap(&mut self, e: crate::cdpws::Effective) {
        self.tap.set(e);
    }

    /// Журнал сокетов с прошлого вызова: пачка и признак, что осталось ещё.
    pub fn take_sockets(&mut self, until: Option<std::time::SystemTime>) -> (Vec<crate::cdpws::SockRec>, bool) {
        self.tap.take_batch(until)
    }

    /// Работа над страницей без JS (нативные методы `Page`); страницы нет — ошибка.
    pub fn with_page<T>(&mut self, f: impl FnOnce(&mut Page) -> T) -> Result<T, String> {
        self.current().map(f)
    }

    fn current(&mut self) -> Result<&mut Page, String> {
        self.page.as_mut().ok_or_else(|| "no page is open: call navigate first".to_string())
    }
}

/// Текст ошибки навигации для модели: известные причины — по-английски, иначе как есть.
fn describe(e: &str) -> String {
    if e.contains("private address blocked") {
        format!("address not allowed: private, loopback and link-local addresses are blocked on this server ({e})")
    } else if e.contains("the page did not load within") || e.contains("timed out") {
        format!("navigation timed out ({e})")
    } else {
        format!("navigation failed: {e}")
    }
}

fn node(n: PageNode) -> SnapNode {
    match n {
        PageNode::Text(t) => SnapNode::Text(t),
        PageNode::Element { tag, attrs, children } => SnapNode::Element {
            tag,
            attrs,
            children: children.into_iter().map(node).collect(),
        },
    }
}

fn ref_node(n: RefNode) -> SnapNode {
    match n {
        RefNode::Text(t) => SnapNode::Text(t),
        RefNode::Element { ref_id, tag, mut attrs, children } => {
            attrs.push((REF_ATTR.to_string(), ref_id.to_string()));
            SnapNode::Element {
                tag,
                attrs,
                children: children.into_iter().map(ref_node).collect(),
            }
        }
    }
}

/// Что из журналов консоли страницы уже отдано: последние номера записей (`Runtime`, `Log`) и исключения.
#[derive(Clone, Copy, Default)]
struct Seen {
    console: u64,
    thrown: u64,
    log: u64,
}

/// Конец отрезка в журналах консоли и исключений (`untra_page::Turn`).
#[derive(Clone, Copy)]
struct End {
    console: u64,
    order: u64,
}

const NOW: End = End { console: u64::MAX, order: u64::MAX };

impl Seen {
    /// Записи `console.*` и исключения `page` после отданных и до `end`.
    fn runtime(&mut self, page: &mut Page, end: End, preview: bool) -> (Vec<crate::pageop::Console>, Vec<ThrownRec>) {
        // Курсор — номер записи: журнал вытесняет старые, длина не растёт.
        let mut fresh = page.console_log_after(self.console);
        fresh.retain(|m| m.seq <= end.console);
        self.console = fresh.last().map_or(self.console, |m| m.seq);
        let console = fresh
            .into_iter()
            .map(|m| {
                let args = page.console_args_preview(m.seq, preview).unwrap_or_default();
                crate::pageop::Console { args, ..m.into() }
            })
            .collect();
        let thrown: Vec<ThrownRec> = page
            .exceptions_after(self.thrown, preview)
            .into_iter()
            .filter(|t| t.order <= end.order)
            .map(|t| ThrownRec {
                text: t.text,
                line: t.line,
                column: t.column,
                url: t.url,
                context: t.context.map(|c| c.get()),
                time: t.time,
                stack: t.stack,
                exception: t.exception,
                after: t.after,
                order: t.order,
            })
            .collect();
        self.thrown = thrown.last().map_or(self.thrown, |t| t.order);
        (console, thrown)
    }

    /// Сообщения браузера (не `console.*`: «Failed to load resource» и т. п.) после отданных и до `end`.
    fn browser(&mut self, page: &Page, end: End) -> Vec<LogRec> {
        let mut fresh = page.console_log_after(self.log);
        fresh.retain(|m| m.seq <= end.console);
        self.log = fresh.last().map_or(self.log, |m| m.seq);
        browser_records(fresh.into_iter())
    }
}

/// Кому нужны журналы консоли страницы.
#[derive(Clone, Copy)]
struct On {
    /// Контекст главного мира главного кадра.
    context: Option<u64>,
    runtime: bool,
    log: bool,
}

/// События жизненного цикла для CDP; у `document.open()` подкадра — с описанием кадра (`Page.documentOpened`). Кадр, снятый
/// или получивший новый документ до разбора журнала, описать уже нечем.
fn lives(page: &mut Page, events: Vec<LifecycleEvent>) -> Vec<Life> {
    let opened = |e: &LifecycleEvent| e.kind == untra_page::Lifecycle::Opened && e.frame != FrameId::MAIN;
    let tree = if events.iter().any(opened) { page.subframes() } else { Vec::new() };
    events
        .into_iter()
        .map(|e| {
            let frame = tree.iter().find(|f| opened(&e) && f.id == e.frame && f.document == e.document);
            Life { frame: e.frame.get(), document: e.document, kind: e.kind, at: e.at, opened: frame.map(|f| f.clone().into()) }
        })
        .collect()
}

/// Отрезок журналов `page`: закрытый (`cut`) или остаток — когда закрытых нет; события кадров и контекстов — записями.
fn read_turn(page: &mut Page, seen: &mut Seen, on: On, cut: Option<untra_page::Turn>) -> (Turn, Vec<FrameRecord>) {
    let end = cut.as_ref().map_or(NOW, |t| End { console: t.console, order: t.order });
    let (console, thrown) = if on.runtime { seen.runtime(page, end, true) } else { Default::default() };
    let log = if on.log { seen.browser(page, end) } else { Vec::new() };
    let (document, frames, life, files, calls, net, at, settled) = match cut {
        Some(t) => (t.document, t.frames, t.lifecycle, t.file_choosers, t.binding_calls, t.net, t.at, Some(t.settled)),
        None => {
            let document = (page.document_url().to_string(), page.history_entries());
            let (frames, life) = (page.take_frame_events(), page.take_lifecycle_events());
            let (files, calls) = (page.take_file_choosers(), page.take_binding_calls());
            // Отметка сети — последней: исход запроса, о котором уже есть запись журнала, — в этом же отрезке.
            (document, frames, life, files, calls, page.network_watch().revision(), std::time::SystemTime::now(), None)
        }
    };
    let bindings = calls
        .into_iter()
        .map(|c| BindingRec { name: c.name, payload: c.payload, context: c.context.get(), sessions: c.sessions, after: c.after, order: c.order })
        .collect();
    let life = lives(page, life);
    let turn = Turn {
        retired: false,
        document: Some(document),
        frames: Vec::new(),
        console: ConsoleBatch { console, context: on.context, bindings, thrown },
        log,
        files: files.into_iter().map(|o| FileChooser { frame: o.frame.get(), backend: o.backend, multiple: o.multiple }).collect(),
        life,
        net,
        at,
        settled: settled.map(|s| SettledRec { token: s.token, context: s.context.get(), result: s.result }),
    };
    (turn, frames)
}

fn browser_records(fresh: impl Iterator<Item = untra_page::ConsoleMessage>) -> Vec<LogRec> {
    fresh
        .filter(|m| m.kind.is_none())
        .map(|m| LogRec { source: m.source.unwrap_or("other").to_string(), level: m.level.to_string(), text: m.text, time: m.time, url: m.url, request: m.request })
        .collect()
}

/// Документ верхнего уровня по адресу схемы `about:` — без загрузчика и записи в журнале сети, как у Chrome
/// (`IsURLHandledByNetworkStack` ложно: навигация фиксируется без запроса): пустой HTML с этим адресом. `about:srcdoc`
/// бывает только у вложенного кадра — `ERR_INVALID_URL`. `None` — другая схема. Долг page: у документа нет создателя, поэтому
/// происхождение непрозрачное и реферер пустой и при переходе, начатом страницей (Chrome берёт их у инициатора).
pub(crate) fn about_document(url: &Url, opts: &LoadOptions, automation: &Automation) -> Option<Result<Page, String>> {
    if url.scheme() != "about" {
        return None;
    }
    if url.path() == "srcdoc" {
        return Some(Err(format!("{url}: net::ERR_INVALID_URL")));
    }
    Some(Page::load_with_automation(b"", LoadOptions { url: Some(url.clone()), ..opts.clone() }, automation.clone()))
}

/// Документ навигации, запрошенной страницей: `about:` — без сети ([`about_document`]), прочее — `Page::load_request`.
pub(crate) fn request_document(nav: &untra_page::RequestedNavigation, opts: LoadOptions, automation: Automation) -> Result<Page, String> {
    about_document(&nav.url, &opts, &automation).unwrap_or_else(|| Page::load_request(nav, opts, automation))
}

/// Адрес записи истории вкладки для документа `url`: `about:`, кроме `about:blank`, — `about:blank#blocked`
/// (съёмка 157: `location.href` у документа прежний).
pub(crate) fn history_url(url: &str) -> &str {
    match url.strip_prefix("about:") {
        Some(rest) if rest.split(['?', '#']).next() != Some("blank") => "about:blank#blocked",
        _ => url,
    }
}

/// Уход со страницы перед загрузкой следующей: `unload`, затем страница освобождается; скрипты и миры вкладки
/// (`Automation`) и эмуляция переходят к следующей. Общий для `untra run` и `FullPage`.
pub(crate) fn retire_page(old: Page) {
    retire_page_with(old, |_| ())
}

/// Кусок тела загрузки за одну команду странице.
const DOWNLOAD_CHUNK: usize = 1 << 20;

/// [`retire_page`]; `drain` забирает журналы после `unload`, пока страница жива.
pub(crate) fn retire_page_with(mut old: Page, drain: impl FnOnce(&mut Page)) {
    old.dispatch_unload();
    drain(&mut old);
}

/// Итог навигации CDP: страница, живые контексты (`None` — без `Runtime.enable`), события жизненного цикла, статусы
/// редиректов документа по порядку.
pub type CdpNavigated = (Navigated, Committed, Vec<Life>, Vec<u16>);

/// Сколько задач стоит в очереди страницы.
fn queued(page: &mut Page) -> u32 {
    match page.idle_reason() {
        IdleReason::Busy { tasks, .. } => tasks.try_into().unwrap_or(u32::MAX),
        _ => 0,
    }
}

/// Итог перехода, начатого самой страницей ([`FullPage::follow_requested`]).
pub(crate) struct Followed {
    pub url: Url,
    /// `None` — ответ без документа (204, 205): страница прежняя. Иначе новый документ и его события.
    pub result: Result<Option<(Navigated, Vec<Life>)>, String>,
}

/// Контексты (`None` — без `Runtime.enable`) и подкадры нового документа вкладки.
pub struct Committed {
    pub contexts: Option<Vec<Ctx>>,
    pub frames: Vec<FrameInfo>,
    /// Начало документа: отметка его «init».
    pub at: Instant,
}

impl FullPage {
    /// Навигация верхнего уровня запросом страницы (`Page::load_request`: метод, тело, инициатор, реферер); итог — как у
    /// [`FullPage::navigate_cdp`].
    pub fn navigate_request(&mut self, nav: &untra_page::RequestedNavigation, wait: Duration) -> Result<CdpNavigated, String> {
        self.navigate_request_within(nav, wait, None)
    }

    /// [`Self::navigate_request`]; `limit` — срок ответа документа вместо обычного.
    fn navigate_request_within(&mut self, nav: &untra_page::RequestedNavigation, wait: Duration, limit: Option<Duration>) -> Result<CdpNavigated, String> {
        let (out, statuses) = self.navigate_by(&nav.url, wait, |mut opts, automation| {
            opts.navigation_timeout = limit.or(opts.navigation_timeout);
            request_document(nav, opts, automation)
        })?;
        // Запись хранит метод фиксации: `POST`, переведённый редиректом 301–303 в `GET`, даёт запись `GET`
        // (`navigation_request.cc:4029`); переход страницы — не адресная строка.
        let post = nav.post.is_some() && !statuses.iter().any(|s| matches!(s, 301..=303));
        let how = match nav.kind {
            untra_page::NavigationKind::Push => Commit::Push { typed: false, post },
            untra_page::NavigationKind::Replace => Commit::Replace { typed: false, post },
            untra_page::NavigationKind::Reload => Commit::At(self.history.current),
        };
        self.history.commit(&out.url, how);
        let committed = self.committed();
        let events = self.take_lifecycle();
        let events = self.page.as_mut().map(|p| lives(p, events)).unwrap_or_default();
        Ok((out, committed, events, statuses))
    }

    /// Зерно ввода сессии: хеш идентификатора профиля (ADR 016 п. 8; без случайности).
    fn input_seed(&self) -> u64 {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in b"human-input:".iter().chain(self.profile.meta.id.as_bytes()) {
            h = (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3);
        }
        h
    }

    /// Действие доверенного ввода страницы; затем исполняется запрошенная им навигация.
    fn act<T>(
        &mut self,
        mode: InputMode,
        f: impl FnOnce(&mut Page, &mut untra_input::Actor) -> Result<T, String>,
    ) -> Result<T, String> {
        self.hear_dialogs();
        let seed = self.input_seed();
        let mut actor = match self.actor.take() {
            Some((mut a, ended)) => {
                a.elapse(ended.elapsed().as_secs_f64() * 1000.0);
                a
            }
            None => self.current()?.actor(seed)?,
        };
        actor.mode = match mode {
            InputMode::Human => untra_input::Mode::Human,
            InputMode::Fast => untra_input::Mode::Fast,
        };
        let r = self.current().and_then(|p| f(p, &mut actor));
        self.actor = Some((actor, Instant::now()));
        r
    }

    /// Итог ввода: запрошенная страницей навигация вкладки исполняется (щелчок по ссылке, отправка
    /// формы), иначе страница получает цикл событий на таймеры и наблюдателей.
    fn settle(&mut self, out: untra_page::InputOutcome) -> Result<Clicked, String> {
        let mut clicked = Clicked { navigated: out.navigated, url: out.url.to_string(), ..Default::default() };
        let mut nav = self.take_own_navigation();
        if nav.is_none() {
            self.pump(INPUT_SETTLE);
            nav = self.take_own_navigation();
        }
        if let Some(nav) = nav
            && let Some(n) = self.follow_input(&nav, INPUT_SETTLE)?
        {
            (clicked.navigated, clicked.url) = (true, n.url);
        }
        clicked.dialogs = self.dialogs.take();
        Ok(clicked)
    }

    /// Диалоги страницы записываются для ответа действия и остаются без ответа: показать их некому (у `untra cdp`
    /// обработчик свой, `cdpdialog.rs`).
    fn hear_dialogs(&mut self) {
        if std::mem::replace(&mut self.hears_dialogs, true) {
            return;
        }
        let heard = self.dialogs.clone();
        untra_page::dialog::set_dialog_handler(Some(Box::new(move |r: &untra_page::dialog::DialogRequest| {
            let mut heard = heard.borrow_mut();
            if heard.len() < DIALOGS {
                let mut message: String = r.message.chars().take(DIALOG_CHARS).collect();
                if message.len() < r.message.len() {
                    message.push('…');
                }
                heard.push(Dialog { kind: r.kind.as_str().into(), message });
            }
            None
        })));
    }

    /// Запрошенная навигация этой вкладки; просьбы новых вкладок откладываются в `popups`.
    fn take_own_navigation(&mut self) -> Option<untra_page::RequestedNavigation> {
        loop {
            let nav = self.take_navigation()?;
            if nav.disposition == untra_page::NavigationDisposition::CurrentTab {
                return Some(nav);
            }
            nav.enqueue(&mut self.popups, POPUPS);
        }
    }

    /// Отложенные просьбы новых вкладок.
    pub(crate) fn take_popups(&mut self) -> Vec<untra_page::RequestedNavigation> {
        std::mem::take(&mut self.popups).into()
    }

    /// Документ вкладки и сколько отложено просьб вкладок, которые станут текущими: сменилось — ввод ушёл бы не туда.
    fn place(&mut self) -> Result<(u64, u64), String> {
        let front = |n: &&untra_page::RequestedNavigation| n.user_activation && n.disposition != untra_page::NavigationDisposition::NewBackgroundTab;
        let asked = self.popups.iter().filter(front).map(|n| 1 + u64::from(n.skipped)).sum();
        Ok((self.current()?.document_id(), asked))
    }

    /// После действия `done` страница на месте `was` ([`Self::place`]); иначе — ошибка [`untra_mcp::Untra::LEFT`], `undone` — что не
    /// сделано. Диалоги остаются следующему действию.
    fn stays(&mut self, was: (u64, u64), done: &mut Clicked, undone: &str) -> Result<(), String> {
        let now = self.place()?;
        if now == was {
            return Ok(());
        }
        self.dialogs.replace(std::mem::take(&mut done.dialogs));
        let url = if now.0 == was.0 { "" } else { &done.url };
        Err(format!("{}{url}\n{undone}", untra_mcp::Untra::LEFT))
    }

    fn click_in(&mut self, ref_id: u32, mode: InputMode) -> Result<Clicked, String> {
        let out = self.act(mode, |p, a| p.click(a, ref_id, Button::Left, ClickKind::Single))?;
        self.settle(out)
    }

    /// Навигация, запрошенная страницей, вне CDP: отказ по имени в сертификате повторяется на соседнем имени.
    pub(crate) fn follow(&mut self, nav: &untra_page::RequestedNavigation, wait: Duration) -> Result<Navigated, String> {
        self.follow_within(nav, wait, None).map(|(n, _)| n)
    }

    /// [`Self::follow`] со сроком ответа `limit`; с событиями нового документа (у соседнего имени они остаются странице).
    fn follow_within(&mut self, nav: &untra_page::RequestedNavigation, wait: Duration, limit: Option<Duration>) -> Result<(Navigated, Vec<Life>), String> {
        self.keep_page = true;
        match self.navigate_request_within(nav, wait, limit) {
            Ok((n, _, life, _)) => Ok((n, life)),
            Err(e) => {
                let how = match nav.kind {
                    untra_page::NavigationKind::Push => Commit::Push { typed: false, post: nav.post.is_some() },
                    untra_page::NavigationKind::Replace => Commit::Replace { typed: false, post: nav.post.is_some() },
                    untra_page::NavigationKind::Reload => Commit::At(self.history.current),
                };
                self.failed(&nav.url, e, wait, how).map(|n| (n, Vec::new()))
            }
        }
    }

    /// Навигация инструмента не удалась (`e`): соседнее имя сертификата ([`Self::retry_name`]) или ошибка. Прежняя страница
    /// ушла (ответ был, документа не вышло) — адрес занимает запись истории `how`, как страница ошибки Chrome: «назад»
    /// возвращает на прежнюю.
    fn failed(&mut self, url: &Url, e: String, wait: Duration, how: Commit) -> Result<Navigated, String> {
        let r = self.retry_name(url, e, wait);
        if r.is_err() && self.page.is_none() && !self.history.entries.is_empty() {
            self.history.commit(url.as_str(), how);
        }
        r
    }

    /// [`Self::follow`] после ввода: ответ без документа (204, 205) — не ошибка ввода, страница осталась (`None`). Загрузка
    /// файла — ошибка: вкладка её не сохраняет.
    pub(crate) fn follow_input(&mut self, nav: &untra_page::RequestedNavigation, wait: Duration) -> Result<Option<Navigated>, String> {
        match self.follow(nav, wait) {
            Err(e) if crate::netloader::is_no_document(&e) => Ok(None),
            r => r.map(Some),
        }
    }

    /// Переход этой вкладки, который страница начала сама (`location`, ссылка, форма — из скрипта, без ввода), исполняется
    /// тем же путём, что и после ввода. Ничего не ждёт и задач не исполняет: `None` — просьбы нет. Просьбы новых вкладок
    /// откладываются в `popups`. `limit` — срок ответа документа (`None` — обычный); нулевой — запрос не уходит.
    pub(crate) fn follow_requested(&mut self, limit: Option<Duration>) -> Option<Followed> {
        let nav = loop {
            let page = self.page.as_mut().filter(|p| p.has_requested_navigation())?;
            let nav = page.take_requested_navigation()?;
            if nav.disposition == untra_page::NavigationDisposition::CurrentTab {
                break nav;
            }
            nav.enqueue(&mut self.popups, POPUPS);
        };
        let result = match limit {
            Some(Duration::ZERO) => Err(format!("{}the time is over", untra_mcp::PAGE_KEPT)),
            _ => self.follow_within(&nav, Duration::ZERO, limit).map(Some),
        };
        let result = match result {
            Err(e) if crate::netloader::is_no_document(&e) => Ok(None),
            r => r,
        };
        Some(Followed { url: nav.url, result })
    }

    /// Задачи, готовые к этому вызову, — до просьбы перехода этой вкладки (отправку формы страница ставит задачей), но не
    /// дольше `limit`. Срока таймеров и ответов сети не ждёт. За задачами, которые ставят сами эти задачи, не гонится: очередь
    /// общая по порядку постановки, и круг длиной в очередь до них не доходит. `true` — срок вышел, готовая работа могла остаться.
    pub(crate) fn run_ready(&mut self, limit: Duration) -> bool {
        let end = Instant::now() + limit;
        let Some(page) = self.page.as_mut() else { return false };
        for round in 0..READY_ROUNDS {
            let queue = queued(page);
            let steps = match queue {
                0 if round == 0 => READY_STEPS,
                n => n,
            };
            for _ in 0..steps {
                if !page.next_work().is_some_and(|due| due.is_zero()) {
                    return false;
                }
                let left = end.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return true;
                }
                // Задача есть — шаг кончается с ней, ждать ему нечего.
                let max_time = if queued(page) > 0 { left } else { left.min(READY_STEP) };
                match page.run_until_idle_or_navigation(RunLimits { max_tasks: 1, max_time }) {
                    // Просьба перехода есть, или работы нет.
                    None | Some(RunOutcome::Idle) => return false,
                    Some(_) if queue == 0 && queued(page) > 0 => break,
                    Some(_) => {}
                }
            }
        }
        false
    }

    /// Навигация `url` не удалась (`failed`). Причина — только имя в сертификате и соседнее имя `www` отвечает: новая
    /// навигация туда, как из адресной строки (`GET` без инициатора и реферера, новая запись истории). Иначе — `failed`.
    fn retry_name(&mut self, url: &Url, failed: String, wait: Duration) -> Result<Navigated, String> {
        let Some(to) = self.names.as_ref().and_then(|n| n.name_redirect(url, &failed)) else { return Err(failed) };
        self.keep_page = true;
        let (n, _) = self.navigate_with(&to, wait, true, CacheMode::Default)?;
        self.history.commit(&n.url, Commit::Push { typed: true, post: false });
        Ok(n)
    }

    fn navigate_with(&mut self, url: &Url, wait: Duration, user_activation: bool, cache: CacheMode) -> Result<(Navigated, Vec<u16>), String> {
        let request = Request { user_activation, cache, ..Request::navigation(url.clone()) };
        self.navigate_by(url, wait, |opts, automation| match about_document(&request.url, &opts, &automation) {
            Some(r) => r,
            None => Page::load_navigation(request, opts, automation),
        })
    }

    /// Общее тело навигации: `load` грузит новую страницу `url`, прежняя уходит, когда ответ её заменяет (`gate.rs`).
    /// Документ остался прежним — ошибка с началом [`crate::gate::STAYS`], состояние вкладки то же.
    fn navigate_by(
        &mut self,
        url: &Url,
        wait: Duration,
        load: impl FnOnce(LoadOptions, Automation) -> Result<Page, String>,
    ) -> Result<(Navigated, Vec<u16>), String> {
        if let Some(s) = &self.sight {
            s.watch.note(untra_page::ActionKind::Navigate(url.as_str().into()));
        }
        let keep = std::mem::take(&mut self.keep_page) && self.page.is_some();
        self.sync_history();
        self.activity_base += 1;
        if self.turns_taken {
            self.collect();
        }
        // Скрипты, миры и эмуляция вкладки переходят к новой странице.
        if let Some(p) = &self.page {
            (self.automation, self.emulation) = (p.automation(), p.emulation().clone());
        }
        let on = On { context: self.main_context(), runtime: !self.runtime_sessions.is_empty(), log: !self.log_sessions.is_empty() };
        let (mut seen, taken, tap) = (self.seen, self.turns_taken, self.tap.clone());
        let left = Rc::new(RefCell::new((0, Vec::new(), None, Vec::new())));
        let gone = left.clone();
        let console = self.console_reader.clone();
        let away = move |old: Page| {
            let (mut turns, mut downloads) = (Vec::new(), Vec::new());
            let (activity, document) = (old.activity(), old.document_id());
            tap.leave(|| {
                retire_page_with(old, |p| {
                    // `kTargetClosedMessage` Chrome (`devtools_session.cc:99`): ответ командам, ждавшим промис ушедшей страницы.
                    p.end_waits("Inspected target navigated or closed");
                    if let Some(c) = &console {
                        c.read(p);
                    }
                    if !taken {
                        return;
                    }
                    downloads = p.take_requested_downloads();
                    loop {
                        let cut = p.take_turn();
                        let last = cut.is_none();
                        // От ушедшего документа — только консоль, журнал и ответы: его кадры и этапы сняты вместе с ним.
                        let (turn, _) = read_turn(p, &mut seen, on, cut);
                        turns.push(Turn { retired: true, document: None, files: Vec::new(), life: Vec::new(), ..turn });
                        if last {
                            break;
                        }
                    }
                })
            });
            gone.replace((activity, turns, Some(document), downloads));
        };
        let (opts, automation) = (self.options(), self.automation.clone());
        let passed = crate::gate::pass(self.page.take(), away, opts, url.scheme() == "about", keep, |opts| load(opts, automation));
        if passed.stayed {
            self.page = passed.prior;
            return Err(passed.result.err().map_or_else(String::new, |e| match passed.answered {
                true => format!("{}{e}", crate::gate::STAYS),
                false => format!("{}{}", untra_mcp::PAGE_KEPT, describe(&e)),
            }));
        }
        let (activity, turns, document, downloads) = left.take();
        self.downloads.extend(downloads);
        self.activity_base += activity;
        self.left_document = document.or(self.left_document);
        self.turns.iter_mut().for_each(|(_, t)| t.retired = true);
        turns.into_iter().for_each(|t| self.push_turn(t));
        self.actor = None;
        self.ctxs.clear();
        self.seen = Seen::default();
        self.started = passed.started;
        let mut page = passed.result.map_err(|e| describe(&e))?;
        let limits = RunLimits {
            max_tasks: IDLE_TASKS,
            max_time: wait,
        };
        let settled = page.run_until_idle(limits) == RunOutcome::Idle;
        let out = Navigated {
            url: page.url().to_string(),
            status: page.status(),
            title: page.title(),
            errors: page.errors().total,
            settled,
            obstacle: document_obstacle(&page),
        };
        let statuses = page.redirect_statuses().to_vec();
        self.page = Some(page);
        Ok((out, statuses))
    }
}

impl FullPage {
    /// Записи текущего документа в истории вкладки — по его `History` (нативно, без скриптов страницы).
    fn sync_history(&mut self) {
        if let Some(p) = self.page.as_mut() {
            let (urls, idx) = p.history_entries();
            self.history.sync(urls, idx);
        }
    }

    /// Обход внутри документа: запись `delta` от текущей — того же документа (фрагмент, `pushState`), как у Chrome —
    /// без загрузки (`popstate`/`hashchange` задачами цикла, ответ после цикла событий до `wait`).
    /// `None` — запись другого документа (`Page::traverse_history` ничего не сделал): грузит вызывающий.
    fn traverse_in_document(&mut self, delta: i64, wait: Duration) -> Option<Result<Navigated, String>> {
        let page = self.page.as_mut()?;
        let delta = i32::try_from(delta).ok()?;
        if page.traverse_history(delta) == untra_page::HistoryTraversal::OtherDocument {
            return None;
        }
        let limits = RunLimits {
            max_tasks: IDLE_TASKS,
            max_time: wait,
        };
        let settled = page.run_until_idle(limits) == RunOutcome::Idle;
        Some(Ok(Navigated {
            url: page.document_url().to_string(),
            status: page.status(),
            title: page.title(),
            errors: page.errors().total,
            settled,
            obstacle: document_obstacle(page),
        }))
    }
}

/// Препятствие главного документа страницы (общий классификатор `untra_net::obstacle`); `None` — нет или документ не из сети.
pub(crate) fn document_obstacle(page: &Page) -> Option<untra_net::obstacle::Obstacle> {
    let r = page.document_response()?;
    untra_net::obstacle::classify(r.status, &r.headers, &r.body_head, page.url().as_str())
}

impl PageBackend for FullPage {
    /// Навигация инструмента — как адресная строка Chrome: с активацией пользователя.
    fn navigate(&mut self, url: &Url, wait: Duration) -> Result<Navigated, String> {
        self.hear_dialogs();
        self.keep_page = true;
        let n = match self.navigate_with(url, wait, true, CacheMode::Default) {
            Ok((n, _)) => n,
            Err(e) => return self.failed(url, e, wait, Commit::Push { typed: true, post: false }),
        };
        self.history.commit(&n.url, Commit::Push { typed: true, post: false });
        Ok(n)
    }

    /// Обход истории вкладки, как кнопки «Назад»/«Вперёд» и «Обновить» Chrome: запись другого документа загружается
    /// заново (активация — по типу записи), `0` — перезагрузка с проверкой кэша (`ReloadType::NORMAL`), активация
    /// всегда. Долги (SPEC): подресурсы — по обычным правилам кэша, а не без проверки (`LOAD_SKIP_CACHE_VALIDATION`), вид навигации
    /// документа — не `back_forward`.
    fn traverse(&mut self, delta: i64, wait: Duration) -> Result<Navigated, String> {
        self.sync_history();
        let h = &self.history;
        if h.entries.is_empty() {
            return Err("no page in history: call navigate first".into());
        }
        let target = match h.current.checked_add_signed(delta as isize).filter(|t| *t < h.entries.len()) {
            Some(t) => t,
            None => return Err(if delta < 0 { "no previous page in history" } else { "no next page in history" }.into()),
        };
        if delta != 0 && let Some(r) = self.traverse_in_document(delta, wait) {
            let n = r?;
            self.sync_history();
            return Ok(n);
        }
        let h = &self.history;
        let entry = h.entries[target].clone();
        if entry.post {
            // Chrome берёт такую запись только из кэша, а `POST` сеть не кэширует (`ERR_CACHE_MISS`).
            return Err(format!("net::ERR_CACHE_MISS: {} is the result of a form submission (POST) and is not cached; navigate to it or submit the form again", entry.url));
        }
        let url = Url::parse(&entry.url).map_err(|e| format!("bad URL in history ({e})"))?;
        let (activation, cache) = if delta == 0 { (true, CacheMode::ValidateCache) } else { (entry.typed, CacheMode::Default) };
        self.keep_page = true;
        let n = match self.navigate_with(&url, wait, activation, cache) {
            Ok((n, _)) => n,
            Err(e) => return self.failed(&url, e, wait, Commit::At(target)),
        };
        self.history.commit(&n.url, Commit::At(target));
        Ok(n)
    }

    fn snapshot(&mut self) -> Result<SnapshotTree, String> {
        let s = self.current()?.snapshot();
        Ok(SnapshotTree {
            url: s.url.to_string(),
            title: s.title,
            nodes: s.nodes.into_iter().map(node).collect(),
            truncated: s.truncated,
            document: 0,
        })
    }

    fn snapshot_refs(&mut self) -> Result<SnapshotTree, String> {
        let s = self.current()?.snapshot_refs();
        Ok(SnapshotTree {
            url: s.url.to_string(),
            title: s.title,
            nodes: s.nodes.into_iter().map(ref_node).collect(),
            truncated: s.truncated,
            document: s.document,
        })
    }

    fn network(&mut self) -> Result<Vec<NetRecord>, String> {
        Ok(self
            .current()?
            .network_log()
            .into_iter()
            .map(|e| NetRecord {
                method: e.method,
                url: e.url,
                status: e.status,
                resource_type: e.resource_type.to_string(),
                failed: e.failed,
                bytes: e.bytes,
                duration_ms: e.duration_ms,
            })
            .collect())
    }

    fn pending_requests(&mut self) -> Option<usize> {
        self.page.as_ref().map(Page::pending_requests)
    }

    fn evaluate(&mut self, expression: &str, await_promise: bool) -> Result<Evaluated, String> {
        let r = self.current()?.evaluate_json(expression, await_promise)?;
        Ok(match r {
            untra_page::Evaluated::Json(j) => Evaluated::Json(j),
            untra_page::Evaluated::Opaque(d) => Evaluated::Opaque(d),
        })
    }

    fn take_tab_requests(&mut self) -> Vec<TabRequest> {
        self.take_popups().into_iter().map(tab_request).collect()
    }

    fn open_tab_request(&mut self, request: Box<dyn std::any::Any + Send>, wait: Duration) -> Result<Navigated, String> {
        let nav = request.downcast::<untra_page::RequestedNavigation>().map_err(|_| "the request came from another page backend")?;
        self.follow(&nav, wait)
    }

    fn console(&mut self) -> Result<ConsoleLog, String> {
        let e = self.current()?.errors();
        Ok(ConsoleLog {
            total: e.total,
            messages: e.messages,
        })
    }

    fn console_entries(&mut self) -> Result<Option<Vec<ConsoleEntry>>, String> {
        let lines = self.current()?.console_lines();
        Ok(Some(lines.into_iter().map(|(level, text)| ConsoleEntry { level: level.into(), text }).collect()))
    }

    fn dom_version(&mut self) -> Option<u64> {
        self.page.as_ref().map(Page::dom_version)
    }

    fn query_selector(&mut self, selector: &str) -> Result<ElementState, String> {
        Ok(match self.current()?.selector_visible(selector)? {
            None => ElementState::Absent,
            Some(false) => ElementState::Hidden,
            Some(true) => ElementState::Visible,
        })
    }

    fn pump(&mut self, wait: Duration) {
        // Между опросами `wait_for`: цикл событий страницы идёт не дольше `wait`.
        self.pump_slice(wait, None);
    }

    fn follow_page(&mut self) {
        if let Some(Followed { url, result: Err(e) }) = self.follow_requested(None) {
            // Вызова, который получил бы ошибку, нет; ушла ли прежняя страница, скажет следующий.
            eprintln!("untra: the page went to {}: {e}", crate::proxy::scrub_userinfo(url.as_str()));
        }
    }

    fn next_work(&mut self) -> Option<Duration> {
        let due = self.page.as_mut()?.next_work();
        let Some(sight) = &self.sight else { return due };
        if !sight.open() {
            drop(sight.watch.take_frame());
            return due;
        }
        // Без просьбы окна о кадре — тот же срок, что без окна.
        sight.sleep(Instant::now(), due)
    }

    fn click(&mut self, ref_id: u32) -> Result<Clicked, String> {
        self.click_in(ref_id, InputMode::Human)
    }

    fn fill(&mut self, ref_id: u32, text: &str, mode: InputMode) -> Result<Clicked, String> {
        let out = self.act(mode, |p, a| p.fill(a, ref_id, text))?;
        self.settle(out)
    }

    fn type_text(&mut self, ref_id: Option<u32>, text: &str, submit: bool, mode: InputMode) -> Result<Clicked, String> {
        let mut done = Clicked::default();
        let was = self.place()?;
        if let Some(id) = ref_id {
            done = self.click_in(id, mode)?;
            self.stays(was, &mut done, "text not typed")?;
        }
        let out = self.act(mode, |p, a| p.type_text(a, text))?;
        done = done.then(self.settle(out)?);
        if submit {
            self.stays(was, &mut done, "text typed, Enter not pressed")?;
            done = done.then(self.press_key("Enter", mode)?);
        }
        Ok(done)
    }

    fn press_key(&mut self, key: &str, mode: InputMode) -> Result<Clicked, String> {
        let out = self.act(mode, |p, a| p.press_key(a, key))?;
        self.settle(out)
    }

    /// Выбор вводом пользователя: щелчки и клавиши (`Page::select_option`).
    fn select_option(&mut self, ref_id: u32, values: &[String], mode: InputMode) -> Result<Clicked, String> {
        let out = self.act(mode, |p, a| p.select_option(a, ref_id, values))?;
        self.settle(out)
    }

    fn hover(&mut self, ref_id: u32, mode: InputMode) -> Result<Clicked, String> {
        let out = self.act(mode, |p, a| p.hover(a, ref_id))?;
        self.settle(out)
    }

    fn upload(&mut self, ref_id: u32, paths: &[String], mode: InputMode) -> Result<Clicked, String> {
        let mut done = Clicked::default();
        let field = match self.current()?.file_field(ref_id)? {
            Some(f) => f,
            None => {
                let was = self.place()?;
                self.current()?.take_file_choosers();
                let old = untra_page::set_file_chooser_mode(untra_page::FileChooserMode { suppress: true, cancel: false, report: true });
                let clicked = self.click_in(ref_id, mode);
                untra_page::set_file_chooser_mode(old);
                done = clicked?;
                self.stays(was, &mut done, "files not chosen")?;
                let Some(opened) = self.current()?.take_file_choosers().pop() else {
                    self.dialogs.replace(done.dialogs);
                    return Err("clicked, but no file chooser opened: give the ref of the file input or of the button that opens the chooser".into());
                };
                opened.backend
            }
        };
        let paths: Vec<std::path::PathBuf> = paths.iter().map(Into::into).collect();
        let out = self.current()?.choose_files(field, &paths)?;
        Ok(done.then(self.settle(out)?))
    }

    fn scroll(&mut self, ref_id: Option<u32>, dx: f64, dy: f64, mode: InputMode) -> Result<Scrolled, String> {
        let page = self.current()?;
        let (document, was) = (page.document_id(), page.window_scroll());
        // С элементом — колесо ведёт его в окно (подвод к нему, как у `hover`); без — колесо на `dx` и `dy`.
        let (out, moved, end) = match ref_id {
            Some(id) => (self.act(mode, |p, a| p.hover(a, id))?, false, false),
            None => {
                let w = self.act(mode, |p, a| p.scroll(a, dx, dy))?;
                (w.input, w.moved, w.end)
            }
        };
        let done = self.settle(out)?;
        // Ответ `scroll` диалогов не называет: они остаются следующему действию.
        self.dialogs.replace(done.dialogs);
        let now = self.current()?;
        if now.document_id() != document {
            return Err(format!("{}{}\n", untra_mcp::Untra::LEFT, done.url));
        }
        let (x, y) = now.window_scroll();
        let page = (x, y) != was;
        Ok(Scrolled { x: f64::from(x), y: f64::from(y), page, inner: moved && !page, end })
    }

    fn screenshot(&mut self, opts: ShotOptions) -> Result<Shot, String> {
        let params = ScreenshotParams {
            format: match (opts.format, opts.quality) {
                (ShotFormat::Png, _) => untra_page::ScreenshotFormat::Png,
                (ShotFormat::Jpeg, q) => untra_page::ScreenshotFormat::Jpeg { quality: q.unwrap_or(80) },
            },
            capture_beyond_viewport: opts.full_page,
            ..ScreenshotParams::default()
        };
        self.current()?;
        let bytes = FullPage::screenshot(self, params).map_err(|e| format!("screenshot failed: {e:?}"))?;
        Ok(Shot { bytes, unloaded: self.unloaded() })
    }

    fn remote_command(&mut self, method: &str, params: &serde_json::Value) -> Result<serde_json::Value, String> {
        if method == crate::handoff::DOCUMENT_OBSTACLE {
            // Препятствие текущего документа: тот же общий классификатор, что у `Navigated.obstacle`.
            let o = self.page.as_ref().and_then(document_obstacle).filter(|o| o.needs_human);
            return Ok(o.map_or(serde_json::Value::Null, |o| serde_json::json!({"kind": o.kind.as_str()})));
        }
        crate::handoff::remote(self, method, params)
    }

    fn close(&mut self) -> bool {
        // Закрытая вкладка уносит свой sessionStorage; localStorage сессии остаётся.
        self.session_storage = StorageNamespace::new();
        self.actor = None;
        self.history = TabHistory::default();
        self.popups.clear();
        self.downloads.clear();
        self.bodies.clear();
        self.dialogs.take();
        let page = self.page.take();
        self.tap.leave(|| page.map(drop)).is_some()
    }
}
