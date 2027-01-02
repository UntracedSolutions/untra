//! Загрузчик ресурсов страницы (ADR 025): трейт уровня 3 и простые данные
//! запроса и ответа. Страница сама сети не касается (ADR 008): загрузку
//! исполняет тот, кто реализует [`ResourceLoader`] (у `untra run` — `untra-cli`
//! поверх `untra_net::Client` на своём потоке), ответ приходит в цикл событий
//! страницы задачей источника `Networking`.

use crate::netlog_origin::NetOrigin;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, mpsc};
use std::task::{Context, Poll, Waker};
use untra_dom::{WebSocketCommands, WebSocketEvent, WebSocketEvents, WebSocketRequest};
use untra_js::event_loop::{Remote, Sender};
use url::Url;

/// Fetch «destination» запроса.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Destination {
    /// Документ навигации верхнего уровня.
    Document,
    /// Документ навигации кадра `iframe`.
    Iframe,
    /// Документ навигации кадра `frame`.
    Frame,
    /// Классический скрипт (`<script src>`).
    Script,
    /// Таблица стилей (`<link rel=stylesheet>`).
    Style,
    /// Изображение (`<img>`).
    Image,
    /// Без назначения: `fetch()`, `XMLHttpRequest`.
    Empty,
    /// Скрипт выделенного воркера (`new Worker`, ADR 043 п. 6).
    Worker,
    /// Шрифт (предзагрузка `<link rel=preload as=font>`).
    Font,
    /// Дорожка (предзагрузка `<link rel=preload as=track>`).
    Track,
    /// Ресурс `<audio>`.
    Audio,
    /// Ресурс `<video>`.
    Video,
    /// `<link rel=prefetch>` (Fetch «destination» пусто, `Sec-Purpose: prefetch` ставит сеть).
    Prefetch,
    /// Веб-манифест `<link rel=manifest>` (Blink `ManifestFetcher`, Fetch «destination»
    /// `manifest`, ADR 102).
    Manifest,
    /// Иконка вкладки, которую запрашивает браузер (Blink `MultiResolutionImageResourceFetcher`:
    /// Fetch «destination» `image`, ресурс `kRaw`, ADR 102).
    Favicon,
}

/// Fetch «mode» запроса.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestMode {
    Navigate,
    NoCors,
    Cors,
    SameOrigin,
}

/// Fetch «redirect mode».
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RedirectMode {
    #[default]
    Follow,
    /// Редирект — ошибка сети.
    Error,
    /// Ответ-редирект отдаётся как есть (страница делает из него `opaqueredirect`).
    Manual,
}

/// Fetch «response tainting» ответа: того же происхождения, другого с
/// пройденной проверкой CORS, другого в режиме `no-cors`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tainting {
    #[default]
    Basic,
    Cors,
    Opaque,
}

/// Политика реферера (Referrer Policy).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReferrerPolicy {
    NoReferrer,
    NoReferrerWhenDowngrade,
    SameOrigin,
    Origin,
    StrictOrigin,
    OriginWhenCrossOrigin,
    /// Политика по умолчанию.
    #[default]
    StrictOriginWhenCrossOrigin,
    UnsafeUrl,
}

impl ReferrerPolicy {
    /// Значение атрибута `referrerpolicy` (перечислимый, без учёта регистра
    /// ASCII); неизвестное и пустое — `None` (политика документа).
    pub fn parse(s: &str) -> Option<ReferrerPolicy> {
        Some(match s.to_ascii_lowercase().as_str() {
            "no-referrer" => ReferrerPolicy::NoReferrer,
            "no-referrer-when-downgrade" => ReferrerPolicy::NoReferrerWhenDowngrade,
            "same-origin" => ReferrerPolicy::SameOrigin,
            "origin" => ReferrerPolicy::Origin,
            "strict-origin" => ReferrerPolicy::StrictOrigin,
            "origin-when-cross-origin" => ReferrerPolicy::OriginWhenCrossOrigin,
            "strict-origin-when-cross-origin" => ReferrerPolicy::StrictOriginWhenCrossOrigin,
            "unsafe-url" => ReferrerPolicy::UnsafeUrl,
            _ => return None,
        })
    }

    /// Как [`ReferrerPolicy::parse`], но с устаревшими словами (Blink
    /// `kSupportReferrerPolicyLegacyKeywords`, атрибут `referrerpolicy` у `img`, `a`, `iframe`).
    pub fn parse_legacy(s: &str) -> Option<ReferrerPolicy> {
        Some(match s.to_ascii_lowercase().as_str() {
            "never" | "none" => ReferrerPolicy::NoReferrer,
            "always" => ReferrerPolicy::UnsafeUrl,
            "origin-when-crossorigin" => ReferrerPolicy::OriginWhenCrossOrigin,
            "default" => ReferrerPolicy::StrictOriginWhenCrossOrigin,
            _ => return ReferrerPolicy::parse(s),
        })
    }
}

/// Fetch «credentials mode»: посылать ли cookies и принимать ли `Set-Cookie`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CredentialsMode {
    Omit,
    SameOrigin,
    Include,
}

