//! Сетевая часть `fetch()`/`XMLHttpRequest` (`untra_web::Fetcher`, ADR 033) поверх
//! загрузчика страницы: запрос без назначения, ответ — задачей `Networking`.

use crate::loader::{
    BodyFate, BodyTotals, CacheMode, Cancel, CredentialsMode, Destination, Flow, LoadResult, RedirectMode, Reply, Request, RequestMode, RequestSource, ResourceLoader,
    Response, ReferrerPolicy, StreamMsg, StreamTx, Tainting, referrer_by,
};
use crate::navtiming::Load;
use crate::netlog_origin;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_bindings::{RequestCredentials, RequestRedirect};
use untra_js::Scope;
use untra_js::event_loop::{self, TaskSource};
use untra_web::{BodyEvent, Done, Failure, Head, NetRequest, NetResponse, OnBody, Referrer};
use url::Url;

pub(crate) struct LoaderFetcher {
    pub(crate) loader: Option<Arc<dyn ResourceLoader>>,
    /// URL воркера: реферер `about:client` и инициатор; у окна — от его документа
    /// ([`Self::client`], [`Self::origin`]).
    pub(crate) document: Url,
    /// Политика реферера воркера (у окна — документа текущего контекста, [`Self::policy`]).
    pub(crate) policy: Option<ReferrerPolicy>,
    /// Синхронные запросы потока: у воркера их рвёт завершение.
    pub(crate) loads: SyncLoads,
}

impl LoaderFetcher {
    /// Политика реферера контекста исполнения в момент запроса.
    fn policy(&self, cx: &mut Scope<'_, '_>) -> ReferrerPolicy {
        let window = untra_js::current_global(cx).and_then(|g| g.downcast::<untra_dom::Window>());
        window.map_or(self.policy, crate::resources::document_policy).unwrap_or_default()
    }

    /// Происхождение контекста исполнения — инициатор запроса: у окна — его документа (кадр,
    /// `sandbox`), у воркера — его URL.
    fn origin(&self, cx: &mut Scope<'_, '_>) -> String {
        let window = untra_js::current_global(cx).and_then(|g| g.downcast::<untra_dom::Window>());
        window.map_or_else(|| self.document.origin().ascii_serialization(), |w| w.origin_text(cx))
    }

    /// Источник реферера `about:client` (Blink `ExecutionContext::OutgoingReferrerUrl`): у окна —
    /// его документа ([`untra_dom::Window::outgoing_referrer`]), у воркера — его URL.
    fn client(&self, cx: &mut Scope<'_, '_>) -> Option<Url> {
        match untra_js::current_global(cx).and_then(|g| g.downcast::<untra_dom::Window>()) {
            Some(w) => untra_dom::Window::outgoing_referrer(w, cx),
            None => Some(self.document.clone()),
        }
    }
}

impl untra_web::Fetcher for LoaderFetcher {
    fn start(&self, cx: &mut Scope<'_, '_>, r: NetRequest, done: Done) -> untra_web::Cancel {
        self.start_with(cx, r, done, false)
    }

    fn start_streaming(&self, cx: &mut Scope<'_, '_>, r: NetRequest, head: Head) -> untra_web::Cancel {
        self.stream_with(cx, r, head, false)
    }

    fn start_keepalive(&self, cx: &mut Scope<'_, '_>, r: NetRequest, done: Done) -> untra_web::Cancel {
        let detach = from_document(cx);
        self.start_with(cx, r, done, detach)
    }

    fn start_streaming_keepalive(&self, cx: &mut Scope<'_, '_>, r: NetRequest, head: Head) -> untra_web::Cancel {
        let detach = from_document(cx);
        self.stream_with(cx, r, head, detach)
    }

    fn fetch_sync(&self, cx: &mut Scope<'_, '_>, r: NetRequest, timeout: Option<Duration>) -> Result<NetResponse, Failure> {
        self.load_sync(cx, r, timeout)
    }
}

impl LoaderFetcher {
    /// Синхронный XHR (Blink `kRequestSynchronously`): поток ждёт исход загрузчика, цикл стоит —
    /// ни задач, ни таймеров. Без `timeout` ожидание ограничено сроком навигации (ошибка сети);
    /// по `timeout` загрузка отменяется — [`Failure::Timeout`]. CSP `connect-src` — до отправки,
    /// редиректы — как у [`Self::start_with`].
    fn load_sync(&self, cx: &mut Scope<'_, '_>, r: NetRequest, timeout: Option<Duration>) -> Result<NetResponse, Failure> {
        let csp = untra_dom::current_csp(cx);
        let allowed = connect_allowed(cx, &csp, &r);
        let source = r.source;
        let mut request = to_request(r, self.client(cx), self.origin(cx), self.policy(cx));
        request.client_hints = crate::resources::current_hints(cx, &request);
        request.synchronous = true;
        let load = load(cx, &request, source, allowed);
        let Some(loader) = self.loader.as_ref().filter(|_| allowed) else {
            load.finish(cx, None);
            return convert(None);
        };
        let cancel = self.loads.begin();
        let (reply, rx) = Reply::channel();
        loader.start(request, netlog_origin::mark(cx, None, "script", None, reply.with_cancel(cancel.clone())));
        let result = match rx.recv_timeout(timeout.unwrap_or(crate::NAVIGATION_TIMEOUT)) {
            Ok(result) => Some(result),
            Err(_) => {
                cancel.cancel();
                load.finish(cx, None);
                if timeout.is_some() {
                    return Err(Failure::Timeout);
                }
                None
            }
        };
        let (result, denied) = check_redirects(cx, &csp, result);
        load.finish_with(cx, received(&result));
        convert_checked(result, denied)
    }
}

/// `initiatorType` запроса (Blink `fetch_initiator_type_names`; у `EventSource` имени нет).
fn initiator(source: untra_web::RequestSource) -> &'static str {
    match source {
        untra_web::RequestSource::Fetch => "fetch",
        untra_web::RequestSource::Xhr => "xmlhttprequest",
        untra_web::RequestSource::Beacon => "beacon",
        untra_web::RequestSource::EventSource => "other",
    }
}

/// Загрузка `request` текущего глобального объекта для записи `resource`. Запрет CSP до отправки
/// (`allowed == false`) — запись сразу; у `fetch()` и `sendBeacon` проверка идёт до загрузчика
/// ресурсов (Blink `FetchLoaderBase::Start`), записи нет (замер Chrome 157).
fn load(cx: &mut Scope<'_, '_>, request: &Request, source: untra_web::RequestSource, allowed: bool) -> Load {
    if !allowed && matches!(source, untra_web::RequestSource::Fetch | untra_web::RequestSource::Beacon) {
        return Load::none();
    }
    let window = untra_js::current_global(cx).and_then(|g| g.downcast::<untra_dom::Window>());
    let load = Load::new(cx, window, request, initiator(source), false);
    if !allowed {
        load.finish(cx, None);
    }
    load
}

