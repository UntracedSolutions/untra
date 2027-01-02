//! Ядро сетевого вызова (ADR 033): `fetch()` и `XMLHttpRequest` поверх [`Fetcher`] —
//! сетевой части страницы (`untra-page` поверх загрузчика). Здесь — запрос как данные,
//! срок, отмена, фильтр заголовков по tainting и промис `fetch`; `Window.fetch`,
//! `AbortSignal`, события `XMLHttpRequest` — в `untra-dom`.

use crate::blob_url::{Captured, capture};
use crate::{Request, Response, build_response};
use crate::fetch::{ResponseData, base_url};
use crate::streams::{BytesSource, type_error};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;
use untra_bindings::{ReferrerPolicy, RequestCredentials, RequestMode, RequestRedirect, ResponseType};
use untra_js::event_loop::{TaskSource, channel, post_delayed_task, post_task};
use untra_js::{Error, Fallible, Gc, JsPromise, JsValue, Root, Scope, Trace, TracedPromise, TracedRef, WeakMember, to_js};

/// Реферер запроса (Fetch «request referrer»): значение `Referer` по политике
/// [`NetRequest::referrer_policy`] вычисляет страница.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Referrer {
    /// `about:client` — документ.
    Client,
    /// Без реферера (пустая строка).
    None,
    Url(url::Url),
}

/// Запрос для [`Fetcher`]: метод, заголовки автора (строчные имена, порядок добавления;
/// запрещённые отсеивает сеть), тело и режимы.
#[derive(Clone, Debug)]
pub struct NetRequest {
    pub url: url::Url,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    pub mode: RequestMode,
    pub credentials: RequestCredentials,
    pub redirect: RequestRedirect,
    pub referrer: Referrer,
    /// Fetch «request referrer policy»; пустая — политика клиента (документа или воркера).
    pub referrer_policy: ReferrerPolicy,
    /// Кто создал запрос: порядок вставки заголовков автора у сети зависит от него.
    pub source: RequestSource,
    /// Fetch «use-CORS-preflight flag» (XHR со слушателями `upload` и телом).
    pub use_cors_preflight: bool,
    /// Fetch «cache mode» запроса (Blink `ResourceRequest::CacheMode`): `no-store` у `EventSource`
    /// (`EventSource::Connect`); сеть по нему ставит `Cache-Control`/`Pragma` и политику HTTP-кэша.
    pub cache: untra_bindings::RequestCache,
    /// Заголовки `cors_exempt_headers` (Blink `SetEventSourceLastEventId` → `request_conversion.cc`):
    /// уходят после `headers`, не участвуют в решении о preflight (`NeedsPreflight` их не видит).
    pub exempt_headers: Vec<(String, String)>,
}

/// Источник запроса: `fetch()` или `XMLHttpRequest`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestSource {
    Fetch,
    Xhr,
    /// `navigator.sendBeacon`: Blink даёт ему `kVeryLow` (`ResourceFetcher::ComputeLoadPriority`, контекст BEACON).
    Beacon,
    /// `EventSource`: загрузчик тот же, своего инициатора Blink не называет.
    EventSource,
}

/// Fetch «response tainting».
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tainting {
    #[default]
    Basic,
    Cors,
    Opaque,
}

/// Ответ сети целиком (загрузчик без потока тела).
#[derive(Clone, Debug)]
pub struct NetResponse {
    pub status: u16,
    pub status_text: String,
    /// Заголовки как пришли; ядро фильтрует их перед отдачей странице.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// Тело распаковано сетью: `Content-Length` — длина сжатого тела.
    pub decoded: bool,
    /// Последний URL цепочки.
    pub url: url::Url,
    pub redirected: bool,
    pub tainting: Tainting,
}

impl NetResponse {
    /// Ожидаемая длина тела — `total` событий хода XHR; 0 — неизвестна. У распакованного ответа
    /// `Content-Length` не действует (`URLRequestJob::NotifyHeadersComplete`,
    /// url_request_job.cc:516-533).
    pub fn expected_length(&self) -> u64 {
        if self.decoded {
            return 0;
        }
        header(&self.headers, "content-length").and_then(|v| v.trim().parse().ok()).unwrap_or(0)
    }
}

/// Почему запрос не дал ответа.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// Ошибка сети (текст — для журнала, странице не виден).
    Network(String),
    /// Отказ доступа — CORS (проверка ответа, предварительный запрос, переадресация) или CSP:
    /// Blink `ResourceError::IsAccessCheck` — для страницы та же сетевая ошибка, но `EventSource`
    /// после неё не подключается снова.
    Access(String),
    /// Истёк срок ([`start`] с `timeout`).
    Timeout,
}

/// Исход запроса — задачей цикла страницы.
pub type Done = Box<dyn for<'s, 'i> FnOnce(&mut Scope<'s, 'i>, Result<NetResponse, Failure>) -> Result<(), JsValue<'s>>>;

/// Отмена запроса у сети.
pub type Cancel = Box<dyn FnOnce()>;

/// Продолжение тела ответа, пришедшего заголовками ([`Fetcher::start_streaming`]).
pub enum BodyEvent {
    /// Очередной кусок тела (по порядку прихода).
    Data(Vec<u8>),
    /// Тело пришло целиком.
    End,
    /// Загрузка тела сорвалась.
    Failed(Failure),
}

/// Приём продолжения тела — задачами цикла, по порядку, до `End` или `Failed`.
pub type OnBody =
    Box<dyn for<'s, 'i> FnMut(&mut Scope<'s, 'i>, BodyEvent) -> Result<(), JsValue<'s>>>;

/// Судьба тела у страницы ([`Drain`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Taken<'a> {
    /// Поток ответа забрал из буфера столько байт (Blink `DataPipeBytesConsumer::EndRead`
    /// освобождает место в канале данных) — сеть может читать дальше.
    Bytes(usize),
    /// Страница отменила поток, остаток не нужен.
    Cancelled,
    /// Ответ сорвал сигнал.
    Aborted,
    /// Тела страница не получит (ORB, отказ вызова): читать его некому, ждать чтения нечего.
    Unneeded,
    /// `EventSource` сейчас отдаст странице событие тела (Blink `probe::WillDispatchEventSourceEvent`).
    Event { event: &'a str, id: &'a str, data: &'a str },
}

/// Канал тела ([`Fetcher::start_streaming`]): противодавление и отказ страницы от тела. Зовётся на
/// потоке страницы.
pub struct Drain {
    taken: Box<dyn Fn(Taken<'_>) + Send>,
    /// Ответ сети с `no-store`: тело вычитывает только страница, и загрузка кончается, когда поток
    /// дошёл до его конца (Blink `FetchManager::Loader::DidStartLoadingResponseBody`: без
    /// `BufferingBytesConsumer`).
    pub(crate) no_store: bool,
}

impl Drain {
    pub fn new(no_store: bool, taken: impl Fn(Taken<'_>) + Send + 'static) -> Drain {
        Drain { taken: Box::new(taken), no_store }
    }

    pub fn bytes(&self, n: usize) {
        if n > 0 {
            self.tell(Taken::Bytes(n));
        }
    }

    /// Событие `EventSource` перед его отправкой обработчикам.
    pub fn event(&self, event: &str, id: &str, data: &str) {
        self.tell(Taken::Event { event, id, data });
    }

    pub(crate) fn tell(&self, taken: Taken<'_>) {
        (self.taken)(taken);
    }
}

/// Заголовки ответа (в `NetResponse::body` — байты, пришедшие с ними) или ошибка — задачей
/// цикла, с [`Drain`] канала тела. `None` — тело не нужно: сеть его больше не шлёт (загрузку
/// можно бросить).
pub type Head = Box<
    dyn for<'s, 'i> FnOnce(
        &mut Scope<'s, 'i>,
        Result<NetResponse, Failure>,
        Drain,
    ) -> Result<Option<OnBody>, JsValue<'s>>,
>;

/// Сетевая часть страницы. `start` не блокирует и не зовёт `done` синхронно: исход —
/// задачей цикла (`Networking`). После отмены `done` может прийти или нет — ядро его
/// не читает.
pub trait Fetcher {
    fn start(&self, cx: &mut Scope<'_, '_>, request: NetRequest, done: Done) -> Cancel;