/// Запрос ресурса: только данные, без объектов движка (`Send`).
#[derive(Clone, Debug)]
pub struct Request {
    pub url: Url,
    /// Метод (`GET` у навигации и скриптов).
    pub method: String,
    /// Заголовки автора (`fetch()`, `XMLHttpRequest`) в порядке добавления;
    /// прочие ставит загрузчик.
    pub headers: Vec<(String, String)>,
    /// Тело; `None` — без тела.
    pub body: Option<Vec<u8>>,
    pub destination: Destination,
    pub mode: RequestMode,
    /// Значение `Referer` по политике `referrer_policy`; `None` — не посылать.
    pub referrer: Option<String>,
    /// Политика реферера: по ней загрузчик пересчитывает `Referer` на
    /// редиректах.
    pub referrer_policy: ReferrerPolicy,
    /// Происхождение инициатора (документа), сериализация ASCII — для
    /// `Sec-Fetch-Site`; `None` — навигация без инициатора (адресная строка).
    pub initiator: Option<String>,
    pub credentials: CredentialsMode,
    pub redirect: RedirectMode,
    /// Скрипт с `async` или `defer`: не блокирует разбор (приоритет загрузки
    /// у Chrome ниже).
    pub async_or_defer: bool,
    /// Загрузка держит поток: синхронный XHR и `importScripts` (Blink `FetchParameters::MakeSynchronous`) —
    /// наивысший приоритет. Главный скрипт воркера грузит браузер — `false`.
    pub synchronous: bool,
    /// Кто создал запрос: от него зависит порядок вставки заголовков автора
    /// (у запросов без них не важен).
    pub source: RequestSource,
    /// Fetch «use-CORS-preflight flag»: предварительный запрос CORS даже
    /// простому запросу (XHR со слушателями `upload` и телом).
    pub use_cors_preflight: bool,
    /// `cors_exempt_headers` (`Last-Event-ID` у `EventSource`): после заголовков автора, вне решения о
    /// preflight.
    pub exempt_headers: Vec<(String, String)>,
    /// Навигация кадра: происхождения документов-предков от родителя до
    /// верхнего уровня (ASCII; `null` — непрозрачное) — «site for cookies»;
    /// у прочих запросов пусто.
    pub ancestors: Vec<String>,
    /// Навигация начата активацией пользователя (Chrome
    /// `CommonNavigationParams::has_user_gesture` →
    /// `ResourceRequest::TrustedParams::has_user_activation`): по нему у навигации
    /// `Sec-Fetch-User: ?1`, без него заголовка нет (`SetSecFetchUserHeader`). У навигаций не
    /// web-triggerable (`ui::PageTransitionIsWebTriggerable`: не ссылка, не форма, не подкадр) активация
    /// всегда `true` (`navigation_url_loader_impl.cc`): адресная строка, CDP `Page.navigate`
    /// (`PAGE_TRANSITION_TYPED`), `Page.reload`, история; у ссылки, формы и скрипта — от жеста страницы.
    /// У подресурсов не используется.
    pub user_activation: bool,
    /// Тело повторяется из записи истории браузером (Chrome `Page.reload`, F5: `NavigationControllerImpl::Reload`):
    /// `Content-Type` ставит браузер, а не рендерер, и место у него другое (`navigation_request.cc:2117-2132`). У отправки
    /// формы, `location.reload()` и `history.go(0)` — `false`.
    pub body_from_history: bool,
    /// Навигация кадра, которой песочница запрещает загрузку по ответу (Chromium
    /// `NavigationDownloadType::kSandbox`): ответ-вложение не скачивается, `Page.downloadWillBegin` нет.
    /// Флаги — на начало навигации; у прочих запросов — `false`.
    pub downloads_sandboxed: bool,
    /// Режим кэша загрузки (вид перезагрузки навигации); у подресурсов — [`CacheMode::Default`].
    pub cache: CacheMode,
    /// Клиентские подсказки по политике разрешений документа (ADR 120): у навигации кадра и
    /// подресурсов документа окна; `None` — политика неизвестна (навигация верхнего уровня,
    /// воркер, запрос без окна).
    pub client_hints: Option<untra_dom::client_hints_delegate::HintsPolicy>,
    /// Команда отладчика `setUserAgentOverride` (ADR 161); ставит загрузчик отладчика, `None` — значения профиля.
    pub agent: Option<std::sync::Arc<untra_profile::agent::AgentOverride>>,
}

/// Режим кэша загрузки навигации: Chrome `ReloadType` → флаги `net::LOAD_*` запроса
/// документа (`NavigationRequest` → `LoadFlagsForNavigation`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CacheMode {
    /// Обычная загрузка: кэш по правилам свежести.
    #[default]
    Default,
    /// Обычная перезагрузка (`ReloadType::NORMAL` → `LOAD_VALIDATE_CACHE`): запись кэша
    /// проверяется у сервера, сетевой стек посылает `Cache-Control: max-age=0`.
    ValidateCache,
    /// Перезагрузка мимо кэша (`ReloadType::BYPASSING_CACHE`, CDP `Page.reload` с
    /// `ignoreCache` → `LOAD_BYPASS_CACHE`): `Pragma: no-cache`, `Cache-Control: no-cache`.
    BypassCache,
    /// `FetchCacheMode::kNoStore` (`EventSource`): мимо кэша, `Cache-Control: no-cache`, `Pragma: no-cache`.
    NoStore,
}

impl Request {
    /// Навигация верхнего уровня без инициатора (браузерная) к `url`: `GET` без тела,
    /// без реферера, без активации пользователя, кэш по умолчанию — для
    /// [`crate::Page::load_request`]; поля по виду навигации правит вызывающий.
    pub fn navigation(url: Url) -> Request {
        Request {
            url,
            method: "GET".into(),
            headers: Vec::new(),
            body: None,
            destination: Destination::Document,
            mode: RequestMode::Navigate,
            referrer: None,
            referrer_policy: ReferrerPolicy::default(),
            initiator: None,
            credentials: CredentialsMode::Include,
            redirect: RedirectMode::Follow,
            async_or_defer: false,
            synchronous: false,
            source: RequestSource::Fetch,
            use_cors_preflight: false,
            agent: None,
            exempt_headers: Vec::new(),
            ancestors: Vec::new(),
            user_activation: false,
            body_from_history: false,
            downloads_sandboxed: false,
            cache: CacheMode::Default,
            client_hints: None,
        }
    }
}

/// Источник запроса с заголовками автора.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestSource {
    /// `fetch()` и запросы самой страницы (навигация, скрипты).
    Fetch,
    Xhr,
    /// `navigator.sendBeacon` (приоритет `kVeryLow`).
    Beacon,
}

/// Ответ: статус, заголовки в порядке ответа, тело (распакованное), итоговый
/// URL после редиректов и промежуточные URL цепочки.
#[derive(Clone, Debug)]
pub struct Response {
    pub status: u16,
    /// Статусная строка (HTTP/2 — пусто).
    pub status_text: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub url: Url,
    /// URL, с которых был редирект (по порядку); пусто — без редиректов.
    pub redirects: Vec<Url>,
    pub tainting: Tainting,
    /// Замеры сети ответа и перенаправлений (в `Box`: `Response` иначе раздувает перечисления
    /// сообщений загрузчика); `None` — загрузчик их не отдаёт (подставной,
    /// документ из кэша страницы, поток без замеров).
    pub nav: Option<Box<ResponseTiming>>,
}

