//! `untra_cdp::Backend` поверх `FullPage` (`untra cdp`): цель — страница на своём потоке (изолят V8 не `Send`),
//! команды идут ей по каналу. Домены: `Page` (navigate, getFrameTree, enable), `Runtime` (evaluate в мире
//! страницы или изолированного мира — только по команде клиента, enable), `Network`/`Log` (enable), изолированные
//! миры и init-скрипты нового документа. Прочего `Emulation.*` (кроме метрик, медиа, касаний, фокуса, пояса) нет: честная ошибка (`-32000`), не молчаливый ответ.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender, channel, sync_channel};
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant, SystemTime};

use serde_json::{Value, json};
use untra_cdp::{Backend, CdpError, Hub, PageReply, TargetEvent, TargetInfo};
use untra_mcp::PageBackend;
use untra_page::{CallArg, ClipRect, DeviceMetrics, LoadOptions, MAX_JPEG_QUALITY, NavigationDisposition, NetWatch, NavigationKind, NavigationReason, PropertyQuery, Remote, RemoteError, RemoteId, RemoteOptions, RequestedNavigation, Rgba, ScreenshotError, ScreenshotFormat, ScreenshotParams, StorageNamespace, Thrown};
use untra_profile::agent::AgentOverride;
use untra_profile::types::{Orientation, OrientationType};
use untra_profile::Profile;

#[cfg(unix)]
use crate::broker::EngineProc;
use crate::cdpctx;
#[cfg(unix)]
use crate::frame::{Dec, Enc};
use crate::jobs::{JobSender, jobs};
#[cfg(unix)]
use crate::link::CallError;
use crate::pageop as op;
use crate::pageop::LogRec;
#[cfg(unix)]
use crate::pageop::Wire;
use crate::cdpnet::{self, NetCursor, NetScope};
use crate::cdpws;
use crate::fullpage::{CacheSwitch, Ctx, CtxEv, EmuOp, FrameEv, FullPage};
use crate::netloader::facts::PostData;
use crate::netloader::{NameSlot, NetLoader, Stop, TabLoader};

#[path = "cdpax.rs"]
pub(crate) mod cdpax;
#[path = "cdpdom.rs"]
mod cdpdom;
#[path = "cdpmisc.rs"]
mod cdpmisc;
#[path = "cdptitle.rs"]
mod cdptitle;
#[path = "cdptouch.rs"]
pub mod cdptouch;
#[path = "cdpdialog.rs"]
mod cdpdialog;
#[path = "cdpfiles.rs"]
mod cdpfiles;
#[path = "cdpframes.rs"]
mod cdpframes;
use cdpframes::sub_loader;
#[path = "cdpprint.rs"]
mod cdpprint;
#[path = "cdpresources.rs"]
mod cdpresources;
#[path = "cdpscreencast.rs"]
mod cdpscreencast;

/// Сколько после загрузки крутить цикл событий до ответа навигации: нисколько. Chrome отвечает на `Page.navigate` при
/// фиксации (`PageHandler::NavigationReset`, `page_handler.cc:1157`), не дожидаясь `load`; здесь ответ — сразу после
/// разбора документа, остальное (`load`, тишина сети) уходит фоновой рассылкой по мере наступления.
const SETTLE: Duration = Duration::ZERO;
/// Предел цикла событий после обхода истории внутри документа: задачи обхода (`popstate`, `hashchange`) готовы сразу.
const TRAVERSE_SETTLE: Duration = Duration::from_millis(50);
/// Предел ожидания ответа страницы: навигация (срок загрузки 30 с + цикл) и скрипт (сторож `--script-timeout-ms`
/// действует внутри страницы; это внешний предел на случай зависания вне JS).
const NAVIGATE_WAIT: Duration = Duration::from_secs(90);
const EVAL_WAIT: Duration = Duration::from_secs(60);
/// Отрезок цикла событий страницы между проверками заданий (как `untra_mcp::next_job`).
const PUMP_SLICE: Duration = Duration::from_millis(10);
/// Предел ожидания публикации событий `after` фоновой рассылкой: сервер публикует их сразу за ответом (микросекунды),
/// предел — на случай, если не опубликует; дольше замок цели держать нельзя (команды клиента ждут его).
const OWED_WAIT: Duration = Duration::from_millis(300);
/// Шаг проверки потерь наблюдателя шины при ожидании событий `after`.
const OWED_POLL: Duration = Duration::from_millis(20);
/// Окно тишины сети, секунды (`IdlenessDetector::kNetworkQuietWindow`).
const NETWORK_QUIET_WINDOW: f64 = 0.5;

/// Навигация, начатая страницей (или заменяющая её запрос), как её видит загрузка документа: запрос исполняется
/// `Page::load_request` (инициатор, реферер, метод и тело), активация и жест — от жеста страницы.
fn client_nav(req: RequestedNavigation) -> ClientNav {
    let initiator = if req.reason == NavigationReason::ScriptInitiated {
        json!({"type": "script", "url": req.initiator_url.as_str()})
    } else {
        json!({"type": "other"})
    };
    let reload = req.kind == NavigationKind::Reload;
    let cache = if reload { untra_page::CacheMode::ValidateCache } else { untra_page::CacheMode::Default };
    ClientNav { initiator, gesture: req.user_activation, activation: req.user_activation, reload, request: Some(req), link: true, cache, announced: false }
}

/// Виртуальный код клавиши F5 (Windows `VK_F5`).
const VKEY_F5: u32 = 116;

/// Предел цепочки навигаций своего окна, начатых страницей, за одну команду.
const CLIENT_CHAIN: usize = 8;

/// Предел просьб о других окнах за одну команду: вся очередь страницы (`MAX_WINDOWS` в `page`, с жестом и без), чтобы навигация
/// своего окна, стоящая за ней, не застряла.
const CLIENT_WINDOWS: usize = 512;

/// Навигация, начатая страницей, как её видит загрузка документа.
struct ClientNav {
    initiator: Value,
    gesture: bool,
    /// Активация пользователя запроса документа (`Sec-Fetch-User: ?1`): у навигаций не web-triggerable — всегда
    /// (Chromium `navigation_url_loader_impl.cc`), у ссылки, формы и скрипта — от жеста страницы.
    activation: bool,
    reload: bool,
    /// Запрос страницы, исполняемый как запрос документа (метод, тело, инициатор, реферер); `None` — `GET` адреса.
    request: Option<RequestedNavigation>,
    /// Переход web-triggerable (запись истории помечается `link`).
    link: bool,
    /// Режим кэша запроса документа (перезагрузка — проверка или обход).
    cache: untra_page::CacheMode,
    /// `Page.frameStartedNavigating` с этим `loaderId` уже объявлен ([`NameRetry`]).
    announced: bool,
}

/// Переход на соседнее имя `www` после отказа сертификата по имени (`CommonNameMismatchHandler` Chrome): новая навигация
/// после ответа прерванной. Её начало объявлено событием `after` прерванной, исполняет её рассылка цели, дождавшись
/// публикации этого события ([`CdpBackend::follow_name`]).
struct NameRetry {
    url: String,
    /// Запись `Log`, которую Chrome добавляет новому документу.
    note: LogRec,
}

enum Job {
    /// Команда странице на её потоке; результат уходит по каналу внутри замыкания.
    Run(Box<dyn FnOnce(&mut FullPage) + Send>),
    /// Окно просит кадр: только прерывает сон.
    Look,
    Close,
}

/// Где живёт страница цели: поток этого процесса или поток процесса движка (`--engine process`).
#[derive(Clone)]
enum Host {
    Thread(JobSender<Job>),
    #[cfg(unix)]
    Engine(Arc<EngineProc>, u32),
}

impl Host {
    /// Закрытие страницы (выгрузка документа на её потоке) без ожидания.
    fn close(&self) {
        match self {
            Host::Thread(tx) => {
                let _ = tx.send(Job::Close);
            }
            #[cfg(unix)]
            Host::Engine(e, page) => e.drop_page(*page),
        }
    }
}

/// Связь бэкенда с потоком страницы цели и её рассылкой. Журнал сети пишут потоки загрузчика, читать его можно с любого
/// потока ([`NetWatch`]): события `Network.*` не ждут шага страницы (задачи JS, раскладки). Остальное (консоль,
/// жизненный цикл, история, навигация страницы) забирается заданием на потоке страницы — только когда он свободен.
struct PageLink {
    /// Будильник рассылки цели.
    wake: SyncSender<()>,
    /// Будильник рассылки сети цели (свой поток: шаг страницы, который исполняет её задание рассылки, сеть не держит).
    net: SyncSender<()>,
    /// Журнал, созданный последней загрузкой страницы (кладёт поток страницы, до возврата загрузки).
    fresh: Mutex<Option<NetWatch>>,
    /// Поток страницы исполняет шаг: задание или отрезок цикла событий.
    busy: AtomicBool,
    /// Рассылка забирает журналы страницы заданиями: поток не начинает новый отрезок цикла событий (задача JS не
    /// встанет между её заданиями).
    hold: AtomicBool,
    /// Рассылка не застала замок цели свободным: снявшая его команда будит рассылку снова.
    deferred: AtomicBool,
    /// Рассылка застала шаг потока страницы: конец шага будит её снова.
    skipped: AtomicBool,
    /// Очередь рассылки: после шага, который она застала, поток страницы не начинает новый отрезок цикла, пока она не
    /// заберёт журналы (не дольше `PUMP_SLICE`). Иначе у занятой без пауз страницы рассылка всегда опаздывает к
    /// началу следующего отрезка, и события ждут её простоя.
    turn: AtomicBool,
    /// Идентификатор цели (известен после её записи): загрузчик страницы рассылает по нему сеть ([`NetFirst`]).
    target: OnceLock<String>,
    /// Отказ имени в сертификате нынешней навигации цели.
    names: Arc<NameSlot>,
}

impl PageLink {
    fn new(wake: SyncSender<()>, net: SyncSender<()>) -> PageLink {
        PageLink {
            wake,
            net,
            fresh: Mutex::new(None),
            busy: AtomicBool::new(false),
            hold: AtomicBool::new(false),
            deferred: AtomicBool::new(false),
            skipped: AtomicBool::new(false),
            turn: AtomicBool::new(false),
            target: OnceLock::new(),
            names: Arc::default(),
        }
    }

    /// Разбудить рассылку (будильник один: занятый уже разбудит).
    fn wake(&self) {
        let _ = self.wake.try_send(());
    }

    /// Разбудить рассылку сети.
    fn wake_net(&self) {
        let _ = self.net.try_send(());
    }

    /// Замок цели снят: рассылка, не заставшая его свободным, идёт снова.
    fn released(&self) {
        if self.deferred.swap(false, SeqCst) {
            self.wake();
        }
    }
}

/// Очередь цели: команды и фоновая рассылка её событий идут по одной — события страницы не вклиниваются в команду. Замок
/// снимает только [`Passage`], и он же будит рассылку, не заставшую его свободным.
struct Gate {
    lock: Mutex<()>,
    link: Arc<PageLink>,
}

impl Gate {
    fn new(link: Arc<PageLink>) -> Gate {
        Gate { lock: Mutex::new(()), link }
    }

    fn enter(&self) -> Passage<'_> {
        Passage { held: Some(self.lock.lock().unwrap_or_else(|e| e.into_inner())), link: &self.link }
    }

    /// Вход рассылки, без ожидания; `None` — занято, её разбудит снявший замок.
    fn enter_or_defer(&self) -> Option<Passage<'_>> {
        self.link.deferred.store(true, SeqCst);
        let held = match self.lock.try_lock() {
            Ok(g) => g,
            Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return None,
        };
        self.link.deferred.store(false, SeqCst);
        Some(Passage { held: Some(held), link: &self.link })
    }
}

/// Замок цели ([`Gate`]), пока жив.
struct Passage<'a> {
    held: Option<std::sync::MutexGuard<'a, ()>>,
    link: &'a PageLink,
}

impl Drop for Passage<'_> {
    fn drop(&mut self) {
        self.held = None;
        self.link.released();
    }
}

/// Поток страницы завершается паникой — разбудить рассылку цели ([`CdpBackend::report_crash`]).
struct CrashBell(Arc<PageLink>);

impl Drop for CrashBell {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.busy.store(false, SeqCst);
            self.0.wake();
        }
    }
}

/// Загрузчик страницы цели под журналом сети: прежде чем отдать запрос дальше (перехват `Fetch`, сеть), рассылает новое
/// в журнале на потоке, начавшем запрос, — запись о его начале журнал уже сделал. `Network.requestWillBeSent` поэтому
/// уходит раньше `Fetch.requestPaused`, который перехват публикует синхронно, как у Chrome 157: Blink шлёт его до запуска
/// загрузки (`resource_fetcher.cc:2820` `WillSendRequest` → `inspector_network_agent.cc:1597`), перехват — в браузере, на
/// пути запроса (`devtools_url_loader_interceptor.cc`). Отклик и исход запроса рассылает поток сети цели (будит журнал).
/// Ссылки слабые: журнал держит свой загрузчик, а цель — журнал.
struct NetFirst {
    inner: Arc<CacheSwitch>,
    backend: Weak<CdpBackend>,
    link: Weak<PageLink>,
}

impl untra_page::ResourceLoader for NetFirst {
    fn start(&self, request: untra_page::Request, reply: untra_page::Reply) {
        if let (Some(b), Some(link)) = (self.backend.upgrade(), self.link.upgrade())
            && let Some(target) = link.target.get()
        {
            link.names.2.asked(&request);
            // Запрос, который встанет на паузу, объявлен сразу, хотя бы и раньше ответа, ждущего отправки
            // ([`NetWatch::changes_fenced`]): поток страницы за паузой мог бы ждать (синхронный `XMLHttpRequest`).
            b.net_background(target, !self.inner.fetch.intercepts());
        }
        self.inner.start(request, reply);
    }

    fn websocket(&self, request: untra_page::WebSocketRequest, events: untra_page::WebSocketEvents) -> untra_page::WebSocketCommands {
        self.inner.websocket(request, events)
    }

    fn net_watch(&self, watch: &NetWatch) {
        self.inner.net_watch(watch);
    }
}

/// Рассылка держит поток страницы без отрезков цикла событий, пока жив.
struct Hold<'a>(&'a PageLink);

impl Drop for Hold<'_> {
    fn drop(&mut self) {
        self.0.hold.store(false, SeqCst);
    }
}

/// Начатая команда навигации, чья очередь к странице не дошла.
struct Starting {
    session: String,
    method: String,
    params: Value,
    /// [`Entry::interrupted`] при её приходе.
    interrupted: Arc<AtomicBool>,
}

/// Первая загрузка окна, открытого страницей.
struct Opening {
    url: String,
    nav: ClientNav,
    /// Жива, пока об окне узнали не все соединения, ставящие новые цели на паузу.
    announced: Weak<Announced>,
}

impl Opening {
    /// Перезагрузка до первого документа: Chrome повторяет ждущую запись (`pending_entry_`, `NavigationControllerImpl::Reload`,
    /// `navigation_controller_impl.cc:990`) с её реферером и телом, и новый запрос стоит на той же паузе.
    fn reload(&mut self, gesture: bool) {
        if let Some(r) = self.nav.request.take() {
            let post_from_history = r.post.is_some();
            let r = RequestedNavigation { kind: NavigationKind::Reload, reason: NavigationReason::Reload, user_activation: true, post_from_history, ..r };
            self.nav = ClientNav { gesture, link: false, ..client_nav(r) };
        }
    }
}

/// Объявление окна ([`Hub::announce`]): последнее узнавшее соединение будит рассылку цели.
struct Announced(Arc<PageLink>);

impl Drop for Announced {
    fn drop(&mut self) {
        self.0.wake();
    }
}

struct Entry {
    /// Место в окне `--show`: снимается вместе с целью.
    shown: Option<crate::show::Tab>,
    /// Номер по порядку создания: `/json/list` и `Target.getTargets` идут в нём, как у Chrome.
    seq: u64,
    host: Host,
    url: String,
    /// Вложенные кадры, о которых страница сообщила: номер → родитель и URL документа. Ведётся по фиксациям и
    /// событиям кадров, поэтому читается без страницы ([`CdpBackend::cookie_urls`]).
    frames: BTreeMap<u64, (u64, String)>,
    title: String,
    /// Окно открыто страницей, и документа в нём ещё не было: адреса у цели нет.
    uncommitted: bool,
    /// Ждёт рассылки цели: открыватель загрузку окна не ждёт. Любая навигация окна её отменяет.
    opening: Option<Opening>,
    /// Сессии, держащие цель на паузе (`waitForDebuggerOnStart`): до них `opening` не грузится.
    waiting: BTreeSet<String>,
    /// Номер текущего документа (его `loaderId`) или документа идущей навигации.
    loaders: u64,
    /// Последний выданный номер: навигация, оставившая документ прежним, свой номер занимает.
    issued: u64,
    /// Номер документа, который сменила последняя навигация: его отрезки журналов приходят после неё.
    left: u64,
    /// Документ `left` пришёл по запросу (`NetScope::requested`).
    left_requested: bool,
    /// Адрес документа, которого не запрашивали (`about:`): в его журнале сети только подресурсы.
    unrequested: Option<String>,
    /// История навигаций вкладки (`Page.getNavigationHistory`) и номер текущей записи.
    history: Vec<HistEntry>,
    current: usize,
    entry_ids: u64,
    /// Номер записи, созданной загрузкой текущего документа: записи после неё — его записи `history`.
    doc_start: usize,
    /// Снимок истории документа при последней синхронизации: URL записей и номер активной.
    dom: (Vec<String>, usize),
    /// `Page.enable` включён: цель шлёт `Page.frameResized` при смене метрик.
    page_enabled: bool,
    /// Что из журнала сети страницы уже сообщено событиями `Network.*`.
    net: NetCursor,
    /// Журнал сети текущего документа (`Host::Thread`); `None` — документа нет или идёт навигация.
    watch: Option<NetWatch>,
    /// Журнал документа, загруженного командой, пока события его запроса не опубликованы и не поставлены в `owed`:
    /// фоновая рассылка его не видит (не обгоняет `after`), команда читает его.
    staged: Option<NetWatch>,
    /// Идёт `Network.enable`: фоновая рассылка сети ждёт его конца, новое за время команды уходит в её `after` —
    /// после ответа, как у Chrome (`NetworkHandler::Enable` синхронен с событиями на потоке UI).
    net_quiet: bool,
    /// Идёт загрузка документа (`load_document_as`): новый журнал — её, его принимает команда (`staged`).
    navigating: bool,
    /// Порядок событий сети цели: подсчёт по курсору `net` и публикация — по одной (короткий замок, не `gate`).
    net_order: Arc<Mutex<()>>,
    link: Arc<PageLink>,
    /// Номер последнего разосланного отрезка журналов страницы ([`op::TakeTurns`]). Замок — на забор и рассылку вместе:
    /// `Runtime.enable` идёт без замка цели, а неподтверждённый отрезок страница отдаёт каждому спросившему.
    turns: Arc<Mutex<u64>>,
    /// Сессии с `Runtime.enable` и `Log.enable`: повторное включение ничего не повторяет.
    enabled: BTreeMap<String, BTreeSet<&'static str>>,
    /// Нажатые кнопки мыши сессии (биты `buttons`), пока клиент их не присылает.
    buttons: u16,
    /// Нажатые точки касания каждой сессии (`cdptouch.rs`).
    touched: BTreeMap<String, cdptouch::Touched>,
    /// `initiator` и жест навигации, начатой страницей, для запроса её документа (`requestWillBeSent`).
    nav_initiator: Option<(Value, bool)>,
    /// Тело `POST`-запроса документа текущей навигации (`requestWillBeSent.request.postData`).
    nav_post: Option<Vec<u8>>,
    /// Цель, открывшая вкладку (`openerId`), и доступ к ней (`canAccessOpener`).
    opener: Option<(String, bool)>,
    /// Контекст браузера (`Target.createBrowserContext`); `None` — умолчательный.
    context: Option<String>,
    /// `Network.setCacheDisabled` сессий цели.
    cache: Arc<CacheSwitch>,
    gate: Arc<Gate>,
    /// Кадр грузится: от `frameStartedLoading` до `frameStoppedLoading` (Chrome шлёт их только на смене
    /// состояния загрузки, `page_handler.cc` `DidChangeFrameLoadingState`).
    loading: bool,
    /// События `PageReply::after` последней команды, ещё не опубликованные сервером (он публикует их после ответа),
    /// и сессия команды: фоновая рассылка ждёт их, чтобы не обогнать.
    owed: VecDeque<(String, Value)>,
    owed_session: String,
    /// Потери наблюдателя шины ([`Hub::losses`]) при постановке `owed`: выросли — ждать нечего (событие не дойдёт).
    owed_loss: u64,
    /// Отметки жизненного цикла текущих документов кадров (кадр, его документ, имя события, `timestamp`): их повторяет
    /// `Page.setLifecycleEventsEnabled(true)` (`DocumentLoadTiming`, `IdlenessDetector` кадра).
    life: Vec<(u64, u64, &'static str, f64)>,
    /// Объявленный, но ещё не начатый переход на соседнее имя; любая другая навигация его отменяет.
    name_retry: Option<NameRetry>,
    /// Идёт проба соседнего имени; [`CdpBackend::cancel_name`] забирает и прерывает её.
    name_probe: Option<Stop>,
    /// Копия — у каждой пришедшей, но ещё не начатой команды, которая прервёт навигацию: пробу при ней не начинают.
    /// Своя у каждой навигации клиента: остановки, пришедшие до неё, держат прежнюю; `true` — за навигацией пришла остановка.
    interrupted: Arc<AtomicBool>,
    /// Начатые команды навигации, ждущие очереди к странице, — в порядке начала; затем отметка исполняемой.
    starting: Vec<Starting>,
    running: Option<Arc<AtomicBool>>,
    /// Нынешнюю навигацию прервали: проба не начнётся, какой бы из двух номеров [`crate::netloader::NameSlot`] (навигации
    /// здесь, запроса документа у загрузчика) ни начался после.
    interrupted_now: bool,
    /// Запись `Log` браузера о переходе, приведшем к текущему документу: `Log.enable` её повторяет.
    name_note: Option<LogRec>,
}

#[derive(Clone, Default)]
struct HistEntry {
    id: u64,
    url: String,
    title: String,
    /// Запись создана переходом web-triggerable (ссылка, форма, скрипт: `PageTransitionIsWebTriggerable`); у неё
    /// `has_user_gesture` ложно (у записи, созданной отрисовщиком, оно не выставляется, `navigation_entry_impl.cc:488`),
    /// поэтому переход к ней по истории идёт без `Sec-Fetch-User` (`navigation_url_loader_impl.cc:310-316`).
    link: bool,
    /// Запрос `POST`, создавший запись: перезагрузка и переход по истории повторяют `POST`.
    post: Option<SentPost>,
}

/// Запрос `POST` записи истории: тело и документ-инициатор (`FrameNavigationEntry`, `initiator_origin`).
#[derive(Clone)]
struct SentPost {
    post: untra_page::NavigationPost,
    initiator_url: String,
    initiator_origin: String,
}

/// Метод после цепочки редиректов запроса `POST` (`ComputeMethodForRedirect`, `net/url_request/redirect_info.cc:19-33`):
/// `301`/`302`/`303` переводят `POST` в `GET`, `307`/`308` метод сохраняют; `GET` обратно не становится `POST`.
fn method_after(statuses: &[u16]) -> &'static str {
    if statuses.iter().any(|s| matches!(s, 301..=303)) { "GET" } else { "POST" }
}

impl HistEntry {
    /// Запрос страницы, повторяющий `POST` записи при перезагрузке (`NavigationController::Reload`): `None` у `GET`.
    fn replay(&self, url: &str) -> Option<RequestedNavigation> {
        let SentPost { post, initiator_url, initiator_origin } = self.post.clone()?;
        let url = untra_page::Url::parse(url).ok()?;
        let initiator_url = untra_page::Url::parse(&initiator_url).unwrap_or_else(|_| url.clone());
        Some(RequestedNavigation {
            url,
            kind: NavigationKind::Reload,
            reason: NavigationReason::Reload,
            initiator_url,
            initiator_origin,
            post: Some(post),
            no_referrer: false,
            disposition: NavigationDisposition::CurrentTab,
            window_name: String::new(),
            opener: false,
            user_activation: true,
            post_from_history: true,
            skipped: 0,
        })
    }
}

/// Документ вкладки до навигации — для [`Entry::keep`].
struct PriorDocument {
    loaders: u64,
    watch: Option<NetWatch>,
    net: NetCursor,
    name_note: Option<LogRec>,
    nav_initiator: Option<(Value, bool)>,
    nav_post: Option<Vec<u8>>,
    unrequested: Option<String>,
}

impl Entry {
    /// Окно отпущено: о нём узнали все соединения, ставящие новые цели на паузу, и ни одна сессия его не держит.
    /// Снявший последнюю задержку будит рассылку цели.
    fn window_free(&self) -> bool {
        self.waiting.is_empty() && self.opening.as_ref().is_none_or(|o| o.announced.strong_count() == 0)
    }

    /// Номер новой навигации — он же номер её документа.
    fn issue(&mut self) {
        self.issued += 1;
        self.loaders = self.issued;
    }

    /// Событие кадра — в учёт [`Entry::frames`]; снятый уходит вместе с вложенными (их номера больше: выданы позже).
    fn track_frame(&mut self, event: &FrameEv) {
        match event {
            FrameEv::Attached { frame, parent } => {
                self.frames.insert(*frame, (*parent, "about:blank".into()));
            }
            FrameEv::StartedLoading(_) => {}
            FrameEv::Navigated(f) => {
                self.frames.insert(f.id, (f.parent, f.url.clone()));
            }
            FrameEv::Detached(frame) => {
                let mut gone = BTreeSet::from([*frame]);
                self.frames.retain(|id, (parent, _)| {
                    let leaves = gone.contains(id) || gone.contains(parent);
                    if leaves {
                        gone.insert(*id);
                    }
                    !leaves
                });
            }
        }
    }

    /// Навигация документ не заменила: у вкладки прежний — со своим номером, журналом сети и учётом сообщённого.
    fn keep(&mut self, prior: PriorDocument) {
        let enabled = self.net.enabled;
        self.loaders = prior.loaders;
        self.watch = prior.watch;
        self.net = prior.net;
        self.net.enabled = enabled;
        self.name_note = prior.name_note;
        self.nav_initiator = prior.nav_initiator;
        self.nav_post = prior.nav_post;
        self.unrequested = prior.unrequested;
        self.link.wake_net();
    }

    /// Цель закрыта: её запросы и проба соседнего имени бросаются, страница уходит без ожидания.
    fn close(&self) {
        if let Some(probe) = &self.name_probe {
            probe.stop();
        }
        self.cache.abort(self.cache.fetch.release_all());
        self.host.close();
    }

    fn info(&self, id: &str) -> TargetInfo {
        let (opener_id, can_access_opener) = self.opener.clone().map_or((None, false), |(o, c)| (Some(o), c));
        TargetInfo { id: id.into(), kind: "page".into(), title: self.title.clone(), url: if self.uncommitted { String::new() } else { self.url.clone() }, opener_id, can_access_opener, browser_context_id: self.context.clone() }
    }