    /// Потоковый ответ (`fetch()`, Blink `FetchManager::Loader::DidReceiveResponse`): `head` —
    /// по получении заголовков, тело — кусками в возвращённый им [`OnBody`]; отмена рвёт и
    /// загрузку тела. По умолчанию — поверх [`Fetcher::start`]: тело целиком с заголовками.
    fn start_streaming(&self, cx: &mut Scope<'_, '_>, request: NetRequest, head: Head) -> Cancel {
        self.start(
            cx,
            request,
            Box::new(move |cx, result| match head(cx, result, Drain::new(false, |_| {}))? {
                Some(mut on_body) => on_body(cx, BodyEvent::End),
                None => Ok(()),
            }),
        )
    }

    /// Keepalive-запрос (Fetch «keepalive flag»): как [`Fetcher::start`], но снятие контекста
    /// страницы его не отменяет (Blink `FetchManager::Loader::Dispose`: keepalive —
    /// `threadable_loader_->Detach()`, иначе `Cancel()`); исход тогда никому не доставляется.
    fn start_keepalive(&self, cx: &mut Scope<'_, '_>, request: NetRequest, done: Done) -> Cancel {
        self.start(cx, request, done)
    }

    /// Keepalive-запрос с потоковым ответом: как [`Fetcher::start_streaming`] с правилом
    /// снятия контекста [`Fetcher::start_keepalive`].
    fn start_streaming_keepalive(&self, cx: &mut Scope<'_, '_>, request: NetRequest, head: Head) -> Cancel {
        self.start_streaming(cx, request, head)
    }

    /// Синхронная загрузка (Blink `ResourceLoaderOptions::synchronous_policy =
    /// kRequestSynchronously`, синхронный `XMLHttpRequest`): поток страницы ждёт ответ целиком,
    /// без задач, таймеров и микрозадач. `timeout` — срок ожидания ([`Failure::Timeout`]).
    /// По умолчанию — ошибка сети.
    fn fetch_sync(&self, cx: &mut Scope<'_, '_>, request: NetRequest, timeout: Option<Duration>) -> Result<NetResponse, Failure> {
        let _ = (cx, request, timeout);
        Err(Failure::Network("synchronous loading is unavailable".into()))
    }
}

thread_local! {
    static FETCHER: RefCell<Option<Rc<dyn Fetcher>>> = const { RefCell::new(None) };
}

/// Сетевая часть для этого потока (поток — одна страница); без неё любой запрос —
/// ошибка сети.
pub fn set_fetcher(f: Rc<dyn Fetcher>) {
    FETCHER.with(|x| *x.borrow_mut() = Some(f));
    KEEPALIVE_INFLIGHT.with(|c| *c.borrow_mut() = Rc::new(Cell::new(0)));
}

/// Снимает сеть потока (документ уничтожен): дальше любой запрос — ошибка сети. Сеть
/// отпускается здесь, на живом потоке, а не деструкторами потока при его выходе.
pub fn clear_fetcher() {
    let old = FETCHER.try_with(|x| x.borrow_mut().take()).ok().flatten();
    drop(old);
}

/// Ход ответа для `XMLHttpRequest` (загрузчик без потока тела: всё — в одной задаче,
/// перед [`Done`]).
pub enum Progress<'a> {
    /// Тело запроса отдано сети: байт (только запрос с телом).
    Sent(u64),
    /// Статус и заголовки (`HEADERS_RECEIVED`); заголовки уже отфильтрованы.
    Headers(&'a NetResponse),
    /// Получено байт тела из `total` (`Content-Length`; 0 — неизвестно).
    Received { loaded: u64, total: u64 },
}

/// Обработчик хода; ошибка обработчика прерывает доставку.
pub type OnProgress = Box<dyn for<'s, 'i, 'a> FnMut(&mut Scope<'s, 'i>, Progress<'a>) -> Result<(), JsValue<'s>>>;

struct Shared {
    active: Cell<bool>,
    done: RefCell<Option<Done>>,
    progress: RefCell<Option<OnProgress>>,
    cancel: RefCell<Option<Cancel>>,
    /// Уведомление о завершении ([`FetchController::on_finish`]).
    finished: RefCell<Option<Box<dyn FnOnce()>>>,
    credentials: RequestCredentials,
    /// Только `fetch()`: ответ с непрочитанным телом держит вызов незавершённым
    /// (Chrome: алгоритм сигнала снимается, когда тело дочитано).
    held: Cell<bool>,
    /// Квота тела keepalive-запроса (Blink `inflight_keepalive_bytes_`); снимается по завершении.
    quota: RefCell<Option<KeepaliveQuota>>,
}

/// Квота `ResourceFetcher::kKeepaliveInflightBytesQuota`: сумма тел незавершённых keepalive-запросов документа.
const KEEPALIVE_QUOTA: u64 = 64 * 1024;

thread_local! {
    /// Занятая квота текущего документа (Blink `ResourceFetcher::inflight_keepalive_bytes_`):
    /// новый документ ([`set_fetcher`]) получает свой счётчик.
    static KEEPALIVE_INFLIGHT: RefCell<Rc<Cell<u64>>> = RefCell::new(Rc::new(Cell::new(0)));
}

struct KeepaliveQuota {
    used: Rc<Cell<u64>>,
    size: u64,
}

impl KeepaliveQuota {
    /// `None` — тело не помещается в остаток квоты (сетевая ошибка, как в Blink).
    fn reserve(size: u64) -> Option<Self> {
        let used = KEEPALIVE_INFLIGHT.with(|c| c.borrow().clone());
        (KEEPALIVE_QUOTA - used.get() >= size).then(|| {
            used.set(used.get() + size);
            Self { used, size }
        })
    }
}

impl Drop for KeepaliveQuota {
    fn drop(&mut self) {
        self.used.set(self.used.get() - self.size);
    }
}

thread_local! {
    /// Вызовы `fetch()` с непрочитанным телом: номер → вызов (слабо; запись снимает
    /// [`BodyLink`] при уничтожении ответа).
    static UNREAD: RefCell<HashMap<u64, Weak<Shared>>> = RefCell::new(HashMap::new());
}

static BODY_IDS: AtomicU64 = AtomicU64::new(1);

/// Связь ответа `fetch()` с вызовом: признак чтения тела общий у ответа и его `clone()`.
pub(crate) struct BodyLink {
    id: u64,
    done: AtomicBool,
    /// Ответы собраны, а тело не прочитано: сообщить циклу (в финализаторе завершать вызов
    /// нельзя — cppgc атомарный, `Held` и корни снимает только задача цикла).
    abandon: Box<dyn Fn(u64) + Send + Sync>,
}

impl BodyLink {
    /// Первое завершение (чтение или срыв сигналом); номер вызова.
    pub(crate) fn finish(&self) -> Option<u64> {
        (!self.done.swap(true, Ordering::Relaxed)).then_some(self.id)
    }
}

impl Drop for BodyLink {
    fn drop(&mut self) {
        if !self.done.load(Ordering::Relaxed) {
            (self.abandon)(self.id);
        }
    }
}

/// Общая у ответа `fetch()` и его клонов (как `tee` в Chrome): причина срыва сигналом и
/// связь с вызовом (у тела из сети связь — у потока). Вызов держит её слабо.
#[derive(Trace)]
pub(crate) struct FetchBody {
    reason: TracedRef,
    #[no_trace]
    link: Option<Arc<BodyLink>>,
}

impl FetchBody {
    /// Сигнал сорвал вызов, пока тело не прочитано: чтение отклонится `reason`; номер вызова.
    pub(crate) fn abort<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, reason: JsValue<'s>) -> Option<u64> {
        let id = this.link.as_ref()?.finish()?;
        this.reason.set(cx, Some(reason));
        Some(id)
    }