/// Ответ исхода, если он есть.
fn received(result: &Option<LoadResult>) -> Option<&Response> {
    result.as_ref().and_then(|r| r.as_ref().ok())
}

/// keepalive переживает свой контекст только у документа: браузерная фабрика
/// `KeepAliveURLLoaderService::BindFactory` есть лишь у кадра (`RenderFrameHostImpl`), у воркера
/// её нет (crbug.com/1356128) — его keepalive-загрузка обрывается с воркером, как обычная.
fn from_document(cx: &mut Scope<'_, '_>) -> bool {
    untra_js::current_global(cx).and_then(|g| g.downcast::<untra_dom::Window>()).is_some()
}

impl LoaderFetcher {
    /// Ответ целиком. Ожидание брошено циклом (страница закрыта, контекст снят) — загрузка
    /// отменяется, кроме keepalive (Blink `FetchManager::Loader::Dispose`: `Detach()`): та идёт
    /// до конца, исход выбрасывается.
    fn start_with(&self, cx: &mut Scope<'_, '_>, r: NetRequest, done: Done, keepalive: bool) -> untra_web::Cancel {
        let cancel = Cancel::default();
        let abandon = (!keepalive).then(|| CancelOnDrop(cancel.clone()));
        let csp = untra_dom::current_csp(cx);
        let allowed = connect_allowed(cx, &csp, &r);
        let source = r.source;
        let mut request = to_request(r, self.client(cx), self.origin(cx), self.policy(cx));
        request.client_hints = crate::resources::current_hints(cx, &request);
        let load = load(cx, &request, source, allowed);
        let cancelled = cancel.clone();
        let remote = event_loop::remote(cx, TaskSource::Networking, move |cx, result: Option<LoadResult>| {
            let _abandon = abandon;
            let (result, denied) = check_redirects(cx, &csp, result);
            load.finish_with(cx, received(&result).filter(|_| !cancelled.is_cancelled()));
            done(cx, convert_checked(result, denied))
        });
        let Some(loader) = self.loader.as_ref().filter(|_| allowed) else {
            // Без загрузчика или запрет CSP — ошибка сети (ручка отброшена без ответа).
            drop(remote);
            return Box::new(|| {});
        };
        let reply = Reply::to_loop(remote).with_cancel(cancel.clone()).with_keepalive(keepalive);
        loader.start(request, netlog_origin::mark(cx, None, "script", None, reply));
        Box::new(move || cancel.cancel())
    }

    /// Ответ кусками. Обработчик брошен циклом (страница закрыта, контекст снят) — загрузка
    /// отменяется; у keepalive — только если ответ уже пришёл, а до ответа она идёт дальше
    /// без доставки ([`KeepaliveAbandon`]).
    fn stream_with(&self, cx: &mut Scope<'_, '_>, r: NetRequest, head: Head, keepalive: bool) -> untra_web::Cancel {
        let source = r.source;
        let csp = untra_dom::current_csp(cx);
        let allowed = connect_allowed(cx, &csp, &r);
        let mut request = to_request(r, self.client(cx), self.origin(cx), self.policy(cx));
        request.client_hints = crate::resources::current_hints(cx, &request);
        let load = load(cx, &request, source, allowed);
        // Цикл не простаивает, пока ответ не кончился и страница его не бросила; брошенный
        // недочитанным — запись без статуса ответа.
        let record = load.clone();
        let hold = event_loop::remote(cx, TaskSource::Networking, move |cx, _: Option<()>| {
            record.abandon(cx);
            Ok(())
        });
        let stop = StreamCancel(Cancel::default(), Flow::new(hold));
        let mut s = KeepaliveAbandon { stop: stop.clone(), keepalive, headed: false };
        let mut state = Stage::Head(head);
        let mut removed = in_child_frame(cx).then(|| FrameRemoved(stop.1.clone()));
        let redirects = csp.clone();
        let tx = event_loop::channel(cx, TaskSource::Networking, move |cx, m: StreamMsg| {
            // Отменённый запрос страница не читает (поток тела уже в ошибке, отменён или собран).
            let s = &mut s;
            if s.stop.0.is_cancelled() {
                state = Stage::Done;
                return Ok(());
            }
            s.headed = true;
            let s = &s.stop;
            match (std::mem::replace(&mut state, Stage::Done), m) {
                (Stage::Head(head), StreamMsg::Head(result)) => {
                    let (result, denied) = check_redirects(cx, &redirects, Some(result));
                    let result = match result.expect("исход передан в проверку") {
                        Ok(r) => {
                            load.head(cx, &r);
                            load.data(r.body.len());
                            s.1.delivering(r.body.len());
                            Ok(r)
                        }
                        Err(e) => {
                            load.finish(cx, None);
                            Err(e)
                        }
                    };
                    let flow = s.1.clone();
                    let result = convert_checked(Some(result), denied || !allowed);
                    match head(cx, result, drain(flow))? {
                        Some(on_body) => state = Stage::Body(on_body),
                        // Тело не нужно — загрузка бросается.
                        None => {
                            if source == untra_web::RequestSource::EventSource {
                                load.abandon(cx);
                            } else {
                                load.end(cx, BodyTotals::default());
                            }
                            s.cancel();
                        }
                    }
                }
                (Stage::Body(mut on_body), StreamMsg::Data(bytes)) => {
                    load.data(bytes.len());
                    s.1.delivering(bytes.len());
                    let r = on_body(cx, BodyEvent::Data(bytes));
                    state = Stage::Body(on_body);
                    r?;
                }
                (Stage::Body(mut on_body), StreamMsg::End(totals)) => {
                    if s.1.waits() {
                        let load = load.network_end(cx);
                        let removed = removed.take();
                        s.1.await_read(event_loop::channel(cx, TaskSource::Networking, move |cx, fate| {
                            let _held = &removed;
                            match fate {
                                BodyFate::Read | BodyFate::Cancelled => load.end(cx, totals),
                                BodyFate::Aborted => load.aborted(cx, totals),
                            }
                            Ok(())
                        }));
                    } else {
                        load.end(cx, totals);
                    }
                    s.1.end_seen();
                    on_body(cx, BodyEvent::End)?;
                }
                (Stage::Body(mut on_body), StreamMsg::Failed(e, totals)) => {
                    load.broken(cx, totals);
                    s.1.end_seen();
                    on_body(cx, BodyEvent::Failed(failure(e.0)))?;
                }
                _ => {}
            }
            Ok(())
        });
        let tx = StreamTx::new(tx, stop.1.clone()).read_by_page(source == untra_web::RequestSource::Fetch);
        let Some(loader) = self.loader.as_ref().filter(|_| allowed) else {
            // Без загрузчика или запрет CSP — ошибка сети (передатчик брошен без ответа).
            drop(tx);
            return Box::new(|| {});
        };
        let reply = Reply::to_stream(tx).with_cancel(stop.0.clone()).with_keepalive(keepalive);
        let reply = netlog_origin::mark(cx, None, "script", None, reply).with_events(source == untra_web::RequestSource::EventSource);
        loader.start(request, reply);
        Box::new(move || stop.abort())
    }
}