    /// Запись истории после фиксации навигации: первая навигация заменяет начальный `about:blank`, переход на
    /// тот же адрес — замена текущей записи, иначе запись добавляется после текущей (хвост отбрасывается).
    fn record(&mut self, url: &str, title: &str, link: bool, post: Option<SentPost>) {
        self.entry_ids += 1;
        let e = HistEntry { id: self.entry_ids, url: url.to_string(), title: title.to_string(), link, post };
        let initial = self.history.len() == 1 && self.history[0].url == "about:blank";
        if initial || self.history[self.current].url == url {
            self.history[self.current] = e;
        } else {
            self.history.truncate(self.current + 1);
            self.history.push(e);
            self.current += 1;
        }
    }
}

impl Entry {
    /// Записи CDP после документа берутся из нативного снимка истории документа (`urls`, `idx`): запись CDP
    /// `doc_start + i` — запись документа `i`. Идентификаторы сохраняют записи, оставшиеся на месте
    /// (с учётом сдвига при пределе длины); `replaceState` (тот же номер и длина) оставляет запись текущей.
    fn apply_dom(&mut self, urls: Vec<String>, idx: usize) {
        let (old_urls, old_idx) = std::mem::take(&mut self.dom);
        let old: Vec<HistEntry> = self.history.split_off(self.doc_start.min(self.history.len()));
        // Предел истории документа (Chrome: 50): новая запись вытесняет старейшую, остальные сдвигаются.
        let shift = usize::from(old_urls.len() == 50 && urls.len() == 50 && old_urls[1..] == urls[..49]);
        let replaced = old_urls.len() == urls.len() && old_idx == idx;
        let title = old.get(old_idx).map(|h| h.title.clone()).unwrap_or_default();
        for (i, u) in urls.iter().enumerate() {
            let prev = old.get(i + shift).filter(|_| old_urls.get(i + shift) == Some(u) || (replaced && i == idx));
            let e = match prev {
                Some(h) => HistEntry { url: u.clone(), ..h.clone() },
                None => {
                    self.entry_ids += 1;
                    HistEntry { id: self.entry_ids, url: u.clone(), title: title.clone(), link: old.get(old_idx).is_some_and(|h| h.link), post: None }
                }
            };
            self.history.push(e);
        }
        self.current = self.doc_start + idx;
        self.dom = (urls, idx);
    }
}

/// Контекст браузера: свои cookies (клиент сети), `localStorage` и вкладки со своим `sessionStorage`.
struct Context {
    /// Номер контекста у процесса движка (`EngineProc::add_context`).
    num: u32,
    loader: Arc<NetLoader>,
    local_storage: StorageNamespace,
    favicons: untra_page::FaviconHistory,
    /// Соединение, закрытие которого удаляет контекст (`disposeOnDetach`).
    owner: Option<u64>,
}

#[derive(Default)]
struct State {
    next: u64,
    /// Цели по идентификатору; порядок создания — `Entry::seq` (идентификаторы случайные).
    pages: BTreeMap<String, Entry>,
    contexts: BTreeMap<String, Context>,
    next_context: u64,
    /// Границы окон, заданные `Browser.setWindowBounds` (поверх профильных).
    windows: BTreeMap<i64, serde_json::Map<String, Value>>,
}

/// Клиент сети нового контекста (отдельное хранилище cookies); аргументы — `proxyServer` и
/// `proxyBypassList` контекста.
pub type ContextClients = dyn Fn(Option<String>, Option<String>) -> Result<Arc<untra_net::Client>, String> + Send + Sync;

pub struct CdpBackend {
    loader: Arc<NetLoader>,
    local_storage: StorageNamespace,
    /// История иконок умолчательного контекста (профиль Chrome); у прочих — своя в `Context`.
    favicons: untra_page::FaviconHistory,
    profile: Arc<Profile>,
    agent: cdpnet::Agent,
    script_timeout: Option<Duration>,
    state: Mutex<State>,
    hub: Arc<OnceLock<Arc<Hub>>>,
    /// Подписка наблюдателя шины (`set_hub`): по её потерям ожидание `after` снимается.
    observer: OnceLock<u64>,
    /// Окно `--show`.
    show: OnceLock<Arc<crate::show::Hub>>,
    context_clients: OnceLock<Arc<ContextClients>>,
    /// Процесс движка сессии: страницы — его потоки (`untra cdp --engine process`).
    #[cfg(unix)]
    engine: OnceLock<Arc<EngineProc>>,
    start: Instant,
    /// `exceptionDetails.exceptionId`: растёт с каждым исключением.
    exceptions: std::sync::atomic::AtomicU64,
    /// Ссылка на себя для фоновых потоков (рассылка событий целей, наблюдение шины).
    me: Weak<CdpBackend>,
    /// Опустел `Entry::owed` какой-либо цели (в паре с `state`).
    owed_done: Condvar,
    /// Агенты `DOM`/`CSS`/`Overlay` сессий (`cdpdom.rs`).
    dom: cdpdom::Sessions,
    /// Малые команды сессий и права контекстов (`cdpmisc.rs`).
    misc: cdpmisc::Misc,
    /// Потоки кадров `Page.startScreencast` сессий (`cdpscreencast.rs`).
    casts: cdpscreencast::Casts,
    prints: cdpprint::Prints,
    /// Перехват окна выбора файлов по сессиям (`cdpfiles.rs`).
    files: cdpfiles::Files,
}

fn id32(n: u64) -> String {
    format!("{:032X}", 0x5A17_0000_0000_0000u128 << 64 | n as u128)
}

fn unsupported(what: &str) -> CdpError {
    CdpError::server(format!("{what} is not supported"))
}

/// Страница не ответила за срок команды: занята, а не погибла.
const SLOW_PAGE: &str = "page did not respond in time";

fn wait_error(e: std::sync::mpsc::RecvTimeoutError) -> CdpError {
    match e {
        std::sync::mpsc::RecvTimeoutError::Timeout => CdpError::server(SLOW_PAGE),
        std::sync::mpsc::RecvTimeoutError::Disconnected => CdpError::server("page thread stopped"),
    }
}

/// Ошибка команды странице движка; срок — тот же текст, что у потока страницы
/// ([`wait_error`]): клиент режима не различает.
#[cfg(unix)]
fn engine_error(e: CallError) -> CdpError {
    match e {
        CallError::Timeout => wait_error(std::sync::mpsc::RecvTimeoutError::Timeout),
        CallError::Failed(s) => CdpError::server(s),
    }
}

/// Тексты `InspectorNetworkAgent::GetResponseBody` и `getRequestPostData` о неизвестном запросе (`inspector_network_agent.cc:2739`, `:2894`).
const NO_RESOURCE: &str = "No resource with given identifier found";
const NO_POST_RESOURCE: &str = "No resource with given id was found";

fn gone() -> CdpError {
    CdpError::server("No target with given id found")
}

fn origin(url: &str) -> String {
    match url.split_once("://") {
        Some((scheme, rest)) => format!("{scheme}://{}", rest.split(['/', '?', '#']).next().unwrap_or("")),
        None => "://".to_string(),
    }
}

impl CdpBackend {
    /// Цели показываются в окне `--show`; ставится до первой цели.
    pub(crate) fn set_show(&self, show: Arc<crate::show::Hub>) {
        let _ = self.show.set(show);
    }

    pub fn new(
        loader: Arc<NetLoader>,
        local_storage: StorageNamespace,
        profile: Arc<Profile>,
        script_timeout: Option<Duration>,
    ) -> Arc<CdpBackend> {
        Arc::new_cyclic(|me| CdpBackend {
            loader,
            local_storage,
            favicons: untra_page::FaviconHistory::default(),
            agent: cdpnet::Agent::of(&profile),
            profile,
            script_timeout,
            state: Mutex::new(State::default()),
            hub: Arc::new(OnceLock::new()),
            observer: OnceLock::new(),
            show: OnceLock::new(),
            context_clients: OnceLock::new(),
            #[cfg(unix)]
            engine: OnceLock::new(),
            start: Instant::now(),
            exceptions: std::sync::atomic::AtomicU64::new(0),
            me: me.clone(),
            owed_done: Condvar::new(),
            dom: cdpdom::Sessions::default(),
            misc: cdpmisc::Misc::default(),
            casts: cdpscreencast::Casts::default(),
            prints: cdpprint::Prints::default(),
            files: cdpfiles::Files::default(),
        })
    }

    /// Страницы — в процессе движка (до первой цели).
    #[cfg(unix)]
    pub fn set_engine(&self, engine: Arc<EngineProc>) {
        let _ = self.engine.set(engine);
    }

    /// Шина событий сервера; до `serve` обязательно.
    pub fn set_hub(&self, hub: Arc<Hub>) {
        if self.hub.set(hub.clone()).is_err() {
            return;
        }
        // Наблюдатель шины: снимает опубликованные события `after` с `Entry::owed`.
        let (id, mut rx) = hub.subscribe();
        let _ = self.observer.set(id);
        let me = self.me.clone();
        let _ = std::thread::Builder::new().name("untra-cdp-owed".into()).spawn(move || {
            while let Some(ev) = rx.blocking_recv() {
                let Some(b) = me.upgrade() else { return };
                b.observe(&ev);
            }
        });
    }

    /// Событие шины: если это очередное ожидаемое событие `after` цели — снять его.
    fn observe(&self, ev: &TargetEvent) {
        let changed;
        let (target, method, params) = match ev {
            TargetEvent::Page { target, method, params } => (target, method, params),
            TargetEvent::Changed(t, _) => {
                changed = t.changed();
                (&t.id, &changed.0, &changed.1)
            }
            _ => return,
        };
        let mut s = self.lock();
        let Some(e) = s.pages.get_mut(target) else { return };
        if e.owed.front().is_some_and(|(m, p)| m == method && p == params) {
            e.owed.pop_front();
            if e.owed.is_empty() {
                self.owed_done.notify_all();
            }
        }
    }

    /// Потери наблюдателя шины (переполнение его очереди).
    fn observer_losses(&self) -> u64 {
        match (self.hub.get(), self.observer.get()) {
            (Some(h), Some(&id)) => h.losses(id).0,
            _ => 0,
        }
    }

    /// Ждёт публикации событий `after` последней команды цели, не дольше [`OWED_WAIT`]. Наблюдатель потерял события
    /// (очередь шины переполнена) или предел вышел — ожидание снимается: порядок после ответа тогда не гарантирован,
    /// но замок цели не держится.
    fn wait_owed(&self, target: &str) {
        self.wait_owed_then(target, |_| ());
    }

    /// [`Self::wait_owed`], затем `f` под тем же замком состояния: между проверкой и `f` команда не поставит новых
    /// `after` (их постановка и выдача журнала нового документа — под этим замком, `adopt_net`).
    fn wait_owed_then<T>(&self, target: &str, f: impl FnOnce(&mut Entry) -> T) -> Option<T> {
        let until = Instant::now() + OWED_WAIT;
        let mut s = self.lock();
        loop {
            let e = s.pages.get_mut(target)?;
            if e.owed.is_empty() {
                return Some(f(e));
            }
            let now = Instant::now();
            if now >= until || self.observer_losses() > e.owed_loss {
                e.owed.clear();
                return Some(f(e));
            }
            s = self.owed_done.wait_timeout(s, OWED_POLL.min(until - now)).unwrap_or_else(|e| e.into_inner()).0;
        }
    }

    /// Рассылка того, что страница цели сделала сама (цикл событий без команды клиента): жизненный цикл, сеть,
    /// консоль, история документа, навигация страницы. Будит её поток страницы, когда растёт `Page::activity`; журнал
    /// сети при каждой записи (с потока загрузчика) будит отдельную рассылку сети ([`Self::net_background`]).
    ///
    /// Сеть идёт без замка цели и без потока страницы — из журнала ([`NetWatch`]), как у Chrome сеть шлёт браузерный
    /// `NetworkHandler` независимо от рендерера (`network_handler.cc:3187`). Остальное — заданиями потока страницы
    /// под замком цели и только если поток свободен: занятый (долгая задача JS, раскладка) по концу шага разбудит
    /// рассылку снова, а замок цели и задания `Take*` не ждут его (не теряются по сроку `EVAL_WAIT`). Замок цели
    /// держит команда — её конец будит рассылку ([`Passage`]).
    fn background_flush(&self, target: &str) {
        let Some((gate, link, thread)) = self.lock().pages.get(target).map(|e| (e.gate.clone(), e.link.clone(), matches!(e.host, Host::Thread(_)))) else { return };
        if !thread {
            // Страница в процессе движка: её журналы — только заданием её потока (долг, SPEC).
            let _g = gate.enter();
            self.wait_owed(target);
            if self.load_window(target) {
                self.follow_name(target);
                self.after_script(target);
            }
            return;
        }
        self.net_background(target, true);
        let Some(_g) = gate.enter_or_defer() else { return };
        self.wait_owed(target);
        if !self.load_window(target) {
            return;
        }
        self.follow_name(target);
        // Поток страницы не начнёт отрезок цикла, пока рассылка держит `hold`; начатый шаг виден по `busy`.
        link.hold.store(true, SeqCst);
        let hold = Hold(&link);
        if link.busy.load(SeqCst) {
            link.skipped.store(true, SeqCst);
            // Шаг мог кончиться до отметки (его конец её не увидел): тогда забрать самим.
            if link.busy.load(SeqCst) {
                return;
            }
            link.skipped.store(false, SeqCst);
        }
        self.after_script(target);
        link.turn.store(false, SeqCst);
        drop(hold);
        // Поток страницы ждал заданий рассылки: пустое задание возвращает его к циклу событий сразу.
        if let Ok(Host::Thread(tx)) = self.host(target) {
            let _ = tx.send(Job::Run(Box::new(|_| {})));
        }
    }

    /// Сеть цели фоновой рассылкой: после публикации `after` последней команды (не обгоняя их), по журналу текущего
    /// документа (журнал документа, загруженного командой, виден только с постановкой её `after`). `fenced` — не дальше
    /// исхода отложенной команды, чей ответ ещё не отправлен.
    fn net_background(&self, target: &str, fenced: bool) {
        let Some(order) = self.net_order(target) else { return };
        let _o = order.lock().unwrap_or_else(|e| e.into_inner());
        // Журнал вне навигации (начальный пустой документ) — сразу, не дожидаясь конца создавшей его команды.
        let adopt = |e: &mut Entry| {
            if !e.navigating && e.staged.is_none() {
                Self::adopt_net(e);
            }
        };
        // `Network` у цели выключен — рассылать нечего, `after` ждать незачем: поток, начавший запрос (`NetFirst`),
        // идёт к перехвату `Fetch` сразу. Под `net_order`: `Network.enable` видит журнал и курсор согласованными.
        {
            let mut s = self.lock();
            let Some(e) = s.pages.get_mut(target) else { return };
            if !e.net.enabled {
                adopt(e);
                return;
            }
        }
        let Some(Some((watch, rev))) = self.wait_owed_then(target, |e| {
            adopt(e);
            e.watch.clone().filter(|_| e.net.enabled && !e.net_quiet).map(|w| (w, e.net.rev))
        }) else {
            return;
        };
        let changes = if fenced { watch.changes_fenced(rev) } else { watch.changes_since(rev) };
        for (m, p) in self.net_changes(target, changes, false) {
            self.emit(target, &m, p);
        }
    }

    /// [`Self::adopt_net`] цели: события команды опубликованы.
    fn adopt_net_of(&self, target: &str) {
        if let Some(e) = self.lock().pages.get_mut(target)
            && Self::adopt_net(e)
        {
            e.link.wake_net();
        }
    }

    fn net_order(&self, target: &str) -> Option<Arc<Mutex<()>>> {
        self.lock().pages.get(target).map(|e| e.net_order.clone())
    }

    /// Журнал документа, загруженного командой, — фоновой рассылке: события его запроса опубликованы или стоят в
    /// `owed` (под тем же замком состояния). Журнал, созданный вне навигации (начальный пустой документ вкладки,
    /// `FullPage::ensure_page`), принимается с новым курсором. Вызывается в конце команды цели под её замком: начатой
    /// навигации нет, журнал навигации уже снят в `staged` или отброшен; либо фоновой рассылкой вне навигации.
    /// `true` — журнал сменился.
    fn adopt_net(e: &mut Entry) -> bool {
        e.navigating = false;
        if let Some(w) = e.staged.take() {
            e.watch = Some(w);
            return true;
        }
        if let Some(w) = e.link.fresh.lock().unwrap_or_else(|e| e.into_inner()).take() {
            e.watch = Some(w);
            e.net.reset();
            return true;
        }
        false
    }

    /// Потоки рассылки цели: страничной части (`wake`) и сети (`net`). Сеть — отдельно: страничная часть ждёт заданий
    /// потока страницы, а задание может исполнить задачу JS (`TakeNavigation` даёт исполниться готовым задачам), и
    /// сеть, разосланная тем же потоком, ждала бы её конца. Живут, пока живы отправители — поток страницы, её
    /// [`PageLink`] (запись цели и поток страницы) и уведомления её журналов сети; без бэкенда кончаются сами.
    fn spawn_flusher(&self, target: String, wake: Receiver<()>, net: Receiver<()>) {
        let me = self.me.clone();
        let t = target.clone();
        let _ = std::thread::Builder::new().name("untra-cdp-events".into()).spawn(move || {
            while wake.recv().is_ok() {
                let Some(b) = me.upgrade() else { return };
                b.background_flush(&t);
            }
        });
        let me = self.me.clone();
        let _ = std::thread::Builder::new().name("untra-cdp-net".into()).spawn(move || {
            while net.recv().is_ok() {
                let Some(b) = me.upgrade() else { return };
                b.net_background(&target, true);
            }
        });
    }

    /// Откуда берутся клиенты сети новых контекстов; без этого `Target.createBrowserContext` — ошибка.
    pub fn set_context_clients(&self, f: Arc<ContextClients>) {
        let _ = self.context_clients.set(f);
    }

    /// Мьютекс не отравляется: паника в другой команде не должна ронять остальные.
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn now(&self) -> f64 {
        self.start.elapsed().as_secs_f64()
    }

    /// `timestamp` отметки `at` (по тем же часам, что [`Self::now`]).
    fn ts(&self, at: Instant) -> f64 {
        at.saturating_duration_since(self.start).as_secs_f64()
    }

    /// Загрузчик и `localStorage` контекста (`None` — умолчательный).
    fn context_parts(&self, context: Option<&str>) -> Option<(Arc<NetLoader>, StorageNamespace, untra_page::FaviconHistory)> {
        match context {
            None => Some((self.loader.clone(), self.local_storage.clone(), self.favicons.clone())),
            Some(id) => self.lock().contexts.get(id).map(|c| (c.loader.clone(), c.local_storage.clone(), c.favicons.clone())),
        }
    }

    /// Ответ без документа на переход вкладки: подменённый `Fetch.fulfillRequest` или из загрузчика контекста.
    fn take_download(&self, target: &str, url: &str) -> Option<crate::netloader::Download> {
        let cache = self.lock().pages.get(target).map(|e| e.cache.clone())?;
        cache.fetch.downloads.take(url).or_else(|| self.jar_of(target).ok()?.take_download(url))
    }

    /// Cookies контекста цели.
    fn jar_of(&self, target: &str) -> Result<Arc<NetLoader>, CdpError> {
        let ctx = self.lock().pages.get(target).map(|e| e.context.clone()).ok_or_else(gone)?;
        self.context_parts(ctx.as_deref()).map(|p| p.0).ok_or_else(gone)
    }

    /// Хранилище `browserContextId` команд `Storage.*`; без идентификатора — умолчательный контекст.
    fn storage_loader(&self, p: &Value) -> Result<Arc<NetLoader>, CdpError> {
        match p.get("browserContextId").and_then(Value::as_str) {
            None => Ok(self.loader.clone()),
            Some(id) if id == default_context_id() => Ok(self.loader.clone()),
            Some(id) => self.context_parts(Some(id)).map(|p| p.0).ok_or_else(|| CdpError::server("Browser context not found")),
        }
    }