    /// Сигнал сорвал тело из сети, пока его не начали читать: чтение отклонится `reason`
    /// (Blink `BodyStreamBuffer::StartLoading` при прерванном сигнале — `AbortLoader`).
    fn stream_aborted<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, reason: JsValue<'s>) {
        this.reason.set(cx, Some(reason));
    }

    pub(crate) fn reason<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Option<JsValue<'s>> {
        this.reason.get(cx)
    }

    /// Тело прочитано: завершает вызов, если он ещё не завершён.
    pub(crate) fn consumed(&self) {
        if let Some(id) = self.link.as_ref().and_then(|l| l.finish()) {
            body_consumed(id);
        }
    }
}

fn forget(id: u64) -> Option<Weak<Shared>> {
    UNREAD.try_with(|u| u.try_borrow_mut().ok().and_then(|mut u| u.remove(&id))).ok().flatten()
}

/// Тело ответа `fetch()` прочитано: вызов завершён.
pub(crate) fn body_consumed(id: u64) {
    if let Some(sh) = forget(id).and_then(|w| w.upgrade()) {
        sh.notify_finished();
    }
}

/// `done` вызова `fetch()` перед исполнением промиса: ответ с непустым телом держит вызов
/// незавершённым, если у вызова есть наблюдатель завершения (сигнал).
fn hold_body<'s>(cx: &mut Scope<'s, '_>, sh: &Rc<Shared>, pending: Gc<'s, Pending>, resp: Gc<'s, Response>) {
    if sh.finished.borrow().is_none() || !Response::has_unread_body(resp, cx) {
        return;
    }
    let id = BODY_IDS.fetch_add(1, Ordering::Relaxed);
    let link = body_link(cx, id, body_consumed);
    let body = Gc::new(cx, FetchBody { reason: TracedRef::empty(), link: Some(link) });
    Response::set_fetch(resp, cx, body);
    pending.response.set(cx, Some(body));
    sh.held.set(true);
    UNREAD.with(|u| {
        let mut u = u.borrow_mut();
        u.retain(|_, w| w.strong_count() > 0);
        u.insert(id, Rc::downgrade(sh));
    });
}

/// Связь тела с вызовом `id`: брошенное непрочитанным (собрано) — `abandoned(id)` задачей цикла.
fn body_link(cx: &mut Scope<'_, '_>, id: u64, abandoned: fn(u64)) -> Arc<BodyLink> {
    let sender = channel(cx, TaskSource::Networking, move |_cx, id: u64| {
        abandoned(id);
        Ok(())
    });
    Arc::new(BodyLink { id, done: AtomicBool::new(false), abandon: Box::new(move |id| sender.send(id)) })
}

impl Shared {
    fn stop(&self) -> bool {
        if !self.active.replace(false) {
            return false;
        }
        self.quota.take();
        // Чужой код — без заёма: он может снова дойти до этой ручки.
        let cancel = self.cancel.borrow_mut().take();
        if let Some(c) = cancel {
            c();
        }
        let progress = self.progress.borrow_mut().take();
        drop(progress);
        true
    }

    /// Сеть закончила: отменять больше нечего.
    fn network_ended(&self) {
        self.active.set(false);
        self.quota.take();
        let cancel = self.cancel.borrow_mut().take();
        drop(cancel);
    }

    /// Исход доставлен, срок истёк или запрос отменён: уведомить один раз.
    fn notify_finished(&self) {
        let f = self.finished.borrow_mut().take();
        if let Some(f) = f {
            f();
        }
    }

    /// Отдать исход `done` (если он ещё ждёт) и уведомить о завершении.
    fn deliver<'s>(&self, cx: &mut Scope<'s, '_>, result: Result<NetResponse, Failure>) -> Result<(), JsValue<'s>> {
        let done = self.done.borrow_mut().take();
        let r = match done {
            Some(done) => done(cx, result),
            None => Ok(()),
        };
        if !self.held.get() {
            self.notify_finished();
        }
        r
    }
}

/// Ручка запроса [`start`].
pub struct Handle(Rc<Shared>);

impl Handle {
    /// Отмена (`AbortSignal`, `XMLHttpRequest.abort()`): `done` и ход больше не придут.
    /// `false` — запрос уже завершён или отменён.
    pub fn abort(&self) -> bool {
        let r = self.0.stop();
        let done = self.0.done.borrow_mut().take();
        drop(done);
        self.0.notify_finished();
        r
    }

    /// Запрос ещё ждёт исхода.
    pub fn is_active(&self) -> bool {
        self.0.active.get()
    }
}

/// Начинает запрос: исход — `done` задачей цикла, ровно один раз, если не было
/// [`Handle::abort`]. `timeout` — срок по часам цикла (`XMLHttpRequest.timeout`): по
/// истечении запрос отменяется, исход — [`Failure::Timeout`]. Ответ с tainting `cors` —
/// только открытые заголовки (Fetch «CORS-safelisted response-header name» и
/// `Access-Control-Expose-Headers`; `*` — без учётных данных), `Set-Cookie` не виден
/// никогда; `opaque` — без заголовков.
pub fn start(
    cx: &mut Scope<'_, '_>,
    request: NetRequest,
    timeout: Option<Duration>,
    progress: Option<OnProgress>,
    done: Done,
) -> Handle {
    start_with(cx, request, Extra { timeout, progress, blob: None }, done, None, false)
}

/// Keepalive-запрос без вызывающего (Beacon «sendBeacon», Blink `PingLoader::SendBeacon`):
/// тело занимает квоту keepalive документа до завершения, исход никому не доставляется.
/// `size` — размер тела по Blink ([`crate::BodyInit::extract_sized`]). `false` — тело не помещается
/// в остаток квоты (Blink `ResourceStatus::kLoadError`), запрос не начат.
pub fn start_keepalive(cx: &mut Scope<'_, '_>, request: NetRequest, size: u64) -> bool {
    let Some(quota) = KeepaliveQuota::reserve(size) else { return false };
    drop(start_with(cx, request, Extra::default(), Box::new(|_, _| Ok(())), Some(quota), true));
    true
}

/// Помещается ли тело размера `size` (по Blink) в остаток квоты keepalive документа.
pub fn keepalive_fits(size: u64) -> bool {
    KeepaliveQuota::reserve(size).is_some()
}

