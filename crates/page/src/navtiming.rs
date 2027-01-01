//! Сведения о навигации документа для `PerformanceNavigationTiming` / `performance.timing`
//! ([`untra_dom::NavigationInfo`]): то, что известно странице об ответе загрузчика. Времена —
//! по часам цикла от начала навигации; сетевые фазы (DNS, соединение, TLS, запрос, заголовки)
//! и перенаправления — из замеров загрузчика ([`Response::nav`]); нет замера — «без замера»
//! (Blink: фаза без замера — предыдущая). Здесь же — записи `resource` ([`Load`]).

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use untra_dom::{CacheState, NavigationInfo, NavigationType, ResourceInfo, Window};
use untra_js::event_loop::{Clock, HostClock, Wake};
use untra_js::{Gc, Root, Scope};
use url::Url;

use crate::loader::{BodyTotals, CacheMode, Destination, LoadResult, PhaseTimes, Request, RequestMode, Response, ResponseTiming, Tainting};

/// Вид навигации запроса документа: перезагрузка с проверкой кэша (`CacheMode::ValidateCache`,
/// Blink `ReloadType::NORMAL`) или в обход него (`CacheMode::BypassCache`, `ReloadType::BYPASSING_CACHE`,
/// `Page.reload` с `ignoreCache`) — оба `WebNavigationType::kReload`; прочие — обычная навигация.
/// Запрос с телом — отправка формы (Blink `DetermineNavigationType`: `is_form_submission`).
pub(crate) fn kind(request: &Request) -> Kind {
    let ty = match request.cache {
        CacheMode::ValidateCache | CacheMode::BypassCache => NavigationType::Reload,
        _ => NavigationType::Navigate,
    };
    Kind { ty, form: request.body.is_some() }
}

/// Вид навигации и отправка формы.
#[derive(Clone, Copy)]
pub(crate) struct Kind {
    pub(crate) ty: NavigationType,
    pub(crate) form: bool,
}

/// Сведения ответа `response` на навигацию; `response_end` — от начала навигации
/// до получения ответа, `elapsed` — до создания окна документа, `has_referrer` — у навигации
/// есть реферер (условие показа перенаправлений чужого источника по `Timing-Allow-Origin`),
/// `host_clock` — часы документа монотонные часы хоста (в виртуальном времени — нет).
///
/// Замеры сети (`Response::nav`) переводятся в часы документа только по монотонным
/// разностям ([`Chain`]); фаза без замера остаётся `None` (Blink `performance_resource_timing.cc`:
/// «предыдущая» — подставляет dom), значения не зажимаются. В виртуальном времени
/// (`host_clock == false`) сеть занимает нулевое время часов (`Clock::wait_until_woken`):
/// реальные длительности в отметки документа не идут — времён сети нет, как у `nav: None`.
pub(crate) fn info(
    kind: Kind,
    response: &Response,
    response_end: Duration,
    elapsed: Duration,
    has_referrer: bool,
    host_clock: bool,
) -> NavigationInfo {
    let net = response.nav.as_deref();
    let clock = net.filter(|_| host_clock).and_then(|n| Chain::new(n, response_end));
    let hops = &response.redirects;
    let steps = net.map_or(&[][..], |n| n.redirects.as_slice());
    let tail = hops.iter().skip(1).chain(std::iter::once(&response.url));
    let cross_origin = hops.iter().zip(tail).any(|(from, to)| from.origin() != to.origin());
    let destination = response.url.origin().ascii_serialization();
    let exposed =
        !cross_origin || (has_referrer && destination != "null" && steps.iter().all(|s| tao_allows(&s.headers, &destination)));
    let decoded = response.body.len() as u64;
    NavigationInfo { kind: kind.ty, form_submission: kind.form, elapsed, ..network(response, decoded, clock.as_ref(), exposed, response_end) }
}