    fn create_context(&self, owner: Option<u64>, p: &Value) -> Result<Value, CdpError> {
        let factory = self.context_clients.get().ok_or_else(|| CdpError::server("Browser contexts are not available"))?;
        let proxy = p.get("proxyServer").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string);
        // Как Chrome (`target_handler.cc`): список обхода действует только вместе с `proxyServer`.
        let bypass = p.get("proxyBypassList").and_then(Value::as_str).map(str::to_string);
        let client = factory(proxy, bypass).map_err(CdpError::server)?;
        let loader = Arc::new(NetLoader::with_client(client).map_err(CdpError::server)?);
        let mut s = self.lock();
        s.next_context += 1;
        // Как Chrome (`BrowserContext::UniqueId`): случайные 32 шестнадцатеричных знака в верхнем регистре (ADR 055).
        let id = untra_cdp::random_target_id().map_err(CdpError::server)?;
        let num = u32::try_from(s.next_context).map_err(|_| CdpError::server("too many browser contexts"))?;
        #[cfg(unix)]
        if let Some(e) = self.engine.get() {
            e.add_context(num, loader.clone());
        }
        s.contexts.insert(id.clone(), Context { num, loader, local_storage: StorageNamespace::new(), favicons: untra_page::FaviconHistory::default(), owner });
        Ok(json!({"browserContextId": id}))
    }

    /// Закрывает цели контекста (`targetDestroyed`/`detachedFromTarget` шлёт шина) и удаляет его.
    fn dispose_context(&self, id: &str) -> bool {
        let (gone_targets, existed) = {
            let mut s = self.lock();
            let removed = s.contexts.remove(id);
            if let Some(c) = &removed {
                s.windows.remove(&window_id_of(Some(c.num)));
            }
            let ids: Vec<String> = s.pages.iter().filter(|(_, e)| e.context.as_deref() == Some(id)).map(|(k, _)| k.clone()).collect();
            let entries: Vec<(String, Entry)> = ids.into_iter().filter_map(|k| s.pages.remove(&k).map(|e| (k, e))).collect();
            (entries, removed)
        };
        let existed = existed.map(|c| c.num);
        self.misc_forget_context(id);
        for (tid, e) in gone_targets {
            e.close();
            if let Some(h) = self.hub.get() {
                h.close_target(e.info(&tid));
            }
        }
        #[cfg(unix)]
        if let (Some(e), Some(num)) = (self.engine.get(), existed) {
            e.remove_context(num);
        }
        existed.is_some()
    }

    /// Хост цели и её загрузчик с состоянием `Network.setCacheDisabled` (одно выделение: загрузчик страницы и ручка бэкенда — один `Arc`).
    fn spawn(&self, context: Option<&str>, wake: SyncSender<()>, net: SyncSender<()>, sight: Option<crate::show::Sight>) -> Result<(Host, Arc<CacheSwitch>, Arc<PageLink>), String> {
        let link = Arc::new(PageLink::new(wake.clone(), net));
        #[cfg(unix)]
        if let Some(engine) = self.engine.get() {
            let num = match context {
                None => 0,
                Some(id) => self.lock().contexts.get(id).map(|c| c.num).ok_or("Failed to find browser context")?,
            };
            return Ok((Host::Engine(engine.clone(), engine.open_page(num, wake, link.names.clone())?), Arc::new(CacheSwitch::new(self.loader.clone(), self.hub.clone())), link));
        }
        // У процесса движка журнал читает задание его потока: на каждую часть тела это дорого, там её события ждут другой записи.
        link.names.2.ring(link.net.clone());
        let (tx, rx) = jobs::<Job>();
        if let Some(s) = &sight {
            let tx = tx.clone();
            s.on_ask(move || _ = tx.send_quiet(Job::Look));
        }
        let (loader, ls, favicons) = self.context_parts(context).ok_or("Failed to find browser context")?;
        let (profile, st) = (self.profile.clone(), self.script_timeout);
        let cookies = loader.cookie_store();
        let switch = Arc::new(CacheSwitch::new(Arc::new(crate::fileloader::FileLoader(TabLoader { net: loader, names: link.names.clone() })), self.hub.clone()));
        // Журнал сети каждой загрузки — бэкенду с момента создания (до запроса документа); любая запись будит рассылку.
        // Получатель — внешняя обёртка загрузчика страницы: `Page` отдаёт журнал загрузчику, который ей передан.
        let to_backend = link.clone();
        let first = Arc::new(NetFirst { inner: switch.clone(), backend: self.me.clone(), link: Arc::downgrade(&link) });
        let page_loader = LoadOptions { loader: Some(first), ..LoadOptions::default() }
            .with_net_watch(move |w| {
                let wake = to_backend.net.clone();
                // Журнал получает поток страницы; в запросе документа он ждёт исхода по журналу (`gate.rs`).
                let page = std::thread::current();
                w.set_notify(Some(Arc::new(move || {
                    page.unpark();
                    let _ = wake.try_send(());
                })));
                *to_backend.fresh.lock().unwrap_or_else(|e| e.into_inner()) = Some(w);
            })
            .loader
            .ok_or("page loader")?;
        let flags = link.clone();
        let tap_slot = switch.clone();
        std::thread::Builder::new()
            .name("untra-cdp-page".into())
            .stack_size(64 << 20)
            .spawn(move || {
                // Паника потока: приёмник заданий уже закрыт (снимается раньше), рассылка узнаёт о гибели страницы.
                let _crash = CrashBell(flags.clone());
                let rx = rx;
                let mut page = FullPage::with_parts(page_loader, cookies, ls, favicons, profile, st);
                page.set_sight(sight.clone());
                page.set_bell(rx.bell());
                let _ = tap_slot.tap.set(page.tap());
                drop(tap_slot);
                let mut seen = 0;
                // Как `untra_mcp::next_job` (отрезки цикла событий, пока ждём задание), и после каждого шага:
                // в журналах страницы новое — разбудить рассылку цели (события уходят по готовности). Шаг отмечен
                // `busy`; пока рассылка держит `hold`, отрезков цикла нет — только её задания.
                loop {
                    let job = if flags.hold.load(SeqCst) || flags.turn.load(SeqCst) {
                        if let Some(s) = &sight {
                            s.wake();
                        }
                        let end = std::time::Instant::now() + PUMP_SLICE;
                        // Просьба окна отрезок не продлевает.
                        loop {
                            match rx.recv_timeout(end.saturating_duration_since(std::time::Instant::now())) {
                                Ok(Job::Look) => {}
                                job => break job,
                            }
                        }
                    } else {
                        match page.next_work() {
                            None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
                            Some(due) => rx.recv_timeout(due),
                        }
                    };
                    match job {
                        Ok(Job::Run(f)) => {
                            flags.busy.store(true, SeqCst);
                            let command = || {
                                if let Some(s) = &sight {
                                    s.command(std::time::Instant::now());
                                }
                            };
                            command();
                            f(&mut page);
                            command();
                            flags.busy.store(false, SeqCst);
                        }
                        Ok(Job::Look) => continue,
                        Ok(Job::Close) => {
                            page.close();
                            return;
                        }
                        Err(RecvTimeoutError::Disconnected) => return,
                        Err(RecvTimeoutError::Timeout) => {
                            flags.turn.store(false, SeqCst);
                            flags.busy.store(true, SeqCst);
                            if !flags.hold.load(SeqCst) {
                                page.pump_between(PUMP_SLICE);
                            }
                            flags.busy.store(false, SeqCst);
                        }
                    }
                    let now = page.activity();
                    let skipped = flags.skipped.swap(false, SeqCst);
                    if skipped {
                        flags.turn.store(true, SeqCst);
                    }
                    if now != seen || skipped {
                        seen = now;
                        let _ = wake.try_send(());
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok((Host::Thread(tx), switch, link))
    }

    fn host(&self, target: &str) -> Result<Host, CdpError> {
        let s = self.lock();
        s.pages.get(target).map(|e| e.host.clone()).ok_or_else(gone)
    }

    /// Загрузка документа не удалась: её журнал не нужен (новой страницы нет), события строятся по запросу и ответу без
    /// документа (`answer`).
    fn fail_document(&self, target: &str, loader_id: &str, url: &str, text: &str, answer: Option<&crate::netloader::Download>) {
        if let Some(e) = self.lock().pages.get(target) {
            e.link.fresh.lock().unwrap_or_else(|e| e.into_inner()).take();
        }
        self.net_failed_document(target, loader_id, url, text, answer);
    }

    /// Отказ запроса документа: страницы нет, журнала тоже, поэтому `requestWillBeSent` и `loadingFailed` строятся
    /// по самому запросу (`errorText` тот же, что в ответе `Page.navigate`); с ответом `answer` — и `responseReceived`.
    fn net_failed_document(&self, target: &str, loader_id: &str, url: &str, text: &str, answer: Option<&crate::netloader::Download>) {
        // `requestWillBeSent` документа мог уйти до перехвата (`Fetch.failRequest` документа): второй раз — нет.
        let Some((early, nav, post)) = self.lock().pages.get(target).filter(|e| e.net.enabled).map(|e| {
            let of_document = id32(e.loaders) == loader_id;
            (e.net.sent_early(loader_id, 0), e.nav_initiator.clone().filter(|_| of_document), e.nav_post.clone().filter(|_| of_document))
        }) else {
            return;
        };
        let entry = untra_page::NetEntry {
            seq: 0,
            request_headers: Vec::new(),
            referrer: None,
            started: Instant::now(),
            wall_time_us: SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_micros() as u64),
            responded: answer.map(|_| Instant::now()),
            response: answer.map(|a| untra_page::NetResponse {
                url: a.url.clone(),
                status: a.status,
                status_text: a.status_text.clone(),
                headers: a.headers.clone(),
                body: None,
            }),
            method: if post.is_some() { "POST" } else { "GET" }.into(),
            url: url.into(),
            status: answer.map(|a| a.status),
            resource_type: "document",
            import_scripts: false,
            failed: Some(text.into()),
            bytes: 0,
            start_ms: 0,
            duration_ms: Some(0),
            events: Vec::new(),
        };
        let now = self.now();
        let scope = NetScope { agent: &self.agent, frame_id: target, loader_id, document_url: url, requested: true, base: self.start, now, document_initiator: nav.as_ref().map(|n| &n.0), user_gesture: nav.as_ref().is_some_and(|n| n.1), document_post: post.as_deref(), facts: None };
        // `about:` сеть не видит: запроса не было, есть только отказ навигации (съёмка 157, `about:srcdoc`).
        let early = early || url.starts_with("about:");
        for (m, p) in cdpnet::events(&mut NetCursor::default(), &[entry], &scope, false) {
            if !(early && m == "Network.requestWillBeSent") {
                self.emit(target, &m, p);
            }
        }
    }

    /// Журнал запроса, который перехват `Fetch` ставит на паузу, и `loaderId` его загрузки — для `networkId`
    /// ([`crate::cdpfetch::NetIds`]); `None` — `Network` цели выключен (идентификатор ставят только включённые
    /// обработчики, `devtools_instrumentation.cc:2748-2758`, `inspector_network_agent.cc:2425`) или страница в процессе
    /// движка (журнал — только заданием её потока, долг). Во время навигации журнал новой загрузки команда ещё не
    /// приняла, и фоновая рассылка его не видит: начатые в нём запросы (документ и подресурсы, которых ждёт разбор)
    /// сообщаются здесь, до `Fetch.requestPaused` — как у Chrome, где `requestWillBeSent` документа браузер шлёт при
    /// старте запроса навигации (`navigation_request.cc:6166` → `network_handler.cc:3187`). Без этого клиент, ждущий
    /// пару событий (`networkId`), не продолжил бы запрос, а навигация ждала бы его.
    fn fetch_net_ids(&self, target: &str) -> Option<(NetWatch, String, bool)> {
        let order = self.net_order(target)?;
        let _o = order.lock().unwrap_or_else(|e| e.into_inner());
        let (watch, loader, navigating, about) = {
            let s = self.lock();
            let e = s.pages.get(target).filter(|e| e.net.enabled && matches!(e.host, Host::Thread(_)))?;
            let watch = if e.navigating { e.link.fresh.lock().unwrap_or_else(|e| e.into_inner()).clone() } else { e.staged.clone().or_else(|| e.watch.clone()) };
            (watch?, id32(e.loaders), e.navigating, e.unrequested.clone())
        };
        if navigating {
            let (_, entries) = watch.changes_since(0);
            // Документ этой загрузки — первая запись журнала, если его запрашивали: его адрес — `documentURL` (`network_handler.cc:3266`).
            let doc = about.clone().or_else(|| entries.iter().find(|x| x.seq == 0).map(|x| x.url.clone())).unwrap_or_default();
            let now = self.now();
            let events = {
                let mut s = self.lock();
                let e = s.pages.get_mut(target)?;
                let (nav, post, link) = (e.nav_initiator.clone(), e.nav_post.clone(), e.link.clone());
                let scope = NetScope { agent: &self.agent, frame_id: target, loader_id: &loader, document_url: &doc, requested: about.is_none(), base: self.start, now, document_initiator: nav.as_ref().map(|n| &n.0), user_gesture: nav.as_ref().is_some_and(|n| n.1), document_post: post.as_deref(), facts: Some(&link.names.2) };
                let mut out = cdpnet::started(&mut e.net, &entries, &scope);
                // Заголовки сессий видны и в запросах документа новой загрузки.
                cdpws::show_extra(&mut out, &e.cache.extra.headers(), &link.names.2);
                out
            };
            for (m, p) in events {
                self.emit(target, &m, p);
            }
        }
        Some((watch, loader, about.is_none()))
    }

    fn emit(&self, target: &str, method: &str, params: Value) {
        if let Some(h) = self.hub.get() {
            h.page(target, method.into(), params);
        }
    }

    /// Новые события `Network.*` по журналу страницы (`main_only` — только запрос и ответ документа; `until` — не дальше
    /// конца отрезка: отметка журнала сети и момент; `None` — исхода, чей ответ не отправлен).
    fn net_flush(&self, target: &str, main_only: bool, until: Option<(u64, SystemTime)>) -> Result<(), CdpError> {
        let Some(order) = self.net_order(target) else { return Ok(()) };
        let _o = order.lock().unwrap_or_else(|e| e.into_inner());
        for (m, p) in self.net_events_in_order(target, main_only, until)? {
            self.emit(target, &m, p);
        }
        Ok(())
    }

    /// Сеть отрезка до `until` и его жизненный цикл — рассылкой по моментам ([`cdpnet::interleave`]).
    fn net_and_life(&self, target: &str, until: (u64, SystemTime), life: Vec<cdpnet::Timed>) {
        let Some(order) = self.net_order(target) else { return };
        let _o = order.lock().unwrap_or_else(|e| e.into_inner());
        let net = self.net_timed(target, false, Some(until)).unwrap_or_default();
        for (m, p) in cdpnet::interleave(net, life) {
            self.emit(target, &m, p);
        }
    }

    /// События сети команды цели (под `net_order`): журнал документа, загруженного этой командой, или текущего.
    fn net_events_in_order(&self, target: &str, main_only: bool, until: Option<(u64, SystemTime)>) -> Result<Vec<(String, Value)>, CdpError> {
        Ok(self.net_timed(target, main_only, until)?.into_iter().flat_map(|t| t.1).collect())
    }

    /// [`Self::net_events_in_order`] с моментами.
    fn net_timed(&self, target: &str, main_only: bool, until: Option<(u64, SystemTime)>) -> Result<Vec<cdpnet::Timed>, CdpError> {
        let mut out = self.net_journal_events(target, main_only, until.map(|u| u.0))?;
        if let Some((cache, link)) = self.lock().pages.get(target).map(|p| (p.cache.clone(), p.link.clone())) {
            cdpws::show_extra(&mut out, &cache.extra.headers(), &link.names.2);
        }
        let mut out = cdpnet::timed(out);
        if !main_only {
            out.extend(self.socket_events(target, until.map(|u| u.1)));
        }
        Ok(out)
    }

    /// Брокеру — до самого движка: решает он ([`crate::broker`]).
    fn show_sockets(&self, target: &str, on: bool) {
        #[cfg(unix)]
        if let Some(e) = self.lock().pages.get(target) {
            e.link.names.2.show_sockets(on);
        }
        #[cfg(not(unix))]
        let _ = (target, on);
    }

    /// Заголовки сессий и включённость сокетов — странице цели (`cdpws.rs`): на потоке — прямо, у процесса движка — заданием.
    fn tap_set(&self, target: &str, e: cdpws::Effective) -> Result<(), CdpError> {
        let cache = self.lock().pages.get(target).map(|p| p.cache.clone()).ok_or_else(gone)?;
        match cache.tap.get() {
            Some(t) if matches!(self.host(target)?, Host::Thread(_)) => t.set(e),
            _ => {
                self.show_sockets(target, e.sockets);
                self.call(target, EVAL_WAIT, op::SetTap { effective: e })?
            }
        }
        Ok(())
    }

    /// События `Network.webSocket*` цели с прошлого вызова (`Network` включён — иначе пусто).
    fn socket_events(&self, target: &str, until: Option<SystemTime>) -> Vec<cdpnet::Timed> {
        let Some(cache) = self.lock().pages.get(target).filter(|e| e.net.enabled).map(|e| e.cache.clone()) else { return Vec::new() };
        let recs = match cache.tap.get() {
            Some(t) if matches!(self.host(target), Ok(Host::Thread(_))) => t.take(until),
            _ => {
                let mut all = Vec::new();
                loop {
                    let (recs, more) = self.call(target, EVAL_WAIT, op::TakeSockets { until }).unwrap_or_default();
                    all.extend(recs);
                    if !more {
                        break all;
                    }
                }
            }
        };
        cdpws::events(&recs, self.start)
    }

    fn net_journal_events(&self, target: &str, main_only: bool, until: Option<u64>) -> Result<Vec<(String, Value)>, CdpError> {
        let (thread, watch, document, rev) = {
            let s = self.lock();
            let Some(e) = s.pages.get(target).filter(|e| e.net.enabled) else { return Ok(Vec::new()) };
            (matches!(e.host, Host::Thread(_)), e.staged.clone().or_else(|| e.watch.clone()), e.net.document, e.net.rev)
        };
        if thread {
            let changes = |w: NetWatch| until.map_or_else(|| w.changes_fenced(rev), |u| w.changes_until(rev, u));
            return Ok(watch.map(|w| self.net_changes(target, changes(w), main_only)).unwrap_or_default());
        }
        // Страница в процессе движка: изменения журнала заданием её потока.
        let ((now, now_rev), entries) = self.call(target, EVAL_WAIT, op::NetEntries { seen: Some((document, rev)), until })?;
        if now != document {
            let mut s = self.lock();
            let Some(e) = s.pages.get_mut(target) else { return Ok(Vec::new()) };
            if document != 0 {
                // Журнал идущей навигации примет её команда; страница, созданная вне навигации, — с новым курсором.
                if e.navigating {
                    return Ok(Vec::new());
                }
                e.net.reset();
            }
            e.net.document = now;
        }
        Ok(self.net_changes(target, (now_rev, entries), main_only))
    }

    /// События по изменениям журнала после курсора цели (он сдвигается, кроме прохода `main_only`).
    fn net_changes(&self, target: &str, (now_rev, entries): (u64, Vec<untra_page::NetEntry>), main_only: bool) -> Vec<(String, Value)> {
        self.with_net_scope(target, |cur, scope| {
            let out = cdpnet::changes(cur, &entries, scope, main_only);
            if !main_only && cur.settled() {
                cur.rev = now_rev;
            }
            out
        })
        .map(|mut out| {
            // Заголовки сессий видны в `requestWillBeSent` на любом пути рассылки (повторное применение безвредно).
            if let Some((cache, link)) = self.lock().pages.get(target).map(|p| (p.cache.clone(), p.link.clone())) {
                cdpws::show_extra(&mut out, &cache.extra.headers(), &link.names.2);
            }
            out
        })
        .unwrap_or_default()
    }

    /// Курсор сети цели и рамка её событий (кадр, загрузчик, документ) под замком состояния.
    fn with_net_scope<T>(&self, target: &str, f: impl FnOnce(&mut NetCursor, &NetScope) -> T) -> Option<T> {
        let now = self.now();
        let mut s = self.lock();
        let e = s.pages.get_mut(target)?;
        let (loader, url) = (id32(e.loaders), e.url.clone());
        let nav = e.nav_initiator.clone();
        let (post, link) = (e.nav_post.clone(), e.link.clone());
        let scope = NetScope { agent: &self.agent, frame_id: target, loader_id: &loader, document_url: &url, requested: e.unrequested.is_none(), base: self.start, now, document_initiator: nav.as_ref().map(|n| &n.0), user_gesture: nav.as_ref().is_some_and(|n| n.1), document_post: post.as_deref(), facts: Some(&link.names.2) };
        Some(f(&mut e.net, &scope))
    }

    /// Журнал сети цели целиком и его отметка (документ и `revision`): с потока страницы движка или из журнала.
    fn net_entries(&self, target: &str) -> Result<((u64, u64), Vec<untra_page::NetEntry>), CdpError> {
        let (thread, watch) = {
            let s = self.lock();
            let e = s.pages.get(target).ok_or_else(gone)?;
            (matches!(e.host, Host::Thread(_)), e.staged.clone().or_else(|| e.watch.clone()))
        };
        if thread {
            let all = |w: NetWatch| {
                let (rev, entries) = w.changes_since(0);
                ((w.document(), rev), entries)
            };
            return Ok(watch.map(all).unwrap_or_default());
        }
        self.call(target, EVAL_WAIT, op::NetEntries { seen: None, until: None })
    }

    /// Навигация внутри документа (`pushState`, `replaceState`, фрагмент, обход истории страницей): URL или
    /// длина истории документа изменились без загрузки — `Page.navigatedWithinDocument` и правка истории:
    /// добавление, замена текущей записи или переход к другой. Тип в событии: фрагмент — `fragment`
    /// (меняется только фрагмент при добавлении или обходе), иначе `historyApi`.
    fn sync_document(&self, target: &str, (now, (urls, idx)): (String, (Vec<String>, usize))) {
        let (kind, (changed, info)) = {
            let mut s = self.lock();
            let Some(e) = s.pages.get_mut(target) else { return };
            if (e.url == now && e.dom == (urls.clone(), idx)) || e.url.is_empty() {
                return;
            }
            let strip = |u: &str| u.split('#').next().unwrap_or("").to_string();
            let fragment_only = strip(&e.url) == strip(&now) && e.url != now;
            let replaced = e.dom.0.len() == urls.len() && e.dom.1 == idx;
            let kind = if fragment_only && !replaced { "fragment" } else { "historyApi" };
            e.apply_dom(urls, idx);
            e.url = now.clone();
            (kind, e.info(target).changed())
        };
        self.emit(target, &changed, info);
        self.emit(target, "Page.navigatedWithinDocument", json!({"frameId": target, "url": now, "navigationType": kind}));
    }

    /// Новые вызовы `console.*` страницы — `Runtime.consoleAPICalled` (после `Runtime.enable`), как
    /// `V8ConsoleMessage::reportToFrontend` (`v8-console-message.cc:259-315`): `args` — значения и дескрипторы группы
    /// `console` (`preview` — с превью: живые события; повтор буфера при `Runtime.enable` — без), без аргументов —
    /// текст строкой; `stackTrace` — при непустом стеке; `context` — имя контекста `console.context()`. Сообщения
    /// браузера (без типа `console.*`: «Failed to load resource» и т. п.) у Chrome идут в `Log.entryAdded`, не сюда.
    /// Исключения (`Runtime.exceptionThrown`) и вызовы привязок (`Runtime.bindingCalled`) встают между записями
    /// по месту вызова.
    fn batch_events(&self, batch: op::ConsoleBatch) -> Vec<(String, Value)> {
        let ctx = batch.context;
        let mut side = Vec::new();
        for c in &batch.bindings {
            side.extend(crate::cdpruntime::binding_called_events(c).map(|e| ((c.after, c.order), e)));
        }
        for t in &batch.thrown {
            let context = t.context.or(ctx);
            let id = self.exceptions.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            let value = t.exception.as_ref().map(|v| remote_object(v, context.unwrap_or(1)));
            side.push(((t.after, t.order), crate::cdpruntime::exception_thrown_event(t, id, context, value)));
        }
        side.sort_by_key(|s| s.0);
        let mut side = side.into_iter().peekable();
        let mut out = Vec::new();
        for m in batch.console {
            while let Some((_, e)) = side.next_if(|((after, _), _)| *after < m.seq) {
                out.push(e);
            }
            let Some(kind) = m.kind else { continue };
            let ms = m.time.duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64() * 1000.0);
            let c = m.context.filter(|_| m.worker.is_none()).or(ctx).unwrap_or(1);
            let args: Vec<Value> = match m.args.is_empty() {
                true if m.text.is_empty() => Vec::new(),
                true => vec![json!({"type": "string", "value": m.text})],
                false => m.args.iter().map(|a| remote_object(a, c)).collect(),
            };
            let mut v = json!({"type": kind, "args": args, "executionContextId": c, "timestamp": ms});
            if !m.stack.is_empty() {
                v["stackTrace"] = crate::cdpruntime::stack_trace(&m.stack);
            }
            if let Some(name) = &m.console_context {
                v["context"] = json!(name);
            }
            out.push(("Runtime.consoleAPICalled".to_string(), v));
        }
        out.extend(side.map(|(_, e)| e));
        out
    }

    /// `Runtime.enable`/`disable`, привязки и `Log` — состояние по сессиям; `None` — другой метод.
    fn runtime_command(&self, session: &str, target: &str, method: &str, p: &Value, token: Option<u64>) -> Option<Result<PageReply, CdpError>> {
        let mut r = PageReply { result: json!({}), ..Default::default() };
        let string = |k: &str| p.get(k).and_then(Value::as_str).map(str::to_string).ok_or_else(|| de_error(k, "string value expected"));
        let session_id = session.to_string();
        let done: Result<(), CdpError> = (|| {
            match method {
                "Runtime.disable" => {
                    self.call(target, EVAL_WAIT, op::DisableRuntime { session: session_id })?;
                    self.set_enabled(target, session, "Runtime", false);
                }
                // Повторное включение ничего не делает (`V8RuntimeAgentImpl::enable`, `InspectorLogAgent::enable`).
                "Runtime.enable" | "Log.enable" if self.is_enabled(target, session, method) => {}
                "Runtime.enable" => {
                    // Случившееся до включения, снимок и буфер — одной операцией, и рассылка по порядку под одним замком:
                    // прежнее — прочим сессиям, затем отметка включения с контекстами и буфером — этой.
                    let turns = self.turns(target).ok_or_else(gone)?;
                    let mut acked = turns.lock().unwrap_or_else(|e| e.into_inner());
                    let (before, live, batch) = self.call(target, EVAL_WAIT, op::EnableRuntime { session: session_id, acked: *acked })?;
                    let mut events: Vec<_> = live.iter().map(|c| ("Runtime.executionContextCreated".into(), Self::context_event(target, c))).collect();
                    events.extend(self.batch_events(batch));
                    self.set_enabled(target, session, "Runtime", true);
                    r.events = self.publish_enabled(target, &mut acked, before, (method, events), token);
                }
                "Runtime.addBinding" => {
                    let name = string("name")?;
                    let context = match p.get("executionContextId") {
                        None | Some(Value::Null) => None,
                        Some(v) => Some(v.as_u64().ok_or_else(|| de_error("executionContextId", "int32 value expected"))?),
                    };
                    let context_name = match p.get("executionContextName") {
                        None | Some(Value::Null) => None,
                        Some(_) => Some(string("executionContextName")?),
                    };
                    if context.is_some() && context_name.is_some() {
                        return Err(CdpError::invalid_params("executionContextName is mutually exclusive with executionContextId"));
                    }
                    self.call(target, EVAL_WAIT, op::AddBinding { session: session_id, name, context, context_name })?.map_err(CdpError::invalid_params)?;
                }
                "Runtime.removeBinding" => self.call(target, EVAL_WAIT, op::RemoveBinding { session: session_id, name: string("name")? })?,
                "Log.enable" => {
                    let turns = self.turns(target).ok_or_else(gone)?;
                    let mut acked = turns.lock().unwrap_or_else(|e| e.into_inner());
                    let (before, replay) = self.call(target, EVAL_WAIT, op::EnableLog { session: session_id, acked: *acked })?;
                    let (loader, requested, note) = self.lock().pages.get(target).map(|e| (id32(e.loaders), e.unrequested.is_none(), e.name_note.clone())).ok_or_else(gone)?;
                    let events = note.iter().chain(&replay).map(|e| crate::cdpruntime::log_entry_event(e, &loader, requested)).collect();
                    self.set_enabled(target, session, "Log", true);
                    r.events = self.publish_enabled(target, &mut acked, before, (method, events), token);
                }
                "Log.disable" => {
                    self.call(target, EVAL_WAIT, op::DisableLog { session: session_id })?;
                    self.set_enabled(target, session, "Log", false);
                }
                _ => return Err(CdpError::server(format!("{method} is not handled"))),
            }
            Ok(())
        })();
        // Сессию отсоединили, пока команда ждала: её операция могла встать за `CloseSession` и вернуть подписку.
        if !self.prints.is_open(session, target) {
            self.post(target, op::CloseSession { session: session.to_string() });
        }
        Some(done.map(|()| r))
    }

    fn is_enabled(&self, target: &str, session: &str, method: &str) -> bool {
        let domain = method.split_once('.').map_or(method, |(d, _)| d);
        self.lock().pages.get(target).and_then(|e| e.enabled.get(session)).is_some_and(|d| d.contains(domain))
    }

    fn set_enabled(&self, target: &str, session: &str, domain: &'static str, on: bool) {
        if let Some(e) = self.lock().pages.get_mut(target) {
            if !on {
                if let Some(domains) = e.enabled.get_mut(session) {
                    domains.remove(domain);
                }
            } else if self.prints.is_open(session, target) {
                // `session_closed` сначала закрывает сессию в `prints`, потом под этим замком убирает её отсюда.
                e.enabled.entry(session.to_string()).or_default().insert(domain);
            }
        }
    }

    /// Рассылает `before` (отрезки, собранные вместе со снимком) и за ними — отметку включения команды `token` с накопленным
    /// `events`; под взятым замком [`Entry::turns`]. Шины нет — события возвращаются: их место перед ответом.
    fn publish_enabled(&self, target: &str, acked: &mut u64, before: (u64, Vec<op::Turn>), (method, events): (&str, Vec<(String, Value)>), token: Option<u64>) -> Vec<(String, Value)> {
        let answered = self.publish_all(target, acked, before);
        let left = match (self.hub.get(), token) {
            (Some(h), Some(token)) => {
                h.publish(None, TargetEvent::Enabled { target: target.into(), token, method: method.into(), events });
                Vec::new()
            }
            _ => events,
        };
        if answered {
            self.confirm_turns(target, acked);
        }
        left
    }

    /// Случившееся в странице с прошлой рассылки и отложенные ответы — в порядке страницы: журналы идут отрезками
    /// ([`op::Turn`]), исход отложенной команды закрывает отрезок. V8 отвечает прямо из реакции промиса, между событиями.
    fn flush_page(&self, target: &str) {
        self.flush_turns(target, true);
    }

    /// Отрезки страницы: `collect` — вместе с ещё не собранным.
    fn flush_turns(&self, target: &str, collect: bool) {
        let Some(turns) = self.turns(target) else { return };
        self.flush_after(target, &mut turns.lock().unwrap_or_else(|e| e.into_inner()), collect);
    }

    fn turns(&self, target: &str) -> Option<Arc<Mutex<u64>>> {
        self.lock().pages.get(target).map(|e| e.turns.clone())
    }

    /// [`Self::flush_turns`] под взятым замком [`Entry::turns`]: отрезки после `acked`.
    fn flush_after(&self, target: &str, acked: &mut u64, collect: bool) {
        if self.publish_turns(target, acked, collect) {
            self.confirm_turns(target, acked);
        }
    }

    /// Ответы отрезков ушли — сеть после них открыта: подтверждение снимает её границы, и фоновая рассылка идёт дальше.
    fn confirm_turns(&self, target: &str, acked: &mut u64) {
        self.publish_turns(target, acked, false);
        if let Some(link) = self.lock().pages.get(target).map(|e| e.link.clone()) {
            link.wake_net();
        }
    }

    /// Забирает отрезки и рассылает их; `true` — среди них были ответы.
    fn publish_turns(&self, target: &str, acked: &mut u64, collect: bool) -> bool {
        match self.call(target, EVAL_WAIT, op::TakeTurns { acked: *acked, collect }) {
            Ok(turns) => self.publish_all(target, acked, turns),
            Err(e) if e.message == SLOW_PAGE => {
                // Неподтверждённые отрезки страница хранит: их заберёт следующая рассылка, когда шаг кончится.
                if let Some(link) = self.lock().pages.get(target).map(|e| e.link.clone()) {
                    link.wake();
                }
                false
            }
            Err(_) => {
                self.report_crash(target);
                false
            }
        }
    }

    /// Рассылает полученные отрезки; `true` — среди них были ответы.
    fn publish_all(&self, target: &str, acked: &mut u64, (last, turns): (u64, Vec<op::Turn>)) -> bool {
        *acked = last;
        let answered = turns.iter().any(|t| t.settled.is_some());
        turns.into_iter().for_each(|t| self.publish_turn(target, t));
        answered
    }

    /// События отрезка и ответ, который его закрыл. У заменённой страницы (в том числе из её `pagehide`) — до событий
    /// новой, с прежним `loaderId`; журнал её сети закрыт началом навигации.
    ///
    /// Сеть и жизненный цикл — по моментам: запрос, начатый обработчиком `load`, Chrome сообщает до `loadEventFired`
    /// (событие шлётся после обработчиков), картинку стиля, запрошенную отрисовкой после `DOMContentLoaded`, — после
    /// `domContentEventFired` (съёмка 157).
    fn publish_turn(&self, target: &str, t: op::Turn) {
        let url = t.document.as_ref().map(|d| d.0.clone()).unwrap_or_default();
        if let Some(document) = t.document.filter(|_| !t.retired) {
            self.sync_document(target, document);
        }
        let load = |e: &Entry| if t.retired { (id32(e.left), e.left_requested) } else { (id32(e.loaders), e.unrequested.is_none()) };
        let Some((loader_id, requested)) = self.lock().pages.get(target).map(load) else { return };
        let mut out = self.context_events(target, t.frames, !t.retired);
        out.extend(self.batch_events(t.console));
        out.extend(t.log.iter().map(|r| crate::cdpruntime::log_entry_event(r, &loader_id, requested)));
        out.extend(self.file_chooser_events(target, &t.files));
        for (m, p) in out {
            self.emit(target, &m, p);
        }
        let life = self.lifecycle_messages(target, (&loader_id, &url), t.life, !t.retired);
        if t.retired {
            life.into_iter().flat_map(|(_, events)| events).for_each(|(m, p)| self.emit(target, &m, p));
        } else {
            self.net_and_life(target, (t.net, t.at), life);
        }
        if let (Some(s), Some(h)) = (t.settled, self.hub.get()) {
            h.publish(None, TargetEvent::Reply { target: target.into(), token: s.token, result: self.remote_reply((s.result, s.context)) });
        }
    }

    /// Поток страницы или процесс движка цели погиб: отложенные ответы её команд — ошибкой (`Target crashed`).
    fn report_crash(&self, target: &str) {
        let dead = match self.host(target) {
            // Цели нет — закрыта, а не погибла.
            Err(_) => false,
            Ok(Host::Thread(tx)) => tx.send(Job::Run(Box::new(|_| {}))).is_err(),
            #[cfg(unix)]
            Ok(Host::Engine(e, page)) => {
                let probe = op::DocumentHistory {};
                matches!(e.page_call(<op::DocumentHistory as op::Call>::KIND, &op::Call::put(&probe, Enc::new().u32(page)).done(), EVAL_WAIT), Err(CallError::Failed(_)))
            }
        };
        if dead && let Some(h) = self.hub.get() {
            h.publish(None, TargetEvent::Crashed(target.into()));
        }
    }

    /// `Page.lifecycleEvent` и событие главного кадра (`domContentEventFired`, `loadEventFired`) по журналу страницы:
    /// событие главного кадра раньше (`InspectorPageAgent::DomContentLoadedEventFired`/`LoadEventFired` шлют его до
    /// `LifecycleEvent`, `inspector_page_agent.cc:1098-1113`). `load` главного кадра грузившейся вкладки завершает
    /// загрузку — `frameStoppedLoading` (`FrameLoader::DidFinishNavigation` → `ProgressTracker::ProgressCompleted`
    /// после `load`; `document.open()` загрузку не начинает, и после его `load` события нет); `current` — страница не
    /// заменена: загрузку вкладки ведёт она. `document.open()` — `Page.documentOpened` перед «init»
    /// (`InspectorPageAgent::DidOpenDocument`, `inspector_page_agent.cc:1132`); `url` — адрес главного документа.
    ///
    /// Момент — отметка события, у тишины сети — конец её окна: отметка — начало тишины, а событие наступает после
    /// него (`IdlenessDetector::WillProcessTask`).
    fn lifecycle_messages(&self, target: &str, (loader_id, url): (&str, &str), events: Vec<op::Life>, current: bool) -> Vec<cdpnet::Timed> {
        let mut steps = Vec::new();
        for e in events {
            let mut out = Vec::new();
            let main = e.frame == untra_page::FrameId::MAIN.get();
            // Отметка — момент события в странице (у тишины сети — её начало), одна на событие главного кадра и
            // его `lifecycleEvent`, как у Blink.
            let ts = self.ts(e.at);
            self.remember_life(target, (e.frame, e.document), e.kind.name(), ts);
            if main && e.kind == untra_page::Lifecycle::DomContentLoaded {
                // Blink `InspectorDOMAgent::DomContentLoadedEventFired` (раньше агента страницы): карты узлов
                // сброшены, клиенту — `DOM.documentUpdated`.
                self.dom.document_loaded(target);
                out.push(("DOM.documentUpdated".to_string(), json!({})));
                out.push(("Page.domContentEventFired".to_string(), json!({"timestamp": ts})));
            }
            if main && e.kind == untra_page::Lifecycle::Load {
                out.push(("Page.loadEventFired".to_string(), json!({"timestamp": ts})));
            }
            if e.kind == untra_page::Lifecycle::Opened {
                let frame = if main { Some(Self::main_frame_json(target, loader_id, url)) } else { e.opened.as_ref().map(|f| Self::sub_frame_json(target, f)) };
                out.extend(frame.map(|f| ("Page.documentOpened".to_string(), json!({"frame": f}))));
            }
            out.push((
                "Page.lifecycleEvent".to_string(),
                json!({"frameId": Self::frame_name(target, e.frame), "loaderId": if main { loader_id.to_string() } else { sub_loader(e.frame, e.document) },
                    "name": e.kind.name(), "timestamp": ts}),
            ));
            if current && main && e.kind == untra_page::Lifecycle::Load && self.set_loading(target, false) {
                out.push(("Page.frameStoppedLoading".to_string(), json!({"frameId": target})));
            }
            let quiet = matches!(e.kind, untra_page::Lifecycle::NetworkAlmostIdle | untra_page::Lifecycle::NetworkIdle);
            steps.push((if quiet { ts + NETWORK_QUIET_WINDOW } else { ts }, out));
        }
        steps
    }

    /// Отметка события жизненного цикла кадра для повтора при включении (последняя каждого вида; «init» не повторяется).
    fn remember_life(&self, target: &str, (frame, document): (u64, u64), name: &'static str, ts: f64) {
        if name == "init" {
            return;
        }
        let mut s = self.lock();
        let Some(e) = s.pages.get_mut(target) else { return };
        // Событие прежнего документа кадра, забранное после его замены, — не повторяется.
        if e.life.iter().any(|l| l.0 == frame && l.1 > document) {
            return;
        }
        e.life.retain(|l| l.0 != frame || l.1 == document);
        match e.life.iter_mut().find(|l| l.0 == frame && l.2 == name) {
            Some(l) => l.3 = ts,
            None => e.life.push((frame, document, name, ts)),
        }
    }

    /// Документ кадра заменён или кадр снят: прежние отметки не повторяются.
    fn forget_life(&self, target: &str, frame: u64) {
        if let Some(e) = self.lock().pages.get_mut(target) {
            e.life.retain(|l| l.0 != frame);
        }
    }

    /// `InspectorPageAgent::setLifecycleEventsEnabled(true)`: уже наступившие события кадров по порядку кадров —
    /// «commit», «DOMContentLoaded», «load», «networkAlmostIdle», «networkIdle», каждое со своей отметкой
    /// (`inspector_page_agent.cc:585-630`). Шлются только включившей сессии, до ответа.
    fn replay_lifecycle(&self, target: &str, method: &str, token: Option<u64>) -> Result<PageReply, CdpError> {
        let turns = self.turns(target).ok_or_else(gone)?;
        let mut acked = turns.lock().unwrap_or_else(|e| e.into_inner());
        // Случившееся в странице, но не разосланное — сначала остальным сессиям и в отметки.
        self.flush_after(target, &mut acked, true);
        let events = self.lifecycle_marks(target);
        let none = (*acked, Vec::new());
        let events = self.publish_enabled(target, &mut acked, none, (method, events), token);
        Ok(PageReply { result: json!({}), events, ..Default::default() })
    }

    /// `Page.enable`: случившееся до включения — прочим сессиям, этой оно не идёт (`InspectorPageAgent::enable`,
    /// `inspector_page_agent.cc:557`: до него агент страницу не слушает). Повторное включение ничего не меняет.
    fn enable_page(&self, session: &str, target: &str, token: Option<u64>) -> Result<PageReply, CdpError> {
        const METHOD: &str = "Page.enable";
        if !self.is_enabled(target, session, METHOD) {
            let turns = self.turns(target).ok_or_else(gone)?;
            let mut acked = turns.lock().unwrap_or_else(|e| e.into_inner());
            self.flush_after(target, &mut acked, true);
            self.set_enabled(target, session, "Page", true);
            let none = (*acked, Vec::new());
            self.publish_enabled(target, &mut acked, none, (METHOD, Vec::new()), token);
        }
        self.page_session_command(target, METHOD, &json!({}))
    }

    fn lifecycle_marks(&self, target: &str) -> Vec<(String, Value)> {
        // Тишина сети — из детектора страницы: её начало повторяется и до конца окна, как у Blink.
        let (almost, idle) = self.call(target, EVAL_WAIT, op::NetworkQuietTimes {}).unwrap_or_default();
        let quiet = [("networkAlmostIdle", almost), ("networkIdle", idle)];
        let s = self.lock();
        let Some(e) = s.pages.get(target) else { return Vec::new() };
        let loader_id = id32(e.loaders);
        // Главный кадр — первым (`InspectedFrames` от корня), и когда отметок у него нет.
        let mut frames: Vec<u64> = vec![untra_page::FrameId::MAIN.get()];
        for l in &e.life {
            if !frames.contains(&l.0) {
                frames.push(l.0);
            }
        }
        let loader = |f: u64| match e.life.iter().find(|l| l.0 == f) {
            Some(l) if f != untra_page::FrameId::MAIN.get() => sub_loader(f, l.1),
            _ => loader_id.clone(),
        };
        let mut out = Vec::new();
        for f in frames {
            let main = f == untra_page::FrameId::MAIN.get();
            for name in ["commit", "DOMContentLoaded", "load", "networkAlmostIdle", "networkIdle"] {
                let ts = match quiet.iter().find(|q| q.0 == name) {
                    // Детектор тишины — у главного кадра.
                    Some(q) => q.1.filter(|_| main).map(|at| self.ts(at)),
                    None => e.life.iter().find(|l| l.0 == f && l.2 == name).map(|l| l.3),
                };
                if let Some(ts) = ts {
                    out.push((
                        "Page.lifecycleEvent".to_string(),
                        json!({"frameId": Self::frame_name(target, f), "loaderId": loader(f), "name": name, "timestamp": ts}),
                    ));
                }
            }
        }
        out
    }

    /// Состояние загрузки вкладки; `true` — оно сменилось (событие `frameStartedLoading`/`frameStoppedLoading` нужно).
    fn set_loading(&self, target: &str, on: bool) -> bool {
        let mut s = self.lock();
        let Some(e) = s.pages.get_mut(target) else { return false };
        std::mem::replace(&mut e.loading, on) != on
    }

    /// Отменяет переход на соседнее имя: прерывает пробу (замок цели держит ждущая её команда) и снимает объявленный
    /// переход, его `loaderId` занят. Навигация, начатая вместо пробы (`navigates`), — без `frameStoppedLoading` прежней и
    /// со своим `frameStartedLoading`, как у Chrome 157.
    fn cancel_name(&self, target: &str, navigates: bool) {
        let mut s = self.lock();
        let Some(e) = s.pages.get_mut(target) else { return };
        // Отказ ещё идущей навигации пробы уже не начнёт.
        e.interrupted_now = true;
        if let Some(probe) = e.name_probe.take() {
            probe.stop();
            e.loading &= !navigates;
        }
        if e.name_retry.take().is_some() {
            e.issue();
        }
    }

    /// Команда прерывает начатую навигацию цели, не дожидаясь её: `Some(true)` — своей навигацией (негодные адрес и
    /// запись истории её не начинают).
    fn interrupts(&self, target: &str, method: &str, p: &Value) -> Option<bool> {
        let navigates = match method {
            "Page.stopLoading" => return Some(false),
            "Page.reload" => true,
            "Page.navigate" => p.get("url").and_then(Value::as_str).is_some_and(|u| untra_page::Url::parse(u).is_ok() && !is_script(u)),
            "Page.navigateToHistoryEntry" => {
                let id = p.get("entryId").and_then(Value::as_u64);
                self.lock().pages.get(target).is_some_and(|e| e.history.iter().any(|h| Some(h.id) == id))
            }
            _ => false,
        };
        navigates.then_some(true)
    }

    /// Сбой загрузки: вкладка больше не грузится.
    fn stop_loading(&self, target: &str) {
        if self.set_loading(target, false) {
            self.emit(target, "Page.frameStoppedLoading", json!({"frameId": target}));
        }
    }

    /// После скрипта клиента (и после шага цикла событий страницы): случившееся в ней и начатая ею навигация.
    fn after_script(&self, target: &str) {
        self.flush_page(target);
        self.follow_navigation(target);
    }

    /// Навигация верхнего окна, начатая страницей (клик по ссылке, форма, `location`): запрос забирается после
    /// каждой команды, исполнившей код страницы, и идёт путём `Page.navigate`. Цепочка (скрипт нового документа
    /// снова уходит по адресу) ограничена: `location.reload()` в `load` в Chrome бесконечен, здесь — `CLIENT_CHAIN` шагов.
    /// Просьбы о других окнах считаются отдельно (`CLIENT_WINDOWS`).
    fn follow_navigation(&self, target: &str) {
        let (mut own, mut windows) = (0, 0);
        while own < CLIENT_CHAIN && windows < CLIENT_WINDOWS {
            let Ok((nav, downloads)) = self.call(target, EVAL_WAIT, op::TakeNavigation {}) else { return };
            // До перехода: он сменит документ.
            for d in downloads {
                self.start_download(target, d);
            }
            let Some(req) = nav else { return };
            if req.disposition == NavigationDisposition::CurrentTab {
                own += 1;
            } else {
                windows += 1;
            }
            if !self.client_navigation(target, req) {
                return;
            }
        }
    }

    /// Исполняет один запрос страницы; `true` — брать следующий: документ вкладки заменён или просьба была о другом окне.
    fn client_navigation(&self, target: &str, req: RequestedNavigation) -> bool {
        if req.is_blocked_popup() {
            eprintln!("untra: popup {} blocked: no user activation", untra_url::without_userinfo(req.url.as_str()));
            return true;
        }
        let url = req.url.to_string();
        self.emit(
            target,
            "Page.frameRequestedNavigation",
            json!({"frameId": target, "reason": req.reason.cdp_name(), "url": url, "disposition": req.disposition.cdp_name()}),
        );
        if req.disposition != NavigationDisposition::CurrentTab {
            self.open_popup(target, &url, &req);
            return true;
        }
        self.replace_document(target, req)
    }

    /// Переход самой вкладки запросом `req`, без `Page.frameRequestedNavigation`; итог — как у [`Self::client_navigation`].
    fn replace_document(&self, target: &str, req: RequestedNavigation) -> bool {
        let url = req.url.to_string();
        let reload = req.kind == NavigationKind::Reload;
        let replace = reload || req.kind == NavigationKind::Replace;
        let current = self.lock().pages.get(target).map(|e| e.current);
        let mut req = req;
        if reload && req.post.is_none() {
            // `location.reload()` документа, пришедшего `POST`: тело записи повторяется (`navigation_controller_impl.cc:1021`).
            let entry = self.lock().pages.get(target).and_then(|e| e.history.get(e.current).cloned());
            if let Some(post) = entry.and_then(|h| h.post) {
                req.post = Some(post.post);
            }
        }
        let nav = client_nav(req);
        match self.load_document_as(target, &url, current.filter(|_| replace), Some(nav)) {
            Ok((_, after)) => {
                for (m, p) in after {
                    self.emit(target, &m, p);
                }
                self.adopt_net_of(target);
                true
            }
            Err(_) => false,
        }
    }

    /// Новая цель; `by_client` — её создал клиент, а не страница (окно `--show` переходит к ней).
    fn open_page(&self, url: &str, browser_context_id: Option<&str>, by_client: bool) -> Result<TargetInfo, String> {
        // Как `TargetHandler::CreateTarget` Chrome: неизвестный контекст — ошибка, не молчаливый умолчательный.
        let context = browser_context_id.filter(|c| *c != default_context_id()).map(str::to_string);
        if let Some(ctx) = &context
            && !self.lock().contexts.contains_key(ctx)
        {
            return Err(format!("Failed to find browser context with id {ctx}"));
        }
        let (wake_tx, wake_rx) = sync_channel(1);
        let (net_tx, net_rx) = sync_channel(1);
        let shown = self.show.get().map(crate::show::Hub::register);
        if let Some(t) = shown.as_ref().filter(|_| by_client) {
            t.touch();
        }
        let (host, cache, link) = self.spawn(context.as_deref(), wake_tx, net_tx, shown.as_ref().map(crate::show::Tab::sight))?;
        // Рассылка новой цели ждёт конца создания (навигации по адресу).
        let gate = Arc::new(Gate::new(link.clone()));
        let g = gate.enter();
        let id = {
            let mut s = self.lock();
            s.next += 1;
            let (seq, id) = (s.next, untra_cdp::random_target_id()?);
            let me = self.me.clone();
            let t = id.clone();
            cache.fetch.bind(&id, Box::new(move || me.upgrade().and_then(|b| b.fetch_net_ids(&t))));
            s.pages.insert(id.clone(), Entry { shown, seq, host, url: "about:blank".into(), frames: BTreeMap::new(), title: String::new(), uncommitted: !by_client, opening: None, waiting: BTreeSet::new(), loaders: 0, issued: 0, left: 0, left_requested: false, unrequested: Some("about:blank".into()), history: vec![HistEntry { id: 1, url: "about:blank".into(), ..HistEntry::default() }], current: 0, entry_ids: 1, doc_start: 0, dom: (vec!["about:blank".into()], 0), page_enabled: false, net: NetCursor::default(), watch: None, staged: None, net_quiet: false, navigating: false, net_order: Arc::new(Mutex::new(())), link: link.clone(), turns: Arc::default(), enabled: BTreeMap::new(), buttons: 0, touched: Default::default(), nav_initiator: None, nav_post: None, opener: None, context, cache, gate: gate.clone(), loading: false, owed: VecDeque::new(), owed_session: String::new(), owed_loss: 0, life: Vec::new(), name_retry: None, name_probe: None, interrupted: Arc::default(), starting: Vec::new(), running: None, interrupted_now: false, name_note: None });
            let _ = link.target.set(id.clone());
            id
        };
        self.misc_page_created(&id);
        self.spawn_flusher(id.clone(), wake_rx, net_rx);
        if url != "about:blank" {
            let r = self.navigate(&id, url).map_err(|e| e.message)?;
            if let Some(err) = r.get("errorText").and_then(Value::as_str) {
                // Цель уже видна в `targets()`: к ней могли присоединиться.
                self.discard(&id);
                return Err(err.to_string());
            }
        }
        drop(g);
        let s = self.lock();
        let e = s.pages.get(&id).ok_or("No target with given id found")?;
        Ok(e.info(&id))
    }

    /// Закрывает цель сам бэкенд, без команды клиента.
    fn discard(&self, id: &str) {
        let info = self.lock().pages.get(id).map(|e| e.info(id));
        if self.close_page(id)
            && let (Some(h), Some(info)) = (self.hub.get(), info)
        {
            h.close_target(info);
        }
    }

    /// `target=_blank`, `window.open`: новая цель-вкладка с адресом и `openerId`. Долг: `window.opener` в странице
    /// новой цели не выставляется (у `Page` нет окна-открывателя).
    fn open_popup(&self, target: &str, url: &str, req: &RequestedNavigation) {
        let Some(id) = self.new_window(target, url, req) else { return };
        // Пустому окну ждать нечего: оно готово до ответа открывателю. Задержка DevTools держит запрос, а его у `about:` нет
        // (`RequestThrottle`, `target_handler.cc`).
        if !url.starts_with("about:") {
            return;
        }
        let Some(gate) = self.lock().pages.get(&id).map(|e| e.gate.clone()) else { return };
        let _g = gate.enter();
        // Отдельной строкой: в условии `if let` замок состояния жил бы до конца загрузки, а она берёт его сама.
        let opening = self.lock().pages.get_mut(&id).and_then(|e| e.opening.take());
        if let Some(o) = opening {
            self.start_window(&id, o);
        }
    }

    /// Окно создано и объявлено, его первый документ ещё не грузится: этим займётся рассылка цели ([`Self::load_window`]),
    /// как только о нём узнают все соединения и его отпустят сессии, поставившие его на паузу. Вызвавший не ждёт.
    fn new_window(&self, target: &str, url: &str, req: &RequestedNavigation) -> Option<String> {
        let ctx = self.lock().pages.get(target).and_then(|e| e.context.clone());
        let id = self.open_page("about:blank", ctx.as_deref(), false).ok()?.id;
        let (info, announced) = {
            let mut s = self.lock();
            let e = s.pages.get_mut(&id)?;
            let announced = Arc::new(Announced(e.link.clone()));
            e.opener = Some((target.to_string(), req.opener));
            // Инициатор — открывший документ (`Referer`, `Sec-Fetch-Site`), активация — жест страницы.
            e.opening = Some(Opening { url: url.into(), nav: client_nav(req.clone()), announced: Arc::downgrade(&announced) });
            (e.info(&id), announced)
        };
        if let Some(h) = self.hub.get() {
            h.announce(info, announced);
        }
        Some(id)
    }

    /// Первая загрузка окна, открытого страницей, если она ещё впереди и окно отпущено ([`Entry::window_free`]; замок
    /// цели — у вызвавшего). `false` — окна больше нет.
    fn load_window(&self, target: &str) -> bool {
        let Some(o) = self.lock().pages.get_mut(target).filter(|e| e.window_free()).and_then(|e| e.opening.take()) else { return true };
        self.start_window(target, o)
    }

    /// `false` — вместо документа пришёл файл: такое окно браузер закрывает сам.
    fn start_window(&self, target: &str, o: Opening) -> bool {
        if let Ok((reply, after)) = self.load_document_as(target, &o.url, None, Some(o.nav)) {
            for (m, p) in after {
                self.emit(target, &m, p);
            }
            if reply["isDownload"] == true {
                self.discard(target);
                return false;
            }
        }
        self.adopt_net_of(target);
        true
    }

    /// Сессия больше не держит цель на паузе.
    fn release_window(&self, session: &str, target: &str) {
        let mut s = self.lock();
        let Some(e) = s.pages.get_mut(target) else { return };
        if e.waiting.remove(session) && e.waiting.is_empty() {
            e.link.wake();
        }
    }

    fn context_event(target: &str, c: &Ctx) -> Value {
        json!({"context": {"id": c.id, "origin": c.origin, "name": c.world.as_deref().unwrap_or(""), "uniqueId": format!("{target}-{}", c.id),
            "auxData": {"isDefault": c.world.is_none(), "type": if c.world.is_none() { "default" } else { "isolated" }, "frameId": Self::frame_name(target, c.frame)}}})
    }

    /// События кадров и контекстов; `current` — страница не заменена: её кадры ещё можно спросить.
    fn context_events(&self, target: &str, evs: Vec<CtxEv>, current: bool) -> Vec<(String, Value)> {
        let mut out = Vec::with_capacity(evs.len());
        // Кадр, добавленный без фиксации документа позже в этой пачке, объявляет начальный документ сам (`blank_commit`).
        let blank: Vec<bool> = (0..evs.len())
            .map(|i| current && matches!(&evs[i], CtxEv::Frame(FrameEv::Attached { frame, .. }) if !evs[i + 1..].iter().any(|e| matches!(e, CtxEv::Frame(FrameEv::Navigated(f)) if f.id == *frame))))
            .collect();
        for (i, e) in evs.into_iter().enumerate() {
            match e {
                CtxEv::Created(c) => out.push(("Runtime.executionContextCreated".to_string(), Self::context_event(target, &c))),
                CtxEv::Destroyed(id) => out.push((
                    "Runtime.executionContextDestroyed".to_string(),
                    json!({"executionContextId": id, "executionContextUniqueId": format!("{target}-{id}")}),
                )),
                CtxEv::Frame(f) => {
                    if let Some(e) = self.lock().pages.get_mut(target).filter(|_| current) {
                        e.track_frame(&f);
                    }
                    let mut init = None;
                    match &f {
                        FrameEv::Attached { frame, .. } => init = Some(self.frame_init(target, *frame, 0)),
                        FrameEv::Navigated(f) => {
                            self.forget_life(target, f.id);
                            out.push(self.frame_init(target, f.id, f.document));
                        }
                        FrameEv::Detached(f) => self.forget_life(target, *f),
                        FrameEv::StartedLoading(_) => {}
                    }
                    let attached = if let (true, FrameEv::Attached { frame, .. }) = (blank[i], &f) { Some(*frame) } else { None };
                    out.push(Self::frame_event(target, f));
                    out.extend(init);
                    out.extend(attached.and_then(|frame| self.blank_commit(target, frame)));
                }
            }
        }
        out
    }

    /// Команда странице с ожиданием результата не дольше `wait`: на её потоке или кадром движку
    /// (исполнение одно — `pageop`).
    fn call<C: op::Call>(&self, target: &str, wait: Duration, c: C) -> Result<C::Out, CdpError> {
        match self.host(target)? {
            Host::Thread(tx) => {
                let (rtx, rrx) = channel();
                tx.send(Job::Run(Box::new(move |p| {
                    let _ = rtx.send(c.exec(p));
                })))
                .map_err(|_| CdpError::server("target closed"))?;
                rrx.recv_timeout(wait).map_err(wait_error)
            }
            #[cfg(unix)]
            Host::Engine(e, page) => {
                let b = e.page_call(C::KIND, &c.put(Enc::new().u32(page)).done(), wait).map_err(engine_error)?;
                let mut d = Dec::new(&b);
                let out = <C::Out as Wire>::get(&mut d).and_then(|v| d.end().map(|()| v));
                out.map_err(CdpError::server)
            }
        }
    }

    /// Как [`Self::call`], но без ожидания: команда встаёт в очередь страницы, итог не нужен.
    fn post<C: op::Call>(&self, target: &str, c: C) {
        match self.host(target) {
            Ok(Host::Thread(tx)) => {
                let _ = tx.send(Job::Run(Box::new(move |p| {
                    c.exec(p);
                })));
            }
            #[cfg(unix)]
            Ok(Host::Engine(e, page)) => e.page_post(C::KIND, &c.put(Enc::new().u32(page)).done()),
            Err(_) => {}
        }
    }

    /// Навигация с немедленной публикацией всех событий (создание цели с адресом).
    fn navigate(&self, target: &str, url: &str) -> Result<Value, CdpError> {
        let (result, after) = self.navigate_split(target, url)?;
        for (m, p) in after {
            self.emit(target, &m, p);
        }
        self.adopt_net_of(target);
        Ok(self.follow_name(target).unwrap_or(result))
    }

    /// Навигация `url` вкладки кончилась ошибкой `failed`. Причина — только имя в сертификате и соседнее имя `www`
    /// отвечает (ждёт пробу): переход туда ставится рассылке цели, возвращается объявление его начала — для `after` этой
    /// навигации. Проба прервана ([`Self::cancel_name`]) — перехода нет, навигация отменена. `None` — обычная неудача.
    fn retry_name(&self, target: &str, url: &str, failed: &str) -> Option<Vec<(String, Value)>> {
        let from = untra_page::Url::parse(url).ok()?;
        let net = self.jar_of(target).ok()?;
        let cancel = Stop::default();
        let refused = {
            let mut s = self.lock();
            let e = s.pages.get_mut(target)?;
            let m = e.link.names.take(&from, failed)?;
            if e.interrupted_now || Arc::strong_count(&e.interrupted) > 1 {
                return None;
            }
            e.name_probe = Some(cancel.clone());
            m
        };
        let hop = net.name_hop(refused, cancel);
        let mut s = self.lock();
        let e = s.pages.get_mut(target)?;
        if e.name_probe.take().is_none() {
            let stopped = std::mem::take(&mut e.loading);
            return Some(stopped.then(|| ("Page.frameStoppedLoading".to_string(), json!({"frameId": target}))).into_iter().collect());
        }
        let r = hop?;
        let (from, to) = (r.from.host_str()?, r.to.host_str()?);
        let note = LogRec {
            source: "other".into(),
            level: "info".into(),
            text: format!("Redirecting navigation {from} -> {to} because the server presented a certificate valid for {to} but not for {from}."),
            time: SystemTime::now(),
            url: Some(r.to.to_string()),
            request: None,
        };
        let loader_id = id32(e.issued + 1);
        let url = r.to.to_string();
        let start = json!({"frameId": target, "loaderId": loader_id, "url": url, "navigationType": "differentDocument"});
        e.name_retry = Some(NameRetry { url, note });
        e.link.wake();
        Some(vec![("Page.frameStartedNavigating".to_string(), start), ("Page.frameStartedLoading".to_string(), json!({"frameId": target}))])
    }

    /// Начинает объявленный переход на соседнее имя (под замком цели, после публикации его объявления); итог — как у
    /// `Page.navigate`. Навигация как из адресной строки: `GET` без реферера, запись истории своя.
    fn follow_name(&self, target: &str) -> Option<Value> {
        let NameRetry { url, note } = self.lock().pages.get_mut(target)?.name_retry.take()?;
        let nav = ClientNav { initiator: json!({"type": "other"}), gesture: false, activation: true, reload: false, request: None, link: false, cache: untra_page::CacheMode::Default, announced: true };
        let (result, mut after) = match self.load_document_as(target, &url, None, Some(nav)) {
            Ok(r) => r,
            // Страница не ответила или погибла: вернуть ошибку некому, загрузка кончается как неудачная.
            Err(e) => {
                let loader_id = id32(self.lock().pages.get(target)?.loaders);
                let text = cdpmisc::navigation_error_text(&url, &e.message);
                self.fail_document(target, &loader_id, &url, &text, None);
                self.stop_loading(target);
                (json!({"frameId": target, "loaderId": loader_id, "errorText": text}), Vec::new())
            }
        };
        if result.get("errorText").is_none() {
            // Сообщение ложится в консоль зафиксированного документа — сразу за созданием его контекста.
            let at = ["Runtime.executionContextCreated", "Page.frameNavigated"].iter().find_map(|m| after.iter().position(|(n, _)| n == m));
            after.insert(at.map_or(after.len(), |i| i + 1), crate::cdpruntime::log_entry_event(&note, "", true));
            if let Some(e) = self.lock().pages.get_mut(target) {
                e.name_note = Some(note);
            }
        }
        for (m, p) in after {
            self.emit(target, &m, p);
        }
        self.adopt_net_of(target);
        Some(result)
    }

    /// Ответ на `Page.navigate` — по ответу документа; события фиксации и загрузки («init», `frameNavigated`,
    /// контексты, «commit», `DOMContentLoaded`, `load`, `frameStoppedLoading`) возвращаются отдельно — их шлют после
    /// ответа, как Chrome.
    fn navigate_split(&self, target: &str, url: &str) -> Result<(Value, Vec<(String, Value)>), CdpError> {
        self.load_document(target, url, None)
    }

    /// Загрузка документа; `traverse` — номер записи истории (`Page.navigateToHistoryEntry`): запись не добавляется,
    /// текущей становится она.
    fn load_document(&self, target: &str, url: &str, traverse: Option<usize>) -> Result<(Value, Vec<(String, Value)>), CdpError> {
        self.load_document_as(target, url, traverse, None)
    }

    /// `load_document`; `client` — навигация, начатая страницей (инициатор запроса, `reload`).
    fn load_document_as(&self, target: &str, url: &str, traverse: Option<usize>, client: Option<ClientNav>) -> Result<(Value, Vec<(String, Value)>), CdpError> {
        // В событиях — разобранный адрес (`GURL`): `About:blank` и ` about:blank` — тот же `about:blank` (съёмка 157).
        let parsed = untra_page::Url::parse(url).ok();
        let url = parsed.as_ref().map_or(url, untra_page::Url::as_str);
        // Неразосланные события прежнего документа — с его `loaderId`, до событий навигации.
        self.flush_page(target);
        let (prior, before);
        let loader_id = {
            // Журнал прежнего документа уходит до нового `loaderId`: начатая рассылка сети дописывает его прежним.
            let order = self.net_order(target).ok_or_else(gone)?;
            let _o = order.lock().unwrap_or_else(|e| e.into_inner());
            let mut s = self.lock();
            let e = s.pages.get_mut(target).ok_or_else(gone)?;
            (e.staged, e.opening) = (None, None);
            e.navigating = true;
            prior = PriorDocument {
                loaders: e.loaders,
                watch: e.watch.take(),
                net: e.net.clone(),
                name_note: e.name_note.take(),
                nav_initiator: e.nav_initiator.take(),
                nav_post: e.nav_post.take(),
                unrequested: e.unrequested.take(),
            };
            (e.left, e.left_requested) = (e.loaders, prior.unrequested.is_none());
            e.unrequested = url.starts_with("about:").then(|| url.to_string());
            e.link.names.begin();
            before = e.link.names.2.last();
            // Остановка или новая навигация, пришедшая, пока эта ждала очереди к странице, её уже прервала.
            e.interrupted_now = e.running.take().is_some_and(|n| n.load(SeqCst) || !Arc::ptr_eq(&n, &e.interrupted));
            // Объявленный переход отменён этой навигацией: его `loaderId` занят.
            if e.name_retry.take().is_some() {
                e.issue();
            }
            e.issue();
            e.nav_initiator = client.as_ref().map(|c| (c.initiator.clone(), c.gesture));
            e.nav_post = client.as_ref().and_then(|c| c.request.as_ref()).and_then(|r| r.post.as_ref()).map(|p| p.body.clone());
            id32(e.loaders)
        };
        let kind = match (&client, traverse) {
            (Some(c), _) if c.reload => "reload",
            (None, Some(_)) => "historyDifferentDocument",
            _ => "differentDocument",
        };
        if !client.as_ref().is_some_and(|c| c.announced) {
            self.emit(target, "Page.frameStartedNavigating", json!({"frameId": target, "loaderId": loader_id, "url": url, "navigationType": kind}));
        }
        if self.set_loading(target, true) {
            self.emit(target, "Page.frameStartedLoading", json!({"frameId": target}));
        }
        // `Page.navigate` (TYPED) и `Page.reload` не web-triggerable: активация запроса всегда. Переход по истории —
        // по основному типу записи (`navigation_controller_impl.cc:2402`; квалификатор FORWARD_BACK снимается), у записи
        // от ссылки или формы `has_user_gesture` ложно: без активации; запись от `POST` в сеть не идёт (ниже).
        let entry = traverse.and_then(|i| self.lock().pages.get(target).and_then(|e| e.history.get(i).cloned()));
        // Переход по истории к записи от `POST`: только из кэша (`LOAD_ONLY_FROM_CACHE`, `navigation_request.cc:333-337`),
        // запрос в сеть не уходит. Сеть не кэширует `POST`, записи нет — `ERR_CACHE_MISS`. Долг: в `Page::load_request`
        // нет режима «только из кэша» (`page::CacheMode`), поэтому кэш не опрашивается.
        if client.is_none() && entry.as_ref().is_some_and(|h| h.post.is_some()) {
            // Загрузки не было: прежний документ остаётся со своим журналом.
            if let Some(e) = self.lock().pages.get_mut(target) {
                e.keep(prior);
            }
            self.stop_loading(target);
            return Ok((json!({"frameId": target, "loaderId": loader_id, "errorText": "net::ERR_CACHE_MISS"}), Vec::new()));
        }
        let (activation, cache, request) = match &client {
            Some(c) => (c.activation, c.cache, c.request.clone()),
            None => (entry.as_ref().is_none_or(|h| !h.link), untra_page::CacheMode::Default, None),
        };
        let sent = request.as_ref().and_then(|r| {
            let post = r.post.clone()?;
            Some(SentPost { post, initiator_url: r.initiator_url.to_string(), initiator_origin: r.initiator_origin.clone() })
        });
        let link = client.as_ref().is_some_and(|c| c.link);
        let reloading = client.as_ref().is_some_and(|c| c.reload);
        let r = match request {
            Some(nav) => self.call(target, NAVIGATE_WAIT, op::NavigateRequest { nav, settle: SETTLE })?,
            None => self.call(target, NAVIGATE_WAIT, op::NavigateCdp { url: url.to_string(), settle: SETTLE, activation, cache })?,
        };
        let stays = r.as_ref().is_err_and(|e| e.starts_with(crate::gate::STAYS));
        if !stays {
            self.flush_turns(target, false);
            if let Some(link) = self.lock().pages.get(target).map(|e| e.link.clone()) {
                link.names.2.committed(&loader_id, before);
            }
        }
        let (nav, committed, events, statuses) = match r {
            Ok(n) => n,
            Err(e) => {
                // Загрузка (`Content-Disposition: attachment`): навигация прервана, как у Chrome, — `net::ERR_ABORTED` и
                // `Page.downloadWillBegin` (по нему Playwright сообщает «Download is starting»). Имя файла — из Content-Disposition
                // (его запоминает загрузчик), без него — сегмент пути. Долг page: типизированная ошибка вместо текста.
                // Ответ 204 или 205 — отказ и без загрузки; с `attachment` — загрузка с пустым телом (съёмка 157).
                let empty = crate::netloader::is_no_document(&e);
                let attachment = e.contains("Content-Disposition: attachment");
                let found = (attachment || empty).then(|| self.take_download(target, url)).flatten();
                let attachment = attachment || found.as_ref().is_some_and(|d| d.disposition.is_some());
                // `IsFailedDownload` (`navigation_request.cc:1002`): неуспешный статус — не загрузка, а ошибка ответа.
                let failed = found.as_ref().is_some_and(|d| !(200..300).contains(&d.status));
                let download = attachment && !failed;
                let text = if download {
                    let from = found.as_ref().map_or(url, |d| d.url.as_str());
                    let name = crate::netloader::suggested_filename(found.as_ref().and_then(|d| d.disposition.as_deref()), from);
                    // `base::Uuid::GenerateRandomV4`: guid видит только клиент CDP.
                    let guid = untra_cdp::random_browser_id().map_err(CdpError::server)?;
                    let params = json!({"frameId": target, "guid": guid, "url": from, "suggestedFilename": name});
                    self.emit_download(target, "downloadWillBegin", params, None);
                    self.save_download(target, &guid, found.as_ref().and_then(|d| d.body.as_deref()), &name);
                    "net::ERR_ABORTED".to_string()
                } else if failed {
                    "net::ERR_INVALID_RESPONSE".to_string()
                } else {
                    cdpmisc::navigation_error_text(url, &e)
                };
                // Отказ запроса документа: `requestWillBeSent` и `loadingFailed` с тем же `errorText`.
                self.fail_document(target, &loader_id, url, &text, found.as_ref());
                // Имя сертификата: проба соседнего имени — до ответа, переход — после него; вкладка продолжает грузиться.
                if let Some(after) = self.retry_name(target, url, &text) {
                    return Ok((json!({"frameId": target, "loaderId": loader_id, "errorText": "net::ERR_ABORTED", "isDownload": false}), after));
                }
                let mut after = Vec::new();
                if stays {
                    // Документ, адрес и история прежние; загрузка вкладки кончается после ответа (съёмка 157).
                    if let Some(e) = self.lock().pages.get_mut(target) {
                        e.keep(prior);
                    }
                    self.flush_turns(target, false);
                    if self.set_loading(target, false) {
                        after.push(("Page.frameStoppedLoading".to_string(), json!({"frameId": target})));
                    }
                } else {
                    // Документа нет, вкладку занимает пустой, без запроса.
                    if let Some(e) = self.lock().pages.get_mut(target) {
                        e.unrequested = Some(url.to_string());
                        e.frames.clear();
                    }
                    self.stop_loading(target);
                }
                // Как `PageHandler::DispatchNavigateCallback` Chrome 157 (page_handler.cc:924-950): у загрузки
                // `errorText` = `net::ERR_ABORTED` (код ошибки навигации) вместе с `isDownload: true`.
                if download {
                    return Ok((json!({"frameId": target, "loaderId": loader_id, "errorText": text, "isDownload": true}), after));
                }
                return Ok((json!({"frameId": target, "loaderId": loader_id, "errorText": text, "isDownload": false}), after));
            }
        };
        let (changed, info) = {
            let mut s = self.lock();
            let e = s.pages.get_mut(target).ok_or_else(gone)?;
            (e.url, e.uncommitted) = (nav.url.clone(), false);
            e.frames = committed.frames.iter().map(|f| (f.id, (f.parent, f.url.clone()))).collect();
            e.title = nav.title.clone();
            // Запись хранит метод фиксации, а не запроса: `POST`, переведённый редиректом в `GET`, даёт запись `GET`
            // без тела (`navigation_request.cc:4029`, `navigation_controller_impl.cc:2489`, `:4954`). Метод
            // считается по статусам редиректов цепочки (`Page::redirect_statuses`), не по смене адреса.
            let entry_url = crate::fullpage::history_url(&nav.url).to_string();
            // Заголовок цели при фиксации: перезагрузка и переход по истории оставляют заголовок записи, у новой записи своего
            // ещё нет — его заменяет адрес (`NavigationEntryImpl::GetTitleForDisplay`).
            let kept = traverse.filter(|_| reloading || client.is_none()).and_then(|i| e.history.get(i)).map(|h| h.title.clone()).filter(|t| !t.is_empty());
            let title = kept.unwrap_or_else(|| cdptitle::display_title(&nav.url));
            let post_meta = sent.filter(|_| method_after(&statuses) == "POST");
            match traverse {
                // Перезагрузка и переход по истории: запись остаётся, у неё новые адрес, заголовок и метод фиксации.
                Some(i) if i < e.history.len() && (reloading || client.is_none()) => {
                    e.current = i;
                    e.history[i].url = entry_url;
                    e.history[i].title = nav.title.clone();
                    e.history[i].post = post_meta;
                }
                // Замена (`location.replace`, навигация до `load`): новая запись целиком — адрес, тип перехода, жест, метод.
                Some(i) if i < e.history.len() => {
                    e.current = i;
                    e.entry_ids += 1;
                    e.history[i] = HistEntry { id: e.entry_ids, url: entry_url, title: nav.title.clone(), link, post: post_meta };
                }
                _ => e.record(&entry_url, &nav.title, link, post_meta),
            }
            e.doc_start = e.current;
            e.dom = (vec![nav.url.clone()], 0);
            // Сообщённое о журнале навигации до её возврата (`Fetch`, [`Self::fetch_net_ids`]) не повторяется.
            e.net.adopt(&loader_id);
            // Журнал нового документа (создан загрузкой на потоке страницы до её возврата) — пока только команде.
            e.staged = e.link.fresh.lock().unwrap_or_else(|e| e.into_inner()).take();
            untra_cdp::TargetInfo { title, ..e.info(target) }.changed()
        };
        // Запрос и ответ документа — до ответа и до `frameNavigated`: Playwright сопоставляет фиксацию с запросом по
        // `loaderId`. Ответ на `Page.navigate` Chrome шлёт, когда браузер передаёт навигацию на фиксацию
        // (`FrameTreeNode::TransferNavigationRequestOwnership` → `PageHandler::NavigationReset`); всё, что шлёт
        // рендерер, — после него: «init» (`DocumentLoader::StartLoading`), `frameNavigated` (`WillCommitLoad`),
        // контексты, подресурсы, «commit», затем `DOMContentLoaded` и `load`. Поэтому они — в `after`.
        let _ = self.net_flush(target, true, None);
        let mut after = vec![(
            "Page.lifecycleEvent".to_string(),
            json!({"frameId": target, "loaderId": loader_id, "name": "init", "timestamp": self.ts(committed.at)}),
        )];
        let frame = Self::main_frame_json(target, &loader_id, &nav.url);
        after.push(("Page.frameNavigated".to_string(), json!({"frame": frame, "type": "Navigation"})));
        after.push((changed, info));
        after.extend(self.document_frames(target, &committed));
        let net = {
            let order = self.net_order(target).ok_or_else(gone)?;
            let _o = order.lock().unwrap_or_else(|e| e.into_inner());
            self.net_timed(target, false, None).unwrap_or_default()
        };
        let ts = self.now();
        // Новый документ вкладки: отметки прежних документов кадров больше не повторяются.
        if let Some(e) = self.lock().pages.get_mut(target) {
            e.life = vec![(untra_page::FrameId::MAIN.get(), 0, "commit", ts)];
        }
        // «commit» живьём не шлётся — только повтором при включении (`inspector_page_agent.cc:601`).
        // `DOMContentLoaded` и `load` — из журнала страницы («init» документа шлёт этот код); не случившиеся
        // за время ответа уходят фоновой рассылкой, когда случатся (`background_flush`).
        after.extend(cdpnet::interleave(net, self.lifecycle_messages(target, (&loader_id, &nav.url), events, true)));
        Ok((json!({"frameId": target, "loaderId": loader_id, "isDownload": false}), after))
    }

    fn resized(&self, target: &str, r: &mut PageReply) {
        if self.lock().pages.get(target).is_some_and(|e| e.page_enabled) {
            r.events.push(("Page.frameResized".into(), json!({})));
        }
    }

    fn emulate(&self, target: &str, op: EmuOp) -> Result<(), CdpError> {
        self.call(target, EVAL_WAIT, op::Emulate { op })?.map_err(CdpError::invalid_params)
    }

    /// `later` — не ждать промис: `None` в итоге — ответ придёт с шиной ([`TargetEvent::Reply`]).
    fn evaluate(&self, target: &str, p: &Value, later: Option<op::LaterTo>) -> Result<Option<Value>, CdpError> {
        let expr = p.get("expression").and_then(Value::as_str).ok_or_else(|| CdpError::invalid_params("expression: string value expected"))?.to_string();
        let ctx = p.get("contextId").and_then(Value::as_u64);
        let opts = remote_options(p);
        let r = match (later, generate_preview(p)) {
            (Some(to), _) => self.call(target, EVAL_WAIT, op::EvaluateLater { context: ctx, expression: expr, opts, to })?,
            (None, true) => known(self.call(target, EVAL_WAIT, op::EvaluatePreview { context: ctx, expression: expr, opts })?),
            (None, false) => known(self.call(target, EVAL_WAIT, op::EvaluateRemote { context: ctx, expression: expr, opts })?),
        };
        self.script_reply(target, r)
    }

    /// Рассылка после команды, исполнившей код страницы, и ответ, если он уже есть.
    fn script_reply(&self, target: &str, (r, ctx): op::LaterEvaluation) -> Result<Option<Value>, CdpError> {
        self.after_script(target);
        r.map(|r| self.remote_reply((r, ctx))).transpose()
    }

    /// `Runtime.awaitPromise`: ожидание промиса `promiseObjectId` — всегда отложенным ответом.
    fn await_promise(&self, target: &str, p: &Value, to: op::LaterTo) -> Result<Option<Value>, CdpError> {
        let promise = parse_object_id(p.get("promiseObjectId").ok_or_else(|| de_error("promiseObjectId", "string value expected"))?)?;
        let opts = RemoteOptions { await_promise: true, ..remote_options(p) };
        let r = self.call(target, EVAL_WAIT, op::AwaitLater { promise, opts, to })?;
        self.script_reply(target, r)
    }

    /// Команда `Runtime`, ждущая промис (`awaitPromise`), с ответом по его завершении: вкладка тем временем шлёт события
    /// и исполняет другие команды, предела ожидания нет (`EvaluateCallback` V8). `None` — другая команда.
    fn later_command(&self, session: &str, target: &str, method: &str, p: &Value, token: u64) -> Option<Result<PageReply, CdpError>> {
        let to = op::LaterTo { token, session: session.to_string(), preview: generate_preview(p) };
        let r = match method {
            "Runtime.evaluate" if remote_options(p).await_promise => self.evaluate(target, p, Some(to)),
            "Runtime.callFunctionOn" if remote_options(p).await_promise => self.call_function(target, p, Some(to)),
            "Runtime.awaitPromise" => self.await_promise(target, p, to),
            _ => return None,
        };
        Some(r.map(|v| PageReply { later: v.is_none(), result: v.unwrap_or_default(), ..Default::default() }))
    }

    /// `Runtime.callFunctionOn`: `this` — `objectId` или глобальный объект контекста, аргументы — значения и `objectId`.
    fn call_function(&self, target: &str, p: &Value, later: Option<op::LaterTo>) -> Result<Option<Value>, CdpError> {
        let f = p.get("functionDeclaration").and_then(Value::as_str).ok_or_else(|| CdpError::invalid_params("functionDeclaration: string value expected"))?.to_string();
        let this = match p.get("objectId") {
            Some(id) => Some(parse_object_id(id)?),
            None => None,
        };
        let mut args = Vec::new();
        for a in p.get("arguments").and_then(Value::as_array).into_iter().flatten() {
            args.push(match (a.get("objectId"), a.get("value"), a.get("unserializableValue").and_then(Value::as_str)) {
                (Some(id), _, _) => CallArg::Handle(parse_object_id(id)?.1),
                (None, Some(v), _) => CallArg::Json(v.to_string()),
                (None, None, Some(u)) => CallArg::Unserializable(u.to_string()),
                _ => CallArg::Undefined,
            });
        }
        let ctx = p.get("executionContextId").and_then(Value::as_u64);
        let opts = remote_options(p);
        let r = match (later, generate_preview(p)) {
            (Some(to), _) => self.call(target, EVAL_WAIT, op::CallLater { context: ctx, this, function: f, args, opts, to })?,
            (None, true) => known(self.call(target, EVAL_WAIT, op::CallPreview { context: ctx, this, function: f, args, opts })?),
            (None, false) => known(self.call(target, EVAL_WAIT, op::CallRemote { context: ctx, this, function: f, args, opts })?),
        };
        self.script_reply(target, r)
    }
}

fn known((r, ctx): op::Evaluation) -> op::LaterEvaluation {
    (Some(r), ctx)
}

/// Модификаторы CDP (Alt=1, Ctrl=2, Meta=4, Shift=8) → биты `untra_page::MOD_*`.
fn dom_modifiers(cdp: u64) -> u16 {
    [(1, untra_page::MOD_ALT), (2, untra_page::MOD_CTRL), (4, untra_page::MOD_META), (8, untra_page::MOD_SHIFT)]
        .into_iter()
        .filter(|(bit, _)| cdp & bit != 0)
        .fold(0, |m, (_, d)| m | d)
}

fn quad_json(q: &[f64; 8]) -> Value {
    json!(q)
}

impl CdpBackend {
    /// `backendNodeId` узла из параметров: `objectId` (дескриптор — только чтение узла) или `backendNodeId`/`nodeId`.
    fn node_backend(&self, target: &str, p: &Value) -> Result<u32, CdpError> {
        if let Some(id) = p.get("objectId") {
            let (ctx, handle) = parse_object_id(id)?;
            return self.call(target, EVAL_WAIT, op::BackendNodeId { context: ctx, handle })?.map_err(CdpError::server);
        }
        let backend = p
            .get("backendNodeId")
            .or_else(|| p.get("nodeId"))
            .and_then(Value::as_u64)
            .ok_or_else(|| CdpError::invalid_params("Either nodeId, backendNodeId or objectId must be specified"))?;
        Ok(u32::try_from(backend).unwrap_or(0))
    }

    /// CDP `frameId` кадра страницы: главный — id цели, прочие — по номеру кадра.
    fn frame_name(target: &str, f: u64) -> String {
        if f == untra_page::FrameId::MAIN.get() { target.to_string() } else { format!("{target}.{f}") }
    }

    /// `DOM.describeNode`: нативно (`Page::describe_backend_node`). `depth`/`pierce` не поддержаны: потомки не возвращаются.
    fn describe_node(&self, target: &str, p: &Value) -> Result<Value, CdpError> {
        let backend = self.node_backend(target, p)?;
        let d = self.call(target, EVAL_WAIT, op::DescribeNode { backend })?.map_err(CdpError::server)?;
        let doc_url = &d.document_url;
        let mut node = json!({"nodeId": 0, "backendNodeId": backend, "nodeType": d.node_type, "nodeName": d.node_name,
            "localName": d.local_name, "nodeValue": d.node_value});
        let n = node.as_object_mut().ok_or_else(gone)?;
        // DOM.pdl: documentURL и baseURL есть только у узла-документа; baseURL без учёта `<base>` (долг в SPEC).
        if d.node_type == 9 {
            n.insert("documentURL".into(), json!(doc_url));
            n.insert("baseURL".into(), json!(doc_url));
        }
        if d.child_node_count > 0 {
            n.insert("childNodeCount".into(), json!(d.child_node_count));
        }
        if !d.attributes.is_empty() {
            n.insert("attributes".into(), json!(d.attributes));
        }
        if let Some(fr) = d.frame {
            n.insert("frameId".into(), json!(Self::frame_name(target, fr)));
        }
        Ok(json!({"node": node}))
    }

    fn resolve_node(&self, target: &str, p: &Value) -> Result<Value, CdpError> {
        let backend = p
            .get("backendNodeId")
            .or_else(|| p.get("nodeId"))
            .and_then(Value::as_u64)
            .ok_or_else(|| CdpError::invalid_params("Either nodeId or backendNodeId must be specified"))?;
        let ctx = p.get("executionContextId").and_then(Value::as_u64);
        let group = p.get("objectGroup").and_then(Value::as_str).map(str::to_string);
        let r = self.call(target, EVAL_WAIT, op::ResolveNode { backend: u32::try_from(backend).unwrap_or(0), context: ctx, group })?;
        let mut v = self.remote_reply(r)?;
        let mut o = v["result"].take();
        if let Some(obj) = o.as_object_mut() {
            obj.remove("value");
        }
        Ok(json!({"object": o}))
    }

    /// `DOM.scrollIntoViewIfNeeded` с необязательным `rect` (`Page::scroll_into_view`).
    fn scroll_into_view_if_needed(&self, target: &str, p: &Value) -> Result<(), CdpError> {
        let backend = self.node_backend(target, p)?;
        let rect = match p.get("rect") {
            None | Some(Value::Null) => None,
            Some(r) => {
                let g = |k: &str| r.get(k).and_then(Value::as_f64).ok_or_else(|| de_error(&format!("rect.{k}"), "number value expected"));
                Some(untra_page::NodeRect { x: g("x")?, y: g("y")?, width: g("width")?, height: g("height")? })
            }
        };
        self.call(target, EVAL_WAIT, op::ScrollIntoView { backend, rect })?.map_err(CdpError::server)?;
        self.after_script(target);
        Ok(())
    }

    fn content_quads(&self, target: &str, p: &Value) -> Result<Value, CdpError> {
        let backend = self.node_backend(target, p)?;
        let q = self.call(target, EVAL_WAIT, op::NodeQuads { backend })?.map_err(CdpError::server)?;
        Ok(json!({"quads": q.iter().map(quad_json).collect::<Vec<_>>()}))
    }

    fn box_model(&self, target: &str, p: &Value) -> Result<Value, CdpError> {
        let backend = self.node_backend(target, p)?;
        let m = self.call(target, EVAL_WAIT, op::BoxModel { backend })?.map_err(CdpError::server)?;
        Ok(json!({"model": {"content": quad_json(&m.content), "padding": quad_json(&m.padding), "border": quad_json(&m.border),
            "margin": quad_json(&m.margin), "width": m.width, "height": m.height}}))
    }

    /// Область сдвига точки нажатия при `--human-input` (`Page::press_area`, ADR 016 п. 7).
    pub(crate) fn press_area(&self, target: &str, x: f64, y: f64, at: Option<(f64, f64)>) -> Option<[f64; 4]> {
        let (l, t, w, h) = self.call(target, EVAL_WAIT, op::PressArea { x, y, at }).ok().flatten()?;
        Some([l, t, w, h])
    }

    /// `Input.dispatchMouseEvent`: сырое событие окну главного кадра, ответ — после доставки. Состояние кнопок
    /// ведёт сессия, пока клиент `buttons` не прислал. `mouseWheel` — `Page::dispatch_wheel`.
    fn dispatch_mouse_event(&self, target: &str, p: &Value) -> Result<(), CdpError> {
        use untra_page::{MouseAction, MouseButton};
        let ty = p.get("type").and_then(Value::as_str).ok_or_else(|| de_error("type", "string value expected"))?;
        let num = |k: &str| p.get(k).and_then(Value::as_f64).ok_or_else(|| de_error(k, "number value expected"));
        let (x, y) = (num("x")?, num("y")?);
        let action = match ty {
            "mouseMoved" => MouseAction::Move,
            "mousePressed" => MouseAction::Down,
            "mouseReleased" => MouseAction::Up,
            "mouseWheel" => MouseAction::Move,
            _ => return Err(CdpError::new(-32602, format!("Unexpected event type '{ty}'"))),
        };
        let button = match p.get("button").and_then(Value::as_str).unwrap_or("none") {
            "none" => MouseButton::None,
            "left" => MouseButton::Left,
            "middle" => MouseButton::Middle,
            "right" => MouseButton::Right,
            "back" => MouseButton::Back,
            "forward" => MouseButton::Forward,
            _ => return Err(CdpError::new(-32602, "Invalid mouse button")),
        };
        // Порядок проверок CreateWebMouseEvent (content/browser/devtools/protocol/input_handler.cc:443-494):
        // у колеса — только сдвиги, у остальных — ValidatePointerEventProperties (:273); `pointerType` не
        // проверяется (GetPointerType :216: всё, кроме "pen", — мышь).
        let wheel = if ty == "mouseWheel" {
            match (p.get("deltaX").and_then(Value::as_f64), p.get("deltaY").and_then(Value::as_f64)) {
                (Some(dx), Some(dy)) => Some((dx, dy)),
                _ => return Err(CdpError::new(-32602, "'deltaX' and 'deltaY' are expected for mouseWheel event")),
            }
        } else {
            let f = |k: &str| p.get(k).and_then(Value::as_f64).unwrap_or(0.0);
            let bad = |v: f64, lo: f64, hi: f64| v < lo || v > hi;
            let msg = if bad(f("force"), 0.0, 1.0) {
                Some("'force' should be in the range of [0,1]")
            } else if bad(f("tangentialPressure"), -1.0, 1.0) {
                Some("'tangential_pressure' should be in the range of [-1,1]")
            } else if bad(f("tiltX"), -90.0, 90.0) {
                Some("'tilt_x' should be in the range of [-90,90]")
            } else if bad(f("tiltY"), -90.0, 90.0) {
                Some("'tilt_y' should be in the range of [-90,90]")
            } else if bad(f("twist"), 0.0, 359.0) {
                Some("'twist' should be in the range of [0,359]")
            } else {
                None
            };
            if let Some(m) = msg {
                return Err(CdpError::new(-32602, m));
            }
            None
        };
        let given = p.get("buttons").and_then(Value::as_u64).map(|b| (b & 0x1f) as u16);
        let buttons = {
            let mut s = self.lock();
            let e = s.pages.get_mut(target).ok_or_else(gone)?;
            let now = given.unwrap_or(match action {
                MouseAction::Down => e.buttons | button.bit(),
                MouseAction::Up => e.buttons & !button.bit(),
                MouseAction::Move => e.buttons,
            });
            e.buttons = now;
            now
        };
        let modifiers = dom_modifiers(p.get("modifiers").and_then(Value::as_u64).unwrap_or(0));
        if let Some((dx, dy)) = wheel {
            // Щелчок — один на ось при любом сдвиге, знак обратный сдвигу (input_handler.cc:473-480:
            // delta = −deltaY, wheel_ticks = знак delta).
            let tick = |d: f64| if d == 0.0 { 0.0 } else { -d.signum() };
            let input = untra_page::WheelInput { x, y, delta_x: dx, delta_y: dy, ticks_x: tick(dx), ticks_y: tick(dy), buttons, modifiers };
            self.call(target, EVAL_WAIT, op::DispatchWheel { input })?.map_err(CdpError::server)?;
            self.after_script(target);
            return Ok(());
        }
        let input = untra_page::MouseInput {
            action,
            x,
            y,
            button,
            buttons,
            click_count: p.get("clickCount").and_then(Value::as_i64).map_or(0, |c| i32::try_from(c).unwrap_or(0)),
            modifiers,
            force: p.get("force").and_then(Value::as_f64).map(|v| v as f32),
        };
        self.call(target, EVAL_WAIT, op::DispatchMouse { input })?.map_err(CdpError::server)?;
        self.after_script(target);
        Ok(())
    }

    /// `Input.dispatchTouchEvent`: сырые события касания окну главного кадра (`cdptouch.rs`), ответ — после доставки.
    fn dispatch_touch_event(&self, session: &str, target: &str, p: &Value) -> Result<(), CdpError> {
        let modifiers = dom_modifiers(p.get("modifiers").and_then(Value::as_u64).unwrap_or(0));
        let inputs = {
            let mut s = self.lock();
            let e = s.pages.get_mut(target).ok_or_else(gone)?;
            cdptouch::events(p, modifiers, e.touched.entry(session.to_string()).or_default())?
        };
        if inputs.is_empty() {
            return Ok(());
        }
        self.call(target, EVAL_WAIT, op::DispatchTouch { inputs })?.map_err(CdpError::server)?;
        self.after_script(target);
        Ok(())
    }

    /// `Input.dispatchKeyEvent`: сырое событие клавиши фокусу главного кадра, ответ — после доставки. `keyDown`
    /// без текста — `rawKeyDown` (как Chrome); `isKeypad` — `location` 3.
    fn dispatch_key_event(&self, target: &str, p: &Value) -> Result<(), CdpError> {
        use untra_page::{KeyAction, KeyInput};
        let ty = p.get("type").and_then(Value::as_str).ok_or_else(|| de_error("type", "string value expected"))?;
        let opt = |k: &str| match p.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(v) => v.as_str().map(|s| Some(s.to_string())).ok_or_else(|| de_error(k, "string value expected")),
        };
        let flag = |k: &str| match p.get(k) {
            None | Some(Value::Null) => Ok(false),
            Some(v) => v.as_bool().ok_or_else(|| de_error(k, "boolean value expected")),
        };
        let text = key_text(opt("text")?, "text")?;
        key_text(opt("unmodifiedText")?, "unmodifiedText")?;
        flag("isSystemKey")?;
        if !matches!(p.get("timestamp"), None | Some(Value::Null)) && p["timestamp"].as_f64().is_none() {
            return Err(de_error("timestamp", "double value expected"));
        }
        let action = match ty {
            "keyDown" if text.is_empty() => KeyAction::RawKeyDown,
            "keyDown" => KeyAction::KeyDown,
            "rawKeyDown" => KeyAction::RawKeyDown,
            "char" => KeyAction::Char,
            "keyUp" => KeyAction::KeyUp,
            _ => return Err(CdpError::new(-32602, format!("Unexpected event type '{ty}'"))),
        };
        // биты Chrome: 1 — левая, 2 — правая (при обоих Blink даёт левую), numpad — только от isKeypad
        let location = match int32(p.get("location"), "location")?.unwrap_or(0) {
            _ if flag("isKeypad")? => 3,
            l if l & 1 != 0 => 1,
            l if l & 2 != 0 => 2,
            _ => 0,
        };
        let commands = match p.get("commands") {
            None | Some(Value::Null) => Vec::new(),
            Some(v) => v
                .as_array()
                .and_then(|a| a.iter().map(|c| c.as_str().map(str::to_string)).collect::<Option<Vec<_>>>())
                .ok_or_else(|| de_error("commands", "array of strings expected"))?,
        };
        let input = KeyInput {
            action,
            key: opt("key")?.unwrap_or_default(),
            code: opt("code")?.unwrap_or_default(),
            key_code: match int32(p.get("windowsVirtualKeyCode"), "windowsVirtualKeyCode")? {
                None => 0,
                Some(k) => u32::try_from(k).map_err(|_| CdpError::new(-32602, "Invalid 'windowsVirtualKeyCode' parameter"))?,
            },
            text,
            location,
            repeat: flag("autoRepeat")?,
            modifiers: dom_modifiers(u64::from(int32(p.get("modifiers"), "modifiers")?.unwrap_or(0) as u32)),
            commands,
        };
        let (reload_key, modified) = (input.key_code == VKEY_F5 && matches!(input.action, KeyAction::RawKeyDown | KeyAction::KeyDown), input.modifiers != 0);
        let passed = self.call(target, EVAL_WAIT, op::DispatchKey { input })?.map_err(CdpError::server)?;
        self.after_script(target);
        // Chromium `InputHandler::DispatchKeyEvent`: событие с нативным кодом уходит и браузеру; не поглощённый
        // страницей `keydown` (`RenderWidgetHostImpl::OnKeyboardEventAck`) доходит до ускорителей окна, F5 — перезагрузка.
        let native = int32(p.get("nativeVirtualKeyCode"), "nativeVirtualKeyCode")?.unwrap_or(0);
        if reload_key && !modified && passed && native != 0 {
            for (m, p) in self.reload_current(target, false, true)? {
                self.emit(target, &m, p);
            }
        }
        Ok(())
    }

    /// Перезагрузка текущего документа как `Page.reload`; события загрузки уходят сразу (ответа команды нет).
    fn reload_current(&self, target: &str, bypass: bool, gesture: bool) -> Result<Vec<(String, Value)>, CdpError> {
        let (idx, url, entry) = {
            let mut s = self.lock();
            let e = s.pages.get_mut(target).ok_or_else(gone)?;
            if let Some(o) = &mut e.opening {
                o.reload(gesture);
                return Ok(Vec::new());
            }
            (e.current, e.url.clone(), e.history.get(e.current).cloned())
        };
        let cache = if bypass { untra_page::CacheMode::BypassCache } else { untra_page::CacheMode::ValidateCache };
        // Перезагрузка по команде браузера (`Page.reload`, F5) — не web-triggerable: активация всегда; запись от `POST`
        // повторяет `POST` с телом (`page_handler.cc:883`, `navigation_controller_impl.cc:1021`).
        let request = entry.and_then(|h| h.replay(&url));
        let nav = ClientNav { initiator: json!({"type": "other"}), gesture, activation: true, reload: true, request, link: false, cache, announced: false };
        Ok(self.load_document_as(target, &url, Some(idx), Some(nav))?.1)
    }

    /// `Input.insertText`: текст в редактируемый фокус через `Page::insert_text`; пусто — без события.
    fn insert_text(&self, target: &str, p: &Value) -> Result<(), CdpError> {
        let text = p.get("text").and_then(Value::as_str).ok_or_else(|| de_error("text", "string value expected"))?.to_string();
        if text.is_empty() {
            return Ok(());
        }
        self.call(target, EVAL_WAIT, op::InsertText { text })?.map_err(CdpError::server)?;
        self.after_script(target);
        Ok(())
    }
}