/// Замеры сети одного ответа (`Transfer` и `ResourceTiming` загрузчика) без пересчёта.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StepTiming {
    /// Соединение взято из пула.
    pub connection_reused: bool,
    /// Времена этапов; `None` — сети не было (ответ из кэша).
    pub times: Option<PhaseTimes>,
    /// Байты, прочитанные из сокета (только HTTP/1.x).
    pub received_bytes: Option<u64>,
    /// Байты, записанные в сокет (только HTTP/1.x).
    pub sent_bytes: Option<u64>,
    /// Сырые байты тела до распаковки (`encodedBodySize`); `None` — ответ из кэша, шаг
    /// перенаправления, тело потока.
    pub encoded_body_size: Option<u64>,
}

/// Времена этапов запроса (как `ResourceTiming` Chrome): миллисекунды от `request_time`,
/// отрицательное — этапа не было.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PhaseTimes {
    /// Монотонное время начала запроса, секунды от начала отсчёта процесса сети (общее у всех
    /// его запросов): значимы только разности внутри одного ответа.
    pub request_time: f64,
    pub dns_start: f64,
    pub dns_end: f64,
    pub connect_start: f64,
    pub ssl_start: f64,
    pub ssl_end: f64,
    pub connect_end: f64,
    pub send_start: f64,
    pub send_end: f64,
    pub receive_headers_start: f64,
    pub receive_headers_end: f64,
    /// Сеть дочитала тело; отрицательное — не дочитано или ответ отдаётся потоком.
    pub receive_body_end: f64,
}

/// Шаг перенаправления цепочки ответа.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RedirectTiming {
    /// Код ответа-перенаправления (301, 302, 303, 307, 308).
    pub status: u16,
    /// Заголовки ответа-перенаправления (для `Timing-Allow-Origin`).
    pub headers: Vec<(String, String)>,
    pub step: StepTiming,
}

/// Сетевые сведения ответа на навигацию: итоговый ответ и шаги перенаправлений (по порядку,
/// параллельно [`Response::redirects`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ResponseTiming {
    /// Версия протокола итогового ответа: `HTTP/1.1`, `HTTP/2.0`.
    pub version: String,
    /// Итоговый ответ взят из HTTP-кэша (без сети или после ответа 304).
    pub from_cache: bool,
    /// Тело итогового ответа распаковано: `Content-Length` — длина сжатого тела.
    pub decoded: bool,
    pub response: StepTiming,
    pub redirects: Vec<RedirectTiming>,
}

impl Response {
    /// Значение первого заголовка `name` (регистр имени не важен).
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// Все заголовки `name` одним полем через «, » (Fetch «get» списка заголовков); нет — `None`.
    pub fn header_combined(&self, name: &str) -> Option<String> {
        let mut it = self.headers.iter().filter(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str());
        let first = it.next()?.to_string();
        Some(it.fold(first, |acc, v| acc + ", " + v))
    }

    /// URL документа навигации к `requested` (Fetch «HTTP-redirect fetch» шаг 18, Chromium
    /// `RedirectInfo::ComputeRedirectInfo`, `copy_fragment`): на каждом шаге цепочки URL без
    /// фрагмента наследует фрагмент предыдущего, начиная с фрагмента `requested` — даже если
    /// загрузчику он не передан или загрузчик фрагменты не переносит.
    pub(crate) fn navigated_url(&self, requested: &Url) -> Url {
        let mut fragment = requested.fragment();
        for hop in self.redirects.iter().skip(1) {
            fragment = hop.fragment().or(fragment);
        }
        let mut url = self.url.clone();
        if url.fragment().is_none() {
            url.set_fragment(fragment);
        }
        url
    }
}

/// Ошибка сети (Fetch «network error»): текст для консоли.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadError(pub String);

/// Исход загрузки.
pub type LoadResult = Result<Response, LoadError>;

/// Загрузчик ресурсов. `start` зовётся на потоке страницы и не должен его
/// блокировать: работа идёт на потоке загрузчика, ответ — [`Reply::send`] с
/// любого потока (можно и сразу, из `start`) или заголовки — [`Reply::stream`],
/// а тело — кусками в [`BodySink`]. Загрузчик обязан ответить или
/// отбросить `Reply` (страница считает это ошибкой сети): пока ответа нет,
/// цикл событий страницы не простаивает.
pub trait ResourceLoader: Send + Sync {
    fn start(&self, request: Request, reply: Reply);

    /// Соединение WebSocket (Blink `WebSocketConnector::Connect`): зовётся на потоке страницы
    /// или воркера и не блокирует его; события — в `events` с любого потока (последнее —
    /// `Fail` или `Drop`). Отброшенные команды — разрыв соединения. По умолчанию сети нет:
    /// соединение не устанавливается.
    fn websocket(&self, request: WebSocketRequest, events: WebSocketEvents) -> WebSocketCommands {
        drop(request);
        events.send(WebSocketEvent::Fail("Error in connection establishment: net::ERR_FAILED".into()));
        Box::new(|_| {})
    }

    /// Навигация, чей документ загрузчик ждал в [`ResourceLoader::start`], брошена по сроку: страница не создаётся,
    /// даже если ответ успел прийти.
    fn gave_up(&self) -> bool {
        false
    }

    /// Поверх загрузчика создан журнал запросов страницы ([`crate::NetWatch`]): зовётся на потоке
    /// страницы до первого запроса через журнал (у навигации — до запроса документа). По умолчанию —
    /// ничего; обёртка [`crate::LoadOptions::with_net_watch`] отдаёт журнал получателю.
    fn net_watch(&self, watch: &crate::NetWatch) {
        let _ = watch;
    }
}

/// Ручка ответа на один запрос (`Send`); страница может отменить запрос —
/// [`Reply::cancelled`].
pub struct Reply(Inner, Option<Cancel>, Option<crate::netlog::Tap>, bool, Option<Box<NetOrigin>>);