/// Сетевая часть сведений ответа `response` с телом `decoded` байт: `clock` — перевод замеров,
/// `exposed` — перенаправления видны, `response_end` — конец ответа.
fn network(response: &Response, decoded: u64, clock: Option<&Chain>, exposed: bool, response_end: Duration) -> NavigationInfo {
    let net = response.nav.as_deref();
    let encoded = net.and_then(|n| n.response.encoded_body_size).unwrap_or_else(|| {
        response
            .header("content-length")
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|_| response.header("content-encoding").is_some())
            .unwrap_or(decoded)
    });
    let secure = response.url.scheme() == "https";
    let at = |t: &PhaseTimes, v: f64| clock.and_then(|c| c.at(t, v));

    // Перенаправления. Времена — от первого запроса цепочки до заголовков последнего ответа-
    // перенаправления.
    let hops = &response.redirects;
    let steps = net.map_or(&[][..], |n| n.redirects.as_slice());
    let chain = (!hops.is_empty() && steps.len() == hops.len())
        .then(|| {
            let first = steps.first()?.step.times.as_ref()?;
            let last = steps.last()?.step.times.as_ref()?;
            Some((at(first, 0.0)?, at(last, headers_end(last)?)?))
        })
        .flatten();
    let shown = if exposed { chain } else { None };

    // `fetchStart` — начало итогового запроса (после цепочки); без его замера — конец цепочки.
    let t = net.and_then(|n| n.response.times.as_ref());
    let phase = |v: fn(&PhaseTimes) -> f64| t.and_then(|t| at(t, v(t)));
    let fetch_start = phase(|_| 0.0).or(chain.map(|(_, end)| end)).unwrap_or(Duration::ZERO);
    let response_start = phase(|t| if t.receive_headers_start >= 0.0 { t.receive_headers_start } else { t.receive_headers_end });
    NavigationInfo {
        redirect_count: shown.map_or(0, |_| u16::try_from(hops.len()).unwrap_or(u16::MAX)),
        redirect_start: shown.map(|(start, _)| start),
        redirect_end: shown.map(|(_, end)| end),
        fetch_start,
        domain_lookup_start: phase(|t| t.dns_start),
        domain_lookup_end: phase(|t| t.dns_end),
        connect_start: phase(|t| t.connect_start),
        connect_end: phase(|t| t.connect_end),
        ssl_start: if secure { phase(|t| t.ssl_start) } else { None },
        connection_reused: net.is_some_and(|n| n.response.connection_reused),
        secure_transport: secure,
        request_start: phase(|t| t.send_start),
        // Заголовки без замера — ответ целиком вместе с началом.
        response_start: Some(response_start.unwrap_or(response_end)),
        response_end: Some(response_end),
        // Кэш HTTP хранит протокол, только если его согласовал ALPN (`HttpResponseInfo::Persist`), —
        // у `http` его нет.
        next_hop_protocol: net
            .filter(|n| secure || !n.from_cache)
            .map_or_else(String::new, |n| next_hop_protocol(&n.version)),
        response_status: response.status,
        content_encoding: content_encoding(response),
        encoded_body_size: encoded,
        decoded_body_size: decoded,
        cache: match net {
            Some(n) if n.from_cache && t.is_none() => CacheState::Local,
            Some(n) if n.from_cache => CacheState::Validated,
            _ => CacheState::None,
        },
        ..NavigationInfo::default()
    }
}

/// `contentEncoding` ответа (Blink `ResourceResponse::GetFilteredHttpContentEncoding`): известная
/// кодировка — сама, несколько — `multiple`, прочая — `@unknown`.
fn content_encoding(response: &Response) -> String {
    let v = response.header_combined("content-encoding").unwrap_or_default().to_ascii_lowercase();
    match v.as_str() {
        "" | "br" | "dcb" | "dcz" | "deflate" | "gzip" | "zstd" => v,
        list if list.contains(',') => "multiple".into(),
        _ => "@unknown".into(),
    }
}