/// Отмена потокового ответа страницей: флаг загрузчику и отпуск цикла — ответ больше не читается,
/// даже если загрузчик держит [`crate::BodySink`] (бесконечный ответ, брошенное тело).
#[derive(Clone)]
pub(crate) struct StreamCancel(pub(crate) Cancel, pub(crate) Arc<Flow>);

impl StreamCancel {
    pub(crate) fn cancel(&self) {
        self.0.cancel();
        self.1.release();
    }

    /// Отмена самой страницей (сигнал, `cancel()` потока), а не сбросом обработчика: тот бросают и
    /// после конца ответа, когда тело ещё читают.
    fn abort(&self) {
        self.1.abandon(BodyFate::Aborted);
        self.cancel();
    }
}

/// Окно дочернего кадра.
fn in_child_frame(cx: &mut Scope<'_, '_>) -> bool {
    let Some((_, frames)) = crate::console::page() else { return false };
    let window = untra_js::current_global(cx).and_then(|g| g.downcast::<untra_dom::Window>());
    window.is_some_and(|w| frames.frame_of(cx, w) != crate::FrameId::MAIN)
}

/// Обработчик в окне дочернего кадра: брошен с кадром — ответ отменён, ждавший чтения исход — отказ
/// (Chrome 157: `loadingFailed`, `net::ERR_ABORTED`, `canceled`). Ждущий исход держит этот обработчик, а
/// он — поток: кольцо рвёт [`Flow`], отпуская исход при любом его конце и при сборке тела.
struct FrameRemoved(Arc<Flow>);

impl Drop for FrameRemoved {
    fn drop(&mut self) {
        self.0.abandon(BodyFate::Cancelled);
    }
}

/// Канал тела для потока страницы. Замыкание живёт, пока жив поток: сброс — он собран.
fn drain(flow: Arc<Flow>) -> untra_web::Drain {
    struct Reader(Arc<Flow>);
    impl Drop for Reader {
        fn drop(&mut self) {
            self.0.collected();
        }
    }
    let no_store = flow.read_by_page();
    let reader = Reader(flow);
    untra_web::Drain::new(no_store, move |taken| match taken {
        untra_web::Taken::Bytes(n) => reader.0.drain(n),
        untra_web::Taken::Cancelled => reader.0.abandon(BodyFate::Cancelled),
        untra_web::Taken::Aborted => reader.0.abandon(BodyFate::Aborted),
        untra_web::Taken::Unneeded => reader.0.unwanted(),
        untra_web::Taken::Event { event, id, data } => reader.0.event(event, id, data),
    })
}

/// Отмена потокового ответа, когда цикл бросил его обработчик: ответ больше некому читать.
pub(crate) struct StreamAbandon(pub(crate) StreamCancel);

impl Drop for StreamAbandon {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// Брошенный циклом обработчик потокового ответа `fetch()`. Обычный запрос отменяется
/// ([`StreamAbandon`]). Keepalive (Chrome 157 `kKeepAliveInBrowserMigration`: загрузку держит
/// браузер, `KeepAliveURLLoader::ForwardingClient::OnDisconnected`) отменяется, только если
/// ответ уже дошёл до страницы; до ответа загрузка идёт дальше (редиректы, запрос на сервер),
/// а ответ некому читать: поток отпущен — цикл не держится, загрузчик не ждёт места.
struct KeepaliveAbandon {
    stop: StreamCancel,
    keepalive: bool,
    /// Странице уже пришло сообщение ответа (заголовки или ошибка).
    headed: bool,
}

impl Drop for KeepaliveAbandon {
    fn drop(&mut self) {
        self.stop.1.deserted();
        if self.keepalive && !self.headed {
            self.stop.1.release();
        } else {
            self.stop.cancel();
        }
    }
}

/// Отмена запроса, когда цикл бросил ожидание ответа: ответ больше некому читать.
pub(crate) struct CancelOnDrop(pub(crate) Cancel);

/// Синхронная загрузка потока: идёт одна, [`Self::stop`] с другого потока рвёт её и следующие.
#[derive(Clone, Default)]
pub(crate) struct SyncLoads(Arc<Mutex<(bool, Option<Cancel>)>>);

impl SyncLoads {
    /// Отмена новой загрузки (уже отменённая — поток остановлен).
    pub(crate) fn begin(&self) -> Cancel {
        let cancel = Cancel::default();
        let mut s = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if s.0 {
            cancel.cancel();
        }
        s.1 = Some(cancel.clone());
        cancel
    }