/// `text`/`unmodifiedText` клавиши: от 4 единиц UTF-16 — `Invalid '<k>' parameter` (`kTextLengthCap`, не сверено с исходником).
fn key_text(s: Option<String>, k: &str) -> Result<String, CdpError> {
    let s = s.unwrap_or_default();
    if s.encode_utf16().count() >= 4 {
        return Err(CdpError::new(-32602, format!("Invalid '{k}' parameter")));
    }
    Ok(s)
}

/// `generatePreview` (`Runtime.evaluate`, `callFunctionOn`): превью объекта-результата.
fn generate_preview(p: &Value) -> bool {
    p.get("generatePreview").and_then(Value::as_bool).unwrap_or(false)
}

fn remote_options(p: &Value) -> RemoteOptions {
    let b = |k: &str| p.get(k).and_then(Value::as_bool).unwrap_or(false);
    RemoteOptions {
        await_promise: b("awaitPromise"),
        return_by_value: b("returnByValue"),
        group: p.get("objectGroup").and_then(Value::as_str).map(str::to_string),
    }
}

/// `objectId` Chrome непрозрачен; здесь `<контекст>.<дескриптор>.1`: разбор целиком, иначе `Invalid remote object id`.
fn parse_object_id(v: &Value) -> Result<(u64, RemoteId), CdpError> {
    let s = v.as_str().ok_or_else(|| de_error("objectId", "string value expected"))?;
    let bad = || CdpError::server("Invalid remote object id");
    let mut it = s.split('.');
    let (Some(c), Some(h), Some("1"), None) = (it.next(), it.next(), it.next(), it.next()) else { return Err(bad()) };
    let num = |x: &str| if !x.is_empty() && x.bytes().all(|b| b.is_ascii_digit()) { x.parse::<u64>().ok() } else { None };
    Ok((num(c).ok_or_else(bad)?, num(h).ok_or_else(bad)?))
}

