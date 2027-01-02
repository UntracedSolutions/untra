//! Страница полного режима для инструментов `navigate`, `snapshot`, `evaluate`,
//! `console_messages` и прочих: изолят V8 и страница не `Send`, поэтому они живут
//! на своём потоке (создаются там фабрикой [`PageFactory`]), а сервер обменивается
//! с потоком сообщениями «запрос — ответ» со сроком. Зависшая или упавшая страница
//! не роняет сервер: поток брошен, следующий `navigate` начнёт новый.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, mpsc};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use url::Url;

use crate::capture::{CapturePage, ConsoleItem, NetRequest, RequestScope, RequestState, Requests, SocketFrame, url_matches};

/// Итог `navigate`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Navigated {
    /// Итоговый URL документа (после редиректов).
    pub url: String,
    pub status: Option<u16>,
    pub title: String,
    /// Число ошибок скриптов страницы с загрузки.
    pub errors: usize,
    /// Цикл событий опустел до срока `wait_ms` (иначе страница ещё работала).
    pub settled: bool,
    /// Препятствие на главном документе (`untra_net::obstacle`); `None` — нет.
    pub obstacle: Option<untra_net::obstacle::Obstacle>,
}

/// Начало текста ошибки навигации, не получившей ответа, после которой прежняя страница осталась открытой.
pub const PAGE_KEPT: &str = "the page did not change, ";

/// Результат `evaluate`: значение как JSON или описание несериализуемого.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Evaluated {
    Json(String),
    Opaque(String),
}

/// Узел снимка дерева документа (то, что отдаёт страница).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SnapNode {
    Text(String),
    Element {
        tag: String,
        attrs: Vec<(String, String)>,
        children: Vec<SnapNode>,
    },
}

/// Снимок документа: корни — дети документа.
#[derive(Clone, Debug)]
pub struct SnapshotTree {
    pub url: String,
    pub title: String,
    pub nodes: Vec<SnapNode>,
    /// Дерево обрезано пределами страницы.
    pub truncated: bool,
    /// Идентичность документа (`snapshot_refs`): другая — документ загружен заново; одна — тот же
    /// (в том числе после `pushState`). 0 — страница признака не даёт.
    pub document: u64,
}

/// Ошибки страницы с навигации.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConsoleLog {
    pub total: usize,
    pub messages: Vec<String>,
}

/// Ключ атрибута `SnapNode::Element`, которым страница отдаёт ссылку на элемент
/// (`snapshot_refs`): значение — десятичный `ref_id`. Имя не бывает у настоящего атрибута
/// (пробел), поэтому с атрибутами страницы не смешивается.
pub const REF_ATTR: &str = " ref";

/// Запись журнала запросов страницы.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetRecord {
    pub method: String,
    pub url: String,
    pub status: Option<u16>,
    pub resource_type: String,
    pub failed: Option<String>,
    pub bytes: u64,
    pub duration_ms: Option<u64>,
}

/// Итог действия ввода.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Clicked {
    /// Страница вкладки ушла или сменила адрес; новая вкладка — не навигация этой.
    pub navigated: bool,
    pub url: String,
    /// Новые вкладки, о которых попросила страница.
    pub tabs: Vec<NewTab>,
    /// Диалоги страницы с прошлого действия; показать их некому, ответ — отказ.
    pub dialogs: Vec<Dialog>,
}

/// Диалог страницы (`alert`, `confirm`, `prompt`) и его текст.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dialog {
    pub kind: String,
    pub message: String,
}

impl Clicked {
    /// Итог двух действий подряд.
    pub fn then(mut self, next: Clicked) -> Clicked {
        self.navigated |= next.navigated;
        self.url = next.url;
        self.tabs.extend(next.tabs);
        self.dialogs.extend(next.dialogs);
        self
    }

    /// Вкладка, ставшая текущей из-за действия.
    pub(crate) fn current_tab(&self) -> Option<u32> {
        self.tabs.iter().rev().find_map(|t| match t {
            NewTab::Opened { id, active: true, .. } => Some(*id),
            _ => None,
        })
    }
}

/// Чем кончилась просьба страницы открыть новую вкладку (`target=_blank`, форма, щелчок с модификатором).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NewTab {
    Opened { id: u32, url: String, active: bool },
    /// Без жеста пользователя: всплывающее окно, Chrome его блокирует.
    Blocked { url: String },
    /// Документ не загрузился, вкладки нет.
    Failed { url: String, error: String },
    /// Ещё `count` просьб сверх предела: не открыты, адреса не сохранены; `blocked` — были без жеста.
    Skipped { count: u32, blocked: bool },
}

/// Просьба страницы открыть новую вкладку ([`PageBackend::take_tab_requests`]).
pub struct TabRequest {
    pub url: String,
    /// Вкладка не становится текущей (Ctrl+щелчок, средняя кнопка).
    pub background: bool,
    /// Жеста пользователя у страницы не было.
    pub blocked: bool,
    /// Сколько таких же просьб после этой отброшено сверх предела.
    pub skipped: u32,
    /// Запрос целиком; его понимает [`PageBackend::open_tab_request`] страницы той же фабрики.
    pub request: Box<dyn std::any::Any + Send>,
}

/// Режим ввода (ADR 016 п.6): `Human` — движение, паузы и набор как у человека (умолчание),
/// `Fast` — та же полная цепочка событий с минимальными правдоподобными задержками.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InputMode {
    #[default]
    Human,
    Fast,
}

/// Итог `scroll`: положение прокрутки документа, CSS-пиксели, и что сдвинулось.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scrolled {
    pub x: f64,
    pub y: f64,
    /// Сдвинулось окно.
    pub page: bool,
    /// Сдвинулась область под указателем, а не окно.
    pub inner: bool,
    /// Дальше в эту сторону под указателем ничего не прокручивается.
    pub end: bool,
}

/// Вкладка сессии.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabInfo {
    pub id: u32,
    pub url: String,
    pub title: String,
    pub active: bool,
    /// Препятствие на документе вкладки после открытия по URL (`tabs` new).
    pub obstacle: Option<untra_net::obstacle::Obstacle>,
}

/// Формат снимка экрана.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShotFormat {
    Png,
    Jpeg,
}

impl ShotFormat {
    pub fn mime(self) -> &'static str {
        match self {
            ShotFormat::Png => "image/png",
            ShotFormat::Jpeg => "image/jpeg",
        }
    }
}

/// Параметры `screenshot`: `quality` 1..=100 только у JPEG; `full_page` — весь документ, а не окно.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShotOptions {
    pub format: ShotFormat,
    pub quality: Option<u8>,
    pub full_page: bool,
}

/// Снимок: байты и то, чего к нему не дождались на всей странице, — вид (`image`, `font`) и адрес.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Shot {
    pub bytes: Vec<u8>,
    pub unloaded: Vec<(String, String)>,
}

/// Запись журнала консоли: `level` — `log`, `info`, `warn`, `error`, `debug`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsoleEntry {
    pub level: String,
    pub text: String,
}

/// Отказ [`PageBackend::traverse`] по умолчанию: по нему сервер берёт свой журнал адресов.
pub(crate) const TRAVERSE_UNSUPPORTED: &str = "history traversal is not supported by this page backend";

/// Отказ [`PageBackend::on_tab`] по умолчанию: у бэкенда нет вкладок, единственная страница — вкладка 0.
const ON_TAB_UNSUPPORTED: &str = "tabs are not supported by this page backend";

/// `localStorage` по источникам: (источник, пары «ключ, значение»).
pub type LocalStorage = Vec<(String, Vec<(String, String)>)>;

/// Задание [`PageBackend::on_tab`]: вызов над страницей вкладки.
pub type TabJob = Box<dyn FnOnce(&mut dyn PageBackend) + Send>;

fn unsupported<T>(what: &str) -> Result<T, String> {
    Err(format!("{what} is not supported by this page backend"))
}

/// Состояние элемента по CSS-селектору (первое совпадение в документе).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElementState {
    /// Нет в документе.
    Absent,
    /// Есть в документе, но не виден (`display: none`, `visibility: hidden`, нулевой размер).
    Hidden,
    /// Есть и виден.
    Visible,
}

/// Состояние, которого ждёт `wait_for` по селектору (как `state` у `waitForSelector` в Playwright).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SelState {
    Attached,
    Detached,
    Visible,
    Hidden,
}

impl SelState {
    pub(crate) fn parse(s: &str) -> Option<SelState> {
        Some(match s {
            "attached" => SelState::Attached,
            "detached" => SelState::Detached,
            "visible" => SelState::Visible,
            "hidden" => SelState::Hidden,
            _ => return None,
        })
    }

    fn holds(self, e: ElementState) -> bool {
        match self {
            SelState::Attached => e != ElementState::Absent,
            SelState::Detached => e == ElementState::Absent,
            SelState::Visible => e == ElementState::Visible,
            SelState::Hidden => e != ElementState::Visible,
        }
    }
}