enum Inner {
    /// В цикл событий страницы (подресурсы).
    Loop(Remote<LoadResult>),
    /// Ожидающему потоку страницы (документ, до создания цикла).
    Channel(mpsc::Sender<LoadResult>),
    /// В цикл событий кусками (`fetch()`): заголовки, затем тело.
    Stream(StreamTx),
}

/// Сообщение потокового ответа в цикл страницы (по порядку: `Head`, `Data`…, `End`/`Failed`).
pub(crate) enum StreamMsg {
    Head(LoadResult),
    Data(Vec<u8>),
    End(BodyTotals),
    Failed(LoadError, BodyTotals),
}

/// Итоги тела потокового ответа, известные загрузчику только в его конце ([`BodySink::measured`]).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct BodyTotals {
    /// Как [`StepTiming::encoded_body_size`].
    encoded_body_size: Option<u64>,
    /// Как [`PhaseTimes::receive_body_end`]; `None` — не замерен.
    receive_body_end: Option<f64>,
}

impl BodyTotals {
    /// Дополняет замеры ответа, снятые на заголовках; чего в итогах нет, остаётся прежним.
    pub(crate) fn complete(&self, r: &mut Response) {
        if let Some(n) = r.nav.as_deref_mut() {
            self.complete_step(&mut n.response);
        }
    }

    pub(crate) fn complete_step(&self, step: &mut StepTiming) {
        step.encoded_body_size = self.encoded_body_size.or(step.encoded_body_size);
        if let (Some(t), Some(end)) = (step.times.as_mut(), self.receive_body_end) {
            t.receive_body_end = end;
        }
    }
}

/// Ёмкость канала тела потокового ответа: непрочитанное страницей тело (в пути и в буфере
/// потока), дальше которого загрузчик не читает сеть. Chromium 157 `network::URLLoader`:
/// канал данных `GetDataPipeDefaultAllocationSize(kLargerSizeIfPossible)` — 2 МиБ (64-битные
/// настольные ОС; `services/network/public/cpp/loading_params.cc`).
pub const BODY_BUFFER: usize = 2 * 1024 * 1024;

/// Общее у загрузчика и страницы состояние потокового ответа (`Send`): непрочитанные байты,
/// ждущий места загрузчик и ручка, держащая цикл страницы занятым, пока ответ не кончился.
pub(crate) struct Flow(Mutex<FlowState>);

struct FlowState {
    /// Отдано загрузчиком и ещё не забрано потоком тела.
    buffered: usize,
    waker: Option<Waker>,
    hold: Option<Remote<()>>,
    /// Ответ кончился или брошен страницей.
    closed: bool,
    /// Исход ждёт, пока страница заберёт тело ([`StreamTx::read_by_page`]).
    until_read: bool,
    /// Странице пришёл конец тела ([`Flow::end_seen`]).
    end_seen: bool,
    /// Поток тела собран: его остаток никто не отменит и не прочтёт.
    collected: bool,
    /// Исход, ждущий чтения: сеть кончилась, тело забрано не всё.
    unread: Option<Unread>,
    /// Ответ `EventSource`, чей обработчик жив: исход, и отказ тоже, — после событий пришедшего тела.
    events: bool,
    /// Запись запроса в журнале страницы — для событий `EventSource`.
    entry: Option<(crate::netlog::SharedLog, u64)>,
    /// Отдано обработчику ответа ([`Flow::delivering`]).
    delivered: u64,
}

/// Исход загрузки, чьё тело страница не дочитала к концу сети.
struct Unread {
    tap: crate::netlog::Tap,
    /// Статус ответа или ошибка тела.
    outcome: Result<u16, String>,
    size: u64,
    /// Ответ `EventSource`: сеть кончилась раньше отмены, и отмена исхода не меняет.
    settled: bool,
    /// Кому ещё сообщить исход ([`Flow::await_read`]).
    record: Option<Sender<BodyFate>>,
}

/// Чем кончилось тело, исхода которого ждали.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BodyFate {
    Read,
    Cancelled,
    Aborted,
}

impl Unread {
    fn end(mut self, fate: BodyFate) {
        match fate {
            _ if fate == BodyFate::Read || self.settled => self.tap.outcome(self.outcome, self.size),
            _ => self.tap.finish(None, self.size, Some("loader dropped the request".into())),
        }
        if let Some(record) = self.record {
            record.send(fate);
        }
    }
}

impl FlowState {
    fn awaits_read(&self) -> bool {
        (self.until_read || self.events) && !self.closed && self.buffered > 0
    }

    /// Ждавший исход, если страница забрала всё тело и знает о его конце.
    fn read(&mut self) -> Option<Unread> {
        if self.end_seen && self.buffered == 0 { self.unread.take() } else { None }
    }
}

impl Flow {
    pub(crate) fn new(hold: Remote<()>) -> Arc<Self> {
        Arc::new(Flow(Mutex::new(FlowState { buffered: 0, waker: None, hold: Some(hold), closed: false, until_read: false, end_seen: false, collected: false, unread: None, events: false, entry: None, delivered: 0 })))
    }