/// `Runtime.RemoteObject` (`ctx` — номер контекста для `objectId`).
fn remote_object(r: &Remote, ctx: u64) -> Value {
    match r {
        Remote::Undefined => json!({"type": "undefined"}),
        Remote::Value { kind, json } => {
            let v: Value = serde_json::from_str(json).unwrap_or(Value::Null);
            if v.is_null() && *kind == "object" {
                json!({"type": "object", "subtype": "null", "value": null})
            } else {
                if *kind == "number" { json!({"type": kind, "value": v, "description": json}) } else { json!({"type": kind, "value": v}) }
            }
        }
        Remote::Unserializable { kind, text } => json!({"type": kind, "unserializableValue": text, "description": text}),
        Remote::Object(o) => {
            let mut v = json!({"type": o.kind, "objectId": format!("{ctx}.{}.1", o.handle)});
            if let Some(s) = o.subtype {
                v["subtype"] = json!(s);
            }
            if let Some(c) = &o.class_name {
                v["className"] = json!(c);
            }
            if let Some(d) = o.description.as_ref().or(o.class_name.as_ref()) {
                v["description"] = json!(d);
            }
            if let Some(pv) = &o.preview {
                v["preview"] = object_preview(pv);
            }
            v
        }
    }
}

/// `Runtime.ObjectPreview`.
fn object_preview(p: &untra_page::ObjectPreview) -> Value {
    let mut v = json!({"type": p.kind});
    if let Some(s) = p.subtype {
        v["subtype"] = json!(s);
    }
    if let Some(d) = &p.description {
        v["description"] = json!(d);
    }
    v["overflow"] = json!(p.overflow);
    let props: Vec<Value> = p
        .properties
        .iter()
        .map(|q| {
            let mut x = json!({"name": q.name, "type": q.kind});
            if let Some(val) = &q.value {
                x["value"] = json!(val);
            }
            if let Some(vp) = &q.value_preview {
                x["valuePreview"] = object_preview(vp);
            }
            if let Some(s) = q.subtype {
                x["subtype"] = json!(s);
            }
            x
        })
        .collect();
    v["properties"] = json!(props);
    if let Some(entries) = &p.entries {
        let list: Vec<Value> = entries
            .iter()
            .map(|e| match &e.key {
                Some(k) => json!({"key": object_preview(k), "value": object_preview(&e.value)}),
                None => json!({"value": object_preview(&e.value)}),
            })
            .collect();
        v["entries"] = json!(list);
    }
    v
}