/// Потоковый запрос без обёртки `fetch()` (Blink `ThreadableLoader` с `kDoNotBufferData`,
/// `EventSource`): `head` — по заголовкам, тело — кусками в возвращённый им [`OnBody`]. Без
/// сетевой части и для `data:`/`blob:` — как [`start`]: тело приходит с заголовками, затем `End`.
/// Отмена рвёт и загрузку тела; `head` и тело после неё не придут.
pub fn start_stream(cx: &mut Scope<'_, '_>, request: NetRequest, head: Head) -> Cancel {
    let fetcher = FETCHER.with(|f| f.borrow().clone());
    if let Some(f) = fetcher
        && !matches!(request.url.scheme(), "data" | "blob")
    {
        return f.start_streaming(cx, request, head);
    }
    let done: Done = Box::new(move |cx, result| match head(cx, result, Drain::new(false, |_| {}))? {
        Some(mut on_body) => on_body(cx, BodyEvent::End),
        None => Ok(()),
    });
    let handle = start(cx, request, None, None, done);
    Box::new(move || {
        handle.abort();
    })
}

/// Необязательное в запросе [`start_with`].
#[derive(Default)]
struct Extra {
    timeout: Option<Duration>,
    progress: Option<OnProgress>,
    /// Запись хранилища `blob:`, взятая раньше начала запроса (конструктор `Request`).
    blob: Option<Captured>,
}

fn start_with(
    cx: &mut Scope<'_, '_>,
    request: NetRequest,
    Extra { timeout, progress, blob }: Extra,
    done: Done,
    quota: Option<KeepaliveQuota>,
    keepalive: bool,
) -> Handle {
    let shared = Rc::new(Shared {
        active: Cell::new(true),
        done: RefCell::new(Some(done)),
        progress: RefCell::new(progress),
        cancel: RefCell::new(None),
        finished: RefCell::new(None),
        credentials: request.credentials,
        held: Cell::new(false),
        quota: RefCell::new(quota),
    });
    let sent = request.body.as_ref().map(|b| b.len() as u64);
    let s = shared.clone();
    let deliver: Done = Box::new(move |cx, result| finish(cx, &s, sent, result));
    if request.url.scheme() == "data" {
        // Fetch «scheme fetch» для `data:` — без сети.
        let url = request.url;
        let head = request.method.eq_ignore_ascii_case("HEAD");
        post_task(cx, TaskSource::Networking, move |cx| deliver(cx, data_response(url, head)));
    } else if request.url.scheme() == "blob" {
        // Fetch «scheme fetch» для `blob:` — хранилище blob URL, без сети. Записи `blob` от вызывающего
        // нет — она берётся сейчас: отзыв URL после начала запроса ему не мешает.
        let blob = blob.unwrap_or_else(|| capture(&crate::fetch::security_origin(cx), request.url.as_str()));
        post_task(cx, TaskSource::Networking, move |cx| deliver(cx, blob.fetch(&request)));
    } else {
        match FETCHER.with(|f| f.borrow().clone()) {
            Some(f) => {
                let cancel = if keepalive { f.start_keepalive(cx, request, deliver) } else { f.start(cx, request, deliver) };
                if shared.active.get() {
                    *shared.cancel.borrow_mut() = Some(cancel);
                } else {
                    cancel();
                }
            }
            None => post_task(cx, TaskSource::Networking, move |cx| deliver(cx, Err(Failure::Network("no network".into())))),
        }
    }
    if let Some(t) = timeout {
        let s = shared.clone();
        post_delayed_task(cx, TaskSource::Networking, t, move |cx| {
            if !s.stop() {
                return Ok(());
            }
            s.deliver(cx, Err(Failure::Timeout))
        });
    }
    Handle(shared)
}

/// Через сколько отказывает запрос, тело которого не прочиталось: в Chrome 157 отказ приходит из сетевого
/// процесса через 0,7–2 мс, позже `setTimeout(0)` и `MessageChannel`, и `abort()` из них его опережает.
pub const UNSENT_LATENCY: Duration = Duration::from_millis(1);

/// Запрос, тело которого сеть не отправит: отказ — задачей цикла, до неё вызов можно прервать.
fn start_failed(cx: &mut Scope<'_, '_>, request: &NetRequest, done: Done) -> Handle {
    let shared = Rc::new(Shared {
        active: Cell::new(true),
        done: RefCell::new(Some(done)),
        progress: RefCell::new(None),
        cancel: RefCell::new(None),
        finished: RefCell::new(None),
        credentials: request.credentials,
        held: Cell::new(false),
        quota: RefCell::new(None),
    });
    let s = shared.clone();
    post_delayed_task(cx, TaskSource::Networking, UNSENT_LATENCY, move |cx| {
        finish(cx, &s, None, Err(Failure::Network("request body cannot be sent".into())))
    });
    Handle(shared)
}

fn finish<'s>(
    cx: &mut Scope<'s, '_>,
    s: &Shared,
    sent: Option<u64>,
    result: Result<NetResponse, Failure>,
) -> Result<(), JsValue<'s>> {
    if !s.active.get() {
        return Ok(());
    }
    let result = result.map(|r| visible(r, s.credentials));
    let progress = s.progress.borrow_mut().take();
    if let (Ok(r), Some(mut p)) = (&result, progress) {
        let total = r.expected_length();
        let steps = sent.map(Progress::Sent).into_iter().chain([
            Progress::Headers(r),
            Progress::Received { loaded: r.body.len() as u64, total },
        ]);
        for step in steps {
            p(cx, step)?;
            if !s.active.get() {
                return Ok(());
            }
        }
    }
    s.active.set(false);
    s.quota.take();
    let cancel = s.cancel.borrow_mut().take();
    drop(cancel);
    s.deliver(cx, result)
}

/// Fetch «scheme fetch» для `data:` (`head` — метод `HEAD`: без тела).
fn data_response(url: url::Url, head: bool) -> Result<NetResponse, Failure> {
    match crate::data_url::process(url.as_str()) {
        Some((content_type, body)) => Ok(NetResponse {
            status: 200,
            status_text: "OK".into(),
            headers: vec![("Content-Type".into(), content_type)],
            body: if head { Vec::new() } else { body },
            decoded: false,
            url,
            redirected: false,
            tainting: Tainting::Basic,
        }),
        None => Err(Failure::Network("invalid data: URL".into())),
    }
}

/// Ответ, видимый странице: ORB и заголовки по tainting.
fn visible(r: NetResponse, credentials: RequestCredentials) -> NetResponse {
    let mut r = orb_empty(r);
    r.headers = exposed(r.headers, r.tainting, credentials);
    r
}

/// Синхронный запрос (синхронный `XMLHttpRequest`, Blink `kRequestSynchronously`): ответ —
/// возвратом, без задач цикла; заголовки и ORB — как у [`start`]. `data:` и `blob:` — без сети,
/// прочее — [`Fetcher::fetch_sync`]; без сетевой части — ошибка сети. `timeout` — срок
/// ([`Failure::Timeout`]).
pub fn fetch_sync(cx: &mut Scope<'_, '_>, request: NetRequest, timeout: Option<Duration>) -> Result<NetResponse, Failure> {
    let credentials = request.credentials;
    let result = match request.url.scheme() {
        "data" => {
            let head = request.method.eq_ignore_ascii_case("HEAD");
            data_response(request.url, head)
        }
        "blob" => {
            let origin = crate::fetch::security_origin(cx);
            capture(&origin, request.url.as_str()).fetch(&request)
        }
        _ => match FETCHER.with(|f| f.borrow().clone()) {
            Some(f) => f.fetch_sync(cx, request, timeout),
            None => Err(Failure::Network("no network".into())),
        },
    };
    result.map(|r| visible(r, credentials))
}