/// Конец заголовков ответа шага (мс от его `request_time`); без замера — начало заголовков.
fn headers_end(t: &PhaseTimes) -> Option<f64> {
    [t.receive_headers_end, t.receive_headers_start].into_iter().find(|v| *v >= 0.0)
}

/// Последний замеренный этап ответа: конец тела, иначе заголовков.
fn last_stage(t: &PhaseTimes) -> Option<f64> {
    let headers = headers_end(t)?;
    Some(t.receive_body_end.max(headers))
}

/// ALPN-имя протокола по версии ответа загрузчика (`nextHopProtocol`); неизвестная — пусто.
fn next_hop_protocol(version: &str) -> String {
    match version {
        "HTTP/2.0" | "HTTP/2" => "h2".into(),
        "HTTP/3.0" | "HTTP/3" => "h3".into(),
        v if v.starts_with("HTTP/1.") => v.to_ascii_lowercase(),
        _ => String::new(),
    }
}

/// Заголовок `Timing-Allow-Origin` ответа разрешает источник `origin` (сериализованный): `*` или
/// источник в списке.
fn tao_allows(headers: &[(String, String)], origin: &str) -> bool {
    headers
        .iter()
        .filter(|(n, _)| n.eq_ignore_ascii_case("timing-allow-origin"))
        .flat_map(|(_, v)| v.split(','))
        .map(str::trim)
        .any(|o| o == "*" || o == origin)
}

/// Перевод замеров сети в часы навигации только по монотонным часам (Blink: все отметки —
/// `base::TimeTicks`). Конец тела последнего ответа цепочки (без замера — конец его заголовков) —
/// момент получения ответа страницей (`response_end`, монотонные часы хоста); любая другая отметка —
/// назад от него на монотонную разность `request_time` + отступ этапа. Начало отсчёта
/// `request_time` (процесс сети) сокращается: в перевод идут только разности замеров одной
/// цепочки, настенные часы — нет.
struct Chain {
    /// Конец последнего ответа, секунды часов `request_time`.
    end: f64,
    /// Он же от начала навигации.
    at_end: Duration,
}

impl Chain {
    /// `None` — замеров нет или они не помещаются в навигацию (цепочка по замерам сети длиннее
    /// её же по часам хоста): такие замеры не показываются, а не подгоняются.
    fn new(net: &ResponseTiming, response_end: Duration) -> Option<Chain> {
        let mut steps = net.redirects.iter().map(|r| &r.step).chain(std::iter::once(&net.response)).filter_map(|s| s.times.as_ref());
        let first = steps.next()?;
        let last = steps.next_back().unwrap_or(first);
        let chain = Chain { end: last.request_time + last_stage(last)? / 1000.0, at_end: response_end };
        chain.at(first, 0.0).map(|_| chain)
    }

    /// Перевод загрузки ресурса: её начало — начало первого запроса цепочки (Blink: `startTime` и
    /// `request_time` разделяет только передача запроса в сеть), поэтому занятость потока страницы
    /// к приходу ответа отметок не сдвигает. `elapsed` — сколько прошло к этому моменту: цепочка
    /// длиннее — `None`. Второе значение — конец тела, если он замерен.
    fn from_start(net: &ResponseTiming, elapsed: Duration) -> Option<(Chain, Option<Duration>)> {
        let mut steps = net.redirects.iter().map(|r| &r.step).chain(std::iter::once(&net.response)).filter_map(|s| s.times.as_ref());
        let first = steps.next()?;
        let last = steps.next_back().unwrap_or(first);
        let end = last.request_time + last_stage(last)? / 1000.0;
        let at_end = Duration::try_from_secs_f64(end - first.request_time).ok().filter(|d| *d <= elapsed)?;
        let body = net.response.times.as_ref().is_some_and(|t| t.receive_body_end >= 0.0);
        Some((Chain { end, at_end }, body.then_some(at_end)))
    }