    fn state(&self) -> std::sync::MutexGuard<'_, FlowState> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn add(&self, n: usize) {
        self.state().buffered += n;
    }

    /// Обработчик ответа получает `n` байт тела; у `EventSource` кусок — в журнал, раньше своих событий.
    pub(crate) fn delivering(&self, n: usize) {
        let events = {
            let mut s = self.state();
            s.delivered += n as u64;
            s.events && n > 0
        };
        if events {
            self.record(None, "", "");
        }
    }

    /// Поток тела забрал `n` байт: есть место — ждущий загрузчик пробуждается; забрано всё —
    /// ждавший этого исход идёт в журнал.
    pub(crate) fn drain(&self, n: usize) {
        let (waker, unread) = {
            let mut s = self.state();
            s.buffered = s.buffered.saturating_sub(n);
            let waker = if s.buffered < BODY_BUFFER { s.waker.take() } else { None };
            (waker, s.read())
        };
        if let Some(u) = unread {
            u.end(BodyFate::Read);
        }
        if let Some(w) = waker {
            w.wake();
        }
    }

    /// Странице пришёл конец тела. До него исход не пишется, даже если байты забраны: их может
    /// сразу отменить обработчик чтения.
    pub(crate) fn end_seen(&self) {
        let unread = {
            let mut s = self.state();
            s.end_seen = true;
            s.read()
        };
        if let Some(u) = unread {
            u.end(BodyFate::Read);
        }
    }

    /// Тело страница не получит (ORB, запрет, отказ вызова): ждать чтения нечего.
    pub(crate) fn unwanted(&self) {
        let unread = self.state().unread.take();
        if let Some(u) = unread {
            u.end(BodyFate::Read);
        }
    }

    /// Вычитывает ли тело только страница (`no-store`).
    pub(crate) fn read_by_page(&self) -> bool {
        self.state().until_read
    }

    /// Не забрано ли тело к концу сети: исход ждёт чтения либо, если поток тела уже собран, не наступит.
    pub(crate) fn waits(&self) -> bool {
        let s = self.state();
        s.until_read && s.buffered > 0 && (s.unread.is_some() || s.collected)
    }

    /// Сообщить исход, ждущий чтения, и в `record`.
    pub(crate) fn await_read(&self, record: Sender<BodyFate>) {
        if let Some(u) = &mut self.state().unread {
            u.record = Some(record);
        }
    }

    /// Поток тела собран. Ждавший исход так и остаётся без конца (Chrome 157: у собранного ответа с
    /// `no-store` нет ни `loadingFinished`, ни `loadingFailed`, ни записи `resource`), но отпускается: его
    /// `record` может держать этот же поток. Зовётся из финализатора, сброс — без замка потока. У `EventSource`
    /// потока нет, конец его обработчика — [`Flow::deserted`].
    pub(crate) fn collected(&self) {
        let unread = {
            let mut s = self.state();
            if s.events {
                return;
            }
            s.collected = true;
            s.unread.take()
        };
        drop(unread);
    }

    /// Тело кончилось: исход идёт в журнал сразу либо ждёт чтения (отказ — только у `EventSource`). Зовётся до
    /// [`Flow::release`]; журнал пишется без замка потока.
    fn arrived(&self, mut tap: crate::netlog::Tap, outcome: Result<u16, String>, size: u64) {
        let failed = outcome.is_err();
        let waits = |s: &FlowState| s.awaits_read() && (s.events || !failed);
        if waits(&self.state()) {
            tap.finish(None, size, None);
            let mut s = self.state();
            if waits(&s) {
                if !s.collected {
                    s.unread = Some(Unread { tap, outcome, size, settled: s.events, record: None });
                }
                return;
            }
        }
        tap.outcome(outcome, size);
    }

    /// Отдаёт ли ответ события (`EventSource`).
    pub(crate) fn has_events(&self) -> bool {
        self.state().events
    }

    /// Событие `EventSource` уходит странице — в журнал.
    pub(crate) fn event(&self, event: &str, id: &str, data: &str) {
        self.record(Some(event), id, data);
    }

    fn record(&self, event: Option<&str>, id: &str, data: &str) {
        let (entry, received) = {
            let s = self.state();
            (s.entry.clone(), s.delivered)
        };
        if let Some((log, seq)) = entry {
            crate::netlog::event(&log, seq, event, id, data, received);
        }
    }

    /// Обработчик ответа брошен циклом: у `EventSource` событий больше не будет, ждавший их исход идёт в журнал.
    pub(crate) fn deserted(&self) {
        let unread = {
            let mut s = self.state();
            if !std::mem::take(&mut s.events) {
                return;
            }
            s.unread.take()
        };
        if let Some(u) = unread {
            u.end(BodyFate::Cancelled);
        }
    }

    /// Страница отменила ответ, не забрав тело: ждавший исход — отказ (Chrome 157: `cancel()` и `abort()`
    /// после конца сети у `no-store` — `loadingFailed`, `net::ERR_ABORTED`, `canceled`), кроме [`Unread::settled`].
    pub(crate) fn abandon(&self, fate: BodyFate) {
        let unread = self.state().unread.take();
        if let Some(u) = unread {
            u.end(fate);
        }
    }

    /// Ответ кончился или страница его бросила: цикл больше не держится, ждущий загрузчик
    /// пробуждается.
    pub(crate) fn release(&self) {
        let (hold, waker) = {
            let mut s = self.state();
            s.closed = true;
            (s.hold.take(), s.waker.take())
        };
        if let Some(h) = hold {
            h.deliver(());
        }
        if let Some(w) = waker {
            w.wake();
        }
    }

    fn is_closed(&self) -> bool {
        self.state().closed
    }

    fn has_room(&self) -> bool {
        let s = self.state();
        s.closed || s.buffered < BODY_BUFFER
    }
}

/// Разделители RFC 2616, разд. 2.2: ими кончается имя директивы `Cache-Control`.
const DIRECTIVE_END: &[char] =
    &['(', ')', '<', '>', '@', ',', ';', ':', '\\', '"', '/', '[', ']', '?', '=', '{', '}', ' ', '\t'];

/// Есть ли у ответа директива `no-store`. Blink `ParseCacheControlDirectives` и `ParseCacheHeaderImpl`
/// (`platform/network/http_parsers.cc`): поля склеены, управляющие символы сняты, имя — до первого
/// разделителя, значение в кавычках может содержать запятые.
fn no_store(r: &Response) -> bool {
    let Some(header) = r.header_combined("cache-control") else { return false };
    let header: String = header.chars().filter(|c| !c.is_ascii_control()).collect();
    let mut rest = header.as_str();
    while !rest.is_empty() {
        let (name, tail) = rest.split_at(rest.find([',', '=']).unwrap_or(rest.len()));
        let name = name.trim_matches(' ').split(DIRECTIVE_END).next().unwrap_or_default();
        if name.eq_ignore_ascii_case("no-store") {
            return true;
        }
        let tail = match tail.strip_prefix('=') {
            Some(value) => match value.trim_start_matches(' ').strip_prefix('"').map(|v| v.split_once('"')) {
                Some(None) => return false,
                Some(Some((_, after))) => after,
                None => value,
            },
            None => tail,
        };
        rest = tail.split_once(',').map_or("", |(_, next)| next);
    }
    false
}