    pub(crate) fn stop(&self) {
        let mut s = self.0.lock().unwrap_or_else(|e| e.into_inner());
        s.0 = true;
        if let Some(cancel) = s.1.take() {
            cancel.cancel();
        }
    }
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// Ход потокового ответа на потоке страницы.
enum Stage {
    Head(Head),
    Body(OnBody),
    Done,
}

/// Политика запроса (`RequestInit.referrerPolicy`); пустая — `None`.
fn own_policy(p: untra_bindings::ReferrerPolicy) -> Option<ReferrerPolicy> {
    use untra_bindings::ReferrerPolicy as P;
    Some(match p {
        P::Empty => return None,
        P::NoReferrer => ReferrerPolicy::NoReferrer,
        P::NoReferrerWhenDowngrade => ReferrerPolicy::NoReferrerWhenDowngrade,
        P::SameOrigin => ReferrerPolicy::SameOrigin,
        P::Origin => ReferrerPolicy::Origin,
        P::StrictOrigin => ReferrerPolicy::StrictOrigin,
        P::OriginWhenCrossOrigin => ReferrerPolicy::OriginWhenCrossOrigin,
        P::StrictOriginWhenCrossOrigin => ReferrerPolicy::StrictOriginWhenCrossOrigin,
        P::UnsafeUrl => ReferrerPolicy::UnsafeUrl,
    })
}

/// CSP запроса `fetch()`/XHR/`sendBeacon` (`connect-src`) до отправки. Запрет `fetch()` —
/// ещё сообщение `FetchLoaderBase::Start` → `PerformNetworkError` (`fetch_manager.cc:960-969`,
/// `:1146`; `AddConsoleMessage`, `:1312`: источник `javascript`, уровень `error`,
/// `kDevToolsImprovedNetworkError` выключен); у XHR и `sendBeacon` своего сообщения нет.
fn connect_allowed(cx: &mut Scope<'_, '_>, csp: &untra_dom::CspList, r: &NetRequest) -> bool {
    let allowed = crate::csp::allow(cx, csp, Destination::Empty, &r.url, &crate::csp::Initiator::NONE);
    if !allowed && r.source == untra_web::RequestSource::Fetch {
        let text = format!(
            "Fetch API cannot load {}. Refused to connect because it violates the document's Content Security Policy.",
            crate::net_console::elided(r.url.as_str())
        );
        untra_dom::browser_message(untra_dom::ConsoleSource::Javascript, "error", text);
    }
    allowed
}

/// Запрос `fetch` — запрос загрузчика: назначение `empty`, реферер по политике запроса, у пустой —
/// по политике клиента `policy` (Blink `FrameFetchContext`, `WorkerFetchContext`).
fn to_request(r: NetRequest, client: Option<Url>, origin: String, policy: ReferrerPolicy) -> Request {
    use untra_bindings::RequestMode as M;
    let policy = own_policy(r.referrer_policy).unwrap_or(policy);
    let referrer = match &r.referrer {
        Referrer::None => None,
        Referrer::Client => client.and_then(|c| referrer_by(policy, &c, &r.url)),
        // Непрозрачный источник не равен никакому: любой URL — `about:client` (Blink
        // `Request::CreateRequestWithRequestOrString`), а у такого документа реферера нет.
        Referrer::Url(_) if origin == "null" => None,
        Referrer::Url(u) => referrer_by(policy, u, &r.url),
    };
    Request {
        method: r.method,
        headers: r.headers,
        body: r.body,
        destination: Destination::Empty,
        mode: match r.mode {
            M::NoCors => RequestMode::NoCors,
            M::SameOrigin => RequestMode::SameOrigin,
            // `navigate` у `Request` не бывает (конструктор отвергает).
            M::Cors | M::Navigate => RequestMode::Cors,
        },
        referrer,
        initiator: Some(origin),
        credentials: match r.credentials {
            RequestCredentials::Omit => CredentialsMode::Omit,
            RequestCredentials::SameOrigin => CredentialsMode::SameOrigin,
            RequestCredentials::Include => CredentialsMode::Include,
        },
        redirect: match r.redirect {
            RequestRedirect::Follow => RedirectMode::Follow,
            RequestRedirect::Error => RedirectMode::Error,
            RequestRedirect::Manual => RedirectMode::Manual,
        },
        async_or_defer: false,
        synchronous: false,
        source: match r.source {
            untra_web::RequestSource::Fetch | untra_web::RequestSource::EventSource => RequestSource::Fetch,
            untra_web::RequestSource::Xhr => RequestSource::Xhr,
            untra_web::RequestSource::Beacon => RequestSource::Beacon,
        },
        use_cors_preflight: r.use_cors_preflight,
        agent: None,
        exempt_headers: r.exempt_headers,
        referrer_policy: policy,
        ancestors: Vec::new(),
        user_activation: false,
        body_from_history: false,
        downloads_sandboxed: false,
        cache: match r.cache {
            untra_bindings::RequestCache::NoStore => CacheMode::NoStore,
            untra_bindings::RequestCache::Reload => CacheMode::BypassCache,
            untra_bindings::RequestCache::NoCache => CacheMode::ValidateCache,
            _ => CacheMode::Default,
        },
        client_hints: None,
        url: r.url,
    }
}

/// Ошибка загрузчика: отказ по CORS (текст `net` — `CORS check` ответа, `CORS preflight`
/// предварительного запроса) отличается от прочих сетевых (Blink `IsAccessCheck`).
fn failure(message: String) -> Failure {
    if message.contains("CORS check:") || message.contains("CORS preflight:") {
        Failure::Access(message)
    } else {
        Failure::Network(message)
    }
}

/// Проверка шагов редиректов по `connect-src`; второе значение — исход запрещён CSP.
fn check_redirects(
    cx: &mut Scope<'_, '_>,
    csp: &untra_dom::CspList,
    result: Option<LoadResult>,
) -> (Option<LoadResult>, bool) {
    let denied = matches!(&result, Some(Ok(r)) if !crate::csp::allow_redirects(cx, csp, Destination::Empty, r, &crate::csp::Initiator::NONE));
    (if denied { Some(Err(crate::csp::blocked())) } else { result }, denied)
}

/// [`convert`], где запрет CSP — отказ доступа, а не отмена (Blink
/// `ResourceError::CancelledDueToAccessCheckError`: `net::ERR_ABORTED` с `IsAccessCheck`).
fn convert_checked(result: Option<LoadResult>, denied: bool) -> Result<NetResponse, Failure> {
    match convert(result) {
        Err(Failure::Network(m)) if denied => Err(Failure::Access(m)),
        result => result,
    }
}

fn convert(result: Option<LoadResult>) -> Result<NetResponse, Failure> {
    let r = match result {
        Some(Ok(r)) => r,
        Some(Err(e)) => return Err(failure(e.0)),
        None => return Err(Failure::Network("request dropped by the loader".into())),
    };
    Ok(NetResponse {
        status: r.status,
        status_text: r.status_text,
        headers: r.headers,
        body: r.body,
        decoded: r.nav.is_some_and(|n| n.decoded),
        redirected: !r.redirects.is_empty(),
        url: r.url,
        tainting: match r.tainting {
            Tainting::Basic => untra_web::Tainting::Basic,
            Tainting::Cors => untra_web::Tainting::Cors,
            Tainting::Opaque => untra_web::Tainting::Opaque,
        },
    })
}

#[cfg(test)]
mod tests {
    use crate::loader::{BodySink, LoadError, Response};
    use crate::{LoadOptions, Page, RunLimits};
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use untra_bindings::{RequestCredentials, RequestMode, RequestRedirect};
    use untra_js::{JsObject, JsValue, to_js};
    use untra_js_core::glue;
    use untra_web::{FetchController, InitData, NetRequest, Progress, Referrer, RequestInput};
    use url::Url;

