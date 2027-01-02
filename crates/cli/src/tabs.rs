//! Вкладки `untra mcp`: обёртка над фабрикой страниц, как окно Chrome с несколькими вкладками.
//!
//! Каждая вкладка — своя страница той же фабрики (новый контекст просмотра: свой `window` и
//! `sessionStorage`; сеть, cookies и `localStorage` фабрики общие, как у вкладок одного профиля).
//! Изолят V8 — один на поток, поэтому страница вкладки живёт на своём потоке и получает вызовы
//! по каналу, а между вызовами её цикл событий идёт сам ([`untra_mcp::next_job`]), фоновая вкладка — тоже.
//! Все методы [`PageBackend`], кроме `tab_*`, идут текущей вкладке.

use std::collections::BTreeSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use untra_mcp::{
    Book, CapturePage, Clicked, ConsoleEntry, ConsoleItem, ConsoleLog, ElementState, Evaluated, InputMode, Navigated, NetRecord,
    NetRequest, NewTab, PageBackend, PageFactory, LocalStorage, PageLink, RequestScope, Requests, Scrolled, Shot, ShotOptions, SnapshotTree,
    SocketFrame, TabInfo, TabJob, TabRequest,
};
use untra_page::{NetJournal, StorageNamespace, Url};

use crate::pageop::capture::{net_request, socket_frame};
use crate::show::{Hub, Sight};

/// Стек потока вкладки: как у потока страницы сервера (V8 и разбор глубокого дерева).
const STACK: usize = 64 << 20;

/// Адрес пустой вкладки (Playwright `newPage`, `window.open()` без адреса).
const BLANK: &str = "about:blank";

/// Простой новой вкладки, открытой страницей, после загрузки: умолчание `navigate`.
const POPUP_SETTLE: Duration = Duration::from_millis(untra_mcp::DEFAULT_WAIT_MS);

const CRASHED: &str = "the page in this tab crashed (internal error); call navigate to start over";

/// Сколько команда ждёт вкладку, занятую просроченным вызовом, и сколько ответа ждёт список вкладок: остальное время
/// срока — прочим вкладкам.
const BUSY_WAIT: Duration = Duration::from_secs(5);

/// Наименьшее ожидание ответа вкладки о постоянном скрипте, когда общий срок потратили молчащие до неё.
const PROBE_MIN: Duration = Duration::from_millis(100);

/// Потолок брошенных страниц, чьи потоки ещё не кончились (каждая держит память), для запуска новой.
const MAX_ABANDONED: usize = 2;

const LATE_TAB: &str = "the page did not load within the time limit of this call; the tab was closed";

/// Служебная команда `remote_command`: команда `method` с `params` вкладке `tab`, а не текущей
/// (окно просмотра `--handoff` открыто на конкретную вкладку, агент тем временем может перейти на другую).
const TAB_COMMAND: &str = "Untra.tabCommand";

/// Команда окна просмотра странице вкладки `tab` через поток страницы сессии.
pub fn tab_command(link: &PageLink, tab: u32, method: &str, params: &serde_json::Value) -> Result<serde_json::Value, String> {
    link.command(TAB_COMMAND, &serde_json::json!({"tab": tab, "method": method, "params": params}))
}

/// Вызов на потоке вкладки; `false` — страница упала и поток кончается.
type Job = Box<dyn FnOnce(&mut dyn PageBackend) -> bool + Send>;

/// Страница вкладки; окно `--show` — своё у каждой вкладки.
pub(crate) type TabFactory = Box<dyn Fn(Option<Sight>) -> Box<dyn PageBackend> + Send + Sync>;

/// Постоянные скрипты сессии по порядку постановки.
#[derive(Default)]
struct InitScripts {
    list: Vec<InitScript>,
    /// Последний выданный номер.
    last: u64,
    /// Сколько раз список менялся.
    changes: u64,
    /// Отказы страниц: вкладка, номер скрипта, причина. Вкладка пробует снова перед каждым заданием.
    refused: Vec<(u32, u64, String)>,
}

#[derive(Clone)]
struct InitScript {
    id: u64,
    source: Arc<str>,
    isolated: bool,
}

/// Сбор и постоянные скрипты сессии, общие для всех её вкладок.
#[derive(Clone, Default)]
struct Capture {
    book: Arc<Mutex<Book>>,
    scripts: Arc<Mutex<InitScripts>>,
    /// `None` — страницы сбора не ведут (`--engine process`).
    journal: Option<NetJournal>,
}

impl Capture {
    fn book(&self) -> std::sync::MutexGuard<'_, Book> {
        self.book.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn scripts(&self) -> std::sync::MutexGuard<'_, InitScripts> {
        self.scripts.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Скрипт `id` вон из списка; `false` — такого нет.
    fn drop_script(&self, id: u64) -> bool {
        let mut s = self.scripts();
        let gone = s.list.extract_if(.., |x| x.id == id).count();
        s.changes += gone as u64;
        gone > 0
    }

    fn journal(&self, what: &str) -> Result<&NetJournal, String> {
        self.journal.as_ref().ok_or_else(|| format!("{what} {}", untra_mcp::NO_CAPTURE))
    }
}

/// Общее сессии на потоке вкладки: перед каждым заданием страница отдаёт консоль в книгу и получает постоянные скрипты.
struct Side {
    tab: u32,
    capture: Capture,
    /// Поставленные странице скрипты: номер сессии и номер у страницы.
    placed: Vec<(u64, u64)>,
    /// [`InitScripts::changes`], до которого `placed` верен.
    changes: u64,
}

impl Side {
    fn new(tab: u32, capture: Capture) -> Side {
        Side { tab, capture, placed: Vec::new(), changes: 0 }
    }

    fn sync(&mut self, page: &mut dyn PageBackend) {
        self.read_console(page);
        self.place_scripts(page);
    }

    /// Отказ по одному скрипту остальных не держит: он записан в [`InitScripts::refused`], следующее задание повторит.
    fn place_scripts(&mut self, page: &mut dyn PageBackend) {
        let (changes, list) = {
            let s = self.capture.scripts();
            if s.changes == self.changes {
                return;
            }
            (s.changes, s.list.clone())
        };
        let mut refused = Vec::new();
        self.placed.retain(|&(id, own)| {
            if list.iter().any(|s| s.id == id) {
                return true;
            }
            page.remove_init_script(own).map_err(|e| refused.push((self.tab, id, e))).is_err()
        });
        for s in list {
            if self.placed.iter().any(|(id, _)| *id == s.id) {
                continue;
            }
            match page.add_init_script(&s.source, s.isolated) {
                Ok(own) => self.placed.push((s.id, own)),
                Err(e) => refused.push((self.tab, s.id, e)),
            }
        }
        if refused.is_empty() {
            self.changes = changes;
        }
        let mut s = self.capture.scripts();
        s.refused.retain(|(tab, ..)| *tab != self.tab);
        s.refused.append(&mut refused);
    }

    fn read_console(&self, page: &mut dyn PageBackend) {
        if self.capture.journal.is_none() {
            return;
        }
        let fresh = page.take_console();
        if !fresh.is_empty() {
            let mut book = self.capture.book();
            fresh.into_iter().for_each(|m| book.note(ConsoleItem { tab: self.tab, ..m }));
        }
    }
}

struct Worker {
    tx: mpsc::Sender<Job>,
    thread: JoinHandle<()>,
    sight: Option<Sight>,
    ended: Ended,
}

/// Признак конца: у идущего (потока, задания) другой конец канала жив, у кончившегося — закрыт.
struct Ended(mpsc::Receiver<()>);

impl Ended {
    fn new() -> (mpsc::Sender<()>, Ended) {
        let (tx, rx) = mpsc::channel();
        (tx, Ended(rx))
    }

    /// Кончилось не позже чем через `limit`.
    fn within(&self, limit: Duration) -> bool {
        self.0.recv_timeout(limit) != Err(mpsc::RecvTimeoutError::Timeout)
    }
}

impl Worker {
    fn spawn(factory: Arc<TabFactory>, sight: Option<Sight>, mut side: Side) -> Result<Worker, String> {
        let (tx, rx) = mpsc::channel::<Job>();
        if let Some(s) = &sight {
            let tx = tx.clone();
            s.on_ask(move || _ = tx.send(Box::new(|_| true)));
        }
        let shown = sight.clone();
        let (alive, ended) = Ended::new();
        let thread = std::thread::Builder::new()
            .name("untra-tab".into())
            .stack_size(STACK)
            .spawn(move || {
                let _alive = alive;
                let Ok(mut page) = catch_unwind(AssertUnwindSafe(|| factory(sight))) else { return };
                while let Some(job) = untra_mcp::next_job(page.as_mut(), &rx) {
                    // Паника здесь — та же упавшая страница: задание отброшено, вызов получает конец канала.
                    if catch_unwind(AssertUnwindSafe(|| side.sync(page.as_mut()))).is_err() || !job(page.as_mut()) {
                        break;
                    }
                }
                // Страница закрытой (или упавшей) вкладки выгружается на своём потоке.
                let _ = catch_unwind(AssertUnwindSafe(|| drop(page)));
            })
            .map_err(|e| format!("cannot start the tab thread: {e}"))?;
        Ok(Worker { tx, thread, sight: shown, ended })
    }