/// Передатчик потокового ответа: держит цикл занятым, пока ответ не кончился и не брошен
/// страницей ([`Flow`]); брошенный загрузчиком — ошибка сети (до заголовков) или сорванное тело.
pub(crate) struct StreamTx {
    tx: Sender<StreamMsg>,
    flow: Arc<Flow>,
    headed: bool,
    read_by_page: bool,
}

impl StreamTx {
    pub(crate) fn new(tx: Sender<StreamMsg>, flow: Arc<Flow>) -> Self {
        StreamTx { tx, flow, headed: false, read_by_page: false }
    }

    /// Тело `fetch()`: ответ с `Cache-Control: no-store` вычитывает только страница, до этого его исхода
    /// нет (Chrome 157; прочие ответы Blink вычитывает сам).
    pub(crate) fn read_by_page(mut self, on: bool) -> Self {
        self.read_by_page = on;
        self
    }

    fn send(&mut self, m: StreamMsg) {
        match &m {
            StreamMsg::Head(Ok(r)) => {
                self.headed = true;
                self.flow.add(r.body.len());
            }
            StreamMsg::Data(b) => self.flow.add(b.len()),
            // Ошибка вместо заголовков, конец или срыв тела — ответ кончился.
            StreamMsg::Head(Err(_)) | StreamMsg::End(_) | StreamMsg::Failed(..) => {
                self.tx.send(m);
                self.flow.release();
                return;
            }
        }
        self.tx.send(m);
    }
}

impl Drop for StreamTx {
    fn drop(&mut self) {
        if !self.flow.is_closed() {
            let e = LoadError("request dropped by the loader".into());
            self.send(if self.headed { StreamMsg::Failed(e, BodyTotals::default()) } else { StreamMsg::Head(Err(e)) });
        }
    }
}

/// Тело потокового ответа ([`Reply::stream`]): куски по порядку, затем [`BodySink::finish`].
/// Брошенное без `finish` — тело сорвано. Если страница ждёт ответ целиком (документ,
/// подресурсы), куски копятся и уходят одним ответом.
pub struct BodySink(Sink, Option<Cancel>, Option<crate::netlog::Tap>, BodyTotals);

enum Sink {
    Stream(StreamTx, u16, u64),
    Whole(Reply, Box<Response>),
}

impl BodySink {
    fn tap(&mut self) -> Option<&mut crate::netlog::Tap> {
        match &mut self.0 {
            Sink::Stream(..) => self.2.as_mut(),
            Sink::Whole(reply, _) => reply.2.as_mut(),
        }
    }

    /// Очередной кусок тела.
    pub fn push(&mut self, bytes: Vec<u8>) {
        if let Some(t) = self.tap() {
            t.data(&bytes);
        }
        match &mut self.0 {
            Sink::Stream(tx, _, size) => {
                *size += bytes.len() as u64;
                if !bytes.is_empty() {
                    tx.send(StreamMsg::Data(bytes));
                }
            }
            Sink::Whole(_, r) => r.body.extend_from_slice(&bytes),
        }
    }

    /// Итоги тела перед [`BodySink::finish`], в том числе сорванного: прочитанные сырые байты
    /// (`None` — неизвестны) и конец тела в мс от [`PhaseTimes::request_time`] (отрицательный — не
    /// дочитано). Без вызова остаются замеры, отданные с заголовками. Загрузчик, бросающий тело при отмене,
    /// зовёт его перед этим: журнал сессии иначе не узнает, сколько пришло.
    pub fn measured(&mut self, encoded_body_size: Option<u64>, receive_body_end: f64) {
        self.3 = BodyTotals { encoded_body_size, receive_body_end: Some(receive_body_end).filter(|v| *v >= 0.0) };
        let totals = self.3;
        if let Some(t) = self.tap() {
            t.measured(totals);
        }
    }

    /// Конец тела: `Ok` — пришло целиком, `Err` — загрузка тела сорвалась.
    pub fn finish(self, result: Result<(), LoadError>) {
        let BodySink(sink, _, tap, totals) = self;
        match sink {
            Sink::Stream(mut tx, status, size) => {
                if let Some(mut t) = tap {
                    t.end_track(result.as_ref().err().map(|e| e.0.as_str()));
                    tx.flow.arrived(t, result.as_ref().map(|()| status).map_err(|e| e.0.clone()), size);
                }
                tx.send(match result {
                    Ok(()) => StreamMsg::End(totals),
                    Err(e) => StreamMsg::Failed(e, totals),
                });
            }
            Sink::Whole(mut reply, mut r) => {
                totals.complete(&mut r);
                if let Some(t) = &mut reply.2 {
                    t.end_track(result.as_ref().err().map(|e| e.0.as_str()));
                }
                reply.send(result.map(|()| *r));
            }
        }
    }

    /// Есть ли место для следующего куска: непрочитанное страницей тело меньше [`BODY_BUFFER`].
    /// Нет — загрузчику пора приостановить чтение из сети до [`BodySink::ready`] (Chrome:
    /// `URLLoader` не читает сокет, пока канал данных полон). У отменённого, кончившегося и
    /// ответа целиком (документ, подресурсы) место есть всегда.
    pub fn has_room(&self) -> bool {
        match &self.0 {
            Sink::Stream(tx, ..) => tx.flow.has_room(),
            Sink::Whole(..) => true,
        }
    }

    /// Будущее, которое завершается, когда место есть ([`BodySink::has_room`]): страница
    /// забрала часть тела или бросила ответ.
    pub fn ready(&self) -> Ready {
        Ready(match &self.0 {
            Sink::Stream(tx, ..) => Some(tx.flow.clone()),
            Sink::Whole(..) => None,
        })
    }

    /// Как [`Reply::cancelled`].
    pub fn cancelled(&self) -> Cancelled {
        Cancelled(self.1.clone())
    }

    /// Как [`Reply::is_cancelled`].
    pub fn is_cancelled(&self) -> bool {
        self.1.as_ref().is_some_and(Cancel::is_cancelled)
    }
}

impl Reply {
    pub(crate) fn to_loop(r: Remote<LoadResult>) -> Self {
        Reply(Inner::Loop(r), None, None, false, None)
    }