/// Страница на своём потоке. Ошибка — текст для модели (по-английски).
pub trait PageBackend: CapturePage {
    /// Открыть `url` вместо текущей страницы и ждать простоя цикла не дольше `wait`.
    fn navigate(&mut self, url: &Url, wait: Duration) -> Result<Navigated, String>;
    /// Срок ответа на следующий вызов сервера, отсчёт — с этого мига. `true` — бэкенд держит его сам: ответит
    /// (или откажет) к сроку, и молчание одной его страницы не занимает остальных.
    fn set_deadline(&mut self, _limit: Duration) -> bool {
        false
    }
    /// Снимок текущей страницы (нативный обход дерева).
    fn snapshot(&mut self) -> Result<SnapshotTree, String>;
    /// Выражение в текущей странице; ошибка скрипта — `Err` с текстом исключения.
    fn evaluate(&mut self, expression: &str, await_promise: bool) -> Result<Evaluated, String>;
    /// Ошибки текущей страницы.
    fn console(&mut self) -> Result<ConsoleLog, String>;
    /// Закрыть текущую страницу; `false` — страницы не было.
    fn close(&mut self) -> bool;
    /// Обход истории сеанса вкладки на `delta` записей, как `history.go(delta)` в Chrome: запись того же
    /// документа — без загрузки (`popstate`, `hashchange`), другого — загрузка документа записи; `0` —
    /// перезагрузка текущей записи. Ждать простоя не дольше `wait`. По умолчанию — отказ «not supported»:
    /// сервер тогда загружает адрес из своего журнала.
    fn traverse(&mut self, _delta: i64, _wait: Duration) -> Result<Navigated, String> {
        Err(TRAVERSE_UNSUPPORTED.into())
    }
    /// Снимок со ссылками на элементы (атрибут [`REF_ATTR`]); по умолчанию — снимок без ссылок.
    fn snapshot_refs(&mut self) -> Result<SnapshotTree, String> {
        self.snapshot()
    }
    /// Журнал запросов страницы с навигации, в порядке начала.
    fn network(&mut self) -> Result<Vec<NetRecord>, String> {
        Err("the network log is not available in this page backend".into())
    }
    /// Запросы без исхода; `None` — страница не ведёт счёт.
    fn pending_requests(&mut self) -> Option<usize> {
        None
    }
    /// Клик по элементу ссылки `ref_id` (доверенный ввод страницы).
    fn click(&mut self, _ref_id: u32) -> Result<Clicked, String> {
        Err("click is not supported by this page backend".into())
    }
    /// Дать странице до `wait` на цикл событий (таймеры, сеть) между опросами `wait_for`.
    /// По умолчанию — ничего: страница тогда меняется только своими вызовами.
    fn pump(&mut self, _wait: Duration) {}
    /// Когда цикл событий страницы снова займётся работой без вызовов (таймер, задача, ответ сети):
    /// `None` — работы нет, иначе через сколько (ноль — сейчас). По нему поток страницы прокачивает
    /// её между заданиями ([`next_job`]). По умолчанию `None`: страница меняется только своими
    /// вызовами (или её цикл крутит другой поток, как у движка в отдельном процессе).
    fn next_work(&mut self) -> Option<Duration> {
        None
    }
    /// Исполнить переход, который страница начала сама (скрипт, таймер), если он запрошен: без ввода и вызовов
    /// инструментов его больше некому забрать. По умолчанию — ничего.
    fn follow_page(&mut self) {}
    /// Заполнить поле элемента `ref_id`: фокус, выделение, вставка (`insertFromPaste`).
    fn fill(&mut self, _ref_id: u32, _text: &str, _mode: InputMode) -> Result<Clicked, String> {
        unsupported("fill")
    }
    /// Набрать `text` посимвольно в элемент `ref_id` (или в сфокусированный); `submit` — затем Enter.
    fn type_text(&mut self, _ref_id: Option<u32>, _text: &str, _submit: bool, _mode: InputMode) -> Result<Clicked, String> {
        unsupported("type")
    }
    /// Нажать клавишу (имя как `KeyboardEvent.key`, с модификаторами через `+`).
    fn press_key(&mut self, _key: &str, _mode: InputMode) -> Result<Clicked, String> {
        unsupported("press_key")
    }
    /// Выбрать в `<select>` элемента `ref_id` варианты по значению или подписи.
    fn select_option(&mut self, _ref_id: u32, _values: &[String], _mode: InputMode) -> Result<Clicked, String> {
        unsupported("fill with values")
    }
    /// Подвести указатель к элементу `ref_id`.
    fn hover(&mut self, _ref_id: u32, _mode: InputMode) -> Result<Clicked, String> {
        unsupported("hover")
    }
    /// Выбрать файлы `paths` в поле `ref_id`; другой элемент нажимается, и файлы получает поле, выбор для которого он открыл.
    fn upload(&mut self, _ref_id: u32, _paths: &[String], _mode: InputMode) -> Result<Clicked, String> {
        unsupported("upload")
    }
    /// Прокрутка колесом: на (`dx`, `dy`) пикселей, а с `ref_id` — пока элемент не станет виден.
    fn scroll(&mut self, _ref_id: Option<u32>, _dx: f64, _dy: f64, _mode: InputMode) -> Result<Scrolled, String> {
        unsupported("scroll")
    }
    /// Новые вкладки, о которых страница просила с прошлого вызова: открывает их владелец вкладок.
    fn take_tab_requests(&mut self) -> Vec<TabRequest> {
        Vec::new()
    }
    /// Загрузить в эту (новую) вкладку документ по запросу другой страницы: [`TabRequest::request`].
    fn open_tab_request(&mut self, _request: Box<dyn std::any::Any + Send>, _wait: Duration) -> Result<Navigated, String> {
        unsupported("tabs")
    }
    /// Новая вкладка (с `url` — открыть и ждать простоя не дольше `wait`); она становится текущей.
    fn tab_new(&mut self, _url: Option<&Url>, _wait: Duration) -> Result<TabInfo, String> {
        unsupported("tabs")
    }
    /// Вкладки сессии по порядку открытия.
    fn tab_list(&mut self) -> Result<Vec<TabInfo>, String> {
        unsupported("tabs")
    }
    /// Сделать вкладку `id` текущей.
    fn tab_select(&mut self, _id: u32) -> Result<TabInfo, String> {
        unsupported("tabs")
    }
    /// Закрыть вкладку `id` (по умолчанию текущую); итог — оставшиеся вкладки.
    fn tab_close(&mut self, _id: Option<u32>) -> Result<Vec<TabInfo>, String> {
        unsupported("tabs")
    }
    /// Снимок экрана текущей страницы, PNG или JPEG.
    fn screenshot(&mut self, _opts: ShotOptions) -> Result<Shot, String> {
        unsupported("screenshot")
    }
    /// Журнал `console.*` и ошибок страницы с навигации; `None` — страница его не ведёт
    /// (остаётся [`PageBackend::console`] только с ошибками).
    fn console_entries(&mut self) -> Result<Option<Vec<ConsoleEntry>>, String> {
        Ok(None)
    }
    /// Счётчик изменений DOM (растёт при любой мутации); `None` — страница не ведёт счёт.
    fn dom_version(&mut self) -> Option<u64> {
        None
    }
    /// Есть ли в документе элемент по CSS-селектору и виден ли он (нативно, без JS страницы);
    /// неверный селектор — `Err`.
    fn query_selector(&mut self, _selector: &str) -> Result<ElementState, String> {
        unsupported("wait_for by selector")
    }
    /// Команда CDP от окна просмотра человека (`--handoff`): `Page.captureScreenshot`, `Page.getLayoutMetrics`,
    /// `Input.dispatchMouseEvent`, `Input.dispatchKeyEvent`; и `Page.printToPDF` инструмента `pdf`. Выполняется на потоке страницы, между заданиями агента.
    fn remote_command(&mut self, _method: &str, _params: &serde_json::Value) -> Result<serde_json::Value, String> {
        unsupported("remote input")
    }
    /// `localStorage` источников, на которых бывали вкладки (формат `storageState` Playwright):
    /// источник и его пары «ключ, значение».
    fn local_storage(&mut self) -> Result<LocalStorage, String> {
        unsupported("localStorage export")
    }
    /// Заменить `localStorage` перечисленных источников. Текст ошибки не содержит значений.
    fn set_local_storage(&mut self, _data: &LocalStorage) -> Result<(), String> {
        unsupported("localStorage import")
    }
    /// Выполнить `job` над страницей вкладки `id` до возврата, не меняя текущую (окно `--handoff` открыто на свою вкладку,
    /// агент тем временем мог перейти на другую); нет вкладки — `Err`, `job` не вызван. Умолчание — бэкенд
    /// без вкладок: тогда поток сессии исполняет задание над самой страницей, если `id` — 0 и `tab_list` — отказ.
    fn on_tab(&mut self, _id: u32, _job: TabJob) -> Result<(), String> {
        Err(ON_TAB_UNSUPPORTED.into())
    }
}