/// ORB (Chromium 157 `URLLoader::BlockResponseForOrb`) непрозрачного ответа: у запросов отсюда
/// (`fetch()`, XHR) назначение `empty`, поэтому заблокированный — не сетевая ошибка, а ответ
/// без тела (`BlockedResponseHandling::kEmptyResponse`); заголовки непрозрачного и так скрыты.
fn orb_empty(mut r: NetResponse) -> NetResponse {
    if r.tainting == Tainting::Opaque && !crate::orb::allows(r.status, &r.headers, &r.body) {
        r.body.clear();
    }
    r
}

fn header<'a>(h: &'a [(String, String)], name: &str) -> Option<&'a str> {
    h.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
}

/// Заголовки ответа, видимые странице.
fn exposed(headers: Vec<(String, String)>, tainting: Tainting, credentials: RequestCredentials) -> Vec<(String, String)> {
    const SAFE: &[&str] =
        &["cache-control", "content-language", "content-length", "content-type", "expires", "last-modified", "pragma"];
    let list: Vec<String> = headers
        .iter()
        .filter(|(n, _)| n.eq_ignore_ascii_case("access-control-expose-headers"))
        .flat_map(|(_, v)| v.split(',').map(|t| t.trim().to_ascii_lowercase()).collect::<Vec<_>>())
        .filter(|t| !t.is_empty())
        .collect();
    let any = credentials != RequestCredentials::Include && list.iter().any(|t| t == "*");
    headers
        .into_iter()
        .filter(|(n, _)| {
            let n = n.to_ascii_lowercase();
            if n == "set-cookie" || n == "set-cookie2" {
                return false;
            }
            match tainting {
                Tainting::Basic => true,
                Tainting::Cors => any || SAFE.contains(&n.as_str()) || list.contains(&n),
                Tainting::Opaque => false,
            }
        })
        .collect()
}

/// Ответ сети — данные для `build_response`: тип по tainting, `opaqueredirect` — ответ-редирект
/// при `redirect: "manual"`.
pub fn response_data(r: NetResponse, redirect: RequestRedirect) -> ResponseData {
    let kind = match r.tainting {
        _ if redirect == RequestRedirect::Manual && matches!(r.status, 301 | 302 | 303 | 307 | 308) => {
            ResponseType::Opaqueredirect
        }
        Tainting::Basic => ResponseType::Basic,
        Tainting::Cors => ResponseType::Cors,
        Tainting::Opaque => ResponseType::Opaque,
    };
    let null_body = matches!(r.status, 101 | 103 | 204 | 205 | 304);
    ResponseData {
        status: r.status,
        status_text: r.status_text,
        headers: r.headers,
        body: (!null_body).then_some(r.body),
        url: {
            // Fetch «response URL»: без фрагмента.
            let mut u = r.url;
            u.set_fragment(None);
            u.to_string()
        },
        redirected: r.redirected,
        kind,
    }
}

/// Fetch «fetch response handling»: при `integrity` ответ не basic/cors — сетевая ошибка,
/// иначе тело сверяют с метаданными.
fn integrity_ok(integrity: &str, tainting: Tainting, body: &[u8]) -> bool {
    integrity.is_empty() || matches!(tainting, Tainting::Basic | Tainting::Cors) && crate::integrity::matches(integrity, body)
}

/// Промис `fetch`, который исполнит задача цикла.
#[derive(Trace)]
struct Pending {
    promise: TracedPromise,
    /// Общее состояние ответа с непрочитанным телом (слабо: вызов не держит ответ живым).
    response: WeakMember<FetchBody>,
    /// Тело ответа, идущее из сети (поток не закрыт).
    source: WeakMember<BytesSource>,
}

/// Управление вызовом [`fetch`] (`AbortSignal` в `untra-dom`).
pub struct FetchController {
    handle: Handle,
    pending: Root<Pending>,
}

impl FetchController {
    /// Fetch «abort the fetch() call»: промис ещё ждёт — отклоняется `reason`, запрос
    /// отменяется; промис исполнен, а тело ещё идёт из сети или не прочитано — поток (чтение)
    /// тела переводится в ошибку `reason`, загрузка рвётся (Blink `FetchManager::Loader::Abort`).
    /// `true` — вызов прерван этим вызовом; `false` — вызов уже завершён (тело дочитано,
    /// отменено, ошибка сети) или прерван раньше.
    pub fn abort<'s>(&self, cx: &mut Scope<'s, '_>, reason: JsValue<'s>) -> bool {
        // Промис исполнен, тело ещё идёт (Blink `FetchManager::Loader::Abort`): поток тела —
        // в ошибку причиной, загрузка рвётся.
        if let Some(source) = self.pending.get(cx).source.get(cx) {
            self.pending.get(cx).source.set(cx, None);
            if crate::streams::body_fail(cx, source, reason) {
                if let Some(body) = self.pending.get(cx).response.get(cx) {
                    FetchBody::stream_aborted(body, cx, reason);
                }
                self.handle.0.stop();
                self.handle.0.notify_finished();
                return true;
            }
        }
        // Промис уже исполнен, но тело не прочитано: чтение отклонится причиной.
        if let Some(id) = self.pending.get(cx).response.get(cx).and_then(|body| FetchBody::abort(body, cx, reason)) {
            drop(forget(id));
            self.handle.0.notify_finished();
            return true;
        }
        if !self.handle.abort() {
            return false;
        }
        if let Some(p) = self.pending.get(cx).promise.get(cx) {
            let _ = p.reject(cx, reason);
        }
        true
    }

    /// Вызов завершён: промис исполнен или отклонён, запрос отменён.
    pub fn is_finished(&self) -> bool {
        !self.handle.is_active()
    }

    /// `f` — один раз, когда вызов завершится (после исполнения промиса); у завершённого
    /// ([`Self::is_finished`]) не придёт.
    pub fn on_finish(&self, f: impl FnOnce() + 'static) {
        *self.handle.0.finished.borrow_mut() = Some(Box::new(f));
    }
}

/// Отказ `fetch()` до сети: текст без имени метода (Blink `ResponseResolver::RejectBecauseFailed`).
pub(crate) fn network_error(cx: &mut Scope<'_, '_>) -> Error {
    let e = type_error(cx, "Failed to fetch");
    Error::value(cx, e)
}