    pub(crate) fn to_stream(tx: StreamTx) -> Self {
        Reply(Inner::Stream(tx), None, None, false, None)
    }

    pub(crate) fn channel() -> (Self, mpsc::Receiver<LoadResult>) {
        let (tx, rx) = mpsc::channel();
        (Reply(Inner::Channel(tx), None, None, false, None), rx)
    }

    /// Ручка, которую отменяет страница ([`Cancel::cancel`]).
    pub(crate) fn with_cancel(mut self, c: Cancel) -> Self {
        self.1 = Some(c);
        self
    }

    /// Запрос переживает страницу (`fetch()` с `keepalive`, `sendBeacon` документа).
    pub(crate) fn with_keepalive(mut self, keepalive: bool) -> Self {
        self.3 = keepalive;
        self
    }

    /// Кто начал запрос — для журнала сессии.
    pub(crate) fn with_origin(mut self, o: NetOrigin) -> Self {
        self.4 = Some(Box::new(o));
        self
    }

    pub(crate) fn has_origin(&self) -> bool {
        self.4.is_some()
    }

    /// Запрос `EventSource`: журнал пишет события ответа.
    pub(crate) fn with_events(mut self, on: bool) -> Self {
        if on {
            self.4.get_or_insert_default().event_source = true;
            if let Inner::Stream(tx) = &self.0 {
                tx.flow.state().events = true;
            }
        }
        self
    }

    /// Запрос `EventSource` ([`Request`] его от `fetch()` не отличает).
    pub fn has_events(&self) -> bool {
        self.4.as_ref().is_some_and(|o| o.event_source)
    }

    pub(crate) fn origin(&self) -> NetOrigin {
        self.4.as_deref().cloned().unwrap_or_default()
    }

    /// Переживает ли запрос страницу: закрытие сессии его не обрывает.
    pub fn is_keepalive(&self) -> bool {
        self.3
    }

    /// Запись исхода в журнал запросов страницы.
    pub(crate) fn with_tap(mut self, mut t: crate::netlog::Tap) -> Self {
        t.set_cancel(self.1.clone());
        if let Inner::Stream(tx) = &self.0 {
            tx.flow.state().entry = Some(t.entry());
        }
        self.2 = Some(t);
        self
    }

    /// Ручка журнала сессии: загрузчик сообщает, что ушло в сеть и что пришло, по звеньям. `None` —
    /// журнала нет, собирать нечего.
    pub fn probe(&self) -> Option<crate::NetProbe> {
        self.2.as_ref()?.probe()
    }

    /// Будущее, которое завершается, когда страница отменила запрос
    /// (`AbortSignal`, срок `XMLHttpRequest`); без отмены — не завершается.
    /// Загрузчик может бросить работу; ответ после отмены страница не читает.
    pub fn cancelled(&self) -> Cancelled {
        Cancelled(self.1.clone())
    }

    /// Отменён ли запрос страницей.
    pub fn is_cancelled(&self) -> bool {
        self.1.as_ref().is_some_and(Cancel::is_cancelled)
    }

    /// Отдаёт исход загрузки странице.
    pub fn send(self, result: LoadResult) {
        let Reply(inner, _, mut tap, ..) = self;
        // Исход ответа `EventSource` — после его событий.
        let late = match (&inner, &result) {
            (Inner::Stream(tx), Ok(r)) if tx.flow.has_events() => tap.take().map(|mut t| {
                t.received(r);
                (t, r.status, r.body.len() as u64)
            }),
            _ => None,
        };
        if let Some(t) = tap {
            t.record(&result);
        }
        match inner {
            Inner::Loop(r) => r.deliver(result),
            // Страница перестала ждать — ответ не нужен.
            Inner::Channel(tx) => drop(tx.send(result)),
            Inner::Stream(mut tx) => {
                let ok = result.is_ok();
                tx.send(StreamMsg::Head(result));
                if let Some((tap, status, size)) = late {
                    tx.flow.arrived(tap, Ok(status), size);
                }
                if ok {
                    tx.send(StreamMsg::End(BodyTotals::default()));
                }
            }
        }
    }

    /// Ответ по получении заголовков (`head.body` — байты, пришедшие с ними), тело —
    /// кусками в [`BodySink`] (Chrome `URLLoaderClient::OnReceiveResponse` с каналом тела).
    pub fn stream(self, head: Response) -> BodySink {
        let Reply(inner, cancel, mut tap, keepalive, _) = self;
        let sink = match inner {
            Inner::Stream(mut tx) => {
                if let Some(t) = &mut tap {
                    t.head(&head);
                }
                let (status, size) = (head.status, head.body.len() as u64);
                if tx.read_by_page && no_store(&head) {
                    tx.flow.state().until_read = true;
                }
                tx.send(StreamMsg::Head(Ok(head)));
                Sink::Stream(tx, status, size)
            }
            inner => {
                if let Some(t) = &mut tap {
                    t.begin_body(&head);
                }
                return BodySink(Sink::Whole(Reply(inner, cancel.clone(), tap, keepalive, None), Box::new(head)), cancel, None, BodyTotals::default());
            }
        };
        BodySink(sink, cancel, tap, BodyTotals::default())
    }
}

/// Отмена запроса страницей: флаг и пробуждение ждущего (`Send`).
#[derive(Clone, Default)]
pub(crate) struct Cancel(Arc<Mutex<(bool, Option<Waker>)>>);

impl Cancel {
    pub(crate) fn cancel(&self) {
        let mut s = self.0.lock().unwrap_or_else(|e| e.into_inner());
        s.0 = true;
        if let Some(w) = s.1.take() {
            w.wake();
        }
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).0
    }
}

/// Будущее места в канале тела ([`BodySink::ready`]).
pub struct Ready(Option<Arc<Flow>>);

impl Future for Ready {
    type Output = ();
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let Some(flow) = &self.0 else { return Poll::Ready(()) };
        let mut s = flow.state();
        if s.closed || s.buffered < BODY_BUFFER {
            Poll::Ready(())
        } else {
            s.waker = Some(cx.waker().clone());
            Poll::Pending
        }
    }
}

/// Будущее отмены запроса ([`Reply::cancelled`]).
pub struct Cancelled(Option<Cancel>);