/// Отрезок прокачки страницы между заданиями: задание ждёт не дольше него.
const PUMP_SLICE: Duration = Duration::from_millis(10);

/// Следующее задание потока страницы; пока его нет, цикл событий `page` идёт сам, как у
/// рендерера Chrome (протокол автоматизации на загрузку не влияет): есть работа
/// ([`PageBackend::next_work`]) — ожидание задания до её срока и прокачка отрезками
/// [`PUMP_SLICE`] (ответов сети цикл ждёт в прокачке, не вращаясь); работы нет — ожидание
/// задания без срока. Переход, запрошенный страницей, исполняется до ожидания: следующее задание
/// видит уже новый документ. `None` — канал закрыт.
pub fn next_job<J>(page: &mut dyn PageBackend, rx: &mpsc::Receiver<J>) -> Option<J> {
    loop {
        page.follow_page();
        let Some(due) = page.next_work() else {
            return rx.recv().ok();
        };
        match rx.recv_timeout(due) {
            Ok(job) => return Some(job),
            Err(mpsc::RecvTimeoutError::Disconnected) => return None,
            Err(mpsc::RecvTimeoutError::Timeout) => page.pump(PUMP_SLICE),
        }
    }
}

/// Создаёт страницу на потоке страницы (вызывается на каждом новом потоке).
pub type PageFactory = Box<dyn Fn() -> Box<dyn PageBackend> + Send + Sync>;

pub(crate) enum Op {
    Navigate(Url, Duration),
    Traverse(i64, Duration),
    Snapshot,
    Evaluate(String, bool),
    Console,
    Close,
    WaitFor(WaitCond, Duration),
    SnapshotRefs,
    Network,
    Click(u32),
    Fill(u32, String, InputMode),
    Type(Option<u32>, String, bool, InputMode),
    PressKey(String, InputMode),
    Select(u32, Vec<String>, InputMode),
    Hover(u32, InputMode),
    Upload(u32, Vec<String>, InputMode),
    Scroll(Option<u32>, f64, f64, InputMode),
    TabNew(Option<Url>, Duration),
    TabList,
    TabSelect(u32),
    TabClose(Option<u32>),
    Screenshot(ShotOptions),
    ConsoleEntries,
    Remote(String, serde_json::Value),
    LocalStorage,
    SetLocalStorage(LocalStorage),
    Requests(RequestScope),
    Request(u64),
    ConsoleItems(Option<u64>),
    EvaluateIsolated(String, bool),
    ReadPage(String),
    AddInitScript(String, bool),
    RemoveInitScript(u64),
    /// Задание над вкладкой `id` (не текущей): `PageBackend::on_tab`.
    OnTab(u32, Box<Op>),
}

/// Что ждёт `wait_for`.
pub(crate) enum WaitCond {
    Text(String),
    NetworkIdle,
    /// Любое изменение DOM относительно первого опроса.
    DomChange,
    /// Элемент по CSS-селектору в состоянии `SelState`.
    Selector(String, SelState),
    /// Выражение JavaScript (как `evaluate`; промис ждётся) стало истинным.
    Expression(String),
    /// Ответ (или отказ) на запрос с адресом по шаблону.
    Response(String, RequestScope),
}

pub(crate) enum Out {
    Navigated(Navigated),
    Snapshot(SnapshotTree),
    Evaluated(Evaluated),
    Console(ConsoleLog),
    Closed(bool),
    Waited(bool),
    Network(Vec<NetRecord>),
    Clicked(Clicked),
    Scrolled(Scrolled),
    Tab(TabInfo),
    Tabs(Vec<TabInfo>),
    Shot(Shot),
    /// Номер постоянного скрипта (у снятия `None` — такого нет) и вкладки, не подтвердившие перемену.
    InitScript(Option<u64>, Vec<(u32, String)>),
    ConsoleEntries(Option<Vec<ConsoleEntry>>),
    Value(serde_json::Value),
    LocalStorage(LocalStorage),
    Requests(Option<Requests>),
    Request(Box<NetRequest>, Vec<SocketFrame>),
    ConsoleItems(Option<(Vec<ConsoleItem>, u64)>),
    Done,
}

/// Сообщения потока страницы вызывающему: `Started` — задание взято из очереди (срок
/// ответа считается с него, а не с постановки), `Done` — итог.
enum Msg {
    /// С запасом к сроку: у бэкенда, который держит срок сам, — [`OWN_DEADLINE_SPARE`].
    Started(Duration),
    Done(Result<Out, String>),
}

/// Запас сверх срока бэкенду, который держит его сам ([`PageBackend::set_deadline`]): отказ в срок — его, а не сервера.
const OWN_DEADLINE_SPARE: Duration = Duration::from_secs(5);

/// Ошибка «страница не ответила в срок `limit`».
pub fn silent_text(limit: Duration) -> String {
    format!(
        "the page did not respond within {} s; it stays open and finishes the request in the background, \
         later calls wait for it (navigate discards the page if it stays stuck)",
        limit.as_secs_f64()
    )
}

/// Ошибка «страница занята просроченным вызовом»; `waited` — сколько её ждали.
pub fn busy_text(waited: Duration) -> String {
    format!(
        "the page is still busy with a previous request that ran past its time limit (waited {} s); \
         the page stays open: retry later, or call navigate to discard the stuck page",
        (waited.as_secs_f64() * 10.0).round() / 10.0
    )
}

/// Ошибка «застрявшую страницу бросить нельзя»: `stuck` брошенных раньше ещё не кончились.
pub fn stuck_text(stuck: usize) -> String {
    format!(
        "the page is stuck and {stuck} pages discarded earlier are still stuck; it was not discarded \
         (each holds memory): retry later or restart the server"
    )
}

/// Задание в очереди потока страницы: поток забирает `op` из ячейки, вызывающий может забрать
/// его обратно, пока поток не взял (отмена в очереди без гонки со стартом).
struct Job {
    op: Arc<Mutex<Option<Op>>>,
    deadline: Duration,
    reply: mpsc::Sender<Msg>,
}

/// Задание, которое сейчас исполняет поток страницы: начало и срок его вызывающего.
type Running = Arc<Mutex<Option<(Instant, Duration)>>>;

/// Шаг опроса очереди, пока задание ждёт поток страницы.
const QUEUE_POLL: Duration = Duration::from_millis(50);