/// Fetch «fetch(input, init)» по готовому `Request` (его создаёт `Window.fetch` тем же
/// конструктором): тело запроса забирается (используется), исход — промис: `Response`
/// или `TypeError: Failed to fetch`. Ошибка — тело уже использовано.
pub fn fetch<'s>(cx: &mut Scope<'s, '_>, request: Gc<'s, Request>) -> Fallible<(JsPromise<'s>, FetchController)> {
    let (data, blob, sendable) = Request::take_data(request, cx)?;
    let body_size = Request::body_size(request, cx);
    let promise = JsPromise::new(cx).ok_or(Error::Thrown)?;
    let pending = Gc::new(
        cx,
        Pending {
            promise: TracedPromise::empty(),
            response: WeakMember::empty(),
            source: WeakMember::empty(),
        },
    );
    pending.promise.set(cx, Some(promise));
    let pending = Root::new(pending);
    let referrer = match data.referrer.as_str() {
        "" => Referrer::None,
        "about:client" => Referrer::Client,
        u => net_url(u).map_or(Referrer::Client, Referrer::Url),
    };
    let redirect = data.redirect;
    let integrity = data.integrity;
    let Some(url) = net_url(&data.url) else {
        // Строку `untra_url` не принял `url` (например, хост `a%20b`): сеть такой URL не
        // запросит — ошибка сети.
        return Err(network_error(cx));
    };
    let keepalive = data.keepalive;
    let quota = match (keepalive, &data.body) {
        (true, Some(_)) => Some(KeepaliveQuota::reserve(body_size).ok_or_else(|| network_error(cx))?),
        _ => None,
    };
    let request = NetRequest {
        url,
        method: data.method,
        headers: data.headers,
        body: data.body,
        mode: data.mode,
        credentials: data.credentials,
        redirect,
        referrer,
        referrer_policy: data.referrer_policy,
        source: RequestSource::Fetch,
        use_cors_preflight: false,
        cache: data.cache,
        exempt_headers: Vec::new(),
    };
    let fetcher = FETCHER.with(|f| f.borrow().clone());
    // Тело кусками — от сети страницы (непрозрачный ответ — после разбора начала тела ORB);
    // без потока: `data:`/`blob:` (без сети) и SRI (проверка всего тела).
    let streaming = sendable && integrity.is_empty() && !matches!(request.url.scheme(), "data" | "blob");
    if let (Some(f), true) = (fetcher, streaming) {
        let handle = start_streaming(cx, &f, request, pending.get(cx), redirect, quota, keepalive);
        return Ok((promise, FetchController { handle, pending }));
    }
    let p = Root::new(pending.get(cx));
    let shared: Rc<RefCell<Weak<Shared>>> = Rc::new(RefCell::new(Weak::new()));
    let slot = shared.clone();
    let done: Done = Box::new(move |cx, result| {
        let Some(promise) = p.get(cx).promise.get(cx) else { return Ok(()) };
        let built = match result {
            // Fetch «fetch response handling»: SRI проверяют ответы basic и cors.
            Ok(r) if !integrity_ok(&integrity, r.tainting, &r.body) => {
                Err(Error::Type("Failed to fetch".into()))
            }
            Ok(r) => build_response(cx, response_data(r, redirect)),
            Err(_) => Err(Error::Type("Failed to fetch".into())),
        };
        let settled = match built {
            Ok(r) => {
                if let Some(sh) = slot.borrow().upgrade() {
                    hold_body(cx, &sh, p.get(cx), r);
                }
                let v = to_js(cx, r).into();
                promise.resolve(cx, v)
            }
            Err(e) => {
                let v = e.into_value(cx).unwrap_or_else(|| JsValue::undefined(cx));
                promise.reject(cx, v)
            }
        };
        // Промис исполнен: вызов его больше не держит (иначе он держит ответ, ответ — тело, тело — вызов).
        p.get(cx).promise.set(cx, None);
        settled
    });
    let handle = if sendable {
        start_with(cx, request, Extra { blob, ..Extra::default() }, done, quota, keepalive)
    } else {
        start_failed(cx, &request, done)
    };
    *shared.borrow_mut() = Rc::downgrade(&handle.0);
    Ok((promise, FetchController { handle, pending }))
}

/// `fetch()` с телом из сети кусками: промис исполняется по заголовкам, тело — байтовый поток
/// (Blink `BodyStreamBuffer` над `DataPipeBytesConsumer`). Вызов завершён, когда поток закрыт
/// (тело дочитано), в ошибке или отменён.
fn start_streaming<'s>(
    cx: &mut Scope<'s, '_>,
    fetcher: &Rc<dyn Fetcher>,
    request: NetRequest,
    pending: Gc<'s, Pending>,
    redirect: RequestRedirect,
    quota: Option<KeepaliveQuota>,
    keepalive: bool,
) -> Handle {
    let shared = Rc::new(Shared {
        active: Cell::new(true),
        done: RefCell::new(None),
        progress: RefCell::new(None),
        cancel: RefCell::new(None),
        finished: RefCell::new(None),
        credentials: request.credentials,
        held: Cell::new(false),
        quota: RefCell::new(quota),
    });
    // Вызов держат сеть (заголовки, затем тело) и контроллер: без сигнала контроллер
    // брошен сразу, а тело ещё можно отменить (`cancel()`).
    let sh = shared.clone();
    let p = Root::new(pending);
    let head: Head = Box::new(move |cx, result, drain| {
        // ORB непрозрачного ответа (Chromium 157 `URLLoader`): сначала по заголовкам
        // (`OpaqueResponseBlockingAnalyzer::Init`), при `kSniffMore` — когда разобраны первые
        // `net::kMaxBytesToSniff` байт тела или тело кончилось.
        let orb = match &result {
            Ok(r) if r.tainting == Tainting::Opaque && sh.active.get() => Some(crate::orb::by_headers(r.status, &r.headers)),
            _ => None,
        };
        match (result, orb) {
            (Ok(r), Some(None)) => {
                let mut sniff = orb_sniff(r, drain, sh, p, redirect);
                // Начало тела могло прийти с заголовками целиком: решение — сразу.
                sniff(cx, BodyEvent::Data(Vec::new()))?;
                Ok(Some(sniff))
            }
            (result, orb) => respond(cx, result, drain, &sh, &p, redirect, orb == Some(Some(false))),
        }
    });
    let cancel = if keepalive { fetcher.start_streaming_keepalive(cx, request, head) } else { fetcher.start_streaming(cx, request, head) };
    if shared.active.get() {
        *shared.cancel.borrow_mut() = Some(cancel);
    } else {
        cancel();
    }
    Handle(shared)
}

/// Сколько байт тела непрозрачного ответа разбирает ORB (Chromium `net::kMaxBytesToSniff`).
const ORB_SNIFF_BYTES: usize = 1024;

/// ORB непрозрачного ответа из сети, когда заголовков мало (`kSniffMore`; Chromium 157
/// `URLLoader`: ответ задерживается до `OpaqueResponseBlockingAnalyzer::Sniff` первых [`ORB_SNIFF_BYTES`] байт или
/// `HandleEndOfSniffableResponseBody`): копит начало тела, затем отдаёт ответ. Заблокированный —
/// ответ без тела, загрузка рвётся (`BlockedResponseHandling::kEmptyResponse`, назначение `empty`).
fn orb_sniff(r: NetResponse, drain: Drain, sh: Rc<Shared>, p: Root<Pending>, redirect: RequestRedirect) -> OnBody {
    let mut waiting = Some((r, drain));
    let mut body: Option<OnBody> = None;
    Box::new(move |cx, event| {
        if let Some(on_body) = &mut body {
            return on_body(cx, event);
        }
        let Some((mut r, drain)) = waiting.take() else { return Ok(()) };
        let end = match event {
            BodyEvent::Data(bytes) => {
                r.body.extend_from_slice(&bytes);
                if r.body.len() < ORB_SNIFF_BYTES {
                    waiting = Some((r, drain));
                    return Ok(());
                }
                false
            }
            BodyEvent::End => true,
            // Сеть сорвалась до решения ORB: ответа не было — ошибка сети.
            BodyEvent::Failed(f) => return respond(cx, Err(f), drain, &sh, &p, redirect, false).map(drop),
        };
        let blocked = !crate::orb::allows(r.status, &r.headers, &r.body);
        body = respond(cx, Ok(r), drain, &sh, &p, redirect, blocked)?;
        match (&mut body, end) {
            (Some(on_body), true) => on_body(cx, BodyEvent::End),
            _ => Ok(()),
        }
    })
}