    /// Конец потока: канал закрыт, страница выгружается; ждём, чтобы память вкладки ушла сразу, но не дольше `limit`.
    /// Не кончился — поток брошен (кончится сам после своего задания), возвращается его признак конца.
    fn stop(self, limit: Option<Duration>) -> Option<Ended> {
        if let Some(s) = &self.sight {
            s.mute();
        }
        drop(self.tx);
        if limit.is_some_and(|d| !self.ended.within(d)) {
            return Some(self.ended);
        }
        let _ = self.thread.join();
        None
    }
}

struct Tab {
    id: u32,
    /// Поток страницы; `None` — вкладка ещё ничего не делала или её страница упала.
    worker: Option<Worker>,
    /// Вызов, не кончившийся в срок: пока он идёт, вкладка занята.
    late: Option<Ended>,
    url: String,
    title: String,
    /// Место в окне `--show`.
    shown: Option<crate::show::Tab>,
}

/// Слушатель закрытия вкладок (окно `--handoff` снимает закрытую вкладку из своего реестра);
/// ставится один раз, вызывается на потоке сессии сразу после выгрузки страницы вкладки.
#[derive(Clone, Default)]
pub struct OnClose(Arc<OnceLock<Listener>>);

type Listener = Box<dyn Fn(u32) + Send + Sync>;

impl OnClose {
    pub fn set(&self, f: impl Fn(u32) + Send + Sync + 'static) {
        let _ = self.0.set(Box::new(f));
    }

    fn closed(&self, id: u32) {
        if let Some(f) = self.0.get() {
            f(id);
        }
    }
}

/// Вкладки сессии по порядку открытия и текущая из них.
pub struct Tabs {
    factory: Arc<TabFactory>,
    /// Окно `--show`.
    show: Option<Arc<Hub>>,
    on_close: OnClose,
    tabs: Vec<Tab>,
    /// Индекс текущей вкладки в `tabs` (смысл есть, пока вкладки есть).
    active: usize,
    next_id: u32,
    /// `localStorage` профиля; `None` — оно в другом процессе (`--engine process`).
    storage: Option<StorageNamespace>,
    /// Источники http(s), на которых бывали вкладки: их `localStorage` уходит в `storageState`.
    origins: BTreeSet<String>,
    /// Начало и срок вызова сервера ([`PageBackend::set_deadline`]): один на все задания вкладкам внутри него.
    call: Option<(Instant, Duration)>,
    /// Брошенные потоки страниц, ещё не кончившиеся.
    abandoned: Vec<Ended>,
    capture: Capture,
}

/// Источник адреса http(s).
fn origin_of(url: &str) -> Option<String> {
    let u = Url::parse(url).ok()?;
    matches!(u.scheme(), "http" | "https").then(|| u.origin().ascii_serialization())
}

/// Фабрика вкладок поверх фабрики страниц: сервер получает одну страницу-окно, вкладки — её.
pub fn wrap(inner: PageFactory, on_close: OnClose) -> PageFactory {
    wrap_shown(Box::new(move |_| inner()), on_close, None, None, None)
}

/// [`wrap`] с `localStorage` профиля (его выгружают и восстанавливают `cookies save_state/load_state`) и окном `--show`; `journal` —
/// журнал запросов сессии, в который пишут страницы фабрики.
pub(crate) fn wrap_shown(
    inner: TabFactory,
    on_close: OnClose,
    storage: Option<StorageNamespace>,
    show: Option<Arc<Hub>>,
    journal: Option<NetJournal>,
) -> PageFactory {
    let inner = Arc::new(inner);
    let capture = Capture { journal, ..Capture::default() };
    Box::new(move || Box::new(Tabs::new(inner.clone(), on_close.clone(), storage.clone(), show.clone(), capture.clone())))
}

impl Tabs {
    fn new(factory: Arc<TabFactory>, on_close: OnClose, storage: Option<StorageNamespace>, show: Option<Arc<Hub>>, capture: Capture) -> Tabs {
        // Первая вкладка — 0: так сервер ведёт журнал страницы до первого `tab_*`.
        let mut t = Tabs {
            factory,
            show,
            on_close,
            tabs: Vec::new(),
            active: 0,
            next_id: 0,
            storage,
            origins: BTreeSet::new(),
            call: None,
            abandoned: Vec::new(),
            capture,
        };
        t.push();
        t
    }

    /// Новая пустая вкладка в конце; поток странице заводится первым вызовом.
    fn push(&mut self) -> usize {
        let shown = self.show.as_ref().map(Hub::register);
        self.tabs.push(Tab { id: self.next_id, worker: None, late: None, url: BLANK.into(), title: String::new(), shown });
        self.next_id += 1;
        self.tabs.len() - 1
    }

    fn info(&self, i: usize) -> TabInfo {
        let t = &self.tabs[i];
        TabInfo { id: t.id, url: t.url.clone(), title: t.title.clone(), active: i == self.active, obstacle: None }
    }

    fn index(&self, id: u32) -> Result<usize, String> {
        self.tabs
            .iter()
            .position(|t| t.id == id)
            .ok_or_else(|| format!("no tab with id {id}: take one from tabs action=list"))
    }

    /// Остаток срока вызова; `None` — срока нет.
    fn left(&self) -> Option<Duration> {
        self.call.map(|(start, limit)| limit.saturating_sub(start.elapsed()))
    }

    /// Вкладка занята вызовом, не кончившимся в срок; ждём его конца не дольше `wait` и половины остатка срока.
    fn busy(&mut self, i: usize, wait: Duration) -> bool {
        let wait = self.left().map_or(wait, |l| wait.min(l / 2));
        let tab = &mut self.tabs[i];
        if tab.late.as_ref().is_some_and(|l| l.within(wait)) {
            tab.late = None;
        }
        tab.late.is_some()
    }

    /// Сколько брошенных страниц ещё не кончилось.
    fn stuck(&mut self) -> usize {
        self.abandoned.retain(|t| !t.within(Duration::ZERO));
        self.abandoned.len()
    }

    /// Вкладка `i` без страницы. Занятая страница брошена сразу, прочая выгружается не дольше остатка срока.
    fn unload(&mut self, i: usize) {
        let limit = if self.busy(i, Duration::ZERO) { Some(Duration::ZERO) } else { self.left() };
        let t = &mut self.tabs[i];
        t.late = None;
        t.url = BLANK.into();
        t.title.clear();
        if let Some(w) = t.worker.take() {
            self.abandoned.extend(w.stop(limit));
        }
    }

    /// Перед `navigate` и `close`: занятая страница текущей вкладки бросается, вкладка остаётся пустой.
    fn discard_busy(&mut self) -> Result<(), String> {
        let i = self.active;
        if self.tabs.is_empty() || !self.busy(i, BUSY_WAIT) {
            return Ok(());
        }
        let stuck = self.stuck();
        if stuck >= MAX_ABANDONED {
            return Err(untra_mcp::stuck_text(stuck));
        }
        self.unload(i);
        Ok(())
    }