    use super::*;

    /// Загрузчик теста: `/ok`, `/cors` — ответ сразу, `/fail` — ошибка, `/stream` — заголовки
    /// с куском `a`, тело держится (`/opaque*` — то же, непрозрачный ответ: `text/plain`,
    /// `text/css`, `video/mp4`, `.zip` — `application/zip`, `.html` — `text/html` с куском
    /// `<html>`); прочее держится (с адресом запроса).
    #[derive(Default)]
    struct Fake {
        log: Mutex<Vec<Request>>,
        held: Mutex<Vec<(Url, Reply)>>,
        sinks: Mutex<Vec<BodySink>>,
    }

    impl Fake {
        /// Запрос к `url` из журнала (ровно один), изъятый.
        fn take(&self, url: &str) -> Request {
            let mut log = self.log.lock().unwrap();
            assert_eq!(log.iter().filter(|r| r.url.as_str() == url).count(), 1, "{url}");
            let i = log.iter().position(|r| r.url.as_str() == url).unwrap();
            log.remove(i)
        }

        /// Адреса удерживаемых запросов по порядку.
        fn held_urls(&self) -> Vec<String> {
            self.held.lock().unwrap().iter().map(|(u, _)| u.to_string()).collect()
        }

        /// Удерживаемый запрос к `url` отменён.
        fn held_cancelled(&self, url: &str) -> bool {
            self.held.lock().unwrap().iter().find(|(u, _)| u.as_str() == url).unwrap().1.is_cancelled()
        }
    }

    /// Запрос иконки браузером после `load` страницы `http://a.test/doc` (ADR 102): Blink
    /// `ProgressTracker::ProgressCompleted` → `LocalFrame::UpdateFaviconURL`, по умолчанию
    /// `/favicon.ico` для `http(s)` (`Document::IconURLs`) → `ContentFaviconDriver`.
    fn assert_favicon(r: &Request) {
        assert_eq!((r.url.as_str(), r.method.as_str(), r.destination), ("http://a.test/favicon.ico", "GET", Destination::Favicon));
    }

    impl ResourceLoader for Fake {
        fn start(&self, request: Request, reply: Reply) {
            self.log.lock().unwrap().push(request.clone());
            let h = |l: &[(&str, &str)]| l.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect();
            let (headers, tainting) = match request.url.path() {
                "/ok" => (h(&[("content-type", "text/plain"), ("set-cookie", "a=1"), ("x-a", "1")]), Tainting::Basic),
                "/cors" => (h(&[("content-type", "text/plain"), ("x-a", "1"), ("content-length", "2")]), Tainting::Cors),
                "/fail" => return reply.send(Err(LoadError("net::ERR_FAILED".into()))),
                path @ ("/stream" | "/opaque" | "/opaque.html" | "/opaque.css" | "/opaque.mp4" | "/opaque.zip") => {
                    let (mime, tainting, body) = match path {
                        "/stream" => ("text/plain", Tainting::Basic, b"a".to_vec()),
                        "/opaque" => ("text/plain", Tainting::Opaque, b"a".to_vec()),
                        "/opaque.css" => ("text/css", Tainting::Opaque, b"a".to_vec()),
                        "/opaque.mp4" => ("video/mp4", Tainting::Opaque, b"a".to_vec()),
                        "/opaque.zip" => ("application/zip", Tainting::Opaque, b"a".to_vec()),
                        _ => ("text/html", Tainting::Opaque, b"<html>".to_vec()),
                    };
                    let sink = reply.stream(Response {
                        nav: None,
                        status: 200,
                        status_text: "OK".into(),
                        headers: h(&[("content-type", mime)]),
                        body,
                        url: request.url,
                        redirects: vec![],
                        tainting,
                    });
                    return self.sinks.lock().unwrap().push(sink);
                }
                _ => return self.held.lock().unwrap().push((request.url, reply)),
            };
            reply.send(Ok(Response {
                nav: None,
                status: 200,
                status_text: "OK".into(),
                headers,
                body: b"hi".to_vec(),
                url: request.url,
                redirects: vec![],
                tainting,
            }));
        }
    }

    fn page(fake: &Arc<Fake>) -> Page {
        let opts = LoadOptions {
            url: Some(Url::parse("http://a.test/doc").unwrap()),
            loader: Some(fake.clone()),
            ..LoadOptions::DEFAULT
        };
        Page::load_with(b"<!DOCTYPE html>", opts).unwrap()
    }

    /// `fetch(url, init)` из Rust; промис — в `globalThis.__p`.
    fn fetch(p: &mut Page, url: &str, init: InitData) -> FetchController {
        p.with_scope(|scope, window| {
            let cx = glue::cx(scope);
            let r = untra_web::Request::create(cx, RequestInput::Url(url.into()), init).unwrap();
            let (promise, ctl) = untra_web::fetch(cx, r).unwrap();
            let global = to_js(cx, window.get(cx));
            JsObject::create_data_property(global, cx, "__p", promise.into()).unwrap();
            ctl
        })
    }

    const SHOW: &str = "__p.then(async r => [r.status, r.statusText, r.type, [...r.headers].join(';'), await r.text()].join('|'), e => String(e))";

    #[test]
    fn fetch_maps_request_and_response() {
        let fake = Arc::new(Fake::default());
        let mut p = page(&fake);
        let init = InitData {
            method: Some("POST".into()),
            headers: Some(vec![("X-Q".into(), "1".into())]),
            body: Some(untra_web::Extracted { bytes: b"ab".to_vec(), content_type: Some("text/plain;charset=UTF-8".into()) }),
            ..InitData::default()
        };
        fetch(&mut p, "http://a.test/ok", init);
        assert_eq!(p.evaluate(SHOW).unwrap(), "200|OK|basic|content-type,text/plain;x-a,1|hi");
        let r = fake.take("http://a.test/ok");
        assert_eq!((r.method.as_str(), r.destination, r.mode, r.credentials), ("POST", Destination::Empty, crate::RequestMode::Cors, CredentialsMode::SameOrigin));
        assert_eq!(r.headers, vec![("X-Q".to_string(), "1".to_string()), ("Content-Type".into(), "text/plain;charset=UTF-8".into())]);
        assert_eq!(r.body.as_deref(), Some(&b"ab"[..]));
        assert_eq!((r.referrer.as_deref(), r.initiator.as_deref()), (Some("http://a.test/doc"), Some("http://a.test")));

        fetch(&mut p, "http://b.test/cors", InitData { referrer: Some(String::new()), ..InitData::default() });
        assert_eq!(p.evaluate(SHOW).unwrap(), "200|OK|cors|content-length,2;content-type,text/plain|hi");
        assert_eq!(fake.take("http://b.test/cors").referrer, None);

        fetch(&mut p, "http://a.test/fail", InitData::default());
        assert_eq!(p.evaluate(SHOW).unwrap(), "TypeError: Failed to fetch");
        fake.take("http://a.test/fail");
        // Кроме запросов страницы — только иконка браузера, один раз.
        let rest = std::mem::take(&mut *fake.log.lock().unwrap());
        assert_eq!(rest.len(), 1);
        assert_favicon(&rest[0]);
    }