    /// Этап `v` (мс от начала запроса `t`; отрицательный — не было) от начала навигации.
    fn at(&self, t: &PhaseTimes, v: f64) -> Option<Duration> {
        if !v.is_finite() || v < 0.0 {
            return None;
        }
        let before_end = Duration::try_from_secs_f64(self.end - (t.request_time + v / 1000.0)).ok()?;
        self.at_end.checked_sub(before_end)
    }
}

thread_local! {
    /// Часы цикла потока виртуальные: сеть занимает нулевое время, реальные длительности в записи
    /// не идут. Ставит [`set_virtual_time`]; на потоке одна страница.
    static VIRTUAL: Cell<bool> = const { Cell::new(false) };
}

/// Вид часов страницы потока ([`crate::LoadOptions::virtual_time`]).
pub(crate) fn set_virtual_time(on: bool) {
    VIRTUAL.set(on);
}

/// Загрузка ресурса: запись `resource` при её завершении (Blink `ResourceFetcher::HandleLoaderFinish`
/// и `HandleLoaderError` → `AddResourceTiming`). Клон — та же загрузка: запись одна.
#[derive(Clone)]
pub(crate) struct Load(Rc<RefCell<Option<Pending>>>);

/// Незавершённая загрузка.
struct Pending {
    /// Окно загрузки; `None` — глобальный объект контекста задачи (воркер).
    window: Option<Root<Window>>,
    /// URL запроса до перенаправлений, с фрагментом.
    url: Url,
    initiator: &'static str,
    start: Duration,
    render_blocking: bool,
    mode: RequestMode,
    /// Сериализованный источник инициатора.
    origin: String,
    /// Статус от 400 — ошибка: тело не читается (Blink `Resource::ShouldIgnoreHTTPStatusCodeErrors`).
    strict: bool,
    /// Заголовки потока пришли.
    head: Option<Arrived>,
    /// Конец сети от начала загрузки, если завершение ждёт чтения тела ([`Load::network_end`]).
    ended: Option<Duration>,
}

/// Пришедшие заголовки потокового ответа.
struct Arrived {
    /// Когда, от начала загрузки.
    at: Duration,
    /// Ответ без тела.
    response: Box<Response>,
    /// Байт тела пришло.
    got: u64,
}