/// Итог ожидания ответа потока страницы.
enum Waited {
    Reply(Msg),
    /// Задание взято, но не кончилось в срок.
    Timeout,
    Disconnected,
    /// Поток занят заданием сверх его срока дольше, чем срок этого: задание забрано из очереди.
    Busy(Op),
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn handle(page: &mut dyn PageBackend, op: Op) -> Result<Out, String> {
    match op {
        Op::Navigate(u, w) => page.navigate(&u, w).map(Out::Navigated),
        Op::Traverse(d, w) => page.traverse(d, w).map(Out::Navigated),
        Op::Snapshot => page.snapshot().map(Out::Snapshot),
        Op::Evaluate(e, a) => page.evaluate(&e, a).map(Out::Evaluated),
        Op::Console => page.console().map(Out::Console),
        Op::Close => Ok(Out::Closed(page.close())),
        Op::WaitFor(c @ WaitCond::Response(..), t) => {
            wait_for(page, &c, t)?;
            Ok(Out::Requests(Some(answered(page, &c)?)))
        }
        Op::WaitFor(c, t) => wait_for(page, &c, t).map(Out::Waited),
        Op::SnapshotRefs => page.snapshot_refs().map(Out::Snapshot),
        Op::Network => page.network().map(Out::Network),
        Op::Click(r) => page.click(r).map(Out::Clicked),
        Op::Fill(r, t, m) => page.fill(r, &t, m).map(Out::Clicked),
        Op::Type(r, t, s, m) => page.type_text(r, &t, s, m).map(Out::Clicked),
        Op::PressKey(k, m) => page.press_key(&k, m).map(Out::Clicked),
        Op::Select(r, v, m) => page.select_option(r, &v, m).map(Out::Clicked),
        Op::Hover(r, m) => page.hover(r, m).map(Out::Clicked),
        Op::Upload(r, f, m) => page.upload(r, &f, m).map(Out::Clicked),
        Op::Scroll(r, dx, dy, m) => page.scroll(r, dx, dy, m).map(Out::Scrolled),
        Op::TabNew(u, w) => page.tab_new(u.as_ref(), w).map(Out::Tab),
        Op::TabList => page.tab_list().map(Out::Tabs),
        Op::TabSelect(i) => page.tab_select(i).map(Out::Tab),
        Op::TabClose(i) => page.tab_close(i).map(Out::Tabs),
        Op::Screenshot(o) => page.screenshot(o).map(Out::Shot),
        Op::ConsoleEntries => page.console_entries().map(Out::ConsoleEntries),
        Op::Remote(m, p) => page.remote_command(&m, &p).map(Out::Value),
        Op::LocalStorage => page.local_storage().map(Out::LocalStorage),
        Op::Requests(s) => page.requests(s).map(Out::Requests),
        Op::Request(id) => page.request(id).map(|(r, f)| Out::Request(Box::new(r), f)),
        Op::ConsoleItems(s) => page.console_items(s).map(Out::ConsoleItems),
        Op::EvaluateIsolated(e, a) => page.evaluate_isolated(&e, a).map(Out::Evaluated),
        Op::ReadPage(e) => page.read_page(&e).map(Out::Evaluated),
        Op::AddInitScript(s, i) => page.add_init_script(&s, i).map(|id| Out::InitScript(Some(id), page.script_unconfirmed(id))),
        Op::RemoveInitScript(id) => page.remove_init_script(id).map(|had| {
            let unconfirmed = if had { page.script_unconfirmed(id) } else { Vec::new() };
            Out::InitScript(had.then_some(id), unconfirmed)
        }),
        Op::SetLocalStorage(d) => page.set_local_storage(&d).map(|()| Out::Done),
        Op::OnTab(id, op) => on_tab(page, id, *op),
    }
}

/// `Op::OnTab`: задание уходит странице вкладки; у бэкенда без вкладок единственная страница — вкладка 0.
fn on_tab(page: &mut dyn PageBackend, id: u32, op: Op) -> Result<Out, String> {
    // Задание возвращается из `job`, если бэкенд его не вызвал (отказ по умолчанию).
    let slot = Arc::new(Mutex::new(Some(op)));
    let (tx, rx) = mpsc::channel();
    let s = slot.clone();
    let job: TabJob = Box::new(move |p| {
        let op = s.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(op) = op {
            let _ = tx.send(handle(p, op));
        }
    });
    match page.on_tab(id, job) {
        Ok(()) => rx.try_recv().unwrap_or_else(|_| Err(format!("tab {id} did not run the request"))),
        Err(e) if e == ON_TAB_UNSUPPORTED => {
            let op = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
            // Без вкладок (`tab_list` — отказ) единственная страница — вкладка 0; вкладки без `on_tab` нетекущую не достать.
            match op {
                Some(op) if id == 0 && page.tab_list().is_err() => handle(page, op),
                _ => Err(format!("no tab with id {id} reachable without switching tabs")),
            }
        }
        Err(e) => Err(e),
    }
}

/// Запросы, которых ждёт [`WaitCond::Response`], уже с ответом, отказом или отменённые: ответа у них не будет.
fn answered(page: &mut dyn PageBackend, cond: &WaitCond) -> Result<Requests, String> {
    let WaitCond::Response(pattern, scope) = cond else { return Ok(Requests::default()) };
    let mut r = page.requests(*scope)?.ok_or(format!("the request log with numbers {}", crate::capture::NO_CAPTURE))?;
    r.list.retain(|r| (r.response.is_some() || matches!(r.state, RequestState::Failed(_) | RequestState::Cancelled)) && url_matches(pattern, &r.url));
    Ok(r)
}

/// Ждёт условия: текст в снимке страницы, изменение DOM (счётчик `dom_version`) или «сеть утихла» (нет запросов без исхода два
/// опроса подряд). Опрос нативный (без исполнения JS в мире страницы), пауза между
/// опросами — таймер сервера, страница в паузе продвигается `PageBackend::pump`.
/// `false` — срок вышел.
fn wait_for(page: &mut dyn PageBackend, cond: &WaitCond, timeout: Duration) -> Result<bool, String> {
    wait_for_with(page, cond, timeout, &mut RealClock(Instant::now()))
}

/// Часы опроса: время от начала ожидания и пауза (в тестах — виртуальные).
trait Clock {
    fn elapsed(&self) -> Duration;
    fn sleep(&mut self, d: Duration);
}

struct RealClock(Instant);

impl Clock for RealClock {
    fn elapsed(&self) -> Duration {
        self.0.elapsed()
    }
    fn sleep(&mut self, d: Duration) {
        std::thread::sleep(d);
    }
}

fn wait_for_with(page: &mut dyn PageBackend, cond: &WaitCond, timeout: Duration, clock: &mut dyn Clock) -> Result<bool, String> {
    let mut quiet = 0;
    let mut dom_base: Option<u64> = None;
    // Селектор: attached/detached — повторная проверка только при смене `dom_version` (без счётчика —
    // на каждом опросе); visible/hidden и селектор с псевдоклассом (`:popover-open`, `:defined`, `:focus`) — на каждом
    // опросе: видимость и состояния элемента меняются и без мутаций DOM.
    let mut sel_seen: Option<Option<u64>> = None;
    loop {
        match cond {
            WaitCond::Text(text) => {
                let tree = page.snapshot()?;
                let base = Url::parse(&tree.url).unwrap_or_else(|_| Url::parse("about:blank").expect("постоянный URL"));
                let shown = crate::convert::raw_snapshot(tree.nodes, &base, crate::convert::Format::Text).text;
                // Текст мог быть скопирован из снимка: `ref\=7` там — `ref=7` страницы.
                if shown.contains(text.as_str()) || shown.contains(&crate::snapref::unseal(text)) {
                    return Ok(true);
                }
            }
            WaitCond::NetworkIdle => {
                let n = match page.pending_requests() {
                    Some(n) => n,
                    None => {
                        // Нет страницы — ошибка снимка («no page is open»); есть — счёта нет.
                        page.snapshot()?;
                        return Err("this page backend does not count requests".into());
                    }
                };
                quiet = if n == 0 { quiet + 1 } else { 0 };
                if quiet >= 2 {
                    return Ok(true);
                }
            }
            WaitCond::Selector(sel, want) => {
                let v = page.dom_version();
                let by_state = matches!(want, SelState::Visible | SelState::Hidden) || sel.contains(':');
                if by_state || v.is_none() || sel_seen != Some(v) {
                    sel_seen = Some(v);
                    if want.holds(page.query_selector(sel)?) {
                        return Ok(true);
                    }
                }
            }
            WaitCond::Expression(e) => {
                // Как `waitForFunction` Playwright: исключение выражения и отказ промиса — ошибка
                // сразу, промис ждётся в остатке `timeout`; переход посреди ожидания — «ещё не готово».
                match page.evaluate(&awaited(e, timeout.saturating_sub(clock.elapsed())), true) {
                    Ok(Evaluated::Json(j)) if j == "true" => return Ok(true),
                    Err(e) if !e.contains("context was destroyed") => return Err(e),
                    _ => {}
                }
            }
            WaitCond::Response(..) => {
                if !answered(page, cond)?.list.is_empty() {
                    return Ok(true);
                }
            }
            WaitCond::DomChange => match page.dom_version() {
                Some(v) => {
                    if v != *dom_base.get_or_insert(v) {
                        return Ok(true);
                    }
                }
                None => {
                    page.snapshot()?;
                    return Err("this page backend does not report DOM changes".into());
                }
            },
        }
        if clock.elapsed() >= timeout {
            return Ok(false);
        }
        let step = Duration::from_millis(50);
        // Опрос раз в `step`: пауза — только то, чего не выбрала сама страница в pump.
        let t = clock.elapsed();
        page.pump(step);
        if let Some(rest) = step.checked_sub(clock.elapsed().saturating_sub(t)) {
            clock.sleep(rest);
        }
    }
}

/// Выражение `wait_for` как булево значение; промис ждётся не дольше `left` (и не дольше, чем ждёт
/// страница), не успел — `false`.
fn awaited(expression: &str, left: Duration) -> String {
    let expression = expression.trim_end_matches(|c: char| c == ';' || c.is_whitespace());
    let ms = left.as_millis().min(25_000);
    format!(
        "((v) => !v || typeof v.then !== 'function' ? !!v : new Promise((ok, no) => {{ \
         const t = setTimeout(ok, {ms}, false); \
         v.then((x) => {{ clearTimeout(t); ok(!!x); }}, (e) => {{ clearTimeout(t); no(e); }}); }}))((\n{expression}\n))"
    )
}

/// Размер стека потока страницы: V8 и разбор глубокого дерева.
const STACK: usize = 64 << 20;

/// Канал заданий нового потока страницы, признак «поток кончается» и исполняемое задание.
type Spawned = (mpsc::Sender<Job>, Arc<Mutex<bool>>, Running);

fn spawn(factory: &Arc<PageFactory>) -> Result<Spawned, String> {
    let (tx, rx) = mpsc::channel::<Job>();
    let f = factory.clone();
    let dead = Arc::new(Mutex::new(false));
    let thread_dead = dead.clone();
    let running: Running = Arc::new(Mutex::new(None));
    let thread_running = running.clone();
    std::thread::Builder::new()
        .name("untra-page".into())
        .stack_size(STACK)
        .spawn(move || {
            const CRASHED: &str = "the page crashed (internal error); call navigate to start over";
            let mut page = f();
            loop {
                // Паника в задании или в прокачке между заданиями — страница упала.
                let failed = match catch_unwind(AssertUnwindSafe(|| next_job(page.as_mut(), &rx))) {
                    Ok(None) => return,
                    Ok(Some(job)) => {
                        // Пусто — вызывающий забрал задание из очереди (страница была занята сверх срока).
                        let Some(op) = lock(&job.op).take() else { continue };
                        let spare = if page.set_deadline(job.deadline) { OWN_DEADLINE_SPARE } else { Duration::ZERO };
                        *lock(&thread_running) = Some((Instant::now(), job.deadline.saturating_add(spare)));
                        let _ = job.reply.send(Msg::Started(spare));
                        let r = catch_unwind(AssertUnwindSafe(|| handle(page.as_mut(), op)));
                        *lock(&thread_running) = None;
                        match r {
                            Ok(r) => {
                                let _ = job.reply.send(Msg::Done(r));
                                continue;
                            }
                            Err(_) => Some(job.reply),
                        }
                    }
                    Err(_) => None,
                };
                // `send` кладёт задание под тем же замком и не берёт поток с признаком:
                // после этого новых заданий нет, а поставленные раньше уже лежат в `rx`.
                *thread_dead.lock().unwrap_or_else(|e| e.into_inner()) = true;
                if let Some(reply) = failed {
                    let _ = reply.send(Msg::Done(Err(CRASHED.into())));
                }
                while let Ok(rest) = rx.try_recv() {
                    let _ = rest.reply.send(Msg::Started(Duration::ZERO));
                    let _ = rest.reply.send(Msg::Done(Err(CRASHED.into())));
                }
                // Состояние изолята после паники не вернуть: поток кончается.
                let _ = catch_unwind(AssertUnwindSafe(|| drop(page)));
                return;
            }
        })
        .map_err(|e| format!("cannot start the page thread: {e}"))?;
    Ok((tx, dead, running))
}

/// Поколение, канал заданий, признак «поток кончается» и исполняемое задание.
type Worker = (u64, mpsc::Sender<Job>, Arc<Mutex<bool>>, Running);

/// Поток страницы и обмен с ним.
pub(crate) struct Pages {
    factory: Arc<PageFactory>,
    /// Поколение потока и канал заданий; поколение не даёт запоздалому `reset` убить новый поток.
    worker: Mutex<Option<Worker>>,
    generation: std::sync::atomic::AtomicU64,
    /// Брошенные застрявшие потоки (их исполняемое задание): каждый держит изолят и стек, у `process` —
    /// процесс движка; живых не больше [`MAX_ABANDONED`].
    abandoned: Mutex<Vec<Running>>,
}

/// Потолок брошенных застрявших страниц, которые ещё исполняют задание.
const MAX_ABANDONED: usize = 2;

impl Pages {
    pub(crate) fn new(factory: PageFactory) -> Pages {
        Pages {
            factory: Arc::new(factory),
            worker: Mutex::new(None),
            generation: std::sync::atomic::AtomicU64::new(0),
            abandoned: Mutex::new(Vec::new()),
        }
    }