    /// `fetch()` до `load` (`kRaw`) `load` не держит (`Resource::IsLoadEventBlockingResourceType`):
    /// запросы страницы уходят при разборе, иконка — после `load`, последней.
    #[test]
    fn fetch_before_load_precedes_favicon() {
        let fake = Arc::new(Fake::default());
        let opts = LoadOptions {
            url: Some(Url::parse("http://a.test/doc").unwrap()),
            loader: Some(fake.clone()),
            ..LoadOptions::DEFAULT
        };
        let html = b"<!DOCTYPE html><script>fetch('/hold'); fetch('/ok')</script>";
        let mut p = Page::load_with(html, opts).unwrap();
        p.run_until_idle(RunLimits { max_tasks: 100, max_time: Duration::from_millis(300) });
        assert_eq!(p.evaluate("document.readyState").unwrap(), "complete");
        let log = fake.log.lock().unwrap();
        let urls: Vec<&str> = log.iter().map(|r| r.url.as_str()).collect();
        assert_eq!(urls, ["http://a.test/hold", "http://a.test/ok", "http://a.test/favicon.ico"]);
        assert_favicon(&log[2]);
        drop(log);
        assert!(!fake.held_cancelled("http://a.test/hold"));
        fake.held.lock().unwrap().clear();
    }

    #[test]
    fn abort_rejects_with_reason_and_cancels() {
        let fake = Arc::new(Fake::default());
        let mut p = page(&fake);
        let ctl = fetch(&mut p, "http://a.test/hold", InitData::default());
        let aborted = p.with_scope(|scope, _| {
            let cx = glue::cx(scope);
            let reason = JsValue::string(cx, "stop");
            (ctl.abort(cx, reason), ctl.abort(cx, reason))
        });
        assert_eq!(aborted, (true, false));
        assert!(fake.held_cancelled("http://a.test/hold"));
        fake.held.lock().unwrap().clear();
        assert_eq!(p.evaluate("__p.catch(e => 'rejected ' + e)").unwrap(), "rejected stop");
    }

    #[test]
    fn start_progress_and_timeout() {
        let fake = Arc::new(Fake::default());
        let mut p = page(&fake);
        let log = Rc::new(RefCell::new(Vec::<String>::new()));
        let req = |url: &str| NetRequest {
            url: Url::parse(url).unwrap(),
            method: "POST".into(),
            headers: vec![],
            body: Some(b"abc".to_vec()),
            mode: RequestMode::Cors,
            credentials: RequestCredentials::Include,
            redirect: RequestRedirect::Follow,
            referrer: Referrer::Client,
            referrer_policy: untra_bindings::ReferrerPolicy::Empty,
            source: untra_web::RequestSource::Xhr,
            use_cors_preflight: false,
            cache: untra_bindings::RequestCache::Default,
            exempt_headers: Vec::new(),
        };
        let go = |p: &mut Page, url: &str, timeout| {
            let (l1, l2) = (log.clone(), log.clone());
            p.with_scope(|scope, _| {
                let progress: untra_web::OnProgress = Box::new(move |_, step| {
                    l1.borrow_mut().push(match step {
                        Progress::Sent(n) => format!("sent {n}"),
                        Progress::Headers(r) => format!("headers {} {}", r.status, r.headers.len()),
                        Progress::Received { loaded, total } => format!("received {loaded}/{total}"),
                    });
                    Ok(())
                });
                let done: untra_web::Done = Box::new(move |_, r| {
                    l2.borrow_mut().push(match r {
                        Ok(r) => format!("done {}", r.status),
                        Err(e) => format!("{e:?}"),
                    });
                    Ok(())
                });
                untra_web::start(glue::cx(scope), req(url), timeout, Some(progress), done)
            })
        };
        let limits = RunLimits { max_tasks: 100, max_time: Duration::from_millis(300) };
        let _h = go(&mut p, "http://b.test/cors", None);
        p.run_until_idle(limits);
        assert_eq!(*log.borrow(), ["sent 3", "headers 200 2", "received 2/2", "done 200"]);
        log.borrow_mut().clear();
        let h = go(&mut p, "http://b.test/hold", Some(Duration::from_millis(20)));
        p.run_until_idle(limits);
        assert_eq!(*log.borrow(), ["Timeout"]);
        assert!(!h.is_active() && !h.abort());
        assert!(fake.held_cancelled("http://b.test/hold"));
        // Иконка браузера (после `load`, раньше запроса страницы) держится и не отменена.
        assert_eq!(fake.held_urls(), ["http://a.test/favicon.ico", "http://b.test/hold"]);
        assert!(!fake.held_cancelled("http://a.test/favicon.ico"));
        assert_favicon(&fake.take("http://a.test/favicon.ico"));
        fake.held.lock().unwrap().clear();
    }

    /// Очередной кусок тела (`done` — тело кончилось).
    const READ: &str = "__r.read().then(x => x.done ? 'done' : String.fromCharCode(...x.value))";

    /// `fetch('/stream')`; читатель тела — в `globalThis.__r`.
    const STREAM: &str =
        "globalThis.__c = new AbortController(); fetch('http://a.test/stream', {signal: __c.signal}).then(r => { globalThis.__r = r.body.getReader(); return r.status })";