impl Load {
    /// Загрузка `request` окна `window` (`None` — глобального объекта контекста, воркер) начата;
    /// `initiator` — `initiatorType`. Не `http(s)` и запрос изолированного мира записи не дают (Blink
    /// `ResourceFetcher::PopulateAndAddResourceTimingInfo`: `WorldForCsp`).
    pub(crate) fn new<'s>(
        cx: &mut Scope<'s, '_>,
        window: Option<Gc<'s, Window>>,
        request: &Request,
        initiator: &'static str,
        render_blocking: bool,
    ) -> Load {
        if !untra_js::current_world(cx).is_main() {
            return Load::none();
        }
        Load::any_world(cx, window, request, initiator, render_blocking)
    }

    /// [`Load::new`] в любом мире: модуль (Blink `ModuleScriptLoader` мир запроса передаёт
    /// как `target_world`, а не `world_for_csp`).
    pub(crate) fn any_world<'s>(
        cx: &mut Scope<'s, '_>,
        window: Option<Gc<'s, Window>>,
        request: &Request,
        initiator: &'static str,
        render_blocking: bool,
    ) -> Load {
        let origin = request.initiator.clone().unwrap_or_else(|| "null".into());
        let load = Load::begin(cx, window, request.url.clone(), (request.mode, origin), initiator, render_blocking);
        if let Some(p) = load.0.borrow_mut().as_mut() {
            p.strict = matches!(
                request.destination,
                Destination::Script | Destination::Style | Destination::Font | Destination::Prefetch
            );
        }
        load
    }

    /// Загрузка без записи.
    pub(crate) fn none() -> Load {
        Load(Rc::new(RefCell::new(None)))
    }

    /// Загрузка по URL записи `url`, режиму запроса и источнику инициатора.
    fn begin<'s>(
        cx: &mut Scope<'s, '_>,
        window: Option<Gc<'s, Window>>,
        url: Url,
        (mode, origin): (RequestMode, String),
        initiator: &'static str,
        render_blocking: bool,
    ) -> Load {
        let pending = crate::resources::fetchable(&url).then(|| Pending {
            window: window.map(Root::new),
            url,
            initiator,
            start: untra_js::event_loop::now(cx),
            render_blocking,
            mode,
            origin,
            strict: false,
            head: None,
            ended: None,
        });
        Load(Rc::new(RefCell::new(pending)))
    }

    /// Навигация кадра к `url` атрибутами владельца в документе `parent` (Blink
    /// `HTMLFrameOwnerElement::LoadOrRedirectSubframe`: запасные сведения — с URL навигации).
    pub(crate) fn frame<'s>(cx: &mut Scope<'s, '_>, parent: Gc<'s, Window>, url: Url, origin: String, initiator: &'static str) -> Load {
        Load::begin(cx, Some(parent), url, (RequestMode::Navigate, origin), initiator, false)
    }

    /// Запрос, запрещённый до отправки (CSP): запись сразу, без сведений ответа.
    pub(crate) fn refused<'s>(cx: &mut Scope<'s, '_>, window: Gc<'s, Window>, url: Url, initiator: &'static str, render_blocking: bool) {
        Load::begin(cx, Some(window), url, (RequestMode::NoCors, String::new()), initiator, render_blocking).finish(cx, None);
    }

    /// Ответ проходит проверку `Timing-Allow-Origin` загрузки.
    pub(crate) fn allowed(&self, response: &Response) -> bool {
        self.0.borrow().as_ref().is_some_and(|p| tao_check(&p.origin, p.mode, response))
    }

    /// Пришли заголовки потока `response`; тело в нём — начало, пришедшее вместе с ними.
    pub(crate) fn head(&self, cx: &mut Scope<'_, '_>, response: &Response) {
        if let Some(p) = self.0.borrow_mut().as_mut() {
            let at = untra_js::event_loop::now(cx).saturating_sub(p.start);
            let response = Response {
                status: response.status,
                status_text: String::new(),
                headers: response.headers.clone(),
                body: Vec::new(),
                url: response.url.clone(),
                redirects: response.redirects.clone(),
                tainting: response.tainting,
                nav: response.nav.clone(),
            };
            p.head = Some(Arrived { at, response: Box::new(response), got: 0 });
        }
    }

    /// Пришло `n` байт тела потока.
    pub(crate) fn data(&self, n: usize) {
        if let Some(h) = self.0.borrow_mut().as_mut().and_then(|p| p.head.as_mut()) {
            h.got += n as u64;
        }
    }

    /// Поток кончился: сведения пришедшего ответа с итогами тела `totals`.
    pub(crate) fn end(&self, cx: &mut Scope<'_, '_>, totals: BodyTotals) {
        let mut arrived = self.arrived();
        if let Some((r, _)) = &mut arrived {
            totals.complete(r);
        }
        self.finish(cx, arrived.as_ref().map(|(r, got)| (r, *got)));
    }

    /// Сеть кончилась, а завершение ждёт, пока страница прочтёт тело (`no-store`): дальше загрузку ведёт
    /// ответ этого вызова, время конца — нынешнее.
    pub(crate) fn network_end(&self, cx: &mut Scope<'_, '_>) -> Load {
        let pending = self.0.borrow_mut().take().map(|p| Pending { ended: Some(untra_js::event_loop::now(cx).saturating_sub(p.start)), ..p });
        Load(Rc::new(RefCell::new(pending)))
    }

    /// Ответ, пришедший целиком, страница сорвала сигналом, не прочитав: запись та же, но без статуса
    /// (замер Chrome 157; у `body.cancel()` статус остаётся).
    pub(crate) fn aborted(&self, cx: &mut Scope<'_, '_>, totals: BodyTotals) {
        let arrived = self.arrived().map(|(mut r, got)| {
            totals.complete(&mut r);
            r.status = 0;
            (r, got)
        });
        self.finish(cx, arrived.as_ref().map(|(r, got)| (r, *got)));
    }

    /// Тело потока оборвалось: ответ и пришедшие байты; заголовков не было — ошибка.
    pub(crate) fn broken(&self, cx: &mut Scope<'_, '_>, totals: BodyTotals) {
        let arrived = self.arrived().map(|(r, got)| {
            let mut r = unfinished(r, &[]);
            totals.complete(&mut r);
            (r, got)
        });
        self.finish(cx, arrived.as_ref().map(|(r, got)| (r, *got)));
    }

    /// Загрузку бросила страница (`abort()`, `EventSource.close()`): после заголовков — фазы ответа
    /// без статуса, типа и размера тела, до них — ошибка (замер Chrome 157).
    pub(crate) fn abandon(&self, cx: &mut Scope<'_, '_>) {
        let arrived = self.arrived().map(|(r, _)| Response { status: 0, ..unfinished(r, &["content-type", "content-encoding"]) });
        self.finish(cx, arrived.as_ref().map(|r| (r, 0)));
    }

    /// Пришедший ответ потока и байты его тела; начало заголовков остаётся в загрузке.
    fn arrived(&self) -> Option<(Response, u64)> {
        let load = self.0.borrow();
        let head = load.as_ref()?.head.as_ref()?;
        Some(((*head.response).clone(), head.got))
    }

    /// Загрузка завершена — до событий элемента: `response` — ответ и длина распакованного тела,
    /// `None` — ошибка, отмена или запрет (Blink `ResourceTimingInfo` по `response_end`).
    pub(crate) fn finish(&self, cx: &mut Scope<'_, '_>, response: Option<(&Response, u64)>) {
        let Some(p) = self.0.borrow_mut().take() else { return };
        let elapsed = p.ended.unwrap_or_else(|| untra_js::event_loop::now(cx).saturating_sub(p.start));
        let mut allow_timing = false;
        let mut content_type = String::new();
        let net = match response {
            None => NavigationInfo { response_end: Some(elapsed), ..NavigationInfo::default() },
            Some((r, decoded)) => {
                allow_timing = tao_check(&p.origin, p.mode, r);
                let clock = r.nav.as_deref().filter(|_| !VIRTUAL.get()).and_then(|n| Chain::from_start(n, elapsed));
                let (clock, body_end) = clock.map_or((None, None), |(c, end)| (Some(c), end));
                let mut net = network(r, decoded, clock.as_ref(), allow_timing, body_end.unwrap_or(elapsed));
                if clock.is_none() {
                    net.response_start = p.head.as_ref().map(|h| h.at).or(net.response_start);
                }
                if p.strict && r.status >= 400 {
                    net.encoded_body_size = 0;
                    net.decoded_body_size = 0;
                }
                if r.tainting == Tainting::Opaque || (p.mode == RequestMode::Navigate && !same_origin(&p.origin, r)) {
                    net.response_status = 0;
                    net.content_encoding = String::new();
                } else {
                    content_type = r.header("content-type").unwrap_or_default().to_owned();
                }
                net
            }
        };
        let name = p.url.to_string();
        let info = ResourceInfo {
            name,
            initiator: p.initiator,
            start: p.start,
            render_blocking: p.render_blocking,
            allow_timing,
            content_type,
            net,
        };
        let window = p.window.as_ref().map(|w| w.get(cx));
        untra_dom::add_resource_timing(cx, window, info);
    }

    /// [`Load::finish`] ответа с прочитанным телом.
    pub(crate) fn finish_with(&self, cx: &mut Scope<'_, '_>, response: Option<&Response>) {
        self.finish(cx, response.map(|r| (r, r.body.len() as u64)));
    }

    /// [`Load::finish`] по исходу загрузчика: ошибка, брошенный запрос и непрозрачный ответ,
    /// заблокированный ORB, — без сведений ответа.
    pub(crate) fn settle(&self, cx: &mut Scope<'_, '_>, result: Option<&LoadResult>) {
        let response = result.and_then(|r| r.as_ref().ok());
        let blocked = |r: &&Response| r.tainting == Tainting::Opaque && !untra_web::orb::allows(r.status, &r.headers, &r.body);
        self.finish_with(cx, response.filter(|r| !blocked(r)));
    }
}