    /// Бросает поток поколения `epoch`; если поток уже заменён — ничего не трогает.
    fn reset(&self, generation: u64) {
        let mut w = self.worker.lock().unwrap_or_else(|e| e.into_inner());
        if w.as_ref().is_some_and(|(g, ..)| *g == generation) {
            *w = None;
        }
    }

    /// Ставит задание в очередь потока страницы (заводит поток, если его нет).
    fn send(&self, op: Op, deadline: Duration) -> Result<Sent, String> {
        let (reply, rx) = mpsc::channel();
        let slot = Arc::new(Mutex::new(Some(op)));
        let mut job = Job { op: slot.clone(), deadline, reply };
        // Один повтор: поток мог кончиться после паники.
        for _ in 0..2 {
            let (epoch, tx, dead, running) = {
                let mut w = lock(&self.worker);
                match &*w {
                    Some((g, tx, dead, running)) => (*g, tx.clone(), dead.clone(), running.clone()),
                    None => {
                        let g = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
                        let (tx, dead, running) = spawn(&self.factory)?;
                        *w = Some((g, tx.clone(), dead.clone(), running.clone()));
                        (g, tx, dead, running)
                    }
                }
            };
            // Проверка признака и постановка — под одним замком с его установкой потоком.
            let guard = lock(&dead);
            if *guard {
                drop(guard);
                self.reset(epoch);
                continue;
            }
            match tx.send(job) {
                Ok(()) => return Ok(Sent { epoch, rx, slot, running }),
                Err(mpsc::SendError(j)) => {
                    job = j;
                    drop(guard);
                    self.reset(epoch);
                }
            }
        }
        Err("the page thread is not available".into())
    }

    /// Запрос потоку страницы со сроком `deadline`, который идёт с начала выполнения
    /// задания, а не с постановки в очередь (ожидание в очереди срок не съедает). Срок вышел —
    /// ошибка, но страница остаётся (таймаут — не закрытие): поток доводит задание, следующие
    /// ждут его в очереди. Поток занят заданием сверх его срока — ожидание в очереди не дольше
    /// своего срока, затем ошибка «занята»; `navigate` и `close` тогда бросают застрявшую страницу
    /// и идут на новой.
    pub(crate) async fn call(&self, op: Op, deadline: Duration) -> Result<Out, String> {
        let mut op = op;
        loop {
            let sent = self.send(op, deadline)?;
            let (epoch, running) = (sent.epoch, sent.running.clone());
            let got = tokio::task::spawn_blocking(move || sent.wait(deadline))
                .await
                .map_err(|e| format!("internal error: {e}"))?;
            match self.finish(epoch, &running, got, deadline) {
                Ok(r) => return r,
                Err(back) => op = back,
            }
        }
    }

    /// То же для синхронного вызывающего (поток окна просмотра человека).
    pub(crate) fn call_blocking(&self, op: Op, deadline: Duration) -> Result<Out, String> {
        let mut op = op;
        loop {
            let sent = self.send(op, deadline)?;
            let (epoch, running) = (sent.epoch, sent.running.clone());
            let got = sent.wait(deadline);
            match self.finish(epoch, &running, got, deadline) {
                Ok(r) => return r,
                Err(back) => op = back,
            }
        }
    }