    fn run<R: Send + 'static>(&mut self, i: usize, f: impl FnOnce(&mut dyn PageBackend) -> R + Send + 'static) -> Result<R, String> {
        self.run_within(i, None, f)
    }

    /// Вызов странице вкладки `i` на её потоке, не дольше `limit` и остатка срока. Срок вышел — ошибка: начатый
    /// вызов страница доведёт (до тех пор вкладка занята), не начатый забирается обратно. Падение страницы — ошибка,
    /// вкладка остаётся пустой, следующий вызов заводит ей новую страницу.
    fn run_within<R: Send + 'static>(
        &mut self,
        i: usize,
        limit: Option<Duration>,
        f: impl FnOnce(&mut dyn PageBackend) -> R + Send + 'static,
    ) -> Result<R, String> {
        const OTHERS: &str = "; other tabs keep working";
        let since = Instant::now();
        if self.busy(i, limit.unwrap_or(BUSY_WAIT)) {
            return Err(untra_mcp::busy_text(since.elapsed()) + OTHERS);
        }
        if self.tabs[i].worker.is_none() {
            let stuck = self.stuck();
            if stuck >= MAX_ABANDONED {
                return Err(format!(
                    "{stuck} pages discarded earlier are still stuck (each holds memory), a new page was not started: \
                     retry later or restart the server"
                ));
            }
            let sight = self.tabs[i].shown.as_ref().map(crate::show::Tab::sight);
            let side = Side::new(self.tabs[i].id, self.capture.clone());
            self.tabs[i].worker = Some(Worker::spawn(self.factory.clone(), sight, side)?);
        }
        let left = [self.left(), limit].into_iter().flatten().min();
        let tab = &mut self.tabs[i];
        let (reply, rx) = mpsc::sync_channel(1);
        let (alive, ended) = Ended::new();
        let sight = tab.shown.as_ref().map(crate::show::Tab::sight);
        let cell = Arc::new(Mutex::new(Some(f)));
        let queued = cell.clone();
        let job: Job = Box::new(move |page: &mut dyn PageBackend| {
            let _alive = alive;
            let Some(f) = queued.lock().unwrap_or_else(PoisonError::into_inner).take() else { return true };
            let command = || {
                if let Some(s) = &sight {
                    s.command(Instant::now());
                }
            };
            command();
            let done = catch_unwind(AssertUnwindSafe(|| f(page)));
            command();
            match done {
                Ok(r) => {
                    let _ = reply.send(r);
                    true
                }
                Err(_) => false,
            }
        });
        let sent = tab.worker.as_ref().is_some_and(|w| w.tx.send(job).is_ok());
        let got = match left {
            _ if !sent => Err(mpsc::RecvTimeoutError::Disconnected),
            Some(d) => rx.recv_timeout(d),
            None => rx.recv().map_err(Into::into),
        };
        match got {
            Ok(r) => Ok(r),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let back = cell.lock().unwrap_or_else(PoisonError::into_inner).take().is_some();
                // Ответ мог прийти между сроком и этой строкой.
                if let Ok(r) = rx.try_recv() {
                    return Ok(r);
                }
                tab.late = Some(ended);
                let waited = since.elapsed();
                Err(if back { untra_mcp::busy_text(waited) } else { untra_mcp::silent_text(self.call.map_or(waited, |c| c.1)) } + OTHERS)
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                self.unload(i);
                Err(CRASHED.into())
            }
        }
    }

    /// Вызов текущей вкладке; вкладок нет (закрыта последняя) — сначала новая пустая, как
    /// Playwright MCP открывает вкладку под следующую команду.
    fn on_active<R: Send + 'static>(&mut self, f: impl FnOnce(&mut dyn PageBackend) -> R + Send + 'static) -> Result<R, String> {
        if self.tabs.is_empty() {
            self.active = self.push();
        }
        let i = self.active;
        self.touch(i);
        self.run(i, f)
    }

    /// Пустое задание каждой живой вкладке: общее сессии ([`Side::sync`]) доходит и до фоновой, которая переходит сама.
    /// Занятая долгим вызовом получит его после.
    fn wake_all(&self) {
        for w in self.tabs.iter().filter_map(|t| t.worker.as_ref()) {
            let _ = w.tx.send(Box::new(|_| true));
        }
    }

    /// Приняла ли текущая вкладка перемену скрипта `id`: отказ страницы или её падение. Вкладка без страницы и занятая
    /// сверят список перед своим следующим заданием, их не ждём.
    fn script_settled(&mut self, id: u64) -> Result<(), String> {
        let i = self.active;
        if self.tabs.get(i).is_none_or(|t| t.worker.is_none()) || self.busy(i, Duration::ZERO) {
            return Ok(());
        }
        let done = self.run_within(i, Some(BUSY_WAIT), |_| ());
        let t = &self.tabs[i];
        if t.worker.is_none() {
            return done;
        }
        let s = self.capture.scripts();
        s.refused.iter().find(|r| (r.0, r.1) == (t.id, id)).map_or(Ok(()), |r| Err(r.2.clone()))
    }

    /// Команда клиента вкладке `i`: окно `--show` показывает её.
    fn touch(&self, i: usize) {
        if let Some(t) = &self.tabs[i].shown {
            t.touch();
        }
    }

    /// Адрес и заголовок вкладки по снимку её страницы (нативный обход, без JS страницы): страница меняет их и сама,
    /// между вызовами. У занятой — прежние, до следующего раза.
    fn refresh(&mut self, i: usize) {
        if self.tabs[i].worker.is_none() || self.busy(i, Duration::ZERO) {
            return;
        }
        let snap = self.run_within(i, Some(BUSY_WAIT), |p| p.snapshot());
        if let Ok(Ok(s)) = snap {
            self.note(&s.url);
            let t = &mut self.tabs[i];
            t.url = s.url;
            t.title = s.title;
        }
    }

    fn list(&mut self) -> Vec<TabInfo> {
        (0..self.tabs.len()).for_each(|i| self.refresh(i));
        (0..self.tabs.len()).map(|i| self.info(i)).collect()
    }

    fn note(&mut self, url: &str) {
        if let Some(o) = origin_of(url) {
            self.origins.insert(o);
        }
    }

    /// Действие ввода текущей вкладке; новые вкладки, о которых попросила страница, открываются.
    fn input(&mut self, f: impl FnOnce(&mut dyn PageBackend) -> Result<Clicked, String> + Send + 'static) -> Result<Clicked, String> {
        let c = self.on_active(f)??;
        Ok(self.opened(c))
    }

    /// [`Self::input`] из нескольких действий: смена страницы посреди него — ошибка [`untra_mcp::Untra::LEFT`].
    fn input_or_left(&mut self, f: impl FnOnce(&mut dyn PageBackend) -> Result<Clicked, String> + Send + 'static) -> Result<Clicked, String> {
        match self.on_active(f)? {
            Ok(c) => Ok(self.opened(c)),
            Err(e) if e.starts_with(untra_mcp::Untra::LEFT) => Err(self.left_page(e)),
            Err(e) => Err(e),
        }
    }

    /// Итог ввода `c` с вкладками, о которых попросила страница.
    fn opened(&mut self, mut c: Clicked) -> Clicked {
        self.note(&c.url);
        // Отдельным вызовом: просьбы действия, не кончившегося в срок (или не отданные сейчас), остаются у страницы
        // до следующего.
        let asked = self.run(self.active, |p| p.take_tab_requests()).unwrap_or_default();
        for ask in asked {
            let (skipped, blocked) = (ask.skipped, ask.blocked);
            let opened = self.open_asked(ask);
            c.tabs.push(opened);
            if skipped > 0 {
                c.tabs.push(NewTab::Skipped { count: skipped, blocked });
            }
        }
        // Из открытых подряд текущая — последняя.
        let current = self.tabs.get(self.active).map(|t| t.id);
        for t in &mut c.tabs {
            if let NewTab::Opened { id, active, .. } = t {
                *active = Some(*id) == current;
            }
        }
        c
    }

    /// Ошибка набора `e` ([`untra_mcp::Untra::LEFT`]) и что стало с вкладками, о которых попросила страница.
    fn left_page(&mut self, mut e: String) -> String {
        let url = e[untra_mcp::Untra::LEFT.len()..].lines().next().unwrap_or_default().to_string();
        for t in self.opened(Clicked { url, ..Default::default() }).tabs {
            e.push_str(&match t {
                NewTab::Opened { id, active: true, .. } => format!("; opened tab {id}, now current (tabs action=select returns to the page)"),
                NewTab::Opened { id, .. } => format!("; opened tab {id} in the background"),
                NewTab::Failed { url, error } => format!("; a new tab did not open: {url}: {error}"),
                NewTab::Blocked { url } => format!("; blocked a pop-up without a user gesture: {url}"),
                NewTab::Skipped { count, .. } => format!("; {count} more pop-ups were not opened"),
            });
        }
        e
    }

    /// Вкладка по просьбе страницы. Документ не загрузился — вкладки нет, текущая прежняя (как [`PageBackend::tab_new`]).
    fn open_asked(&mut self, ask: TabRequest) -> NewTab {
        if ask.blocked {
            return NewTab::Blocked { url: ask.url };
        }
        let i = self.push();
        if !ask.background {
            self.touch(i);
        }
        let request = ask.request;
        match self.run(i, move |p| p.open_tab_request(request, POPUP_SETTLE)) {
            Ok(Ok(n)) => {
                self.note(&n.url);
                if !ask.background {
                    self.active = i;
                }
                let t = &mut self.tabs[i];
                (t.url, t.title) = (n.url.clone(), n.title);
                NewTab::Opened { id: t.id, url: n.url, active: !ask.background }
            }
            Ok(Err(error)) | Err(error) => NewTab::Failed { url: ask.url, error: self.not_opened(i, error) },
        }
    }

    /// Новая вкладка `i` не открылась: её нет, возвращается причина.
    fn not_opened(&mut self, i: usize, error: String) -> String {
        let late = self.tabs[i].late.is_some();
        self.remove(i);
        if late { LATE_TAB.into() } else { error }
    }

    fn seen(&mut self, url: &str, title: &str) {
        self.note(url);
        if let Some(t) = self.tabs.get_mut(self.active) {
            t.url = url.to_string();
            t.title = title.to_string();
        }
    }

    fn remove(&mut self, i: usize) {
        self.unload(i);
        let t = self.tabs.remove(i);
        self.on_close.closed(t.id);
    }
}

impl CapturePage for Tabs {
    fn capture_document(&mut self) -> Result<Option<u64>, String> {
        self.on_active(|p| p.capture_document())?
    }

    fn evaluate_isolated(&mut self, expression: &str, await_promise: bool) -> Result<Evaluated, String> {
        let e = expression.to_string();
        self.on_active(move |p| p.evaluate_isolated(&e, await_promise))?
    }

    fn read_page(&mut self, expression: &str) -> Result<Evaluated, String> {
        let e = expression.to_string();
        self.on_active(move |p| p.read_page(&e))?
    }