/// Ответ с недочитанным телом: заявленный размер (`Content-Length`) ничего не значит; `hidden` —
/// снятые заголовки.
fn unfinished(mut response: Response, hidden: &[&str]) -> Response {
    response.headers.retain(|(n, _)| !n.eq_ignore_ascii_case("content-length") && !hidden.iter().any(|h| n.eq_ignore_ascii_case(h)));
    response
}

/// Вся цепочка ответа навигации — источника `origin`: статус и тип видны документу владельца
/// (Chromium `ParentResourceTimingAccess::kReportWithResponseDetails`).
fn same_origin(origin: &str, response: &Response) -> bool {
    let same = |u: &Url| origin != "null" && u.origin().ascii_serialization() == origin;
    response.redirects.iter().chain([&response.url]).all(same)
}

/// Fetch «TAO check» каждого ответа цепочки запроса источника `origin`
/// (`CorsURLLoader::PassesTimingAllowOriginCheck`); провал шага — провал цепочки.
fn tao_check(origin: &str, mode: RequestMode, response: &Response) -> bool {
    let same = |u: &Url| origin != "null" && u.origin().ascii_serialization() == origin;
    let steps = response.nav.as_deref().map_or(&[][..], |n| n.redirects.as_slice());
    // Источник сброшен в непрозрачный: перенаправление чужого ответа на третий источник.
    let mut tainted = false;
    // CORS-запрос уже выходил за свой источник.
    let mut cors = false;
    let hops = &response.redirects;
    for (i, current) in hops.iter().enumerate() {
        cors |= mode == RequestMode::Cors && !same(current);
        let headers = steps.get(i).map_or(&[][..], |s| s.headers.as_slice());
        if !tao_allows(headers, if tainted { "null" } else { origin }) && (tainted || cors || !same(current)) {
            return false;
        }
        let next = hops.get(i + 1).unwrap_or(&response.url);
        tainted |= !same(current) && current.origin() != next.origin();
    }
    tao_allows(&response.headers, if tainted { "null" } else { origin })
        || match mode {
            RequestMode::Navigate => !tainted && same(&response.url),
            _ => response.tainting == Tainting::Basic,
        }
}