    #[test]
    fn stream_body_arrives_in_chunks() {
        let fake = Arc::new(Fake::default());
        let mut p = page(&fake);
        assert_eq!(p.evaluate(STREAM).unwrap(), "200");
        assert_eq!(p.evaluate(READ).unwrap(), "a");
        // Чтение ждёт следующий кусок из сети.
        p.evaluate(&format!("globalThis.__q = {READ}; 0")).unwrap();
        p.run_until_idle(RunLimits { max_tasks: 100, max_time: Duration::from_millis(50) });
        fake.sinks.lock().unwrap()[0].push(b"bc".to_vec());
        assert_eq!(p.evaluate("__q").unwrap(), "bc");
        fake.sinks.lock().unwrap()[0].push(b"d".to_vec());
        let sink = fake.sinks.lock().unwrap().pop().unwrap();
        sink.finish(Ok(()));
        assert_eq!(p.evaluate(READ).unwrap(), "d");
        assert_eq!(p.evaluate(READ).unwrap(), "done");

        // Срыв тела — чтение отклоняется `TypeError`.
        assert_eq!(p.evaluate(STREAM).unwrap(), "200");
        assert_eq!(p.evaluate(READ).unwrap(), "a");
        let sink = fake.sinks.lock().unwrap().pop().unwrap();
        sink.finish(Err(LoadError("net::ERR_CONNECTION_RESET".into())));
        assert_eq!(p.evaluate(&format!("{READ}.catch(e => String(e))")).unwrap(), "TypeError: network error");
    }

    #[test]
    fn abort_while_reading_body_cancels_load() {
        let fake = Arc::new(Fake::default());
        let mut p = page(&fake);
        assert_eq!(p.evaluate(STREAM).unwrap(), "200");
        assert_eq!(p.evaluate(READ).unwrap(), "a");
        let r = p.evaluate("const q = __r.read().then(() => 'value', e => e.name); __c.abort(); q");
        assert_eq!(r.unwrap(), "AbortError");
        let mut sink = fake.sinks.lock().unwrap().pop().unwrap();
        assert!(sink.is_cancelled());
        // Поздние куски загрузчика страница не читает.
        sink.push(b"x".to_vec());
        sink.finish(Ok(()));
        assert_eq!(p.evaluate("__r.closed.catch(e => e.name)").unwrap(), "AbortError");
    }

    #[test]
    fn abort_result_after_headers() {
        let fake = Arc::new(Fake::default());
        let mut p = page(&fake);
        let abort = |p: &mut Page, ctl: &FetchController| {
            p.with_scope(|scope, _| {
                let cx = glue::cx(scope);
                let reason = JsValue::string(cx, "stop");
                (ctl.abort(cx, reason), ctl.abort(cx, reason))
            })
        };
        let reader = "__p.then(r => { globalThis.__r = r.body.getReader(); return r.status })";
        // Промис исполнен, тело идёт: прерывает тело — `true`, повтор — `false`.
        let ctl = fetch(&mut p, "http://a.test/stream", InitData::default());
        assert_eq!(p.evaluate(reader).unwrap(), "200");
        assert_eq!(abort(&mut p, &ctl), (true, false));
        assert!(fake.sinks.lock().unwrap().pop().unwrap().is_cancelled());
        assert_eq!(p.evaluate("__r.read().catch(e => e)").unwrap(), "stop");
        // Тело дочитано: вызов завершён — `false`.
        let ctl = fetch(&mut p, "http://a.test/stream", InitData::default());
        assert_eq!(p.evaluate(reader).unwrap(), "200");
        fake.sinks.lock().unwrap().pop().unwrap().finish(Ok(()));
        assert_eq!(p.evaluate(READ).unwrap(), "a");
        assert_eq!(p.evaluate(READ).unwrap(), "done");
        assert_eq!(abort(&mut p, &ctl), (false, false));
    }

    #[test]
    fn body_cancel_cancels_load() {
        let fake = Arc::new(Fake::default());
        let mut p = page(&fake);
        // Без сигнала: вызов держат сеть и тело, а не контроллер.
        let r = p.evaluate("fetch('http://a.test/stream').then(r => { globalThis.__r = r.body.getReader(); return r.status })");
        assert_eq!(r.unwrap(), "200");
        assert_eq!(p.evaluate("__r.cancel('enough').then(() => 'cancelled')").unwrap(), "cancelled");
        let sink = fake.sinks.lock().unwrap().pop().unwrap();
        assert!(sink.is_cancelled());
        drop(sink);
        assert_eq!(p.evaluate("__r.closed.then(() => 'closed')").unwrap(), "closed");
        // Тело дочитано — поздний `abort()` ничего не рвёт.
        assert_eq!(p.evaluate(STREAM).unwrap(), "200");
        fake.sinks.lock().unwrap().pop().unwrap().finish(Ok(()));
        assert_eq!(p.evaluate(READ).unwrap(), "a");
        assert_eq!(p.evaluate(READ).unwrap(), "done");
        assert_eq!(p.evaluate("__c.abort(); __r.closed.then(() => 'closed')").unwrap(), "closed");
    }

    #[test]
    fn abort_while_body_method_reads_rejects_with_reason() {
        let fake = Arc::new(Fake::default());
        let mut p = page(&fake);
        // Blink `BodyStreamBuffer::Abort` → `BodyConsumerBase::Abort`: причина сигнала.
        let go = "globalThis.__c = new AbortController(); fetch('http://a.test/stream', {signal: __c.signal}).then(r => { globalThis.__b = r[__m](); return r.status })";
        for (method, reason, expect) in [("text", "", "AbortError"), ("formData", "", "AbortError"), ("json", "'stop'", "stop")] {
            assert_eq!(p.evaluate(&format!("globalThis.__m = '{method}'; {go}")).unwrap(), "200");
            let r = p.evaluate(&format!("__c.abort({reason}); __b.then(() => 'ok', e => e.name ?? e)"));
            assert_eq!(r.unwrap(), expect, "{method}");
            assert!(fake.sinks.lock().unwrap().pop().unwrap().is_cancelled());
        }
        // Не форма: тело дочитывается, затем `TypeError` (Blink `CreateLoaderAsFailure`).
        assert_eq!(p.evaluate(&format!("globalThis.__m = 'formData'; {go}")).unwrap(), "200");
        p.evaluate("globalThis.__s = 'pending'; __b.catch(e => { __s = String(e) }); 0").unwrap();
        p.run_until_idle(RunLimits { max_tasks: 100, max_time: Duration::from_millis(50) });
        assert_eq!(p.evaluate("__s").unwrap(), "pending");
        fake.sinks.lock().unwrap().pop().unwrap().finish(Ok(()));
        assert_eq!(p.evaluate("__b.catch(e => String(e))").unwrap(), "TypeError: Failed to fetch");
    }