    fn add_init_script(&mut self, source: &str, isolated: bool) -> Result<u64, String> {
        let id = {
            let mut s = self.capture.scripts();
            s.last += 1;
            s.changes += 1;
            let id = s.last;
            s.list.push(InitScript { id, source: source.into(), isolated });
            id
        };
        self.wake_all();
        if let Err(e) = self.script_settled(id) {
            // Номера агент не получил: скрипт не остаётся нигде.
            self.capture.drop_script(id);
            self.wake_all();
            return Err(format!("the persistent script was not set: {e}"));
        }
        Ok(id)
    }

    fn remove_init_script(&mut self, id: u64) -> Result<bool, String> {
        if !self.capture.drop_script(id) {
            return Ok(false);
        }
        self.wake_all();
        match self.script_settled(id) {
            // Страница упала — снимать не с чего: новая получит список уже без скрипта.
            Err(e) if self.tabs[self.active].worker.is_some() => {
                Err(format!("persistent script #{id} is off the list, but this tab did not drop it (tried again before its next call): {e}"))
            }
            _ => Ok(true),
        }
    }

    fn script_unconfirmed(&mut self, id: u64) -> Vec<(u32, String)> {
        // Половина остатка срока: ответ должен успеть до него.
        let end = Instant::now() + self.left().map_or(BUSY_WAIT, |l| BUSY_WAIT.min(l / 2));
        // Скрипта в списке нет — это снятие.
        let removed = !self.capture.scripts().list.iter().any(|s| s.id == id);
        let mut out = Vec::new();
        for i in 0..self.tabs.len() {
            let tab = self.tabs[i].id;
            let state = if self.tabs[i].worker.is_none() {
                "no page".into()
            } else if self.busy(i, Duration::ZERO) {
                "busy".into()
            } else if self.run_within(i, Some(end.saturating_duration_since(Instant::now()).max(PROBE_MIN)), |_| ()).is_err() {
                if self.tabs[i].worker.is_none() { "crashed".into() } else { "no answer".into() }
            } else {
                let s = self.capture.scripts();
                let Some(r) = s.refused.iter().find(|r| (r.0, r.1) == (tab, id)) else { continue };
                format!("refused: {}", r.2)
            };
            // Без страницы (не заводилась или упала) снимать нечего.
            if removed && self.tabs[i].worker.is_none() {
                continue;
            }
            out.push((tab, state));
        }
        out
    }

    fn requests(&mut self, scope: RequestScope) -> Result<Option<Requests>, String> {
        let Some(journal) = self.capture.journal.clone() else { return Ok(None) };
        let of = |list: Vec<Arc<untra_page::NetRecord>>| list.iter().map(|r| net_request(r)).collect();
        Ok(Some(match scope {
            RequestScope::Since(mark) => {
                let (mark, list) = journal.changes_since(mark);
                Requests { list: of(list), mark, dropped: journal.dropped().records, others: 0 }
            }
            RequestScope::Document => {
                let (document, requests) = self.on_active(|p| (p.capture_document(), p.document_requests()))?;
                let (Some(document), Some((ids, mut dropped))) = (document?, requests?) else { return Ok(None) };
                let ids: BTreeSet<u64> = ids.into_iter().collect();
                let of_page = |r: &untra_page::NetRecord| r.document == document || ids.contains(&r.chain);
                let (mark, mut list) = journal.changes_since(0);
                // Чужое, начатое после документа, — счётом.
                let others = ids.first().map_or(0, |first| list.iter().filter(|r| r.id > *first && !of_page(r)).count());
                list.retain(|r| of_page(r));
                // Сколько вытеснено, знает журнал страницы: сокеты и preflight он не ведёт.
                let kept: BTreeSet<u64> = list.iter().map(|r| r.chain).collect();
                dropped += ids.difference(&kept).count() as u64;
                Requests { list: of(list), mark, dropped, others: others as u64 }
            }
        }))
    }

    fn request(&mut self, id: u64) -> Result<(NetRequest, Vec<SocketFrame>), String> {
        let journal = self.capture.journal("the request log with bodies")?;
        let Some(r) = journal.entry(id) else { return Err(missing(journal, id)) };
        Ok((net_request(&r), journal.frames(id, 0).into_iter().map(socket_frame).collect()))
    }

    fn console_items(&mut self, since: Option<u64>) -> Result<Option<(Vec<ConsoleItem>, u64)>, String> {
        if self.capture.journal.is_none() {
            return Ok(None);
        }
        // Вызов вкладке переносит её новые записи в книгу; `since` читается и без открытой страницы.
        let document = match (self.capture_document(), since) {
            (Ok(d), _) => d,
            (Err(_), Some(_)) if self.tabs.get(self.active).is_some_and(|t| t.late.is_none()) => None,
            (Err(e), _) => return Err(e),
        };
        let tab = self.tabs[self.active].id;
        Ok(Some(self.capture.book().console(tab, document, since)))
    }
}

impl Drop for Tabs {
    fn drop(&mut self) {
        self.call = None;
        while !self.tabs.is_empty() {
            self.remove(self.tabs.len() - 1);
        }
    }
}

impl PageBackend for Tabs {
    /// Срок держат сами вкладки: молчит страница одной — сервер получает ошибку в срок, прочие работают.
    fn set_deadline(&mut self, limit: Duration) -> bool {
        self.call = Some((Instant::now(), limit));
        true
    }

    fn navigate(&mut self, url: &Url, wait: Duration) -> Result<Navigated, String> {
        self.discard_busy()?;
        let url = url.clone();
        let n = self.on_active(move |p| p.navigate(&url, wait))??;
        self.seen(&n.url, &n.title);
        Ok(n)
    }

    /// Обход истории — истории текущей вкладки (у каждой вкладки своя, как в Chrome).
    fn traverse(&mut self, delta: i64, wait: Duration) -> Result<Navigated, String> {
        let n = self.on_active(move |p| p.traverse(delta, wait))??;
        self.seen(&n.url, &n.title);
        Ok(n)
    }

    fn snapshot(&mut self) -> Result<SnapshotTree, String> {
        let s = self.on_active(|p| p.snapshot())??;
        self.seen(&s.url, &s.title);
        Ok(s)
    }

    fn evaluate(&mut self, expression: &str, await_promise: bool) -> Result<Evaluated, String> {
        let e = expression.to_string();
        self.on_active(move |p| p.evaluate(&e, await_promise))?
    }

    fn console(&mut self) -> Result<ConsoleLog, String> {
        self.on_active(|p| p.console())?
    }

    fn close(&mut self) -> bool {
        if self.tabs.is_empty() {
            return false;
        }
        let had = self.on_active(|p| p.close()).unwrap_or(false);
        // Занятая страница открыта, но закрыть себя не может: брошена.
        if self.tabs[self.active].late.is_some() {
            self.unload(self.active);
            return true;
        }
        self.seen(BLANK, "");
        had
    }

    fn snapshot_refs(&mut self) -> Result<SnapshotTree, String> {
        let s = self.on_active(|p| p.snapshot_refs())??;
        self.seen(&s.url, &s.title);
        Ok(s)
    }

    fn network(&mut self) -> Result<Vec<NetRecord>, String> {
        self.on_active(|p| p.network())?
    }

    fn local_storage(&mut self) -> Result<LocalStorage, String> {
        let Some(ns) = self.storage.clone() else {
            return Err("localStorage export is not supported with --engine process".into());
        };
        (0..self.tabs.len()).for_each(|i| self.refresh(i));
        Ok(self
            .origins
            .iter()
            .filter_map(|origin| {
                let area = ns.area_for(origin)?;
                let items = (0..area.length()).filter_map(|i| area.key(i)).filter_map(|k| area.get_item(&k).map(|v| (k, v))).collect();
                Some((origin.clone(), items))
            })
            .collect())
    }

    fn set_local_storage(&mut self, data: &LocalStorage) -> Result<(), String> {
        let Some(ns) = self.storage.clone() else {
            return Err("localStorage import is not supported with --engine process".into());
        };
        let Some(origins) = data.iter().map(|(o, _)| origin_of(o)).collect::<Option<Vec<_>>>() else {
            return Err("an origin in the file is not an http(s) origin".into());
        };
        // Прежнее содержимое заменённых областей: не поместилось новое — всё возвращается.
        let mut replaced = Vec::new();
        for (origin, (_, items)) in origins.iter().zip(data) {
            let Some(area) = ns.area_for(origin) else { continue };
            let old: Vec<_> = (0..area.length()).filter_map(|i| area.key(i)).filter_map(|k| area.get_item(&k).map(|v| (k, v))).collect();
            area.clear();
            let fits = items.iter().all(|(k, v)| area.set_item(k, v).is_ok());
            replaced.push((area, old));
            if !fits {
                for (area, old) in replaced {
                    area.clear();
                    for (k, v) in &old {
                        let _ = area.set_item(k, v);
                    }
                }
                // Текст ошибки квоты называет ключ: наружу — только источник.
                return Err(format!("localStorage quota exceeded for {origin}"));
            }
        }
        self.origins.extend(origins);
        ns.flush().map_err(|e| format!("localStorage was not written to disk: {e}"))
    }

    fn pending_requests(&mut self) -> Option<usize> {
        self.on_active(|p| p.pending_requests()).ok().flatten()
    }