impl Future for Cancelled {
    type Output = ();
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let Some(c) = &self.0 else { return Poll::Pending };
        let mut s = c.0.lock().unwrap_or_else(|e| e.into_inner());
        if s.0 {
            Poll::Ready(())
        } else {
            s.1 = Some(cx.waker().clone());
            Poll::Pending
        }
    }
}

/// URL, ответ на который даёт сам браузер, без сети: `data:` и `blob:`.
pub(crate) fn is_local(url: &Url) -> bool {
    matches!(url.scheme(), "data" | "blob")
}

/// Значение `Referer` по политике `policy` (Fetch «determine request's
/// referrer» с шага 3): источник — URL документа без фрагмента и учётных
/// данных; не http(s) — без `Referer`; «origin» — происхождение и `/`;
/// «downgrade» — с потенциально надёжного на ненадёжный URL; для `data:`, `blob:`, `about:` — с `https`
/// (Blink `SecurityPolicy::ShouldHideReferrer`: их схемы — не `https`), и у своего `blob:` тоже.
pub(crate) fn referrer_by(policy: ReferrerPolicy, document: &Url, target: &Url) -> Option<String> {
    if !matches!(document.scheme(), "http" | "https") {
        return None;
    }
    let mut full = document.clone();
    full.set_fragment(None);
    let _ = full.set_username("");
    let _ = full.set_password(None);
    let full = String::from(full);
    let origin = format!("{}/", document.origin().ascii_serialization());
    let same = document.origin() == target.origin();
    let downgrade = if is_local(target) || target.scheme() == "about" {
        document.scheme() == "https"
    } else {
        untra_dom::is_potentially_trustworthy(document) && !untra_dom::is_potentially_trustworthy(target)
    };
    match policy {
        ReferrerPolicy::NoReferrer => None,
        ReferrerPolicy::NoReferrerWhenDowngrade => (!downgrade).then_some(full),
        ReferrerPolicy::SameOrigin => same.then_some(full),
        ReferrerPolicy::Origin => Some(origin),
        ReferrerPolicy::StrictOrigin => (!downgrade).then_some(origin),
        ReferrerPolicy::OriginWhenCrossOrigin if same => (!downgrade).then_some(full),
        ReferrerPolicy::OriginWhenCrossOrigin => Some(origin),
        ReferrerPolicy::StrictOriginWhenCrossOrigin if same => (!downgrade).then_some(full),
        ReferrerPolicy::StrictOriginWhenCrossOrigin => (!downgrade).then_some(origin),
        ReferrerPolicy::UnsafeUrl => Some(full),
    }
}

#[cfg(test)]
mod tests {
    use super::{BodySink, Ready, ReferrerPolicy, Reply, Request, ResourceLoader, Response, referrer_by};
    use crate::{LoadOptions, Page, RunLimits};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use url::Url;

    /// `/s` — заголовки с `no-store` и телом, конец — из теста; прочее — отказ сети.
    #[derive(Default)]
    struct Unended(Mutex<Vec<BodySink>>);

    impl ResourceLoader for Unended {
        fn start(&self, request: Request, reply: Reply) {
            if request.url.path() == "/s" {
                self.0.lock().unwrap().push(reply.stream(Response {
                    status: 200,
                    status_text: String::new(),
                    headers: vec![("cache-control".into(), "no-store".into())],
                    body: b"kept".to_vec(),
                    url: request.url,
                    redirects: vec![],
                    tainting: Default::default(),
                    nav: None,
                }));
            }
        }
    }

    /// Тело не дочитано и собрано, а кадр жив: ждущий исход не держит поток ответа. Сборка — после того,
    /// как страница узнала о конце сети, и до этого.
    #[test]
    fn collected_body_frees_the_flow_while_the_frame_lives() {
        for known in [true, false] {
            let net = Arc::new(Unended::default());
            let opts = LoadOptions { url: Some(Url::parse("https://a.test/").unwrap()), loader: Some(net.clone()), ..LoadOptions::DEFAULT };
            let mut p = Page::load_with(b"<!DOCTYPE html><body></body>", opts).unwrap();
            let run = |p: &mut Page| p.run_until_idle(RunLimits { max_tasks: 1_000, max_time: Duration::from_millis(100) });
            p.evaluate(
                "globalThis.f = document.body.appendChild(document.createElement('iframe'));
                 f.contentWindow.fetch('/s').then(r => { globalThis.kept = r }); 0",
            )
            .unwrap();
            run(&mut p);
            assert_eq!(p.evaluate("kept.status").unwrap(), "200");
            let sink = net.0.lock().unwrap().pop().unwrap();
            let Ready(Some(flow)) = sink.ready() else { panic!("ответ не потоковый") };
            if known {
                sink.finish(Ok(()));
                run(&mut p);
                p.evaluate("kept = null; 0").unwrap();
            } else {
                p.evaluate("kept = null; 0").unwrap();
                sink.finish(Ok(()));
            }
            assert!(flow.waits(), "{known}");
            for _ in 0..3 {
                p.collect_garbage_precise();
                run(&mut p);
            }
            assert_eq!(p.evaluate("f.isConnected").unwrap(), "true");
            assert_eq!(Arc::strong_count(&flow), 1, "{known}");
        }
    }

    fn r(doc: &str, to: &str) -> Option<String> {
        referrer_by(ReferrerPolicy::default(), &Url::parse(doc).unwrap(), &Url::parse(to).unwrap())
    }

    #[test]
    fn referrer_strict_origin_when_cross_origin() {
        assert_eq!(r("https://u:p@a.test/p?q#f", "https://a.test/s.js").as_deref(), Some("https://a.test/p?q"));
        assert_eq!(r("https://a.test/p?q", "https://b.test/s.js").as_deref(), Some("https://a.test/"));
        assert_eq!(r("https://a.test/p", "http://b.test/s.js"), None);
        assert_eq!(r("http://a.test/p", "https://b.test/s.js").as_deref(), Some("http://a.test/"));
        assert_eq!(r("about:blank", "https://b.test/s.js"), None);
        assert_eq!(r("file:///x.html", "https://b.test/s.js"), None);
    }
}