    #[test]
    fn opaque_response_after_orb_sniff_and_abort_cancels() {
        let fake = Arc::new(Fake::default());
        let mut p = page(&fake);
        let limits = RunLimits { max_tasks: 100, max_time: Duration::from_millis(50) };
        let go = |p: &mut Page, path: &str| {
            let js = format!(
                "globalThis.__s = 'pending'; globalThis.__c = new AbortController(); \
                 fetch('http://b.test{path}', {{mode: 'no-cors', signal: __c.signal}}).then(r => {{ __s = [r.type, r.status, r.body].join() }}); 0"
            );
            p.evaluate(&js).unwrap();
            p.run_until_idle(limits);
        };
        // ORB ждёт начало тела (`net::kMaxBytesToSniff`), затем ответ; тело идёт дальше, пока
        // сигнал не сорвёт загрузку.
        go(&mut p, "/opaque");
        assert_eq!(p.evaluate("__s").unwrap(), "pending");
        fake.sinks.lock().unwrap()[0].push(vec![b'.'; 1100]);
        p.run_until_idle(limits);
        assert_eq!(p.evaluate("__s").unwrap(), "opaque,0,");
        assert!(!fake.sinks.lock().unwrap()[0].is_cancelled());
        p.evaluate("__c.abort(); 0").unwrap();
        assert!(fake.sinks.lock().unwrap().pop().unwrap().is_cancelled());
        // Тело кончилось раньше: решение по нему.
        go(&mut p, "/opaque");
        fake.sinks.lock().unwrap().pop().unwrap().finish(Ok(()));
        p.run_until_idle(limits);
        assert_eq!(p.evaluate("__s").unwrap(), "opaque,0,");
        // Заблокирован ORB: ответ без тела, загрузка рвётся.
        go(&mut p, "/opaque.html");
        fake.sinks.lock().unwrap()[0].push(b"<html>".repeat(200));
        p.run_until_idle(limits);
        assert_eq!(p.evaluate("__s").unwrap(), "opaque,0,");
        assert!(fake.sinks.lock().unwrap().pop().unwrap().is_cancelled());
        // Решение по заголовкам (`OpaqueResponseBlockingAnalyzer::Init`): CSS и медиа — ответ
        // сразу, тело идёт дальше; «никогда не нюхать» — сразу без тела, загрузка рвётся.
        for (path, cancelled) in [("/opaque.css", false), ("/opaque.mp4", false), ("/opaque.zip", true)] {
            go(&mut p, path);
            assert_eq!(p.evaluate("__s").unwrap(), "opaque,0,", "{path}");
            assert_eq!(fake.sinks.lock().unwrap().pop().unwrap().is_cancelled(), cancelled, "{path}");
        }
    }

    #[test]
    fn whole_reply_and_whole_sink_unchanged() {
        let fake = Arc::new(Fake::default());
        let mut p = page(&fake);
        // Ответ целиком (`Reply::send`) — тело тем же потоком: всё и конец.
        let r = p.evaluate("fetch('http://a.test/ok').then(r => { globalThis.__r = r.body.getReader(); return r.status })");
        assert_eq!(r.unwrap(), "200");
        assert_eq!(p.evaluate(READ).unwrap(), "hi");
        assert_eq!(p.evaluate(READ).unwrap(), "done");
        assert!(fake.sinks.lock().unwrap().is_empty());

        // Страница ждёт ответ целиком (документ, подресурсы): куски копятся в один ответ.
        let head = || Response {
            nav: None,
            status: 200,
            status_text: "OK".into(),
            headers: vec![],
            body: b"a".to_vec(),
            url: Url::parse("http://a.test/x").unwrap(),
            redirects: vec![],
            tainting: Tainting::Basic,
        };
        let (reply, rx) = Reply::channel();
        let mut sink = reply.stream(head());
        sink.push(b"bc".to_vec());
        sink.finish(Ok(()));
        assert_eq!(rx.recv().unwrap().unwrap().body, b"abc");
        let (reply, rx) = Reply::channel();
        reply.stream(head()).finish(Err(LoadError("net::ERR_FAILED".into())));
        assert_eq!(rx.recv().unwrap().unwrap_err().0, "net::ERR_FAILED");
        let (reply, rx) = Reply::channel();
        drop(reply.stream(head()));
        assert!(rx.recv().is_err());
    }

    /// Снятие кадра (Blink `FetchManager::ContextDestroyed` → `Loader::Dispose`): обычный запрос
    /// отменяется; keepalive (`fetch()` с `keepalive`, `sendBeacon`) до ответа идёт дальше
    /// (`KeepAliveURLLoader::ForwardingClient::OnDisconnected`), его исход выбрасывается; после
    /// ответа — отменяется.
    #[test]
    fn keepalive_outlives_frame_until_response() {
        let fake = Arc::new(Fake::default());
        // `navigator` — только с профилем.
        let profile = untra_profile::load(include_str!("../../profile/examples/windows-x64-cft157-ref.json")).unwrap();
        let opts = LoadOptions {
            url: Some(Url::parse("http://a.test/doc").unwrap()),
            loader: Some(fake.clone()),
            profile: Some(Arc::new(profile)),
            ..LoadOptions::DEFAULT
        };
        let mut p = Page::load_with(b"<!DOCTYPE html>", opts).unwrap();
        let r = p.evaluate(
            "const f = document.createElement('iframe'); document.body.append(f); globalThis.__f = f; \
             const w = f.contentWindow; w.fetch('http://a.test/plain'); \
             w.fetch('http://a.test/kept', {method: 'POST', body: 'k', keepalive: true}); \
             w.navigator.sendBeacon('http://a.test/beacon', 'b'); \
             w.fetch('http://a.test/stream', {keepalive: true}).then(r => r.status)",
        );
        assert_eq!(r.unwrap(), "200");
        p.evaluate("__f.remove(); 0").unwrap();
        assert!(fake.held_cancelled("http://a.test/plain"));
        assert!(!fake.held_cancelled("http://a.test/kept"));
        assert!(!fake.held_cancelled("http://a.test/beacon"));
        assert!(fake.sinks.lock().unwrap().pop().unwrap().is_cancelled());
        // Поздний ответ снятому кадру никому не доставляется.
        let held = std::mem::take(&mut *fake.held.lock().unwrap());
        for (url, reply) in held {
            let sink = reply.stream(Response {
                nav: None,
                status: 200,
                status_text: "OK".into(),
                headers: vec![],
                body: b"x".to_vec(),
                url,
                redirects: vec![],
                tainting: Tainting::Basic,
            });
            assert!(sink.has_room());
            sink.finish(Ok(()));
        }
        p.run_until_idle(RunLimits { max_tasks: 100, max_time: Duration::from_millis(50) });
        assert_eq!(p.evaluate("document.querySelectorAll('iframe').length").unwrap(), "0");
    }
}