    /// Итог вызова; `Err(op)` — застрявшая страница брошена, задание надо поставить заново.
    fn finish(&self, epoch: u64, running: &Running, got: Waited, deadline: Duration) -> Result<Result<Out, String>, Op> {
        Ok(match got {
            Waited::Reply(Msg::Done(r)) => r,
            Waited::Reply(Msg::Started(_)) => Err("internal error: unexpected page message".into()),
            Waited::Timeout => Err(silent_text(deadline)),
            Waited::Busy(op @ (Op::Navigate(..) | Op::Close)) => {
                let mut gone = lock(&self.abandoned);
                gone.retain(|r| lock(r).is_some());
                if gone.len() >= MAX_ABANDONED {
                    return Ok(Err(stuck_text(gone.len())));
                }
                gone.push(running.clone());
                drop(gone);
                self.reset(epoch);
                return Err(op);
            }
            Waited::Busy(_) => Err(busy_text(deadline)),
            Waited::Disconnected => {
                self.reset(epoch);
                Err("the page stopped unexpectedly and was discarded; call navigate to open a page again".into())
            }
        })
    }
}

/// Задание, поставленное в очередь потока поколения `epoch`.
struct Sent {
    epoch: u64,
    rx: mpsc::Receiver<Msg>,
    slot: Arc<Mutex<Option<Op>>>,
    running: Running,
}

impl Sent {
    /// Ждёт `Started` (без срока, пока поток занят заданием в пределах его срока; поток занят
    /// сверх срока — не дольше `deadline`, затем задание забирается из очереди), затем итог не дольше `deadline`.
    fn wait(self, deadline: Duration) -> Waited {
        let queued = Instant::now();
        let spare = loop {
            match self.rx.recv_timeout(QUEUE_POLL) {
                Ok(Msg::Started(spare)) => break spare,
                Ok(done) => return Waited::Reply(done),
                Err(mpsc::RecvTimeoutError::Disconnected) => return Waited::Disconnected,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    let running = *lock(&self.running);
                    let Some((started, limit)) = running.filter(|(t, d)| t.elapsed() > *d) else { continue };
                    let since = started.checked_add(limit).map_or(queued, |due| queued.max(due));
                    if since.elapsed() >= deadline
                        && let Some(op) = lock(&self.slot).take()
                    {
                        return Waited::Busy(op);
                    }
                }
            }
        };
        match self.rx.recv_timeout(deadline.saturating_add(spare)) {
            Ok(m) => Waited::Reply(m),
            Err(mpsc::RecvTimeoutError::Timeout) => Waited::Timeout,
            Err(mpsc::RecvTimeoutError::Disconnected) => Waited::Disconnected,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Страница-заглушка: `hang.test` — зависает, `panic.test` — паникует; `click(ms)` — щелчок длиной `ms`.
    struct Fake {
        url: Option<String>,
    }

    impl CapturePage for Fake {}
    impl PageBackend for Fake {
        fn navigate(&mut self, url: &Url, _: Duration) -> Result<Navigated, String> {
            match url.host_str() {
                Some("hang.test") => std::thread::sleep(Duration::from_secs(3)),
                Some("panic.test") => panic!("boom"),
                Some("slow.test") => std::thread::sleep(Duration::from_millis(500)),
                _ => {}
            }
            self.url = Some(url.to_string());
            Ok(Navigated { url: url.to_string(), status: Some(200), title: "t".into(), errors: 0, settled: true, obstacle: None })
        }
        fn snapshot(&mut self) -> Result<SnapshotTree, String> {
            let url = self.url.clone().ok_or("no page")?;
            Ok(SnapshotTree { url, title: String::new(), nodes: Vec::new(), truncated: false, document: 0 })
        }
        fn evaluate(&mut self, e: &str, _: bool) -> Result<Evaluated, String> {
            Ok(Evaluated::Json(e.into()))
        }
        fn console(&mut self) -> Result<ConsoleLog, String> {
            Ok(ConsoleLog::default())
        }
        fn close(&mut self) -> bool {
            self.url.take().is_some()
        }
        fn click(&mut self, ms: u32) -> Result<Clicked, String> {
            std::thread::sleep(Duration::from_millis(ms.into()));
            Ok(Clicked { url: self.url.clone().ok_or("no page")?, ..Default::default() })
        }
    }

    fn pages(created: Arc<AtomicUsize>) -> Pages {
        Pages::new(Box::new(move || {
            created.fetch_add(1, Ordering::SeqCst);
            Box::new(Fake { url: None })
        }))
    }

    fn nav(host: &str) -> Op {
        Op::Navigate(Url::parse(&format!("http://{host}/")).unwrap(), Duration::ZERO)
    }

    fn run<F: std::future::Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(f)
    }

    #[test]
    fn state_lives_on_one_thread() {
        let created = Arc::new(AtomicUsize::new(0));
        let p = pages(created.clone());
        run(async {
            assert!(p.call(Op::Snapshot, Duration::from_secs(5)).await.is_err());
            assert!(p.call(nav("a.test"), Duration::from_secs(5)).await.is_ok());
            assert!(matches!(p.call(Op::Snapshot, Duration::from_secs(5)).await, Ok(Out::Snapshot(_))));
            assert!(matches!(p.call(Op::Close, Duration::from_secs(5)).await, Ok(Out::Closed(true))));
        });
        assert_eq!(created.load(Ordering::SeqCst), 1);
    }