    fn click(&mut self, ref_id: u32) -> Result<Clicked, String> {
        self.input(move |p| p.click(ref_id))
    }

    fn pump(&mut self, wait: Duration) {
        let _ = self.on_active(move |p| p.pump(wait));
    }

    fn fill(&mut self, ref_id: u32, text: &str, mode: InputMode) -> Result<Clicked, String> {
        let text = text.to_string();
        self.input(move |p| p.fill(ref_id, &text, mode))
    }

    fn type_text(&mut self, ref_id: Option<u32>, text: &str, submit: bool, mode: InputMode) -> Result<Clicked, String> {
        let text = text.to_string();
        self.input_or_left(move |p| p.type_text(ref_id, &text, submit, mode))
    }

    fn press_key(&mut self, key: &str, mode: InputMode) -> Result<Clicked, String> {
        let key = key.to_string();
        self.input(move |p| p.press_key(&key, mode))
    }

    fn select_option(&mut self, ref_id: u32, values: &[String], mode: InputMode) -> Result<Clicked, String> {
        let values = values.to_vec();
        self.input(move |p| p.select_option(ref_id, &values, mode))
    }

    fn hover(&mut self, ref_id: u32, mode: InputMode) -> Result<Clicked, String> {
        self.input(move |p| p.hover(ref_id, mode))
    }

    fn upload(&mut self, ref_id: u32, paths: &[String], mode: InputMode) -> Result<Clicked, String> {
        let paths = paths.to_vec();
        self.input_or_left(move |p| p.upload(ref_id, &paths, mode))
    }

    fn scroll(&mut self, ref_id: Option<u32>, dx: f64, dy: f64, mode: InputMode) -> Result<Scrolled, String> {
        self.on_active(move |p| p.scroll(ref_id, dx, dy, mode))?
    }

    /// Новая вкладка в конце полосы становится текущей; не открылся адрес — вкладки нет,
    /// текущая прежняя (иначе сервер и вкладки разошлись бы в том, какая текущая).
    fn tab_new(&mut self, url: Option<&Url>, wait: Duration) -> Result<TabInfo, String> {
        let i = self.push();
        self.touch(i);
        let mut obstacle = None;
        if let Some(url) = url.cloned() {
            match self.run(i, move |p| p.navigate(&url, wait)) {
                Ok(Ok(n)) => {
                    self.note(&n.url);
                    let t = &mut self.tabs[i];
                    t.url = n.url;
                    t.title = n.title;
                    obstacle = n.obstacle;
                }
                Ok(Err(e)) | Err(e) => return Err(self.not_opened(i, e)),
            }
        }
        self.active = i;
        // Препятствие главного документа — только в ответе `tab_new` (SPEC `untra-mcp`).
        Ok(TabInfo { obstacle, ..self.info(i) })
    }

    fn tab_list(&mut self) -> Result<Vec<TabInfo>, String> {
        Ok(self.list())
    }

    fn tab_select(&mut self, id: u32) -> Result<TabInfo, String> {
        let i = self.index(id)?;
        self.active = i;
        self.touch(i);
        self.refresh(i);
        Ok(self.info(i))
    }

    /// Закрытие вкладки; текущей становится соседняя справа, у последней в полосе — слева
    /// (Chrome `TabStripModel` без открывателя, Playwright MCP). Закрыта последняя — список пуст,
    /// следующий вызов страницы откроет новую вкладку.
    fn tab_close(&mut self, id: Option<u32>) -> Result<Vec<TabInfo>, String> {
        let i = match id {
            Some(id) => self.index(id)?,
            None if self.tabs.is_empty() => return Err("no tab is open".into()),
            None => self.active,
        };
        self.remove(i);
        if i < self.active || self.active >= self.tabs.len() {
            self.active = self.active.saturating_sub(1);
        }
        Ok(self.list())
    }

    fn screenshot(&mut self, opts: ShotOptions) -> Result<Shot, String> {
        self.on_active(move |p| p.screenshot(opts))?
    }

    fn console_entries(&mut self) -> Result<Option<Vec<ConsoleEntry>>, String> {
        self.on_active(|p| p.console_entries())?
    }

    fn dom_version(&mut self) -> Option<u64> {
        self.on_active(|p| p.dom_version()).ok().flatten()
    }

    fn query_selector(&mut self, selector: &str) -> Result<ElementState, String> {
        let s = selector.to_string();
        self.on_active(move |p| p.query_selector(&s))?
    }

    /// [`TAB_COMMAND`] — вкладке из запроса (закрытая — ошибка); прочее (препятствие документа
    /// для сервера) — текущей, как остальные вызовы.
    fn remote_command(&mut self, method: &str, params: &serde_json::Value) -> Result<serde_json::Value, String> {
        if method != TAB_COMMAND {
            let (m, p) = (method.to_string(), params.clone());
            return self.on_active(move |page| page.remote_command(&m, &p))?;
        }
        let (Some(tab), Some(m)) = (params["tab"].as_u64(), params["method"].as_str()) else {
            return Err(format!("{TAB_COMMAND}: tab and method are required"));
        };
        let i = u32::try_from(tab).map_err(|_| format!("no tab with id {tab}")).and_then(|t| self.index(t))?;
        let (m, p) = (m.to_string(), params["params"].clone());
        self.run(i, move |page| page.remote_command(&m, &p))?
    }

    /// Задание сервера вкладке `id` (снимок и препятствие для `wait_for_human`), текущая не меняется.
    fn on_tab(&mut self, id: u32, job: TabJob) -> Result<(), String> {
        let i = self.index(id)?;
        self.run(i, job)
    }
}