/// `Runtime.PropertyDescriptor` (как V8 `V8RuntimeAgentImpl::getProperties`: `writable` — при `value`,
/// `wasThrown` — только истинный).
fn property_descriptor(d: &untra_page::PropertyDescriptor, ctx: u64) -> Value {
    let mut v = json!({"name": d.name, "configurable": d.configurable, "enumerable": d.enumerable, "isOwn": d.is_own});
    if let Some(x) = &d.value {
        v["value"] = remote_object(x, ctx);
    }
    if let Some(w) = d.writable {
        v["writable"] = json!(w);
    }
    if let Some(g) = &d.get {
        v["get"] = remote_object(g, ctx);
    }
    if let Some(s) = &d.set {
        v["set"] = remote_object(s, ctx);
    }
    if d.was_thrown {
        v["wasThrown"] = json!(true);
    }
    if let Some(sym) = &d.symbol {
        v["symbol"] = remote_object(sym, ctx);
    }
    v
}

impl CdpBackend {
    fn remote_reply(&self, (r, ctx): (Result<Remote, RemoteError>, u64)) -> Result<Value, CdpError> {
        match r {
            Ok(v) => Ok(json!({"result": remote_object(&v, ctx)})),
            Err(RemoteError::Failed(e)) => Err(CdpError::server(e)),
            Err(RemoteError::Thrown(t)) => {
                let result = remote_object(t.result.as_ref().unwrap_or(&t.exception), ctx);
                Ok(json!({"result": result, "exceptionDetails": self.exception_details(&t, ctx)}))
            }
        }
    }

    fn exception_details(&self, t: &Thrown, ctx: u64) -> Value {
        let mut d = json!({"exceptionId": self.exceptions.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1, "text": t.text, "lineNumber": t.line,
            "columnNumber": t.column, "exception": remote_object(&t.exception, ctx)});
        if let Some(id) = &t.script_id {
            d["scriptId"] = json!(id);
        }
        if !t.stack.is_empty() {
            d["stackTrace"] = crate::cdpruntime::stack_trace(&t.stack);
        }
        d
    }

    /// `Runtime.getProperties`: свойства (`result`), внутренние — если есть; перечисление бросило — `exceptionDetails`.
    fn get_properties(&self, target: &str, p: &Value) -> Result<Value, CdpError> {
        let (ctx, handle) = parse_object_id(p.get("objectId").ok_or_else(|| de_error("objectId", "string value expected"))?)?;
        let b = |k: &str| p.get(k).and_then(Value::as_bool).unwrap_or(false);
        let query = PropertyQuery {
            own: b("ownProperties"),
            accessor_only: b("accessorPropertiesOnly"),
            non_indexed: b("nonIndexedPropertiesOnly"),
            preview: b("generatePreview"),
        };
        let props = self.call(target, EVAL_WAIT, op::GetProperties { context: ctx, handle, query })?.map_err(|e| match e {
            RemoteError::Failed(m) => CdpError::server(m),
            RemoteError::Thrown(t) => CdpError::server(t.text),
        })?;
        let result: Vec<Value> = props.result.iter().map(|d| property_descriptor(d, ctx)).collect();
        let mut v = json!({"result": result});
        if !props.internal.is_empty() {
            let internal: Vec<Value> = props.internal.iter().map(|i| json!({"name": i.name, "value": remote_object(&i.value, ctx)})).collect();
            v["internalProperties"] = json!(internal);
        }
        if let Some(t) = &props.exception {
            v["exceptionDetails"] = self.exception_details(t, ctx);
        }
        Ok(v)
    }
}

fn de_error(k: &str, what: &str) -> CdpError {
    CdpError::invalid_params(format!("Failed to deserialize params.{k} - BINDINGS: {what}"))
}

/// Необязательное целое int32: отсутствует — `None`; не число или шире int32 — ошибка (не обрезается).
fn int32(v: Option<&Value>, k: &str) -> Result<Option<i32>, CdpError> {
    match v {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_i64().and_then(|n| i32::try_from(n).ok()).map(Some).ok_or_else(|| de_error(k, "int32 value expected")),
    }
}

/// `DOM.RGBA` переопределения фона: `r`, `g`, `b` — 0..255, `a` — 0..1 (по умолчанию 1); без `color` — сброс.
fn background_color(p: &Value) -> Result<Option<Rgba>, CdpError> {
    let Some(c) = p.get("color").filter(|c| !c.is_null()) else { return Ok(None) };
    let byte = |k: &str| -> Result<u8, CdpError> {
        let n = int32(c.get(k), &format!("color.{k}"))?.ok_or_else(|| de_error(&format!("color.{k}"), "int32 value expected"))?;
        u8::try_from(n).map_err(|_| CdpError::invalid_params(format!("color.{k}: value must be between 0 and 255")))
    };
    let a = match c.get("a") {
        None | Some(Value::Null) => 1.0,
        Some(v) => v.as_f64().ok_or_else(|| de_error("color.a", "double value expected"))?,
    };
    if !(0.0..=1.0).contains(&a) {
        return Err(CdpError::invalid_params("color.a: value must be between 0 and 1"));
    }
    Ok(Some(Rgba::new(byte("r")?, byte("g")?, byte("b")?, (a * 255.0).round() as u8)))
}

/// Параметры `Page.captureScreenshot`: формат и качество — `GetEncoder` (`page_handler.cc:134-151`: JPEG и WebP, без
/// `quality` и вне `0..=100` — 80), `clip`, `captureBeyondViewport`.
fn screenshot_params(p: &Value) -> Result<ScreenshotParams, CdpError> {
    let quality = int32(p.get("quality"), "quality")?.and_then(|q| u8::try_from(q).ok()).filter(|q| *q <= MAX_JPEG_QUALITY).unwrap_or(80);
    let format = match p.get("format").and_then(Value::as_str) {
        None | Some("png") => ScreenshotFormat::Png,
        Some("jpeg") => ScreenshotFormat::Jpeg { quality },
        Some("webp") => ScreenshotFormat::Webp { quality },
        Some(_) => return Err(CdpError::new(-32602, "Invalid image format")),
    };
    if !matches!(p.get("format"), None | Some(Value::Null) | Some(Value::String(_))) {
        return Err(de_error("format", "string value expected"));
    }
    let (mut clip, mut scale) = (None, 1.0);
    if let Some(c) = p.get("clip").filter(|c| !c.is_null()) {
        let num = |k: &str| c.get(k).and_then(Value::as_f64).ok_or_else(|| de_error(&format!("clip.{k}"), "double value expected"));
        let (x, y, w, h, s) = (num("x")?, num("y")?, num("width")?, num("height")?, num("scale")?);
        if !(w > 0.0 && h > 0.0 && s > 0.0) {
            return Err(CdpError::invalid_params("clip: width, height and scale must be positive"));
        }
        clip = Some(ClipRect::new(x as f32, y as f32, w as f32, h as f32));
        scale = s;
    }
    let beyond = match p.get("captureBeyondViewport") {
        None | Some(Value::Null) => false,
        Some(v) => v.as_bool().ok_or_else(|| de_error("captureBeyondViewport", "boolean value expected"))?,
    };
    Ok(ScreenshotParams { clip, scale, format, capture_beyond_viewport: beyond, background_override: None })
}

fn screenshot_error(e: ScreenshotError) -> CdpError {
    match e {
        ScreenshotError::InvalidParams => CdpError::invalid_params("clip: invalid area or scale"),
        e => CdpError::server(e.to_string()),
    }
}

/// Параметры `Emulation.setDeviceMetricsOverride`; обязательные — как у Chrome.
fn device_metrics(p: &Value) -> Result<DeviceMetrics, CdpError> {
    let int = |k: &str| -> Result<i32, CdpError> { int32(p.get(k), k)?.ok_or_else(|| de_error(k, "int32 value expected")) };
    let opt = |k: &str| int32(p.get(k), k);
    let dsf = p
        .get("deviceScaleFactor")
        .and_then(Value::as_f64)
        .ok_or_else(|| de_error("deviceScaleFactor", "double value expected"))?;
    let mobile = p.get("mobile").and_then(Value::as_bool).ok_or_else(|| de_error("mobile", "boolean value expected"))?;
    let screen_orientation = match p.get("screenOrientation") {
        Some(o) => {
            let kind = match o.get("type").and_then(Value::as_str) {
                Some("portraitPrimary") => OrientationType::PortraitPrimary,
                Some("portraitSecondary") => OrientationType::PortraitSecondary,
                Some("landscapePrimary") => OrientationType::LandscapePrimary,
                Some("landscapeSecondary") => OrientationType::LandscapeSecondary,
                _ => return Err(CdpError::invalid_params("screenOrientation.type: unknown orientation type")),
            };
            let angle = o.get("angle").and_then(Value::as_i64).ok_or_else(|| de_error("screenOrientation.angle", "int32 value expected"))?;
            let angle = u32::try_from(angle).map_err(|_| CdpError::invalid_params("Screen orientation angle must be non-negative, less than 360"))?;
            Some(Orientation { kind, angle })
        }
        None => None,
    };
    Ok(DeviceMetrics {
        width: int("width")?,
        height: int("height")?,
        device_scale_factor: dsf,
        mobile,
        scale: p.get("scale").and_then(Value::as_f64),
        screen_width: opt("screenWidth")?,
        screen_height: opt("screenHeight")?,
        position_x: opt("positionX")?,
        position_y: opt("positionY")?,
        screen_orientation,
    })
}

/// Границы окна из профиля (`screen.window`), без вычислений бэкенда.
fn window_bounds(profile: &Profile, over: Option<&serde_json::Map<String, Value>>) -> Value {
    let w = &profile.screen.window;
    let mut b = json!({"left": w.screen_x, "top": w.screen_y, "width": w.outer_width, "height": w.outer_height, "windowState": "normal"});
    if let (Some(o), Some(m)) = (over, b.as_object_mut()) {
        m.extend(o.iter().map(|(k, v)| (k.clone(), v.clone())));
    }
    b
}

/// Окно на контекст: умолчательный — 1, созданный — его порядковый номер + 1.
fn window_id_of(context_num: Option<u32>) -> i64 {
    context_num.map_or(1, |n| i64::from(n) + 1)
}

/// Окно контекста по его `browserContextId` (умолчательный и неизвестный — 1).
fn window_of(contexts: &BTreeMap<String, Context>, context: Option<&str>) -> i64 {
    window_id_of(context.and_then(|c| contexts.get(c)).map(|c| c.num))
}

/// `browserContextId` умолчательного контекста: случайный на процесс, как у Chrome (ADR 055); созданные
/// `Target.createBrowserContext` получают свои.
pub fn default_context_id() -> String {
    static ID: OnceLock<String> = OnceLock::new();
    ID.get_or_init(|| untra_cdp::random_target_id().expect("OS random source")).clone()
}

impl CdpBackend {
    /// URL страницы и адреса `Network.getCookies`: `urls` команды, а без них — страницы и всех её кадров по последним
    /// сообщённым фиксациям (`ComputeCookieURLs`, `GetLastCommittedURL`; network_handler.cc:596-620).
    fn cookie_urls(&self, target: &str, p: &Value) -> Result<(String, Vec<String>), CdpError> {
        let s = self.lock();
        let e = s.pages.get(target).ok_or_else(gone)?;
        let urls = match p.get("urls").and_then(Value::as_array) {
            Some(a) => a.iter().filter_map(|u| u.as_str().map(str::to_string)).collect(),
            None => std::iter::once(&e.url).chain(e.frames.values().map(|(_, url)| url)).cloned().collect(),
        };
        Ok((e.url.clone(), urls))
    }

    /// Команда сессии; `Network.*` и `Fetch.*`, кончившиеся после её отсоединения, следов не оставляют: `session_closed`
    /// снимает сессию с учёта до своей уборки, поэтому убирает либо она, либо эта проверка.
    fn session_command_in(&self, session: &str, target: &str, method: &str, p: &Value, later: Option<u64>) -> Result<PageReply, CdpError> {
        let r = self.session_command(session, target, method, p, later);
        if (method.starts_with("Network.") || method.starts_with("Fetch.")) && !self.prints.is_open(session, target) {
            let cache = self.lock().pages.get(target).map(|e| e.cache.clone());
            if let Some(c) = cache {
                self.close_network(session, target, &c);
            }
        }
        r
    }

    /// Состояние сети сессии снимается, её задержанные запросы идут дальше.
    fn close_network(&self, session: &str, target: &str, c: &CacheSwitch) {
        c.state.close(session);
        let effective = c.extra.close(session);
        match c.tap.get() {
            Some(t) if matches!(self.host(target), Ok(Host::Thread(_))) => t.set(effective),
            _ => {
                self.show_sockets(target, effective.sockets);
                self.post(target, op::SetTap { effective })
            }
        }
        c.resume(c.fetch.close(session));
        self.release_network(session, target);
    }

    /// `setUserAgentOverride` сессии (ADR 161); ответ — когда страница итог получила.
    fn set_user_agent(&self, session: &str, target: &str, p: &Value) -> Result<(), CdpError> {
        let agent = cdpctx::user_agent_override(&self.profile, p)?;
        let c = self.lock().pages.get(target).map(|e| e.cache.clone()).ok_or_else(gone)?;
        c.agents.set(session, agent, |a| self.give_agent(target, a));
        self.call(target, EVAL_WAIT, op::NetworkQuietTimes {}).map(|_| ())
    }