    /// Бэкенду, который держит срок сам, сервер даёт запас: отказ приходит от него, а не от сервера.
    #[test]
    fn a_backend_that_keeps_the_deadline_answers_first() {
        struct Own(Option<Duration>);
        impl CapturePage for Own {}
        impl PageBackend for Own {
            fn set_deadline(&mut self, limit: Duration) -> bool {
                self.0 = Some(limit);
                true
            }
            fn navigate(&mut self, _: &Url, _: Duration) -> Result<Navigated, String> {
                Err("no".into())
            }
            fn snapshot(&mut self) -> Result<SnapshotTree, String> {
                let limit = self.0.take().ok_or("срока нет")?;
                std::thread::sleep(limit * 2);
                Err(format!("own {limit:?}"))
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
        }
        let p = Pages::new(Box::new(|| Box::new(Own(None))));
        assert_eq!(p.call_blocking(Op::Snapshot, Duration::from_millis(200)).err().as_deref(), Some("own 200ms"));
    }

    #[test]
    fn wait_for_polls_snapshot_until_text_or_timeout() {
        struct W(usize);
        impl CapturePage for W {}
        impl PageBackend for W {
            fn navigate(&mut self, _: &Url, _: Duration) -> Result<Navigated, String> {
                Err("no".into())
            }
            fn snapshot(&mut self) -> Result<SnapshotTree, String> {
                let t = if self.0 >= 3 { "ready now" } else { "loading" };
                Ok(SnapshotTree {
                    url: "http://a.test/".into(),
                    title: String::new(),
                    nodes: vec![SnapNode::Element { tag: "p".into(), attrs: Vec::new(), children: vec![SnapNode::Text(t.into())] }],
                    truncated: false,
                    document: 0,
                })
            }
            fn evaluate(&mut self, _: &str, _: bool) -> Result<Evaluated, String> {
                panic!("wait_for must not run page JS")
            }
            fn console(&mut self) -> Result<ConsoleLog, String> {
                Ok(ConsoleLog::default())
            }
            fn close(&mut self) -> bool {
                false
            }
            fn pump(&mut self, _: Duration) {
                self.0 += 1;
            }
        }
        assert_eq!(wait_for(&mut W(0), &WaitCond::Text("ready".into()), Duration::from_secs(5)), Ok(true));
        assert_eq!(wait_for(&mut W(0), &WaitCond::Text("ready".into()), Duration::ZERO), Ok(false));
    }

    #[test]
    fn wait_for_does_not_sleep_after_a_blocking_pump() {
        use std::cell::{Cell, RefCell};
        use std::rc::Rc;
        /// Виртуальное время: pump страницы и sleep сервера двигают одни и те же часы.
        struct V(Rc<Cell<Duration>>, Rc<RefCell<Vec<Duration>>>);
        impl Clock for V {
            fn elapsed(&self) -> Duration {
                self.0.get()
            }
            fn sleep(&mut self, d: Duration) {
                self.0.set(self.0.get() + d);
                self.1.borrow_mut().push(d);
            }
        }
        struct B {
            now: Rc<Cell<Duration>>,
            pumps: usize,
            blocks: bool,
        }
        impl CapturePage for B {}
        impl PageBackend for B {
            fn navigate(&mut self, _: &Url, _: Duration) -> Result<Navigated, String> {
                Err("no".into())
            }
            fn snapshot(&mut self) -> Result<SnapshotTree, String> {
                Ok(SnapshotTree { url: "http://a.test/".into(), title: String::new(), nodes: Vec::new(), truncated: false, document: 0 })
            }
            fn evaluate(&mut self, _: &str, _: bool) -> Result<Evaluated, String> {
                panic!("wait_for must not run page JS")
            }
            fn console(&mut self) -> Result<ConsoleLog, String> {
                Ok(ConsoleLog::default())
            }
            fn close(&mut self) -> bool {
                false
            }
            fn pump(&mut self, wait: Duration) {
                self.pumps += 1;
                if self.blocks {
                    self.now.set(self.now.get() + wait);
                }
            }
        }
        let run = |blocks: bool, timeout_ms: u64| {
            let now = Rc::new(Cell::new(Duration::ZERO));
            let sleeps = Rc::new(RefCell::new(Vec::new()));
            let mut b = B { now: now.clone(), pumps: 0, blocks };
            let r = wait_for_with(&mut b, &WaitCond::Text("x".into()), Duration::from_millis(timeout_ms), &mut V(now.clone(), sleeps.clone()));
            assert_eq!(r, Ok(false));
            let slept: Duration = sleeps.borrow().iter().sum();
            (b.pumps, slept, now.get())
        };
        // Страница ждёт сама: опросов столько же (шаг 50 мс), сервер не спит.
        assert_eq!(run(true, 300), (6, Duration::ZERO, Duration::from_millis(300)));
        // Страница не ждёт: пауза сервера добирает шаг.
        assert_eq!(run(false, 100), (2, Duration::from_millis(100), Duration::from_millis(100)));
    }

    #[test]
    fn wait_for_network_idle_uses_pending_counter() {
        struct N(usize);
        impl CapturePage for N {}
        impl PageBackend for N {
            fn navigate(&mut self, _: &Url, _: Duration) -> Result<Navigated, String> {
                Err("no".into())
            }
            fn snapshot(&mut self) -> Result<SnapshotTree, String> {
                Err("no".into())
            }
            fn evaluate(&mut self, _: &str, _: bool) -> Result<Evaluated, String> {
                panic!("wait_for must not run page JS")
            }
            fn console(&mut self) -> Result<ConsoleLog, String> {
                Ok(ConsoleLog::default())
            }
            fn close(&mut self) -> bool {
                false
            }
            fn pending_requests(&mut self) -> Option<usize> {
                Some(self.0)
            }
            fn pump(&mut self, _: Duration) {
                self.0 = self.0.saturating_sub(1);
            }
        }
        assert_eq!(wait_for(&mut N(3), &WaitCond::NetworkIdle, Duration::from_secs(5)), Ok(true));
        assert_eq!(wait_for(&mut N(1000), &WaitCond::NetworkIdle, Duration::ZERO), Ok(false));
        // Без счётчика — ошибка, а не вечное ожидание.
        let mut f = Fake { url: None };
        assert!(wait_for(&mut f, &WaitCond::NetworkIdle, Duration::ZERO).is_err());
    }

    #[test]
    fn wait_for_dom_change_uses_version_counter() {
        struct D(Option<u64>, u32);
        impl CapturePage for D {}
        impl PageBackend for D {
            fn navigate(&mut self, _: &Url, _: Duration) -> Result<Navigated, String> {
                Err("no".into())
            }
            fn snapshot(&mut self) -> Result<SnapshotTree, String> {
                Ok(SnapshotTree { url: "http://a.test/".into(), title: String::new(), nodes: Vec::new(), truncated: false, document: 0 })
            }
            fn evaluate(&mut self, _: &str, _: bool) -> Result<Evaluated, String> {
                panic!("wait_for must not run page JS")
            }
            fn console(&mut self) -> Result<ConsoleLog, String> {
                Ok(ConsoleLog::default())
            }
            fn close(&mut self) -> bool {
                false
            }
            fn dom_version(&mut self) -> Option<u64> {
                self.0
            }
            fn pump(&mut self, _: Duration) {
                self.1 += 1;
                if self.1 == 3 {
                    self.0 = self.0.map(|v| v + 1);
                }
            }
        }
        // Версия выросла на третьем pump: найдено; без изменений — срок.
        assert_eq!(wait_for(&mut D(Some(7), 0), &WaitCond::DomChange, Duration::from_secs(5)), Ok(true));
        assert_eq!(wait_for(&mut D(Some(7), 0), &WaitCond::DomChange, Duration::ZERO), Ok(false));
        // Без счётчика — ошибка, а не вечное ожидание.
        assert!(wait_for(&mut D(None, 0), &WaitCond::DomChange, Duration::ZERO).is_err());
    }

    #[test]
    fn wait_for_selector_attached_by_version_visible_by_poll() {
        /// Элемент: Absent до 3-го pump, Hidden до 6-го, дальше Visible; версия растёт на каждом переходе.
        struct S {
            pumps: u32,
            queries: u32,
            counter: bool,
        }
        impl S {
            fn state(&self) -> ElementState {
                match self.pumps {
                    0..=2 => ElementState::Absent,
                    3..=5 => ElementState::Hidden,
                    _ => ElementState::Visible,
                }
            }
        }
        impl CapturePage for S {}
        impl PageBackend for S {
            fn navigate(&mut self, _: &Url, _: Duration) -> Result<Navigated, String> {
                Err("no".into())
            }
            fn snapshot(&mut self) -> Result<SnapshotTree, String> {
                panic!("selector wait must not take snapshots")
            }
            fn evaluate(&mut self, _: &str, _: bool) -> Result<Evaluated, String> {
                panic!("wait_for must not run page JS")
            }
            fn console(&mut self) -> Result<ConsoleLog, String> {
                Ok(ConsoleLog::default())
            }
            fn close(&mut self) -> bool {
                false
            }
            fn dom_version(&mut self) -> Option<u64> {
                let v = match self.pumps {
                    0..=2 => 0,
                    3..=5 => 1,
                    _ => 2,
                };
                self.counter.then_some(v)
            }
            fn pump(&mut self, _: Duration) {
                self.pumps += 1;
            }
            fn query_selector(&mut self, sel: &str) -> Result<ElementState, String> {
                if sel == "!" {
                    return Err("bad selector".into());
                }
                self.queries += 1;
                Ok(self.state())
            }
        }
        let select = |sel: &str, counter: bool, want: SelState, ms: u64| {
            let mut s = S { pumps: 0, queries: 0, counter };
            let r = wait_for(&mut s, &WaitCond::Selector(sel.into(), want), Duration::from_millis(ms));
            (r, s.queries)
        };
        let run = |counter, want, ms| select("#a", counter, want, ms);
        let long = 5000;
        // attached/detached со счётчиком: проверка на первом опросе и при смене версии, не на каждом опросе.
        assert_eq!(run(true, SelState::Attached, long), (Ok(true), 2));
        // visible/hidden: на каждом опросе, даже если версия не менялась.
        assert_eq!(run(true, SelState::Visible, long), (Ok(true), 7));
        assert_eq!(run(true, SelState::Detached, long), (Ok(true), 1));
        assert_eq!(run(true, SelState::Hidden, long), (Ok(true), 1));
        // Псевдокласс (`:popover-open`, `:defined`) меняется и без смены версии: на каждом опросе.
        assert_eq!(select("#a:popover-open", true, SelState::Attached, long), (Ok(true), 4));
        // Без счётчика — каждый опрос.
        assert_eq!(run(false, SelState::Attached, long), (Ok(true), 4));
        assert_eq!(run(false, SelState::Visible, long), (Ok(true), 7));
        // Срок: одна проверка и выход.
        assert_eq!(run(true, SelState::Visible, 0), (Ok(false), 1));
        // Неверный селектор и отсутствие поддержки — ошибки.
        let mut s = S { pumps: 0, queries: 0, counter: true };
        assert_eq!(wait_for(&mut s, &WaitCond::Selector("!".into(), SelState::Visible), Duration::ZERO), Err("bad selector".into()));
        let mut f = Fake { url: None };
        let e = f.query_selector("a").unwrap_err();
        assert!(e.contains("not supported by this page backend"), "{e}");
    }

    #[test]
    fn sel_state_parse() {
        assert_eq!(SelState::parse("attached"), Some(SelState::Attached));
        assert_eq!(SelState::parse("detached"), Some(SelState::Detached));
        assert_eq!(SelState::parse("visible"), Some(SelState::Visible));
        assert_eq!(SelState::parse("hidden"), Some(SelState::Hidden));
        assert_eq!(SelState::parse("Visible"), None);
    }

    #[test]
    fn new_methods_default_to_a_clear_refusal() {
        let mut f = Fake { url: None };
        let e = f.fill(1, "x", InputMode::Fast).unwrap_err();
        assert!(e.contains("fill") && e.contains("not supported by this page backend"), "{e}");
        assert!(f.press_key("Enter", InputMode::Human).is_err());
        assert!(f.tab_list().is_err());
        assert!(f.screenshot(ShotOptions { format: ShotFormat::Png, quality: None, full_page: false }).is_err());
        assert_eq!(f.console_entries(), Ok(None));
        assert_eq!(f.dom_version(), None);
    }

    #[test]
    fn queue_wait_is_not_charged_to_the_deadline() {
        let created = Arc::new(AtomicUsize::new(0));
        let p = Arc::new(pages(created.clone()));
        let first = {
            let p = p.clone();
            std::thread::spawn(move || run(async { p.call(nav("slow.test"), Duration::from_secs(5)).await.is_ok() }))
        };
        std::thread::sleep(Duration::from_millis(100));
        // Второй вызов ждёт в очереди ~400 мс при сроке 300 мс на выполнение: не должен упасть.
        let second = run(async { p.call(Op::Snapshot, Duration::from_millis(300)).await });
        assert!(second.is_ok(), "{:?}", second.err());
        assert!(first.join().unwrap());
        // И запоздалый сброс не убил поток.
        assert_eq!(created.load(Ordering::SeqCst), 1);
    }

    /// Таймаут — не закрытие: страница доводит задание, следующие вызовы ждут его и видят ту же страницу.
    #[test]
    fn timed_out_click_keeps_the_page_open() {
        let created = Arc::new(AtomicUsize::new(0));
        let p = pages(created.clone());
        run(async {
            assert!(p.call(nav("a.test"), Duration::from_secs(5)).await.is_ok());
            let e = match p.call(Op::Click(800), Duration::from_millis(100)).await {
                Err(e) => e,
                Ok(_) => panic!("ожидалась ошибка срока"),
            };
            assert!(e.contains("did not respond") && e.contains("stays open"), "{e}");
            let w = p.call(Op::WaitFor(WaitCond::Text("x".into()), Duration::ZERO), Duration::from_secs(5)).await;
            assert!(matches!(w, Ok(Out::Waited(false))), "{:?}", w.err());
            match p.call(Op::Snapshot, Duration::from_secs(5)).await {
                Ok(Out::Snapshot(t)) => assert_eq!(t.url, "http://a.test/"),
                other => panic!("{:?}", other.err()),
            }
        });
        assert_eq!(created.load(Ordering::SeqCst), 1);
    }

    /// Брошенных застрявших страниц не больше `MAX_ABANDONED`: сверх — `navigate` получает ошибку и не плодит потоки;
    /// закончил брошенный — место освобождается.
    #[test]
    fn discarded_stuck_pages_are_capped() {
        let created = Arc::new(AtomicUsize::new(0));
        let p = pages(created.clone());
        let (ms, wait) = (Duration::from_millis(100), Duration::from_millis(200));
        run(async {
            for i in 0..MAX_ABANDONED {
                assert!(p.call(nav("a.test"), Duration::from_secs(5)).await.is_ok());
                assert!(p.call(Op::Click(if i == 0 { 1500 } else { 10_000 }), ms).await.is_err());
                assert!(p.call(nav("b.test"), wait).await.is_ok(), "брошена {i}");
            }
            assert_eq!(created.load(Ordering::SeqCst), 1 + MAX_ABANDONED);
            assert!(p.call(Op::Click(10_000), ms).await.is_err());
            let e = p.call(nav("c.test"), wait).await.err().unwrap();
            assert!(e.contains("still stuck") && e.contains("restart"), "{e}");
            assert_eq!(created.load(Ordering::SeqCst), 1 + MAX_ABANDONED);
            // Первый брошенный дошёл до конца: место есть.
            std::thread::sleep(Duration::from_millis(1600));
            assert!(p.call(nav("c.test"), wait).await.is_ok());
        });
        assert_eq!(created.load(Ordering::SeqCst), 2 + MAX_ABANDONED);
    }

    /// Поток занят заданием сверх срока дольше срока ожидающего: ошибка «занята», задание снято с очереди
    /// (не исполнится позже); `navigate` тогда бросает застрявшую страницу.
    #[test]
    fn stuck_page_reports_busy_and_navigate_discards_it() {
        let created = Arc::new(AtomicUsize::new(0));
        let p = pages(created.clone());
        run(async {
            assert!(p.call(nav("a.test"), Duration::from_secs(5)).await.is_ok());
            assert!(p.call(Op::Click(3000), Duration::from_millis(100)).await.is_err());
            let e = match p.call(Op::Snapshot, Duration::from_millis(200)).await {
                Err(e) => e,
                Ok(_) => panic!("ожидалась ошибка «занята»"),
            };
            assert!(e.contains("busy") && !e.contains("no page"), "{e}");
            assert_eq!(created.load(Ordering::SeqCst), 1);
            assert!(p.call(nav("b.test"), Duration::from_millis(200)).await.is_ok());
        });
        assert_eq!(created.load(Ordering::SeqCst), 2);
    }

    /// `OnTab` у бэкенда без вкладок: вкладка 0 — сама страница, прочих нет.
    #[test]
    fn on_tab_without_tabs_runs_on_the_only_page() {
        let mut f = Fake { url: Some("http://a.test/".into()) };
        match handle(&mut f, Op::OnTab(0, Box::new(Op::Snapshot))) {
            Ok(Out::Snapshot(t)) => assert_eq!(t.url, "http://a.test/"),
            other => panic!("{:?}", other.err()),
        }
        let e = handle(&mut f, Op::OnTab(1, Box::new(Op::Snapshot))).err().unwrap();
        assert!(e.contains("no tab with id 1"), "{e}");
        // Вкладки без `on_tab`: вкладка 0 может быть не текущей — не подменяется текущей.
        struct Tabbed(Fake);
        impl CapturePage for Tabbed {}
        impl PageBackend for Tabbed {
            fn navigate(&mut self, u: &Url, w: Duration) -> Result<Navigated, String> {
                self.0.navigate(u, w)
            }
            fn snapshot(&mut self) -> Result<SnapshotTree, String> {
                self.0.snapshot()
            }
            fn evaluate(&mut self, e: &str, a: bool) -> Result<Evaluated, String> {
                self.0.evaluate(e, a)
            }
            fn console(&mut self) -> Result<ConsoleLog, String> {
                self.0.console()
            }
            fn close(&mut self) -> bool {
                self.0.close()
            }
            fn tab_list(&mut self) -> Result<Vec<TabInfo>, String> {
                Ok(Vec::new())
            }
        }
        let mut t = Tabbed(Fake { url: Some("http://a.test/".into()) });
        assert!(handle(&mut t, Op::OnTab(0, Box::new(Op::Snapshot))).is_err());
    }

    #[test]
    fn panicking_page_is_reported_and_replaced() {
        let created = Arc::new(AtomicUsize::new(0));
        let p = pages(created.clone());
        run(async {
            let e = match p.call(nav("panic.test"), Duration::from_secs(5)).await {
                Err(e) => e,
                Ok(_) => panic!("ожидалась ошибка"),
            };
            assert!(e.contains("crashed"), "{e}");
            assert!(p.call(nav("ok.test"), Duration::from_secs(5)).await.is_ok());
        });
        assert_eq!(created.load(Ordering::SeqCst), 2);
    }

    /// Задания, поставленные в очередь потока до его паники, получают ответ о крахе, а не обрыв.
    #[test]
    fn jobs_queued_before_a_panic_are_answered_as_crashed() {
        struct Gate(mpsc::Sender<()>, mpsc::Receiver<()>);
        impl CapturePage for Gate {}
        impl PageBackend for Gate {
            fn navigate(&mut self, _: &Url, _: Duration) -> Result<Navigated, String> {
                self.0.send(()).unwrap();
                self.1.recv().unwrap();
                panic!("boom")
            }
            fn snapshot(&mut self) -> Result<SnapshotTree, String> {
                Err("no page".into())
            }
            fn evaluate(&mut self, _: &str, _: bool) -> Result<Evaluated, String> {
                Err("no page".into())
            }
            fn console(&mut self) -> Result<ConsoleLog, String> {
                Ok(ConsoleLog::default())
            }
            fn close(&mut self) -> bool {
                false
            }
        }
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let slot = Mutex::new(Some((entered_tx, release_rx)));
        let p = Pages::new(Box::new(move || {
            let (a, b) = slot.lock().unwrap().take().expect("страница создаётся один раз");
            Box::new(Gate(a, b))
        }));
        let first = p.send(nav("gate.test"), Duration::from_secs(5)).unwrap().rx;
        entered_rx.recv().unwrap();
        // Поток страницы заведомо внутри задания: эти встают в очередь за ним.
        let queued: Vec<_> = (0..3).map(|_| p.send(Op::Snapshot, Duration::from_secs(5)).unwrap().rx).collect();
        release_tx.send(()).unwrap();
        for rx in std::iter::once(first).chain(queued) {
            let done = loop {
                match rx.recv().expect("ответ без обрыва канала") {
                    Msg::Started(_) => {}
                    Msg::Done(r) => break r,
                }
            };
            assert!(done.err().is_some_and(|e| e.contains("crashed")));
        }
    }

    /// Между заданиями поток прокачивает страницу, пока у неё есть работа, а без работы ждёт
    /// задание без прокачки; задание, пришедшее во время работы, получает не позже отрезка.
    #[test]
    fn next_job_pumps_while_the_page_has_work() {
        /// Работа на `left` прокачек: сначала срок в будущем, затем «сейчас».
        struct P {
            left: usize,
            pumps: usize,
            followed: bool,
        }
        impl CapturePage for P {}
        impl PageBackend for P {
            fn navigate(&mut self, _: &Url, _: Duration) -> Result<Navigated, String> {
                Err("no".into())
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
            fn pump(&mut self, wait: Duration) {
                assert_eq!(wait, PUMP_SLICE);
                self.pumps += 1;
                self.left -= 1;
            }
            fn follow_page(&mut self) {
                self.followed = true;
            }
            fn next_work(&mut self) -> Option<Duration> {
                // Переход страницы — до решения, ждать ли задания: и после каждой прокачки, и без работы.
                assert!(std::mem::take(&mut self.followed));
                match self.left {
                    0 => None,
                    3 => Some(Duration::from_millis(30)),
                    _ => Some(Duration::ZERO),
                }
            }
        }
        let (tx, rx) = mpsc::channel::<u32>();
        let mut page = P { left: 3, pumps: 0, followed: false };
        let start = Instant::now();
        let sender = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            tx.send(7).unwrap();
            tx
        });
        assert_eq!(next_job(&mut page, &rx), Some(7));
        assert_eq!(page.pumps, 3);
        assert!(start.elapsed() >= Duration::from_millis(200));
        drop(sender.join().unwrap());
        assert_eq!(next_job(&mut page, &rx), None);
        assert_eq!(page.pumps, 3);
        // Работа есть, задание уже ждёт — оно раньше прокачки.
        let (tx, rx) = mpsc::channel::<u32>();
        tx.send(1).unwrap();
        let mut page = P { left: 2, pumps: 0, followed: false };
        assert_eq!(next_job(&mut page, &rx), Some(1));
        assert_eq!(page.pumps, 0);
    }
}