/// Сведения навигации главного документа и её начало по часам хоста.
pub(crate) struct Seed {
    pub info: NavigationInfo,
    pub started: Instant,
}

/// Часы хоста цикла событий, отсчитанные от начала навигации (а не от создания среды): окно
/// документа появляется на `elapsed` позже начала, и его `timeOrigin` сдвигается к нему назад.
pub(crate) struct NavigationClock {
    host: HostClock,
    /// Сколько прошло от начала навигации до установки часов.
    offset: Duration,
}

impl NavigationClock {
    pub fn new(started: Instant) -> Self {
        NavigationClock { host: HostClock::new(), offset: started.elapsed() }
    }
}

impl Clock for NavigationClock {
    fn now(&self) -> Duration {
        self.offset + self.host.now()
    }
    fn wait_until(&self, t: Duration) {
        self.host.wait_until(t.saturating_sub(self.offset));
    }
    fn wait_until_woken(&self, t: Duration, wake: &Wake<'_>, real: Option<Instant>) {
        self.host.wait_until_woken(t.saturating_sub(self.offset), wake, real);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::loader::{RedirectTiming, StepTiming};

    /// Шаг с запросом в `request_time`, отправкой через 1 мс и заголовками `headers` мс.
    fn step(request_time: f64, headers: f64) -> StepTiming {
        let times = PhaseTimes {
            request_time,
            dns_start: -1.0,
            dns_end: -1.0,
            connect_start: 0.5,
            ssl_start: -1.0,
            ssl_end: -1.0,
            connect_end: 0.8,
            send_start: 1.0,
            send_end: 1.2,
            receive_headers_start: headers - 1.0,
            receive_headers_end: headers,
            receive_body_end: -1.0,
        };
        StepTiming { times: Some(times), ..StepTiming::default() }
    }

    /// Ответ с перенаправлением своего источника; часы сети начинаются с `epoch`.
    fn response(epoch: f64) -> Response {
        let url = |s: &str| url::Url::parse(s).unwrap();
        Response {
            status: 200,
            status_text: String::new(),
            headers: vec![],
            body: b"x".to_vec(),
            url: url("http://a.test/end"),
            redirects: vec![url("http://a.test/start")],
            tainting: Default::default(),
            nav: Some(Box::new(ResponseTiming {
                version: "HTTP/1.1".into(),
                redirects: vec![RedirectTiming { status: 302, headers: vec![], step: step(epoch, 5.0) }],
                response: step(epoch + 0.006, 20.0),
                ..ResponseTiming::default()
            })),
        }
    }

    fn of(epoch: f64, end: Duration, host_clock: bool) -> NavigationInfo {
        info(Kind { ty: NavigationType::Navigate, form: false }, &response(epoch), end, end, false, host_clock)
    }

    /// Перевод зависит только от разностей замеров и момента ответа по монотонным часам:
    /// начало отсчёта часов сети (другой процесс, другая эпоха) и настенные часы на него не
    /// влияют; конец заголовков итогового ответа — момент ответа.
    #[test]
    fn translation_uses_only_monotonic_differences() {
        let end = Duration::from_millis(50);
        let ms = |d: Option<Duration>| d.map(|d| (d.as_secs_f64() * 1000.0 * 1000.0).round() / 1000.0);
        let marks = |i: &NavigationInfo| {
            [i.redirect_start, i.redirect_end, Some(i.fetch_start), i.connect_start, i.connect_end, i.request_start, i.response_start, i.response_end]
                .map(ms)
        };
        let a = of(3.0, end, true);
        assert_eq!(marks(&a), marks(&of(86_400.25, end, true)));
        // Цепочка 0–5 мс, итоговый запрос с 6 мс, его заголовки 19–20 мс; ответ — на 50 мс.
        assert_eq!(a.redirect_count, 1);
        assert_eq!((ms(a.redirect_start), ms(a.redirect_end), ms(Some(a.fetch_start))), (Some(24.0), Some(29.0), Some(30.0)));
        assert_eq!((ms(a.connect_start), ms(a.request_start), ms(a.response_start), ms(a.response_end)), (Some(30.5), Some(31.0), Some(49.0), Some(50.0)));
        assert_eq!((a.domain_lookup_start, a.ssl_start), (None, None));
    }

    /// Замеры сети длиннее навигации по часам хоста не согласуются с ними: не показываются
    /// (без подгонки к нулю); виртуальное время замеров не берёт.
    #[test]
    fn inconsistent_or_virtual_clock_has_no_network_times() {
        for i in [of(3.0, Duration::from_millis(10), true), of(3.0, Duration::from_millis(50), false)] {
            assert_eq!((i.redirect_count, i.redirect_start, i.fetch_start, i.connect_start, i.request_start), (0, None, Duration::ZERO, None, None));
            assert_eq!((i.response_start, i.next_hop_protocol.as_str()), (i.response_end, "http/1.1"));
        }
    }
}