    /// Итог команд сессий — сведениям сети и странице. Страницу не ждёт; сведениям — раньше неё: запрос по обе стороны смены
    /// ждёт своих.
    fn give_agent(&self, target: &str, agent: Option<Arc<AgentOverride>>) {
        if let Some(e) = self.lock().pages.get(target) {
            e.link.names.2.set_agent(agent.clone());
        }
        self.post(target, op::Emulate { op: EmuOp::Agent(agent) });
    }

    /// `Network.enable` сессии: пока его держит хотя бы одна, цель копирует сетевые сведения и тела.
    fn hold_network(&self, session: &str, target: &str, max_post: usize) -> Result<(), CdpError> {
        let link = self.lock().pages.get(target).map(|e| e.link.clone()).ok_or_else(gone)?;
        let facts = &link.names.2;
        // Страница занята — команда ждёт её, как и прочие; итог решает учёт сессий ниже.
        let ready = self.call(target, EVAL_WAIT, op::SetKeepBodies { on: true });
        let new = {
            let mut h = facts.holders();
            let new = ready.is_ok() && !h.contains_key(session);
            if ready.is_ok() {
                h.entry(session.to_string()).or_default();
                facts.enable(max_post);
            }
            self.post(target, op::SetKeepBodies { on: !h.is_empty() });
            new
        };
        ready?;
        let order = self.net_order(target).ok_or_else(gone)?;
        let _o = order.lock().unwrap_or_else(|e| e.into_inner());
        let (mark, existing) = self.net_entries(target)?;
        let mut h = facts.holders();
        // Сессию за это время могли отсоединить.
        let Some(before) = h.get_mut(session) else { return Ok(()) };
        if let Some(e) = self.lock().pages.get_mut(target) {
            if new {
                *before = Some((id32(e.loaders), existing.iter().map(|x| x.seq + 1).max().unwrap_or(0)));
            }
            // Другой сессии события уже идут: её курсор не трогается.
            if !e.net.enabled {
                e.net.enable(&existing);
                (e.net.document, e.net.rev) = mark;
            }
            e.net_quiet = true;
        }
        Ok(())
    }

    /// `Network.disable` или конец сессии. С последней сведения стираются и копирование прекращается: агент у Chrome свой на
    /// сессию (`InspectorNetworkAgent::disable` → `NetworkResourcesData::Clear`). Страницу не ждёт.
    fn release_network(&self, session: &str, target: &str) {
        let Some(link) = self.lock().pages.get(target).map(|e| e.link.clone()) else { return };
        let mut h = link.names.2.holders();
        if h.remove(session).is_none() || !h.is_empty() {
            return;
        }
        link.names.2.disable();
        if let Some(e) = self.lock().pages.get_mut(target) {
            e.net.enabled = false;
        }
        self.post(target, op::SetKeepBodies { on: false });
    }

    /// Запрос `id` агенту сессии известен: `Network` у неё включён, и начался запрос после этого (`resources_data_` у каждого
    /// агента свои). Запросы документа, загруженного после включения, знает все.
    fn session_knows(&self, session: &str, target: &str, id: &str) -> bool {
        let Some((loader, requested, link)) = self.lock().pages.get(target).map(|e| (id32(e.loaders), e.unrequested.is_none(), e.link.clone())) else {
            return false;
        };
        let h = link.names.2.holders();
        match h.get(session) {
            None => false,
            Some(Some((l, count))) if *l == loader => cdpnet::seq_of(id, &loader, requested).is_some_and(|seq| seq >= *count),
            Some(_) => true,
        }
    }

    /// Команда сессии: `Network.enable`/`disable`/`setCacheDisabled` ведут учёт кэша по сессиям
    /// (`NetworkHandler` у Chrome свой на сессию), остальное — `page_session_command`.
    /// `later` — номер команды, ответ на которую можно отложить ([`Self::later_command`]).
    fn session_command(&self, session: &str, target: &str, method: &str, p: &Value, later: Option<u64>) -> Result<PageReply, CdpError> {
        let cache = || self.lock().pages.get(target).map(|e| e.cache.clone());
        if let Some(r) = self.dialog_command(session, target, method, p) {
            return r;
        }
        if matches!(method, "Runtime.enable" | "Runtime.disable" | "Runtime.addBinding" | "Runtime.removeBinding" | "Log.enable" | "Log.disable")
            && let Some(r) = self.runtime_command(session, target, method, p, later)
        {
            return r;
        }
        match method {
            "Browser.setDownloadBehavior" | "Page.setDownloadBehavior" => {
                self.misc_page_download_behavior(session, target, method, p)?;
                return Ok(PageReply { result: json!({}), ..Default::default() });
            }
            "Network.setCacheDisabled" => {
                let disabled = p.get("cacheDisabled").and_then(Value::as_bool).ok_or_else(|| CdpError::invalid_params("Invalid parameters: cacheDisabled: boolean value expected"))?;
                cache().ok_or_else(gone)?.state.update(session, |s| (s.browser, s.blink) = (disabled, disabled));
                return Ok(PageReply { result: json!({}), ..Default::default() });
            }
            "Network.setExtraHTTPHeaders" => {
                let headers = cdpws::parse_headers(p)?;
                let e = cache().ok_or_else(gone)?.extra.set(session, headers);
                self.tap_set(target, e)?;
                return Ok(PageReply { result: json!({}), ..Default::default() });
            }
            // `NetworkHandler::GetCookies` — в процессе браузера: ни страницы (диалог, долгий скрипт), ни команды,
            // которая её ждёт (замок цели), ответ не ждёт.
            "Network.getCookies" => {
                let (page, urls) = self.cookie_urls(target, p)?;
                let loader = self.jar_of(target)?;
                let cookies: Vec<Value> = cdpctx::for_urls(loader.client().cookies(), &urls, Some(&page)).iter().map(cdpctx::cookie_json).collect();
                return Ok(PageReply { result: json!({"cookies": cookies}), ..Default::default() });
            }
            "Network.setBlockedURLs" => {
                #[cfg(unix)]
                if matches!(self.lock().pages.get(target).map(|e| &e.host), Some(Host::Engine(..))) {
                    return Err(CdpError::server("Network.setBlockedURLs is not supported for engine-process targets"));
                }
                cache().ok_or_else(gone)?.fetch.set_blocked(session, p)?;
                return Ok(PageReply { result: json!({}), ..Default::default() });
            }
            m if m.starts_with("Fetch.") => {
                // Запросы цели-процесса движка идут мимо `CacheSwitch` (`broker.rs` `start_remote`): молчаливый пропуск не годится.
                #[cfg(unix)]
                if matches!(self.lock().pages.get(target).map(|e| &e.host), Some(Host::Engine(..))) {
                    return Err(CdpError::server("Fetch interception is not supported for engine-process targets"));
                }
                let r = cache().ok_or_else(gone)?.fetch_command(session, m, p).ok_or_else(|| CdpError::not_found(m))??;
                return Ok(PageReply { result: r, ..Default::default() });
            }
            "Network.enable" => {
                let c = cache().ok_or_else(gone)?;
                c.state.update(session, |s| s.enabled = true);
                c.fetch.net_enabled(session, true);
                self.tap_set(target, c.extra.enable(session))?;
            }
            // Blink сбрасывает свой флаг (`inspector_network_agent.cc:2433`), браузерный (документы) остаётся
            // (`network_handler.cc:1461-1474`) и не действует до следующего `Network.enable`.
            "Network.disable" => {
                let c = cache().ok_or_else(gone)?;
                c.state.update(session, |s| (s.enabled, s.blink) = (false, false));
                c.fetch.net_enabled(session, false);
                self.tap_set(target, c.extra.disable(session))?;
            }
            "Network.getResponseBody" | "Network.getRequestPostData" => {
                let id = p.get("requestId").and_then(Value::as_str).ok_or_else(|| CdpError::invalid_params("requestId: string value expected"))?;
                if !self.session_knows(session, target, id) {
                    return Err(CdpError::server(if method == "Network.getResponseBody" { NO_RESOURCE } else { NO_POST_RESOURCE }));
                }
            }
            _ => {}
        }
        let (gate, link) = self.lock().pages.get(target).map(|e| (e.gate.clone(), e.link.clone())).ok_or_else(gone)?;
        let g = gate.enter();
        // Объявленный переход на соседнее имя — раньше команды другой сессии: пустая страница на месте отвергнутого документа
        // ей не видна, и её `load` загрузку вкладки не кончает.
        if self.lock().pages.get(target).is_some_and(|e| e.name_retry.is_some()) {
            self.wait_owed(target);
            self.follow_name(target);
        }
        if let Some(e) = self.lock().pages.get_mut(target) {
            // Команда своей очереди (`Performance.getMetrics`) может обогнать навигацию сессии: чужую отметку она не берёт.
            let own = e.starting.iter().position(|n| (n.session.as_str(), n.method.as_str(), &n.params) == (session, method, p));
            e.running = own.map(|i| e.starting.remove(i).interrupted);
        }
        // Команды `DOM` — тем же концом команды цели (`owed`, журнал нового документа, пробуждение рассылки).
        let mut r = match self.dom_command(session, target, method, p) {
            Some(r) => r,
            None => match self.misc_command(session, target, method, p) {
                Some(r) => r,
                None => match self.screencast_command(session, target, method, p).or_else(|| self.print_command(session, target, method, p)) {
                    Some(r) => r,
                    None if method == "Page.setLifecycleEventsEnabled" && p.get("enabled").and_then(Value::as_bool) == Some(true) => self.replay_lifecycle(target, method, later),
                    None if method == "Page.enable" => self.enable_page(session, target, later),
                    None if method == "Page.disable" => {
                        self.set_enabled(target, session, "Page", false);
                        self.page_session_command(target, method, p)
                    }
                    None if method == "Input.dispatchTouchEvent" => {
                        self.dispatch_touch_event(session, target, p).map(|()| PageReply { result: json!({}), ..Default::default() })
                    }
                    None if method == "Network.enable" => {
                        let max_post = p.get("maxPostDataSize").and_then(Value::as_u64).unwrap_or(0) as usize;
                        self.hold_network(session, target, max_post).map(|()| PageReply { result: json!({}), ..Default::default() })
                    }
                    None if method == "Network.disable" => {
                        let order = self.net_order(target);
                        let _o = order.as_ref().map(|o| o.lock().unwrap_or_else(|e| e.into_inner()));
                        self.release_network(session, target);
                        Ok(PageReply { result: json!({}), ..Default::default() })
                    }
                    None if matches!(method, "Network.setUserAgentOverride" | "Emulation.setUserAgentOverride") => {
                        self.set_user_agent(session, target, p).map(|()| PageReply { result: json!({}), ..Default::default() })
                    }
                    None => match later.and_then(|t| self.later_command(session, target, method, p, t)) {
                        Some(r) => r,
                        None => self.page_session_command(target, method, p),
                    },
                },
            },
        };
        // Новое в журнале за время `Network.enable` — после его ответа (`after`), фоновая рассылка ждёт их публикации.
        let order = self.net_order(target);
        let _o = order.as_ref().map(|o| o.lock().unwrap_or_else(|e| e.into_inner()));
        if method == "Network.enable"
            && let Ok(r) = &mut r
        {
            r.after.extend(self.net_events_in_order(target, false, None).unwrap_or_default());
        }
        if let Some(e) = self.lock().pages.get_mut(target) {
            e.net_quiet = false;
            e.running = None;
            // Ждать публикации есть кому, только когда шина наблюдается (`set_hub`).
            if let Ok(r) = &r
                && !r.after.is_empty()
                && self.hub.get().is_some()
            {
                e.owed = r.after.iter().cloned().collect();
                e.owed_session = session.to_string();
                e.owed_loss = self.observer_losses();
            }
            // Под тем же замком, что `owed`: фоновая рассылка видит журнал нового документа только вместе с ними.
            if Self::adopt_net(e) {
                link.wake_net();
            }
        }
        drop(_o);
        drop(g);
        r
    }
}

impl Backend for CdpBackend {
    /// В порядке создания (по номеру контекста: идентификаторы случайные).
    fn browser_contexts(&self) -> Vec<String> {
        let s = self.lock();
        let mut all: Vec<(u32, &String)> = s.contexts.iter().map(|(k, c)| (c.num, k)).collect();
        all.sort_unstable();
        all.into_iter().map(|(_, k)| k.clone()).collect()
    }

    fn targets(&self) -> Vec<TargetInfo> {
        let s = self.lock();
        let mut all: Vec<(u64, TargetInfo)> = s.pages.iter().map(|(id, e)| (e.seq, e.info(id))).collect();
        all.sort_by_key(|(seq, _)| *seq);
        all.into_iter().map(|(_, t)| t).collect()
    }

    fn create_page(&self, url: &str, browser_context_id: Option<&str>) -> Result<TargetInfo, String> {
        self.open_page(url, browser_context_id, true)
    }

    fn page_command_arrived(&self, target: &str, method: &str, params: &Value) -> Option<Arc<dyn std::any::Any + Send + Sync>> {
        if self.show.get().is_some()
            && let Some(t) = self.lock().pages.get(target).and_then(|e| e.shown.as_ref())
        {
            t.touch();
        }
        let navigates = self.interrupts(target, method, params)?;
        self.cancel_name(target, navigates);
        let mut s = self.lock();
        let e = s.pages.get_mut(target)?;
        // Остановка, пришедшая раньше навигации, её не касается (съёмка 157).
        if navigates {
            e.interrupted = Arc::default();
        } else {
            e.interrupted.store(true, SeqCst);
        }
        Some(e.interrupted.clone())
    }

    fn page_command_starts(&self, session: &str, target: &str, method: &str, params: &Value, arrived: Arc<dyn std::any::Any + Send + Sync>) -> bool {
        let Ok(arrived) = arrived.downcast::<AtomicBool>() else { return true };
        let mut s = self.lock();
        let Some(e) = s.pages.get_mut(target) else { return true };
        if method == "Page.stopLoading" {
            return Arc::ptr_eq(&e.interrupted, &arrived);
        }
        e.starting.push(Starting { session: session.into(), method: method.into(), params: params.clone(), interrupted: arrived });
        true
    }

    fn close_page(&self, id: &str) -> bool {
        let e = self.lock().pages.remove(id);
        match e {
            Some(e) => {
                e.close();
                true
            }
            None => false,
        }
    }

    fn browser_command(&self, method: &str, p: &Value) -> Result<Value, CdpError> {
        self.browser_command_in(0, method, p)
    }

    fn browser_command_in(&self, connection: u64, method: &str, p: &Value) -> Result<Value, CdpError> {
        if let Some(r) = self.browser_io(method, p) {
            return r;
        }
        match method {
            "Browser.getWindowForTarget" => {
                let tid = p.get("targetId").and_then(Value::as_str).ok_or_else(|| de_error("targetId", "string value expected"))?;
                let ctx = self.lock().pages.get(tid).map(|e| e.context.clone()).ok_or_else(|| CdpError::server("No target with given id found"))?;
                let s = self.lock();
                let window = window_of(&s.contexts, ctx.as_deref());
                Ok(json!({"windowId": window, "bounds": window_bounds(&self.profile, s.windows.get(&window))}))
            }
            "Browser.getWindowBounds" => {
                let id = p.get("windowId").and_then(Value::as_i64).ok_or_else(|| de_error("windowId", "integer value expected"))?;
                let known = id == 1 || self.lock().contexts.values().any(|c| window_id_of(Some(c.num)) == id);
                if !known {
                    return Err(CdpError::server("Browser window not found"));
                }
                Ok(json!({"bounds": window_bounds(&self.profile, self.lock().windows.get(&id))}))
            }
            "Browser.setWindowBounds" => {
                let id = p.get("windowId").and_then(Value::as_i64).ok_or_else(|| de_error("windowId", "integer value expected"))?;
                let b = p.get("bounds").and_then(Value::as_object).ok_or_else(|| de_error("bounds", "object expected"))?;
                let mut s = self.lock();
                if id != 1 && !s.contexts.values().any(|c| window_id_of(Some(c.num)) == id) {
                    return Err(CdpError::server("Browser window not found"));
                }
                let w = s.windows.entry(id).or_default();
                for k in ["left", "top", "width", "height", "windowState"] {
                    if let Some(v) = b.get(k) {
                        w.insert(k.to_string(), v.clone());
                    }
                }
                Ok(json!({}))
            }
            "Target.createBrowserContext" => {
                let owner = p.get("disposeOnDetach").and_then(Value::as_bool).unwrap_or(false).then_some(connection);
                self.create_context(owner, p)
            }
            "Target.disposeBrowserContext" => {
                let id = p.get("browserContextId").and_then(Value::as_str).ok_or_else(|| de_error("browserContextId", "string value expected"))?;
                if !self.dispose_context(id) {
                    return Err(CdpError::server("Failed to find context with specified id"));
                }
                Ok(json!({}))
            }
            "Storage.getCookies" => Ok(json!({"cookies": cdpctx::all(self.storage_loader(p)?.client().cookies())})),
            "Storage.setCookies" => {
                cdpctx::set_all(self.storage_loader(p)?.client().cookies(), p.get("cookies").unwrap_or(&Value::Null))?;
                Ok(json!({}))
            }
            "Storage.clearCookies" => {
                self.storage_loader(p)?.client().cookies().clear();
                Ok(json!({}))
            }
            "Browser.setDownloadBehavior" => self.misc_set_download_behavior(connection, p),
            m => self.misc_browser(connection, m, p).unwrap_or_else(|| Err(CdpError::not_found(m))),
        }
    }

    fn connection_closed(&self, connection: u64) {
        self.misc_forget_connection(connection);
        let ids: Vec<String> = self.lock().contexts.iter().filter(|(_, c)| c.owner == Some(connection) && connection != 0).map(|(k, _)| k.clone()).collect();
        for id in ids {
            self.dispose_context(&id);
        }
    }

    fn page_session_command_in(&self, session: &str, target: &str, method: &str, p: &Value) -> Result<PageReply, CdpError> {
        self.session_command_in(session, target, method, p, None)
    }

    fn page_session_command_later(&self, session: &str, target: &str, method: &str, p: &Value, token: u64) -> Result<PageReply, CdpError> {
        self.session_command_in(session, target, method, p, Some(token))
    }

    /// Их место среди событий цели называет [`CdpBackend::publish_enabled`].
    fn marks_enable(&self, method: &str) -> bool {
        matches!(method, "Runtime.enable" | "Log.enable" | "Page.enable" | "Page.setLifecycleEventsEnabled")
    }

    fn session_opened(&self, session: &str, target: &str) {
        self.prints.open(session, target);
        let cache = self.lock().pages.get(target).map(|e| e.cache.clone());
        if let Some(c) = cache {
            c.agents.open(session);
        }
    }

    fn session_closed(&self, session: &str, target: &str) {
        self.dom.close(session);
        self.casts.close(session);
        self.prints.close(session, target);
        self.dialog_session_closed(session, target);
        self.files_session_closed(session, target);
        self.misc_session_closed(session);
        let mut s = self.lock();
        let Some(e) = s.pages.get_mut(target) else { return };
        // `InputHandler::Disable`: нажатые точки забываются, странице ничего не посылается.
        e.touched.remove(session);
        e.enabled.remove(session);
        if e.owed_session == session && !e.owed.is_empty() {
            e.owed.clear();
            self.owed_done.notify_all();
        }
        let c = e.cache.clone();
        drop(s);
        // Отсоединение не ждёт страницу (`DevToolsSession` разбирается в процессе браузера): следующие команды цели
        // встанут за этими.
        self.post(target, op::CloseSession { session: session.to_string() });
        self.close_network(session, target, &c);
        c.agents.close(session, |a| self.give_agent(target, a));
        // Последним: первый документ окна грузится уже без перехвата и настроек этой сессии.
        self.release_window(session, target);
    }

    fn session_paused(&self, session: &str, target: &str) {
        if let Some(e) = self.lock().pages.get_mut(target) {
            e.waiting.insert(session.to_string());
        }
    }

    fn session_resumed(&self, session: &str, target: &str) {
        self.release_window(session, target);
    }

    fn page_session_command(&self, target: &str, method: &str, p: &Value) -> Result<PageReply, CdpError> {
        let mut r = PageReply { result: json!({}), ..Default::default() };
        match method {
            // Сессия страницы: цель — сама страница, `targetId` не нужен.
            "Browser.getWindowForTarget" => {
                let tid = p.get("targetId").and_then(Value::as_str).unwrap_or(target);
                return self.browser_command_in(0, method, &json!({"targetId": tid})).map(|result| PageReply { result, ..Default::default() });
            }
            "Browser.getWindowBounds" | "Browser.setWindowBounds" => {
                return self.browser_command_in(0, method, p).map(|result| PageReply { result, ..Default::default() });
            }
            "Page.enable" => {
                if let Some(e) = self.lock().pages.get_mut(target) {
                    e.page_enabled = true;
                }
            }
            "Page.disable" => {
                if let Some(e) = self.lock().pages.get_mut(target) {
                    e.page_enabled = false;
                }
            }
            "Page.setLifecycleEventsEnabled" => {
                if p.get("enabled").and_then(Value::as_bool) == Some(true) {
                    return self.replay_lifecycle(target, method, None);
                }
            }
            "Network.getResponseBody" => {
                let id = p.get("requestId").and_then(Value::as_str).ok_or_else(|| CdpError::invalid_params("requestId: string value expected"))?;
                let (loader, requested, link) = self.lock().pages.get(target).map(|e| (id32(e.loaders), e.unrequested.is_none(), e.link.clone())).ok_or_else(gone)?;
                let seq = cdpnet::seq_of(id, &loader, requested).ok_or_else(|| CdpError::server(NO_RESOURCE))?;
                let (_, entries) = self.net_entries(target)?;
                // Запрос известен, а тела нет (отказ, тело не прочитано страницей) — другой текст (съёмка 157).
                let entry = entries.iter().find(|e| e.seq == seq).ok_or_else(|| CdpError::server(NO_RESOURCE))?;
                let kept = link.names.2.body(&loader, seq);
                let evicted = link.names.2.evicted(&loader, seq);
                let blocked = entry.duration_ms.is_some() && link.names.2.blocked(&loader, entry);
                let body = if blocked { Some((String::new(), false)) } else { cdpnet::response_body(entry, kept.as_deref().map(Vec::as_slice)) };
                let (body, b64) = body.ok_or_else(|| CdpError::server(if evicted { "Request content was evicted from inspector cache" } else { "No data found for resource with given identifier" }))?;
                r.result = json!({"body": body, "base64Encoded": b64});
            }
            "Network.getRequestPostData" => {
                let id = p.get("requestId").and_then(Value::as_str).ok_or_else(|| CdpError::invalid_params("requestId: string value expected"))?;
                let (loader, requested, link) = self.lock().pages.get(target).map(|e| (id32(e.loaders), e.unrequested.is_none(), e.link.clone())).ok_or_else(gone)?;
                // Тексты — `InspectorNetworkAgent::getRequestPostData` (`inspector_network_agent.cc:2887-2902`).
                let post = cdpnet::seq_of(id, &loader, requested).and_then(|seq| link.names.2.post(&loader, seq));
                let post = post.ok_or_else(|| CdpError::server(NO_POST_RESOURCE))?;
                let PostData::Bytes(body) = post else { return Err(CdpError::server("No post data available for the request")) };
                let (body, b64) = cdpnet::request_post(&body);
                r.result = json!({"postData": body, "base64Encoded": b64});
            }
            "Page.getFrameTree" | "Page.createIsolatedWorld" | "DOM.getFrameOwner" => return self.frames_command(target, method, p),
            "Page.getNavigationHistory" => {
                self.flush_page(target);
                let s = self.lock();
                let e = s.pages.get(target).ok_or_else(gone)?;
                let entries: Vec<Value> = e
                    .history
                    .iter()
                    .map(|h| json!({"id": h.id, "url": h.url, "userTypedURL": h.url, "title": h.title, "transitionType": "typed"}))
                    .collect();
                r.result = json!({"currentIndex": e.current, "entries": entries});
            }
            "Page.getLayoutMetrics" => {
                let m = self.call(target, EVAL_WAIT, op::LayoutMetrics {})?.map_err(CdpError::server)?;
                let get = |k: &str| m.get(k).and_then(Value::as_f64).ok_or_else(|| CdpError::server(format!("layout metric {k} unavailable")));
                let dpr = get("dpr")?;
                let (px, py, vw, vh) = (get("px")?, get("py")?, get("vw")?, get("vh")?);
                let (vx, vy, vpx, vpy, vs) = (get("vx")?, get("vy")?, get("vpx")?, get("vpy")?, get("vs")?);
                // Движок не даёт `scrollWidth/Height` (раскладки нет): область содержимого не меньше окна и берётся по нему.
                let (sw, sh) = (get("sw").unwrap_or(vw).max(vw), get("sh").unwrap_or(vh).max(vh));
                // Клиентская область раскладки — без полосы прокрутки (как `documentElement.clientWidth`): ширина визуального окна.
                let layout = |k: f64| -> Value {
                    let i = |v: f64| (v * k).round() as i64;
                    json!({"pageX": i(px), "pageY": i(py), "clientWidth": i(vw), "clientHeight": i(vh)})
                };
                let visual = |k: f64| {
                    json!({"offsetX": vx * k, "offsetY": vy * k, "pageX": vpx * k, "pageY": vpy * k,
                        "clientWidth": vw * k, "clientHeight": vh * k, "scale": vs, "zoom": 1})
                };
                let rect = |k: f64| json!({"x": 0, "y": 0, "width": sw * k, "height": sh * k});
                r.result = json!({"layoutViewport": layout(dpr), "visualViewport": visual(dpr), "contentSize": rect(dpr),
                    "cssLayoutViewport": layout(1.0), "cssVisualViewport": visual(1.0), "cssContentSize": rect(1.0)});
            }
            "Page.navigate" => {
                let url = p.get("url").and_then(Value::as_str).ok_or_else(|| CdpError::invalid_params("url: string value expected"))?;
                // Переход web-triggerable (`PageTransitionIsWebTriggerable`) без жеста — без `Sec-Fetch-User`
                // (`page_handler.cc:1021-1047`: тип записывается в `LoadURLParams`, жеста у команды нет).
                if is_script(url) {
                    r.result = json!({"frameId": target, "errorText": "net::ERR_ABORTED"});
                    return Ok(r);
                }
                let web = matches!(p.get("transitionType").and_then(Value::as_str), Some("link" | "address_bar" | "form_submit" | "auto_subframe" | "manual_subframe"));
                let client = web.then(|| ClientNav { initiator: json!({"type": "other"}), gesture: false, activation: false, reload: false, request: None, link: true, cache: untra_page::CacheMode::Default, announced: false });
                (r.result, r.after) = self.load_document_as(target, url, None, client)?;
            }
            "Page.reload" => {
                let bypass = p.get("ignoreCache").and_then(Value::as_bool).unwrap_or(false);
                r.after = self.reload_current(target, bypass, false)?;
            }
            "Page.navigateToHistoryEntry" => {
                let id = p.get("entryId").and_then(Value::as_u64).ok_or_else(|| CdpError::invalid_params("entryId: integer value expected"))?;
                // Записи документа — по его истории сейчас (`GoToIndex` Chrome идёт по зафиксированным записям).
                self.flush_page(target);
                let (idx, url, delta) = {
                    let s = self.lock();
                    let e = s.pages.get(target).ok_or_else(gone)?;
                    let idx = e.history.iter().position(|h| h.id == id).ok_or_else(|| CdpError::server("Failed to navigate: invalid history entry"))?;
                    let delta = i32::try_from(idx as i64 - e.current as i64).unwrap_or(i32::MAX);
                    (idx, e.history[idx].url.clone(), delta)
                };
                // Тот же документ или загрузка — решает страница (`Page::traverse_history`, `DetermineActionForHistoryNavigation`):
                // внутри документа — `popstate`/`hashchange` и `Page.navigatedWithinDocument`, без загрузки и событий жизненного цикла.
                if self.call(target, EVAL_WAIT, op::TraverseHistory { delta, settle: TRAVERSE_SETTLE })?.map_err(CdpError::server)? {
                    self.after_script(target);
                } else {
                    (_, r.after) = self.load_document(target, &url, Some(idx))?;
                }
            }
            "DOM.describeNode" => r.result = self.describe_node(target, p)?,
            "DOM.resolveNode" => r.result = self.resolve_node(target, p)?,
            "DOM.scrollIntoViewIfNeeded" => self.scroll_into_view_if_needed(target, p)?,
            "DOM.getContentQuads" => r.result = self.content_quads(target, p)?,
            "Input.dispatchMouseEvent" => self.dispatch_mouse_event(target, p)?,
            "Input.dispatchKeyEvent" => self.dispatch_key_event(target, p)?,
            "Input.insertText" => self.insert_text(target, p)?,
            "DOM.getBoxModel" => r.result = self.box_model(target, p)?,
            "Runtime.evaluate" => r.result = self.evaluate(target, p, None)?.unwrap_or_default(),
            "Runtime.callFunctionOn" => r.result = self.call_function(target, p, None)?.unwrap_or_default(),
            "Runtime.getProperties" => r.result = self.get_properties(target, p)?,
            "Runtime.releaseObject" => {
                let id = parse_object_id(p.get("objectId").ok_or_else(|| de_error("objectId", "string value expected"))?)?;
                self.call(target, EVAL_WAIT, op::ReleaseRemote { context: id.0, handle: id.1 })?.map_err(|e| match e {
                    RemoteError::Failed(m) => CdpError::server(m),
                    RemoteError::Thrown(_) => CdpError::server("release failed"),
                })?;
            }
            "Runtime.releaseObjectGroup" => {
                let g = p.get("objectGroup").and_then(Value::as_str).ok_or_else(|| de_error("objectGroup", "string value expected"))?.to_string();
                self.call(target, EVAL_WAIT, op::ReleaseGroup { group: g })?;
            }
            "Page.addScriptToEvaluateOnNewDocument" => {
                let src = p.get("source").and_then(Value::as_str).ok_or_else(|| de_error("source", "string value expected"))?.to_string();
                let world = p.get("worldName").and_then(Value::as_str).map(str::to_string);
                let now = p.get("runImmediately").and_then(Value::as_bool).unwrap_or(false);
                let id = self.call(target, EVAL_WAIT, op::AddScript { source: src, world, immediately: now })?.map_err(CdpError::server)?;
                if now {
                    self.flush_page(target);
                }
                r.result = json!({"identifier": id.to_string()});
            }
            "Page.removeScriptToEvaluateOnNewDocument" => {
                let id = p.get("identifier").and_then(Value::as_str).ok_or_else(|| de_error("identifier", "string value expected"))?;
                let id = id.parse::<u64>().map_err(|_| CdpError::server("Script not found"))?;
                self.call(target, EVAL_WAIT, op::RemoveScript { id })?.map_err(CdpError::server)?;
            }
            "Emulation.setDefaultBackgroundColorOverride" => {
                let color = background_color(p)?;
                self.call(target, EVAL_WAIT, op::SetBackground { color })?;
            }
            "Page.captureScreenshot" => {
                let params = screenshot_params(p)?;
                let bytes = self.call(target, EVAL_WAIT, op::Screenshot { params })?.map_err(screenshot_error)?.0;
                r.result = json!({"data": cdpnet::base64(&bytes)});
            }
            "Emulation.setDeviceMetricsOverride" => {
                self.emulate(target, EmuOp::SetMetrics(device_metrics(p)?))?;
                self.resized(target, &mut r);
            }
            "Emulation.clearDeviceMetricsOverride" => {
                self.emulate(target, EmuOp::ClearMetrics)?;
                self.resized(target, &mut r);
            }
            "Emulation.setEmulatedMedia" => {
                let media = p.get("media").and_then(Value::as_str).unwrap_or("").to_string();
                let mut features = Vec::new();
                for (i, f) in p.get("features").and_then(Value::as_array).into_iter().flatten().enumerate() {
                    let s = |k: &str| {
                        f.get(k).and_then(Value::as_str).map(str::to_string).ok_or_else(|| de_error(&format!("features[{i}].{k}"), "string value expected"))
                    };
                    features.push((s("name")?, s("value")?));
                }
                self.emulate(target, EmuOp::Media(media, features))?
            }
            "Emulation.setTouchEmulationEnabled" => {
                let on = p.get("enabled").and_then(Value::as_bool).ok_or_else(|| CdpError::invalid_params("enabled: boolean value expected"))?;
                let n = int32(p.get("maxTouchPoints"), "maxTouchPoints")?;
                self.emulate(target, EmuOp::Touch(on, n))?
            }
            "Emulation.setScriptExecutionDisabled" => {
                let off = p.get("value").and_then(Value::as_bool).ok_or_else(|| CdpError::invalid_params("value: boolean value expected"))?;
                self.emulate(target, EmuOp::Scripts(off))?
            }
            "Emulation.setFocusEmulationEnabled" => {
                let on = p.get("enabled").and_then(Value::as_bool).ok_or_else(|| CdpError::invalid_params("enabled: boolean value expected"))?;
                self.emulate(target, EmuOp::Focus(on))?
            }
            "Network.getAllCookies" => r.result = json!({"cookies": cdpctx::all(self.jar_of(target)?.client().cookies())}),
            "Network.setCookies" => cdpctx::set_all(self.jar_of(target)?.client().cookies(), p.get("cookies").unwrap_or(&Value::Null))?,
            "Network.setCookie" => r.result = json!({"success": cdpctx::set_one(self.jar_of(target)?.client().cookies(), p)?}),
            "Network.deleteCookies" => cdpctx::delete(self.jar_of(target)?.client().cookies(), p)?,
            "Network.clearBrowserCookies" => self.jar_of(target)?.client().cookies().clear(),
            "Emulation.setLocaleOverride" => cdpctx::check_locale(&self.profile, p)?,
            "Emulation.setGeolocationOverride" => cdpctx::check_geolocation(p)?,
            m if m.starts_with("Emulation.") => return Err(unsupported(m)),
            m => return Err(CdpError::not_found(m)),
        }
        Ok(r)
    }
}