/// Почему записи `id` в журнале нет. Вытесняется не обязательно старейшая: пропавший номер среди выданных — вытесненный.
fn missing(journal: &untra_page::NetJournal, id: u64) -> String {
    let dropped = journal.dropped().records;
    let last = journal.changes_since(0).1.iter().map(|r| r.id).max().unwrap_or(0).max(dropped);
    if dropped == 0 || !(1..=last).contains(&id) {
        return format!("no request #{id}: take an id from network_requests");
    }
    format!(
        "request #{id} was dropped: the log keeps at most {} requests of the session and {} MB of their URLs and headers",
        untra_page::NET_JOURNAL_RECORDS,
        untra_page::NET_JOURNAL_HEADS >> 20
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Страница-заглушка: адрес последнего перехода и номер потока, на котором создана.
    struct Fake {
        url: Option<String>,
        thread: std::thread::ThreadId,
        asked: u32,
        scripts: Vec<(u64, String)>,
    }

    impl PageBackend for Fake {
        fn navigate(&mut self, url: &Url, _: Duration) -> Result<Navigated, String> {
            if url.path() == "/fail" {
                return Err("net::ERR_CONNECTION_REFUSED".into());
            }
            if url.path() == "/panic" {
                panic!("boom");
            }
            self.url = Some(url.to_string());
            Ok(Navigated { url: url.to_string(), status: Some(200), title: url.path().into(), errors: 0, settled: true, obstacle: None })
        }
        fn snapshot(&mut self) -> Result<SnapshotTree, String> {
            let url = self.url.clone().ok_or("no page is open: call navigate first")?;
            Ok(SnapshotTree { title: format!("t{}", Url::parse(&url).unwrap().path()), url, nodes: Vec::new(), truncated: false, document: 0 })
        }
        fn evaluate(&mut self, _: &str, _: bool) -> Result<Evaluated, String> {
            Ok(Evaluated::Json(format!("{:?}", self.thread)))
        }
        fn console(&mut self) -> Result<ConsoleLog, String> {
            Ok(ConsoleLog::default())
        }
        fn close(&mut self) -> bool {
            self.url.take().is_some()
        }
        /// Ссылка 1 просит вкладку `/pop`, 2 — фоновую `/pop`, 3 — без жеста, 4 — `/fail`, 5 — две вкладки;
        /// 0 — ничего, прежняя неотданная просьба остаётся.
        fn click(&mut self, ref_id: u32) -> Result<Clicked, String> {
            if ref_id != 0 {
                self.asked = ref_id;
            }
            Ok(Clicked { url: self.url.clone().unwrap_or_default(), ..Default::default() })
        }
        fn take_tab_requests(&mut self) -> Vec<TabRequest> {
            let ask = |path: &str, background, blocked| TabRequest { url: u(path).to_string(), background, blocked, skipped: 0, request: Box::new(u(path)) };
            match std::mem::take(&mut self.asked) {
                1 => vec![ask("/pop", false, false)],
                2 => vec![ask("/pop", true, false)],
                3 => vec![ask("/pop", false, true)],
                4 => vec![ask("/fail", false, false)],
                5 => vec![ask("/x", false, false), ask("/y", false, false)],
                _ => Vec::new(),
            }
        }
        fn open_tab_request(&mut self, request: Box<dyn std::any::Any + Send>, wait: Duration) -> Result<Navigated, String> {
            self.navigate(&request.downcast::<Url>().unwrap(), wait)
        }
        fn remote_command(&mut self, m: &str, _: &serde_json::Value) -> Result<serde_json::Value, String> {
            Ok(serde_json::json!({"method": m, "url": self.url}))
        }
    }

    fn tabs(created: Arc<AtomicUsize>) -> Box<dyn PageBackend> {
        observed(created, OnClose::default())
    }

    fn observed(created: Arc<AtomicUsize>, on_close: OnClose) -> Box<dyn PageBackend> {
        wrap(
            Box::new(move || {
                created.fetch_add(1, Ordering::SeqCst);
                Box::new(Fake { url: None, thread: std::thread::current().id(), asked: 0, scripts: Vec::new() })
            }),
            on_close,
        )()
    }

    fn u(path: &str) -> Url {
        Url::parse(&format!("http://a.test{path}")).unwrap()
    }

    fn ids(t: &[TabInfo]) -> Vec<(u32, bool)> {
        t.iter().map(|x| (x.id, x.active)).collect()
    }

    /// Отказ страницы получает агент, прочим скриптам он не мешает; новая страница после упавшей получает весь список.
    #[test]
    fn a_refused_script_reaches_the_agent_and_holds_no_other() {
        let mut t = tabs(Arc::default());
        let placed = |t: &mut Box<dyn PageBackend>| if let Ok(Evaluated::Json(j)) = t.read_page("") { j } else { String::new() };
        // Страницы ещё нет — отказать некому.
        assert_eq!((t.add_init_script("no", false), t.add_init_script("a", false)), (Ok(1), Ok(2)));
        t.navigate(&u("/a"), Duration::ZERO).unwrap();
        assert_eq!(placed(&mut t), "a");
        assert_eq!(t.add_init_script("no", false), Err("the persistent script was not set: refused by the page".into()));
        assert_eq!(t.remove_init_script(3), Ok(false));
        assert_eq!((t.add_init_script("stay", false), t.add_init_script("b", false)), (Ok(4), Ok(5)));
        let e = t.remove_init_script(4).unwrap_err();
        assert!(e.contains("#4 is off the list") && e.ends_with("kept by the page"), "{e}");
        assert_eq!(t.remove_init_script(2), Ok(true));
        assert_eq!(placed(&mut t), "stay b");
        let e = t.add_init_script("panic", false).unwrap_err();
        assert!(e.contains("was not set") && e.contains("crashed"), "{e}");
        assert_eq!(placed(&mut t), "b");
        // Упала при снятии — скрипта нет, это успех.
        assert_eq!((t.add_init_script("fall", false), t.remove_init_script(7)), (Ok(7), Ok(true)));
        assert_eq!(placed(&mut t), "b");
        assert!(t.navigate(&u("/panic"), Duration::ZERO).unwrap_err().contains("crashed"));
        t.tab_new(Some(&u("/b")), Duration::ZERO).unwrap();
        assert_eq!(placed(&mut t), "b");
    }

    /// Вкладка без страницы и отказавшая фоновая вкладка названы; принявшие — нет.
    #[test]
    fn unconfirmed_tabs_are_named() {
        let mut t = tabs(Arc::default());
        t.navigate(&u("/a"), Duration::ZERO).unwrap();
        t.tab_new(None, Duration::ZERO).unwrap();
        assert_eq!(t.add_init_script("a", false), Ok(1));
        assert_eq!(t.script_unconfirmed(1), [(1, "no page".to_string())]);
        assert_eq!(t.add_init_script("no", false), Ok(2));
        assert_eq!(t.script_unconfirmed(2), [(0, "refused: refused by the page".to_string()), (1, "no page".to_string())]);
        t.navigate(&u("/b"), Duration::ZERO).unwrap();
        assert_eq!(t.remove_init_script(2), Ok(true));
        assert_eq!(t.script_unconfirmed(2), []);
        // При снятии вкладка без страницы не называется.
        t.tab_new(None, Duration::ZERO).unwrap();
        assert_eq!(t.remove_init_script(1), Ok(true));
        assert_eq!(t.script_unconfirmed(1), []);
    }

    #[test]
    fn tabs_are_pages_of_the_factory_on_their_own_threads() {
        let created = Arc::new(AtomicUsize::new(0));
        let mut t = tabs(created.clone());
        assert_eq!(ids(&t.tab_list().unwrap()), [(0, true)]);
        // Страница заводится первым вызовом, а не открытием вкладки.
        assert_eq!(created.load(Ordering::SeqCst), 0);
        t.navigate(&u("/a"), Duration::ZERO).unwrap();
        let a = t.evaluate("", false).unwrap();
        let b = t.tab_new(Some(&u("/b")), Duration::ZERO).unwrap();
        assert_eq!((b.id, b.url.as_str(), b.active), (1, "http://a.test/b", true));
        assert_ne!(t.evaluate("", false).unwrap(), a);
        assert_eq!(created.load(Ordering::SeqCst), 2);
        assert_eq!(t.snapshot().unwrap().url, "http://a.test/b");
        assert_eq!(t.tab_select(0).unwrap().url, "http://a.test/a");
        assert_eq!(t.snapshot().unwrap().url, "http://a.test/a");
        assert_eq!(t.evaluate("", false).unwrap(), a);
    }

    #[test]
    fn on_tab_runs_on_that_tab_and_traverse_on_the_current_one() {
        let mut t = tabs(Arc::new(AtomicUsize::new(0)));
        t.navigate(&u("/a"), Duration::ZERO).unwrap();
        t.tab_new(Some(&u("/b")), Duration::ZERO).unwrap();
        let (tx, rx) = mpsc::channel();
        t.on_tab(0, Box::new(move |p| tx.send(p.snapshot().map(|s| s.url)).unwrap())).unwrap();
        assert_eq!(rx.recv().unwrap().unwrap(), "http://a.test/a");
        assert!(t.on_tab(7, Box::new(|_| ())).is_err());
        assert_eq!(ids(&t.tab_list().unwrap()), [(0, false), (1, true)]);
        // Отказ страницы в обходе доходит до сервера как есть: тогда он идёт по своему журналу.
        assert_eq!(t.traverse(-1, Duration::ZERO).unwrap_err(), Fake { url: None, thread: std::thread::current().id(), asked: 0, scripts: Vec::new() }.traverse(-1, Duration::ZERO).unwrap_err());
    }

    #[test]
    fn close_picks_right_neighbour_then_left_and_last_close_empties() {
        let mut t = tabs(Arc::new(AtomicUsize::new(0)));
        for _ in 0..3 {
            t.tab_new(None, Duration::ZERO).unwrap();
        }
        t.tab_select(1).unwrap();
        assert_eq!(ids(&t.tab_close(None).unwrap()), [(0, false), (2, true), (3, false)]);
        assert_eq!(ids(&t.tab_close(Some(0)).unwrap()), [(2, true), (3, false)]);
        t.tab_select(3).unwrap();
        assert_eq!(ids(&t.tab_close(None).unwrap()), [(2, true)]);
        assert!(t.tab_close(Some(7)).is_err());
        assert!(t.tab_close(None).unwrap().is_empty());
        assert!(t.tab_close(None).is_err());
        assert!(!t.close());
        // Следующий вызов страницы открывает новую вкладку.
        t.navigate(&u("/n"), Duration::ZERO).unwrap();
        let l = t.tab_list().unwrap();
        assert_eq!((l.len(), l[0].id, l[0].active, l[0].url.as_str()), (1, 4, true, "http://a.test/n"));
    }

    #[test]
    fn failed_tab_new_leaves_no_tab_and_crash_keeps_others() {
        let mut t = tabs(Arc::new(AtomicUsize::new(0)));
        t.navigate(&u("/a"), Duration::ZERO).unwrap();
        assert!(t.tab_new(Some(&u("/fail")), Duration::ZERO).is_err());
        assert_eq!(ids(&t.tab_list().unwrap()), [(0, true)]);
        t.tab_new(None, Duration::ZERO).unwrap();
        assert!(t.navigate(&u("/panic"), Duration::ZERO).unwrap_err().contains("crashed"));
        let l = t.tab_list().unwrap();
        assert_eq!((l[1].id, l[1].url.as_str()), (2, BLANK));
        t.navigate(&u("/again"), Duration::ZERO).unwrap();
        t.tab_select(0).unwrap();
        assert_eq!(t.snapshot().unwrap().url, "http://a.test/a");
    }

    #[test]
    fn a_tab_the_page_asks_for_is_opened_and_named() {
        let mut t = tabs(Arc::new(AtomicUsize::new(0)));
        t.navigate(&u("/a"), Duration::ZERO).unwrap();
        let opened = |id, path: &str, active| NewTab::Opened { id, url: u(path).to_string(), active };
        // Обычная новая вкладка становится текущей.
        assert_eq!(t.click(1).unwrap().tabs, [opened(1, "/pop", true)]);
        assert_eq!(ids(&t.tab_list().unwrap()), [(0, false), (1, true)]);
        assert_eq!(t.snapshot().unwrap().url, "http://a.test/pop");
        // Фоновая и без жеста текущую не меняют.
        t.tab_select(0).unwrap();
        assert_eq!(t.click(2).unwrap().tabs, [opened(2, "/pop", false)]);
        assert_eq!(t.click(3).unwrap().tabs, [NewTab::Blocked { url: u("/pop").to_string() }]);
        assert_eq!(ids(&t.tab_list().unwrap()), [(0, true), (1, false), (2, false)]);
        // Документ не загрузился: вкладки нет, причина названа.
        assert_eq!(t.click(4).unwrap().tabs, [NewTab::Failed { url: u("/fail").to_string(), error: "net::ERR_CONNECTION_REFUSED".into() }]);
        assert_eq!(ids(&t.tab_list().unwrap()), [(0, true), (1, false), (2, false)]);
        // Две подряд: текущая — последняя и только она.
        assert_eq!(t.click(5).unwrap().tabs, [opened(4, "/x", false), opened(5, "/y", true)]);
        assert_eq!(t.click(0).unwrap().tabs, []);
    }

    /// Ответы с головой в 2 МиБ: сорок таких в журнал не помещаются.
    struct Bulky;

    impl untra_page::ResourceLoader for Bulky {
        fn start(&self, request: untra_page::Request, reply: untra_page::Reply) {
            let (kind, body) = match request.url.path() {
                "/many" => ("text/html", "<!DOCTYPE html><script>for (let i = 0; i < 40; i++) fetch('/big' + i)</script>"),
                _ => ("text/plain", ""),
            };
            let mut headers = vec![("content-type".to_string(), kind.to_string())];
            if request.url.path().starts_with("/big") {
                headers.push(("x-big".into(), "h".repeat(2 << 20)));
            }
            reply.send(Ok(untra_page::Response {
                status: 200,
                status_text: "OK".into(),
                headers,
                body: body.as_bytes().to_vec(),
                url: request.url,
                redirects: Vec::new(),
                tainting: untra_page::Tainting::Basic,
                nav: None,
            }));
        }
    }

    /// Вытесненный из журнала номер назван вытесненным, а не несуществующим.
    #[test]
    fn a_dropped_request_is_told_from_an_unknown_one() {
        let journal = NetJournal::new(untra_page::BodyCapture::On(untra_page::BodyLimits::default()));
        let opts = untra_page::LoadOptions { loader: Some(Arc::new(Bulky)), net_journal: Some(journal.clone()), ..untra_page::LoadOptions::DEFAULT };
        let mut page = untra_page::Page::load_url(Url::parse("http://a.test/many").unwrap(), opts).unwrap();
        page.run_until_idle(untra_page::RunLimits { max_time: Duration::from_millis(500), ..Default::default() });
        drop(page);
        let kept: Vec<u64> = journal.changes_since(0).1.iter().map(|r| r.id).collect();
        let lost = journal.dropped().records;
        assert!(lost > 0 && kept.len() as u64 + lost == 42, "документ, 40 fetch и значок: {lost} {kept:?}");
        let gone = (1..=42).find(|id| !kept.contains(id)).unwrap();
        assert!(missing(&journal, gone).contains("was dropped: the log keeps at most 10000 requests of the session and 64 MB"));
        assert!(missing(&journal, 43).starts_with("no request #43"));
        let empty = NetJournal::new(untra_page::BodyCapture::Off);
        assert!(missing(&empty, 1).starts_with("no request #1"));
    }

    /// Скрипт `no` страница не принимает, `stay` не снимает, от `panic` падает, от снятия `fall` — тоже; `read_page` отдаёт поставленные.
    impl CapturePage for Fake {
        fn read_page(&mut self, _: &str) -> Result<Evaluated, String> {
            Ok(Evaluated::Json(self.scripts.iter().map(|s| s.1.as_str()).collect::<Vec<_>>().join(" ")))
        }
        fn add_init_script(&mut self, source: &str, _: bool) -> Result<u64, String> {
            assert_ne!(source, "panic");
            if source == "no" {
                return Err("refused by the page".into());
            }
            let own = self.scripts.last().map_or(1, |s| s.0 + 1);
            self.scripts.push((own, source.into()));
            Ok(own)
        }
        fn remove_init_script(&mut self, own: u64) -> Result<bool, String> {
            if self.scripts.iter().any(|s| s.0 == own && s.1 == "stay") {
                return Err("kept by the page".into());
            }
            assert!(!self.scripts.iter().any(|s| s.0 == own && s.1 == "fall"));
            self.scripts.retain(|s| s.0 != own);
            Ok(true)
        }
    }
    /// Скрипт `hold` молчащая страница принимает после затвора.
    impl CapturePage for Mute {
        fn add_init_script(&mut self, source: &str, isolated: bool) -> Result<u64, String> {
            if source == "hold" {
                self.hold();
            }
            self.page.add_init_script(source, isolated)
        }
        fn remove_init_script(&mut self, own: u64) -> Result<bool, String> {
            self.page.remove_init_script(own)
        }
    }

    /// Страница, чей щелчок 1 молчит, пока тест не отпустит затвор, и просит вкладку `/pop`; `/hold` так же не открывается.
    struct Mute {
        page: Fake,
        gate: Arc<std::sync::Mutex<mpsc::Receiver<()>>>,
    }

    impl Mute {
        fn hold(&self) {
            _ = self.gate.lock().unwrap().recv_timeout(Duration::from_secs(60));
        }
    }

    impl PageBackend for Mute {
        fn navigate(&mut self, url: &Url, wait: Duration) -> Result<Navigated, String> {
            if url.path() == "/hold" {
                self.hold();
            }
            self.page.navigate(url, wait)
        }
        fn snapshot(&mut self) -> Result<SnapshotTree, String> {
            self.page.snapshot()
        }
        fn evaluate(&mut self, e: &str, a: bool) -> Result<Evaluated, String> {
            self.page.evaluate(e, a)
        }
        fn console(&mut self) -> Result<ConsoleLog, String> {
            self.page.console()
        }
        fn close(&mut self) -> bool {
            self.page.close()
        }
        fn click(&mut self, ref_id: u32) -> Result<Clicked, String> {
            if ref_id == 1 {
                self.hold();
            }
            self.page.click(ref_id)
        }
        /// Щелчок 7 просит вкладку, которая не открывается.
        fn take_tab_requests(&mut self) -> Vec<TabRequest> {
            if self.page.asked == 7 {
                self.page.asked = 0;
                return vec![TabRequest { url: u("/hold").to_string(), background: false, blocked: false, skipped: 0, request: Box::new(u("/hold")) }];
            }
            self.page.take_tab_requests()
        }
        fn open_tab_request(&mut self, request: Box<dyn std::any::Any + Send>, wait: Duration) -> Result<Navigated, String> {
            self.navigate(&request.downcast::<Url>().unwrap(), wait)
        }
    }

    /// Вкладка 0 на `/a`; отправитель отпускает молчащие вызовы по одному.
    fn mute() -> (Box<dyn PageBackend>, mpsc::Sender<()>) {
        let (go, gate) = mpsc::channel();
        let gate = Arc::new(std::sync::Mutex::new(gate));
        let make = move || Mute { page: Fake { url: None, thread: std::thread::current().id(), asked: 0, scripts: Vec::new() }, gate: gate.clone() };
        let mut t = wrap(Box::new(move || Box::new(make())), OnClose::default())();
        assert!(t.set_deadline(Duration::from_secs(20)));
        t.navigate(&u("/a"), Duration::ZERO).unwrap();
        (t, go)
    }

    /// Вызов со своим сроком, как у сервера.
    const SHORT: Duration = Duration::from_millis(300);
    const LONG: Duration = Duration::from_secs(20);

    /// Молчащая, занятая и упавшая фоновые вкладки названы; занятая названа и при снятии.
    #[test]
    fn silent_busy_and_crashed_tabs_are_named() {
        let named = |list: &[(u32, &str)]| list.iter().map(|(tab, state)| (*tab, state.to_string())).collect::<Vec<_>>();
        let (mut t, _go) = mute();
        t.tab_new(None, Duration::ZERO).unwrap();
        t.set_deadline(SHORT);
        assert_eq!(t.add_init_script("hold", false), Ok(1));
        assert_eq!(t.script_unconfirmed(1), named(&[(0, "no answer"), (1, "no page")]));
        assert_eq!(t.script_unconfirmed(1), named(&[(0, "busy"), (1, "no page")]));
        assert_eq!(t.remove_init_script(1), Ok(true));
        assert_eq!(t.script_unconfirmed(1), named(&[(0, "busy")]));

        let (mut t, _go) = mute();
        t.tab_new(None, Duration::ZERO).unwrap();
        assert_eq!(t.add_init_script("panic", false), Ok(1));
        assert_eq!(t.script_unconfirmed(1), named(&[(0, "crashed"), (1, "no page")]));
    }

    #[test]
    fn a_silent_tab_does_not_hold_the_others() {
        let (mut t, go) = mute();
        t.set_deadline(SHORT);
        let e = t.click(1).unwrap_err();
        assert!(e.contains("did not respond within 0.3 s") && e.contains("other tabs"), "{e}");
        t.set_deadline(LONG);
        assert_eq!(t.tab_new(Some(&u("/b")), Duration::ZERO).unwrap().id, 1);
        let l = t.tab_list().unwrap();
        assert_eq!((ids(&l), l[0].url.as_str()), (vec![(0, false), (1, true)], "http://a.test/a"));
        assert_eq!(t.tab_select(0).unwrap().url, "http://a.test/a");
        t.set_deadline(SHORT);
        let e = t.snapshot().unwrap_err();
        assert!(e.contains("still busy"), "{e}");
        t.set_deadline(LONG);
        t.tab_select(1).unwrap();
        assert_eq!(t.snapshot().unwrap().url, "http://a.test/b");
        // Щелчок кончился: вкладка прежняя и живая, вкладка по его просьбе — в ответе следующего действия.
        go.send(()).unwrap();
        t.tab_select(0).unwrap();
        assert_eq!(t.snapshot().unwrap().url, "http://a.test/a");
        assert_eq!(t.click(0).unwrap().tabs.len(), 1);
        assert_eq!(ids(&t.tab_list().unwrap()), [(0, false), (1, false), (2, true)]);
    }

    /// `navigate` и закрытие бросают молчащую страницу; новых страниц нет, пока живы две брошенные.
    #[test]
    fn a_silent_tab_is_discarded_by_navigate_and_close() {
        let (mut t, go) = mute();
        let silence = |t: &mut Box<dyn PageBackend>| {
            t.set_deadline(SHORT);
            assert!(t.click(1).is_err());
        };
        silence(&mut t);
        t.set_deadline(Duration::from_secs(4));
        assert_eq!(t.navigate(&u("/n"), Duration::ZERO).unwrap().title, "/n");
        silence(&mut t);
        assert!(t.tab_close(None).unwrap().is_empty());
        t.set_deadline(SHORT);
        let e = t.tab_new(Some(&u("/b")), Duration::ZERO).unwrap_err();
        assert!(e.contains("2 pages discarded earlier"), "{e}");
        assert!(t.tab_list().unwrap().is_empty());
        for _ in 0..2 {
            go.send(()).unwrap();
        }
        let end = Instant::now() + LONG;
        while t.tab_new(Some(&u("/b")), Duration::ZERO).is_err() {
            assert!(Instant::now() < end, "брошенные страницы не кончились");
            std::thread::sleep(Duration::from_millis(5));
            t.set_deadline(LONG);
        }
        silence(&mut t);
        t.set_deadline(Duration::from_secs(4));
        assert!(t.close());
        assert_eq!(t.tab_list().unwrap()[0].url, BLANK);
    }

    /// Срок у щелчка и открытия вкладок один: не хватило — щелчок отвечает, вкладки нет.
    #[test]
    fn the_deadline_covers_the_click_and_the_tabs_it_opens() {
        let (mut t, _go) = mute();
        t.set_deadline(SHORT);
        let since = Instant::now();
        assert_eq!(t.click(7).unwrap().tabs, [NewTab::Failed { url: u("/hold").to_string(), error: LATE_TAB.into() }]);
        assert!(since.elapsed() < LONG);
        t.set_deadline(LONG);
        assert_eq!(ids(&t.tab_list().unwrap()), [(0, true)]);
        assert_eq!(t.snapshot().unwrap().url, "http://a.test/a");
        t.set_deadline(SHORT);
        assert_eq!(t.tab_new(Some(&u("/hold")), Duration::ZERO).unwrap_err(), LATE_TAB);
    }

    #[test]
    fn background_tab_keeps_running_its_event_loop() {
        /// Страница с работой на 5 отрезков прокачки.
        struct Busy(Arc<AtomicUsize>);
        impl CapturePage for Busy {}
        impl PageBackend for Busy {
            fn navigate(&mut self, url: &Url, _: Duration) -> Result<Navigated, String> {
                Ok(Navigated { url: url.to_string(), status: None, title: String::new(), errors: 0, settled: true, obstacle: None })
            }
            fn snapshot(&mut self) -> Result<SnapshotTree, String> {
                Err("no".into())
            }
            fn evaluate(&mut self, _: &str, _: bool) -> Result<Evaluated, String> {
                Err("no".into())
            }
            fn console(&mut self) -> Result<ConsoleLog, String> {
                Ok(ConsoleLog::default())
            }
            fn close(&mut self) -> bool {
                false
            }
            fn pump(&mut self, _: Duration) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
            fn next_work(&mut self) -> Option<Duration> {
                (self.0.load(Ordering::SeqCst) < 5).then_some(Duration::ZERO)
            }
        }
        let pumps = Arc::new(AtomicUsize::new(0));
        let p = pumps.clone();
        let mut t = wrap(Box::new(move || Box::new(Busy(p.clone()))), OnClose::default())();
        t.navigate(&u("/a"), Duration::ZERO).unwrap();
        // Вкладка 0 уходит в фон, её цикл идёт без вызовов; сама обёртка работы не объявляет.
        t.tab_new(None, Duration::ZERO).unwrap();
        assert_eq!(t.next_work(), None);
        let end = std::time::Instant::now() + Duration::from_secs(5);
        while pumps.load(Ordering::SeqCst) < 5 && std::time::Instant::now() < end {
            std::thread::yield_now();
        }
        assert_eq!(pumps.load(Ordering::SeqCst), 5);
    }

    #[test]
    fn closing_tabs_is_reported_to_the_listener() {
        let on_close = OnClose::default();
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        on_close.set({
            let seen = seen.clone();
            move |id| seen.lock().unwrap().push(id)
        });
        let mut t = observed(Arc::new(AtomicUsize::new(0)), on_close);
        t.tab_new(Some(&u("/b")), Duration::ZERO).unwrap();
        t.tab_new(Some(&u("/c")), Duration::ZERO).unwrap();
        t.tab_close(Some(1)).unwrap();
        assert_eq!(*seen.lock().unwrap(), [1]);
        drop(t);
        assert_eq!(*seen.lock().unwrap(), [1, 2, 0]);
    }

    #[test]
    fn window_commands_go_to_their_tab_not_the_current_one() {
        let mut t = tabs(Arc::new(AtomicUsize::new(0)));
        t.navigate(&u("/a"), Duration::ZERO).unwrap();
        t.tab_new(Some(&u("/b")), Duration::ZERO).unwrap();
        let to = |tab: u32| serde_json::json!({"tab": tab, "method": "Input.dispatchMouseEvent", "params": {}});
        let r = t.remote_command(TAB_COMMAND, &to(0)).unwrap();
        assert_eq!((r["url"].as_str(), r["method"].as_str()), (Some("http://a.test/a"), Some("Input.dispatchMouseEvent")));
        assert_eq!(t.remote_command("Untra.documentObstacle", &serde_json::json!({})).unwrap()["url"], "http://a.test/b");
        assert!(t.remote_command(TAB_COMMAND, &to(7)).is_err());
        // Текущая не сменилась.
        assert_eq!(ids(&t.tab_list().unwrap()), [(0, false), (1, true)]);
    }

    #[test]
    fn list_refreshes_url_and_title_after_other_calls() {
        let mut t = tabs(Arc::new(AtomicUsize::new(0)));
        t.navigate(&u("/a"), Duration::ZERO).unwrap();
        // Страница могла уйти и без вызовов — всегда по её снимку.
        assert_eq!(t.tab_list().unwrap()[0].title, "t/a");
        assert!(t.close());
        assert_eq!(t.tab_list().unwrap()[0].url, BLANK);
    }

    /// Кадр для окна снимается, когда команд в очереди нет: стоявшая до пробуждения исполняется раньше него.
    #[test]
    fn a_queued_command_runs_before_the_frame() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
        let profile = untra_profile::load(&std::fs::read_to_string(path).unwrap()).unwrap();
        let factory: TabFactory = Box::new(move |sight| {
            let loader = Arc::new(crate::netloader::NetLoader::start(untra_net::Client::builder(profile.clone())).unwrap());
            let storage = StorageNamespace::with_backend(Arc::new(untra_web::MemoryBackend::new()));
            let mut page = crate::fullpage::FullPage::new(loader, storage, Default::default(), Arc::new(profile.clone()), None);
            page.set_sight(sight);
            Box::new(page)
        });
        let hub = Hub::new();
        let tab = hub.register();
        let watch = tab.sight().watch;
        let w = Worker::spawn(Arc::new(factory), Some(tab.sight()), Side::new(0, Capture::default())).unwrap();
        let (go, gate) = mpsc::channel::<()>();
        let (seen, early) = mpsc::channel();
        let (theirs, opened) = (watch.clone(), seen.clone());
        let open: Job = Box::new(move |p| {
            let r = p.navigate(&Url::parse("about:blank").unwrap(), Duration::from_secs(5));
            opened.send(r.is_err()).unwrap();
            gate.recv().is_ok()
        });
        w.tx.send(open).unwrap();
        assert!(!early.recv().unwrap(), "страница не открылась");
        hub.current().unwrap().ask(300, 200);
        w.tx.send(Box::new(move |_| seen.send(theirs.take_frame().is_some()).is_ok())).unwrap();
        go.send(()).unwrap();
        assert!(!early.recv().unwrap(), "кадр раньше команды");
        let end = std::time::Instant::now() + Duration::from_secs(20);
        while watch.take_frame().is_none() {
            assert!(std::time::Instant::now() < end, "кадра нет и после команды");
            std::thread::sleep(Duration::from_millis(5));
        }
        w.stop(None);
    }
}