/// Исход вызова [`start_streaming`] по заголовкам: промис исполняется ответом, тело — поток из
/// сети (у непрозрачного — внутренний, странице не видный: Fetch «opaque filtered response»), или
/// отклоняется. `None` — тело не нужно (вызов брошен, перенаправление не пройдено; `no_body` — ORB
/// заблокировал ответ): загрузка рвётся. Ответ без тела по статусу загрузку не рвёт: она доходит до своего конца, как в Blink
/// (`FetchManager::Loader::DidFinishLoading`).
fn respond<'s>(
    cx: &mut Scope<'s, '_>,
    result: Result<NetResponse, Failure>,
    drain: Drain,
    sh: &Rc<Shared>,
    p: &Root<Pending>,
    redirect: RequestRedirect,
    no_body: bool,
) -> Result<Option<OnBody>, JsValue<'s>> {
    if !sh.active.get() {
        return Ok(None);
    }
    let Some(promise) = p.get(cx).promise.get(cx) else {
        return Ok(None);
    };
    p.get(cx).promise.set(cx, None);
    let mut internal = None;
    let (mut arrived, mut stopped) = (0, no_body);
    let built = match result {
        Ok(mut r) => {
            arrived = r.body.len();
            r.headers = exposed(r.headers, r.tainting, sh.credentials);
            let mut data = response_data(r, redirect);
            // Blink `FetchManager::Loader::DidReceiveResponse`: ответ с непройденным перенаправлением
            // завершает загрузчик (`Dispose`).
            stopped |= data.kind == ResponseType::Opaqueredirect;
            if data.kind == ResponseType::Opaque {
                internal = data.body.take().filter(|_| !no_body);
            }
            build_response(cx, data)
        }
        Err(_) => Err(Error::Type("Failed to fetch".into())),
    };
    let resp = match built {
        Ok(r) => r,
        Err(e) => {
            drain.tell(Taken::Unneeded);
            sh.stop();
            sh.notify_finished();
            let v = e.into_value(cx).unwrap_or_else(|| JsValue::undefined(cx));
            promise.reject(cx, v)?;
            return Ok(None);
        }
    };
    let opaque = internal.is_some();
    let network = match internal {
        Some(bytes) => Some(Arc::from(bytes)),
        None => Response::take_network_body(resp, cx),
    };
    let on_body = match network {
        Some(bytes) => {
            let id = BODY_IDS.fetch_add(1, Ordering::Relaxed);
            UNREAD.with(|u| {
                let mut u = u.borrow_mut();
                u.retain(|_, w| w.strong_count() > 0);
                u.insert(id, Rc::downgrade(sh));
            });
            sh.held.set(true);
            // Поток собран непрочитанным (сеть его уже не держит): загрузка рвётся, вызов
            // завершён (Blink: `BodyStreamBuffer` собран — канал данных закрыт).
            let link = body_link(cx, id, body_cancelled);
            let (stream, source) = crate::streams::stream_from_network(cx, bytes, link, drain);
            if opaque {
                Response::set_internal_stream(resp, cx, stream);
            } else {
                Response::set_network_stream(resp, cx, stream);
                let body = Gc::new(cx, FetchBody { reason: TracedRef::empty(), link: None });
                Response::set_fetch(resp, cx, body);
                p.get(cx).response.set(cx, Some(body));
            }
            p.get(cx).source.set(cx, Some(source));
            let target = Gc::new(cx, BodyTarget { source: WeakMember::empty() });
            target.source.set(cx, Some(source));
            Some(body_sink(Root::new(target), sh.clone()))
        }
        None if stopped => {
            drain.tell(Taken::Unneeded);
            sh.stop();
            sh.notify_finished();
            None
        }
        None => {
            drain.bytes(arrived);
            Some(unread_sink(drain, sh.clone()))
        }
    };
    let v = to_js(cx, resp).into();
    promise.resolve(cx, v)?;
    Ok(on_body)
}

/// Поток тела, в который сеть дописывает куски, — слабо: брошенный непрочитанным собирается,
/// хотя сеть ещё шлёт (бесконечный ответ), а сборка рвёт загрузку ([`BodyLink`] ->
/// [`body_cancelled`]; Blink: собранный `BodyStreamBuffer` закрывает канал данных).
#[derive(Trace)]
struct BodyTarget {
    source: WeakMember<BytesSource>,
}

/// Ответ без тела: пришедшее не нужно, вызов завершается с концом сети.
fn unread_sink(drain: Drain, sh: Rc<Shared>) -> OnBody {
    Box::new(move |_, event| {
        match event {
            BodyEvent::Data(bytes) => drain.bytes(bytes.len()),
            BodyEvent::End | BodyEvent::Failed(_) => {
                sh.network_ended();
                sh.notify_finished();
            }
        }
        Ok(())
    })
}

/// Приём кусков тела в поток ответа.
fn body_sink(target: Root<BodyTarget>, sh: Rc<Shared>) -> OnBody {
    Box::new(move |cx, event| {
        let src = target.get(cx).source.get(cx);
        match event {
            BodyEvent::Data(bytes) => {
                if let Some(src) = src {
                    crate::streams::body_push(cx, src, bytes);
                }
            }
            BodyEvent::End => {
                // Сеть закончила; вызов завершится закрытием потока (тело дочитано).
                sh.network_ended();
                if let Some(src) = src {
                    crate::streams::body_finish(cx, src);
                }
            }
            BodyEvent::Failed(_) => {
                if let Some(src) = src {
                    // Blink `BodyStreamBuffer::GetError`: `TypeError: network error`.
                    let e = Error::Type("network error".into())
                        .into_value(cx)
                        .unwrap_or_else(|| JsValue::undefined(cx));
                    crate::streams::body_fail(cx, src, e);
                }
                sh.stop();
                sh.notify_finished();
            }
        }
        Ok(())
    })
}

/// Поток тела сорван (сигнал, ошибка сети): запись вызова снимается.
pub(crate) fn body_dropped(id: u64) {
    drop(forget(id));
}

/// Поток тела отменён страницей (`cancel()`): загрузка рвётся, вызов завершён.
pub(crate) fn body_cancelled(id: u64) {
    if let Some(sh) = forget(id).and_then(|w| w.upgrade()) {
        sh.stop();
        sh.notify_finished();
    }
}

/// URL для сети: `Request` хранит строку, канонизированную `untra_url`; тип `url::Url` —
/// граница с `untra-page`/`untra-dom` до их перевода на `untra_url` (ADR 038, задачи 2–4).
fn net_url(s: &str) -> Option<url::Url> {
    url::Url::parse(s).ok()
}