/// `javascript:` — навигации нет: рендерер исполняет скрипт, документ остаётся, `Page.navigate` отвечает `net::ERR_ABORTED`
/// (съёмка 157). Исполнение — долг `dom`.
fn is_script(url: &str) -> bool {
    untra_page::Url::parse(url).is_ok_and(|u| u.scheme() == "javascript")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Рассылка застала замок цели занятым: снявший его будит её, даже если сам был не командой.
    #[test]
    fn gate_wakes_the_flush_it_kept_out() {
        let (wake, woken) = sync_channel(1);
        let gate = Gate::new(Arc::new(PageLink::new(wake, sync_channel(1).0)));
        drop(gate.enter());
        assert!(woken.try_recv().is_err(), "будить некого");
        let held = gate.enter();
        assert!(gate.enter_or_defer().is_none());
        assert!(woken.try_recv().is_err(), "замок ещё занят");
        drop(held);
        assert!(woken.try_recv().is_ok(), "рассылка не разбужена");
        assert!(gate.enter_or_defer().is_some());
        assert!(woken.try_recv().is_err(), "рассылка вошла сама");
    }

    /// Переход на соседнее имя начался, а поток страницы погиб: загрузка кончается, как у неудачной навигации.
    #[test]
    fn dead_page_ends_the_name_redirect() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
        let profile = untra_profile::load(&std::fs::read_to_string(path).unwrap()).unwrap();
        let loader = Arc::new(NetLoader::start(untra_net::Client::builder(profile.clone())).unwrap());
        let storage = untra_page::StorageNamespace::with_backend(Arc::new(untra_web::MemoryBackend::new()));
        let b = CdpBackend::new(loader, storage, Arc::new(profile), None);
        let hub = untra_cdp::Hub::new();
        b.set_hub(hub.clone());
        let id = Backend::create_page(&*b, "about:blank", None).unwrap().id;
        let (_, mut events) = hub.subscribe();
        let url = "https://www.example.com/";
        let note = LogRec { source: "other".into(), level: "info".into(), text: String::new(), time: SystemTime::now(), url: None, request: None };
        {
            let mut s = b.lock();
            let e = s.pages.get_mut(&id).unwrap();
            e.host.close();
            e.host = Host::Thread(jobs().0);
            e.net.enabled = true;
            e.loading = true;
            e.name_retry = Some(NameRetry { url: url.into(), note });
        }
        let r = b.follow_name(&id).unwrap();
        assert_eq!((&r["frameId"], &r["errorText"]), (&json!(id), &json!("target closed")), "{r}");
        let mut seen = Vec::new();
        while let Ok(e) = events.try_recv() {
            if let TargetEvent::Page { method, params, .. } = &*e {
                seen.push((method.clone(), params["loaderId"].as_str().or(params["requestId"].as_str()).unwrap_or("").to_string()));
            }
        }
        let loader = r["loaderId"].as_str().unwrap().to_string();
        assert_eq!(
            seen,
            [
                ("Network.requestWillBeSent".to_string(), loader.clone()),
                ("Network.loadingFailed".to_string(), loader),
                ("Page.frameStoppedLoading".to_string(), String::new()),
            ]
        );
        assert!(!b.lock().pages[&id].loading);
    }

    /// Повтор `POST` записи идёт от происхождения её инициатора: по адресу `about:blank` его не вывести.
    #[test]
    fn replay_keeps_the_initiator_origin() {
        let post = SentPost {
            post: untra_page::NavigationPost { body: b"q=1".to_vec(), content_type: "text/plain".into() },
            initiator_url: "about:blank".into(),
            initiator_origin: "https://a.test".into(),
        };
        let nav = HistEntry { post: Some(post), ..Default::default() }.replay("https://b.test/p").unwrap();
        assert_eq!((nav.initiator_url.as_str(), nav.initiator_origin.as_str()), ("about:blank", "https://a.test"));
    }

    /// Метод записи после редиректов `POST` (`redirect_info.cc:19-33`).
    #[test]
    fn method_after_follows_redirect_statuses() {
        let table: [(&[u16], &str); 9] = [
            (&[], "POST"),
            (&[302], "GET"),
            (&[303], "GET"),
            (&[301], "GET"),
            (&[307], "POST"),
            (&[308], "POST"),
            (&[301, 307], "GET"),
            (&[307, 302], "GET"),
            (&[307, 308], "POST"),
        ];
        for (statuses, want) in table {
            assert_eq!(method_after(statuses), want, "{statuses:?}");
        }
    }

    /// Страницу заменили раньше, чем забрали её последний отрезок: `document.open()` в нём сообщается с прежним
    /// `loaderId`, без `frameStoppedLoading` — вкладку грузит уже новая навигация.
    #[test]
    fn replaced_page_reports_its_last_lifecycle() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
        let profile = untra_profile::load(&std::fs::read_to_string(path).unwrap()).unwrap();
        let loader = Arc::new(NetLoader::start(untra_net::Client::builder(profile.clone())).unwrap());
        let storage = untra_page::StorageNamespace::with_backend(Arc::new(untra_web::MemoryBackend::new()));
        let b = CdpBackend::new(loader, storage, Arc::new(profile), None);
        let hub = untra_cdp::Hub::new();
        b.set_hub(hub.clone());
        let id = b.create_page("about:blank", None).unwrap().id;
        // С первой рассылки страница копит отрезки.
        b.flush_page(&id);
        let left = 7;
        {
            let mut s = b.lock();
            let e = s.pages.get_mut(&id).unwrap();
            (e.left, e.loading) = (left, true);
        }
        let (_, mut events) = hub.subscribe();
        let Host::Thread(tx) = b.host(&id).unwrap() else { panic!("страница не на потоке") };
        let (rtx, rrx) = channel();
        // Одним заданием потока страницы: забрать отрезок между записью и заменой некому.
        let _ = tx.send(Job::Run(Box::new(move |p| {
            let write = "document.open(); document.write('<p>x'); document.close()";
            let wrote = p.evaluate_remote(None, write, &RemoteOptions::default()).0.is_ok();
            let next = untra_page::Url::parse("about:blank?next").unwrap();
            let went = p.navigate_cdp(&next, SETTLE, true, untra_page::CacheMode::Default).map(drop);
            rtx.send((wrote, went)).unwrap();
        })));
        assert_eq!(rrx.recv().unwrap(), (true, Ok(())));
        b.flush_turns(&id, false);
        let mut seen = Vec::new();
        while let Ok(e) = events.try_recv() {
            if let TargetEvent::Page { method, params, .. } = &*e {
                let loader = params["loaderId"].as_str().or(params["frame"]["loaderId"].as_str()).unwrap_or("");
                seen.push((method.clone(), loader.to_string()));
            }
        }
        for method in ["Page.documentOpened", "Page.lifecycleEvent"] {
            assert!(seen.contains(&(method.to_string(), id32(left))), "{method}: {seen:?}");
        }
        assert!(!seen.iter().any(|(m, _)| m == "Page.frameStoppedLoading"), "{seen:?}");
    }

    /// Команда, заставшая объявленный переход на соседнее имя, исполняется в его документе.
    #[test]
    fn command_follows_the_announced_redirect() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
        let profile = untra_profile::load(&std::fs::read_to_string(path).unwrap()).unwrap();
        let loader = Arc::new(NetLoader::start(untra_net::Client::builder(profile.clone())).unwrap());
        let storage = untra_page::StorageNamespace::with_backend(Arc::new(untra_web::MemoryBackend::new()));
        let b = CdpBackend::new(loader, storage, Arc::new(profile), None);
        let id = b.create_page("about:blank", None).unwrap().id;
        b.session_opened("S", &id);
        let note = LogRec { source: "other".into(), level: "info".into(), text: String::new(), time: SystemTime::now(), url: None, request: None };
        b.lock().pages.get_mut(&id).unwrap().name_retry = Some(NameRetry { url: "about:blank?next".into(), note });
        let r = b.page_session_command_later("S", &id, "Runtime.evaluate", &json!({"expression": "location.href"}), 1);
        let r = r.map_err(|e| e.message).unwrap().result;
        assert_eq!(r["result"]["value"], "about:blank?next", "{r}");
    }

    /// Навигацию прервали между её началом здесь и началом запроса документа у загрузчика (номер навигации там свой):
    /// перехода на соседнее имя нет. Без прерывания тот же отказ к нему приводит.
    #[test]
    fn interruption_before_the_document_request_ends_the_redirect() {
        use crate::netloader::www;
        let rt = tokio::runtime::Runtime::new().unwrap();
        let s = rt.block_on(www::serve(&[www::HOSTS[1]], www::Leaf::Good, 200, &[], Duration::ZERO));
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
        let profile = untra_profile::load(&std::fs::read_to_string(path).unwrap()).unwrap();
        let resolve = format!("{}:{}:127.0.0.1", www::HOSTS[1], s.port).parse().unwrap();
        let client = untra_net::Client::builder(profile.clone()).allow_private(true).ca_pem(s.ca_pem.clone().into_bytes()).resolve(resolve);
        let storage = untra_page::StorageNamespace::with_backend(Arc::new(untra_web::MemoryBackend::new()));
        let b = CdpBackend::new(Arc::new(NetLoader::start(client).unwrap()), storage, Arc::new(profile), None);
        let id = b.create_page("about:blank", None).unwrap().id;
        let names = b.lock().pages[&id].link.names.clone();
        let url = format!("https://{}:{}/a", www::HOSTS[0], s.port);
        let refusal = untra_net::CertificateName { url: url.clone(), only_error: true, dns_names: vec![www::HOSTS[1].into()], text: String::new() };
        for interrupted in [false, true] {
            names.begin();
            if interrupted {
                b.cancel_name(&id, false);
            }
            names.failed(names.begin(), &url, &untra_net::NetError::CertificateName(refusal.clone()));
            let started = b.retry_name(&id, &url, "net::ERR_CERT_COMMON_NAME_INVALID");
            assert_eq!(started.is_some(), !interrupted, "{started:?}");
        }
    }

    /// Прерывание, пришедшее, пока начатая навигация ждала очереди к странице, пробу не даёт начать, даже если к странице
    /// попало раньше неё; пришедшее до навигации её не касается.
    #[test]
    fn interruption_of_a_waiting_navigation() {
        use crate::netloader::www;
        let rt = tokio::runtime::Runtime::new().unwrap();
        let s = rt.block_on(www::serve(&[www::HOSTS[1]], www::Leaf::Good, 200, &[], Duration::ZERO));
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
        let profile = untra_profile::load(&std::fs::read_to_string(path).unwrap()).unwrap();
        let mut client = untra_net::Client::builder(profile.clone()).allow_private(true).ca_pem(s.ca_pem.clone().into_bytes());
        for host in www::HOSTS {
            client = client.resolve(format!("{host}:{}:127.0.0.1", s.port).parse().unwrap());
        }
        let storage = untra_page::StorageNamespace::with_backend(Arc::new(untra_web::MemoryBackend::new()));
        let b = CdpBackend::new(Arc::new(NetLoader::start(client).unwrap()), storage, Arc::new(profile), None);
        let id = b.create_page("about:blank", None).unwrap().id;
        for session in ["S", "T"] {
            b.session_opened(session, &id);
        }
        let to = json!({"url": format!("https://{}:{}/a", www::HOSTS[0], s.port)});
        let run = |session: &str, method: &str, p: &Value, arrived| {
            let starts = b.page_command_starts(session, &id, method, p, arrived);
            starts.then(|| b.page_session_command_later(session, &id, method, p, 1).map_err(|e| e.message).unwrap().result)
        };
        let arrive = |method: &str, p: &Value| b.page_command_arrived(&id, method, p).unwrap();
        let (stop, none) = ("Page.stopLoading", json!({}));

        let nav = arrive("Page.navigate", &to);
        let after = arrive(stop, &none);
        assert!(run("T", stop, &none, after).is_some());
        let r = run("S", "Page.navigate", &to, nav).unwrap();
        assert_eq!(r["errorText"], "net::ERR_CERT_COMMON_NAME_INVALID", "остановка после навигации: {r}");

        // Команда своей очереди той же сессии попала к странице между началом навигации и её исполнением.
        let nav = arrive("Page.navigate", &to);
        let after = arrive(stop, &none);
        assert!(b.page_command_starts("S", &id, "Page.navigate", &to, nav));
        let _ = b.page_session_command_later("S", &id, "Performance.getMetrics", &none, 1);
        assert!(run("T", stop, &none, after).is_some());
        let r = b.page_session_command_later("S", &id, "Page.navigate", &to, 1).map_err(|e| e.message).unwrap().result;
        assert_eq!(r["errorText"], "net::ERR_CERT_COMMON_NAME_INVALID", "обогнавшая команда: {r}");

        let before = arrive(stop, &none);
        let nav = arrive("Page.navigate", &to);
        assert!(run("T", stop, &none, before).is_none(), "остановка старше навигации исполнена");
        let r = run("S", "Page.navigate", &to, nav).unwrap();
        assert_eq!(r["errorText"], "net::ERR_ABORTED", "остановка до навигации: {r}");
        assert!(b.lock().pages[&id].starting.is_empty(), "записи исполненных навигаций остались");
    }

    /// Срок команды странице одинаков для клиента в обоих режимах: текст и код потока страницы.
    #[cfg(unix)]
    #[test]
    fn engine_timeout_reads_as_thread_timeout() {
        let thread = wait_error(std::sync::mpsc::RecvTimeoutError::Timeout);
        let engine = engine_error(CallError::Timeout);
        assert_eq!((engine.code, engine.message.as_str()), (thread.code, SLOW_PAGE));
        assert_eq!(engine_error(CallError::Failed("engine stopped".into())).message, "engine stopped");
    }

    /// Команды `Network.*` и `Fetch.*`, начатые после отсоединения своей сессии, цели ничего не оставляют: ни перехвата,
    /// ни обхода кэша, ни блоков, ни заголовков.
    #[test]
    fn network_commands_after_detach_leave_nothing() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
        let profile = untra_profile::load(&std::fs::read_to_string(path).unwrap()).unwrap();
        let loader = Arc::new(NetLoader::start(untra_net::Client::builder(profile.clone())).unwrap());
        let storage = untra_page::StorageNamespace::with_backend(Arc::new(untra_web::MemoryBackend::new()));
        let b = CdpBackend::new(loader, storage, Arc::new(profile), None);
        let id = b.create_page("about:blank", None).unwrap().id;
        let cache = b.lock().pages[&id].cache.clone();
        let state = || (cache.fetch.intercepts(), cache.state.bypass(false), !cache.extra.headers().is_empty());
        for (open, left) in [(true, (true, true, true)), (false, (false, false, false))] {
            b.session_opened("S", &id);
            if !open {
                b.session_closed("S", &id);
            }
            for (method, p) in [
                ("Network.enable", json!({})),
                ("Network.setCacheDisabled", json!({"cacheDisabled": true})),
                ("Network.setExtraHTTPHeaders", json!({"headers": {"x-extra": "1"}})),
                ("Fetch.enable", json!({"patterns": [{"urlPattern": "*"}]})),
            ] {
                let r = b.page_session_command_later("S", &id, method, &p, 1);
                assert!(r.is_ok(), "{method}: {:?}", r.err());
            }
            assert_eq!(state(), left, "сессия открыта: {open}");
            b.session_closed("S", &id);
            assert!(!copies(&b, &id), "сессия открыта: {open}");
        }
    }

    /// Цель копирует сетевые сведения: запрос получает запись.
    fn copies(b: &CdpBackend, id: &str) -> bool {
        let link = b.lock().pages[id].link.clone();
        let facts = &link.names.2;
        let before = facts.last();
        facts.asked(&untra_page::Request::navigation(untra_page::Url::parse("http://h/a").unwrap()));
        facts.last() != before
    }

    /// `Network` цели включён, пока его держит хотя бы одна сессия: ни выключение, ни обрыв одной другой не касаются.
    #[test]
    fn network_lives_while_a_session_holds_it() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
        let profile = untra_profile::load(&std::fs::read_to_string(path).unwrap()).unwrap();
        let loader = Arc::new(NetLoader::start(untra_net::Client::builder(profile.clone())).unwrap());
        let storage = untra_page::StorageNamespace::with_backend(Arc::new(untra_web::MemoryBackend::new()));
        let b = CdpBackend::new(loader, storage, Arc::new(profile), None);
        let id = b.create_page("about:blank", None).unwrap().id;
        let run = |session: &str, method: &str| {
            let r = b.page_session_command_later(session, &id, method, &json!({}), 1);
            assert!(r.is_ok(), "{method}: {:?}", r.err());
        };
        let sends = || b.lock().pages[&id].net.enabled;
        // Первый же запрос новой цели ждёт своих сведений.
        assert!(b.lock().pages[&id].link.names.2.in_flight(&cdpnet::tests::entry(0, "fetch", "http://h/a", false)));
        for s in ["S", "T", "U"] {
            b.session_opened(s, &id);
        }
        run("S", "Network.enable");
        run("S", "Network.enable");
        run("T", "Network.enable");
        // Сессия без `Network` выключить его другим не может.
        run("U", "Network.disable");
        b.session_closed("U", &id);
        assert!(copies(&b, &id) && sends());
        b.session_closed("S", &id);
        assert!(copies(&b, &id) && sends());
        run("T", "Network.disable");
        assert!(!copies(&b, &id) && !sends());
        run("T", "Network.enable");
        assert!(copies(&b, &id) && sends());
        b.session_closed("T", &id);
        assert!(!copies(&b, &id) && !sends());
    }

    /// Включение, дождавшееся очереди рассылки уже после отсоединения, закрытую сессию не возвращает — ни в учёт цели,
    /// ни в подписки страницы.
    #[test]
    fn enable_after_detach_leaves_no_session() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
        let profile = untra_profile::load(&std::fs::read_to_string(path).unwrap()).unwrap();
        let loader = Arc::new(NetLoader::start(untra_net::Client::builder(profile.clone())).unwrap());
        let storage = untra_page::StorageNamespace::with_backend(Arc::new(untra_web::MemoryBackend::new()));
        let b = CdpBackend::new(loader, storage, Arc::new(profile), None);
        let id = b.create_page("about:blank", None).unwrap().id;
        let turns = b.turns(&id).unwrap();
        for method in ["Runtime.enable", "Log.enable", "Page.enable"] {
            b.session_opened("S", &id);
            let held = turns.lock().unwrap();
            let idle = Arc::strong_count(&turns);
            let r = std::thread::scope(|s| {
                let enable = s.spawn(|| b.page_session_command_later("S", &id, method, &json!({}), 1));
                // Команда взяла очередь рассылки и ждёт её замка.
                while Arc::strong_count(&turns) == idle {
                    std::thread::sleep(Duration::from_millis(1));
                }
                b.session_closed("S", &id);
                drop(held);
                enable.join().unwrap()
            });
            assert!(r.is_ok(), "{method}: {:?}", r.err());
            let known = b.lock().pages[&id].enabled.contains_key("S");
            let Host::Thread(tx) = b.host(&id).unwrap() else { panic!("страница не на потоке") };
            let (rtx, rrx) = channel();
            let _ = tx.send(Job::Run(Box::new(move |p| rtx.send(p.listens("S")).unwrap())));
            assert_eq!((known, rrx.recv().unwrap()), (false, false), "{method}: (учёт цели, подписки страницы)");
        }
    }

    /// Кадр для окна снимается, когда команд в очереди нет: стоявшая до пробуждения исполняется раньше него.
    #[test]
    fn a_queued_command_runs_before_the_frame() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/windows-x64-cft157-ref.json");
        let profile = untra_profile::load(&std::fs::read_to_string(path).unwrap()).unwrap();
        let loader = Arc::new(NetLoader::start(untra_net::Client::builder(profile.clone())).unwrap());
        let storage = untra_page::StorageNamespace::with_backend(Arc::new(untra_web::MemoryBackend::new()));
        let b = CdpBackend::new(loader, storage, Arc::new(profile), None);
        let hub = crate::show::Hub::new();
        b.set_show(hub.clone());
        let id = b.create_page("about:blank", None).unwrap().id;
        let Host::Thread(tx) = b.host(&id).unwrap() else { panic!("страница не на потоке") };
        let shown = hub.current().unwrap();
        let watch = shown.watch.clone();
        let (go, gate) = channel::<()>();
        let (opened, open) = channel();
        let _ = tx.send(Job::Run(Box::new(move |p| {
            opened.send(p.navigate(&untra_page::Url::parse("about:blank").unwrap(), Duration::from_secs(5)).is_ok()).unwrap();
            gate.recv().unwrap();
        })));
        assert!(open.recv().unwrap(), "страница не открылась");
        shown.ask(300, 200);
        let (seen, early) = channel();
        let w = watch.clone();
        let _ = tx.send(Job::Run(Box::new(move |_| seen.send(w.take_frame().is_some()).unwrap())));
        go.send(()).unwrap();
        assert!(!early.recv().unwrap(), "кадр раньше команды");
        let end = std::time::Instant::now() + Duration::from_secs(20);
        while watch.take_frame().is_none() {
            assert!(std::time::Instant::now() < end, "кадра нет и после команды");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