/// Базовый URL документа (`XMLHttpRequest.open` разбирает URL по нему).
pub fn document_base_url(cx: &mut Scope<'_, '_>) -> Option<url::Url> {
    base_url(cx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn keepalive_quota_per_document() {
        struct F;
        impl Fetcher for F {
            fn start(&self, _: &mut Scope<'_, '_>, _: NetRequest, _: Done) -> Cancel {
                unreachable!()
            }
        }
        set_fetcher(Rc::new(F));
        let a = KeepaliveQuota::reserve(65536).unwrap();
        set_fetcher(Rc::new(F));
        let _b = KeepaliveQuota::reserve(65536).unwrap();
        drop(a);
        assert!(KeepaliveQuota::reserve(65537).is_none());
    }

    #[test]
    fn keepalive_quota_rolls() {
        let a = KeepaliveQuota::reserve(65535).unwrap();
        assert!(KeepaliveQuota::reserve(2).is_none());
        let b = KeepaliveQuota::reserve(1).unwrap();
        drop(a);
        assert!(KeepaliveQuota::reserve(65536).is_none());
        drop(b);
        assert!(KeepaliveQuota::reserve(65537).is_none());
        let _c = KeepaliveQuota::reserve(65536).unwrap();
    }

    fn shared(finished: Rc<Cell<u32>>) -> Rc<Shared> {
        Rc::new(Shared {
            active: Cell::new(true),
            done: RefCell::new(None),
            progress: RefCell::new(None),
            cancel: RefCell::new(None),
            finished: RefCell::new(Some(Box::new(move || finished.set(finished.get() + 1)))),
            credentials: RequestCredentials::SameOrigin,
            held: Cell::new(true),
            quota: RefCell::new(None),
        })
    }

    fn link(id: u64, sh: &Rc<Shared>, abandoned: &Arc<Mutex<Vec<u64>>>) -> Arc<BodyLink> {
        UNREAD.with(|u| u.borrow_mut().insert(id, Rc::downgrade(sh)));
        let log = abandoned.clone();
        Arc::new(BodyLink {
            id,
            done: AtomicBool::new(false),
            abandon: Box::new(move |id| log.lock().unwrap().push(id)),
        })
    }

    #[test]
    fn clone_shares_completion() {
        let n = Rc::new(Cell::new(0));
        let sh = shared(n.clone());
        let lost = Arc::new(Mutex::new(Vec::new()));
        let a = link(9001, &sh, &lost);
        let b = a.clone();
        // Первое чтение — оригинала или клона — завершает вызов, второе — нет.
        let id = b.finish().expect("первое завершение");
        body_consumed(id);
        assert!(a.finish().is_none());
        assert_eq!(n.get(), 1);
        drop((a, b));
        assert!(lost.lock().unwrap().is_empty());
    }

    #[test]
    fn abandoned_body_finishes_call_from_loop_task() {
        let n = Rc::new(Cell::new(0));
        let sh = shared(n.clone());
        let lost = Arc::new(Mutex::new(Vec::new()));
        let a = link(9002, &sh, &lost);
        let b = a.clone();
        drop(a);
        assert!(lost.lock().unwrap().is_empty());
        drop(b);
        // Финализатор лишь ставит номер в очередь; вызов завершён не был.
        assert_eq!(*lost.lock().unwrap(), vec![9002]);
        assert_eq!(n.get(), 0);
        // Задача цикла разбирает очередь и завершает вызов один раз.
        body_consumed(9002);
        body_consumed(9002);
        assert_eq!(n.get(), 1);
        assert!(!UNREAD.with(|u| u.borrow().contains_key(&9002)));
        assert_eq!(Rc::strong_count(&sh), 1);
    }

    #[test]
    fn integrity_needs_basic_or_cors() {
        let ok = "sha256-47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=";
        assert!(integrity_ok("", Tainting::Opaque, b"x"));
        assert!(integrity_ok(ok, Tainting::Basic, b""));
        assert!(integrity_ok(ok, Tainting::Cors, b""));
        assert!(!integrity_ok(ok, Tainting::Opaque, b""));
        assert!(!integrity_ok(ok, Tainting::Basic, b"x"));
        // Метаданные без допустимых записей, но ответ opaque — всё равно сетевая ошибка.
        assert!(!integrity_ok("junk", Tainting::Opaque, b""));
    }

    #[test]
    fn orb_empty_only_blocked_opaque() {
        let r = |tainting, ct: &str, body: &[u8]| NetResponse {
            status: 200,
            status_text: "OK".into(),
            headers: h(&[("Content-Type", ct)]),
            body: body.to_vec(),
            decoded: false,
            url: url::Url::parse("http://b.test/x").unwrap(),
            redirected: false,
            tainting,
        };
        let json = b"{\"a\": 1}";
        assert!(orb_empty(r(Tainting::Opaque, "application/json", json)).body.is_empty());
        assert!(orb_empty(r(Tainting::Opaque, "application/pdf", b"%PDF")).body.is_empty());
        // Пропущенный ORB и не непрозрачные ответы — как есть.
        assert_eq!(orb_empty(r(Tainting::Opaque, "text/javascript", b"f()")).body, b"f()");
        assert_eq!(orb_empty(r(Tainting::Opaque, "image/png", b"\x89PNG\r\n\x1a\n")).body, b"\x89PNG\r\n\x1a\n");
        assert_eq!(orb_empty(r(Tainting::Cors, "application/json", json)).body, json);
        assert_eq!(orb_empty(r(Tainting::Basic, "application/pdf", b"%PDF")).body, b"%PDF");
        // Статус и URL блок не меняет (их у непрозрачного и так не видно).
        let blocked = orb_empty(r(Tainting::Opaque, "text/html", b"<html>"));
        assert_eq!((blocked.status, blocked.tainting), (200, Tainting::Opaque));
    }

    fn h(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect()
    }

    #[test]
    fn exposed_by_tainting() {
        let all = h(&[
            ("Content-Type", "a/b"),
            ("X-A", "1"),
            ("X-B", "2"),
            ("Set-Cookie", "c=1"),
            ("Access-Control-Expose-Headers", "x-a, *"),
        ]);
        let names = |v: Vec<(String, String)>| v.into_iter().map(|(n, _)| n).collect::<Vec<_>>().join(",");
        assert_eq!(
            names(exposed(all.clone(), Tainting::Basic, RequestCredentials::Include)),
            "Content-Type,X-A,X-B,Access-Control-Expose-Headers"
        );
        assert_eq!(names(exposed(all.clone(), Tainting::Cors, RequestCredentials::Include)), "Content-Type,X-A");
        assert_eq!(
            names(exposed(all.clone(), Tainting::Cors, RequestCredentials::SameOrigin)),
            "Content-Type,X-A,X-B,Access-Control-Expose-Headers"
        );
        assert_eq!(names(exposed(all, Tainting::Opaque, RequestCredentials::Omit)), "");
    }

    #[test]
    fn response_kind() {
        let r = |status, tainting| NetResponse {
            status,
            status_text: String::new(),
            headers: Vec::new(),
            body: b"x".to_vec(),
            decoded: false,
            url: url::Url::parse("http://a.test/").unwrap(),
            redirected: false,
            tainting,
        };
        let k = |status, t, m| response_data(r(status, t), m).kind;
        assert_eq!(k(200, Tainting::Basic, RequestRedirect::Follow), ResponseType::Basic);
        assert_eq!(k(200, Tainting::Cors, RequestRedirect::Manual), ResponseType::Cors);
        assert_eq!(k(302, Tainting::Basic, RequestRedirect::Manual), ResponseType::Opaqueredirect);
        assert_eq!(k(302, Tainting::Opaque, RequestRedirect::Follow), ResponseType::Opaque);
        assert_eq!(response_data(r(204, Tainting::Basic), RequestRedirect::Follow).body, None);
        assert_eq!(response_data(r(200, Tainting::Basic), RequestRedirect::Follow).body.as_deref(), Some(&b"x"[..]));
    }
}
