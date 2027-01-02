//! Загрузки подресурсов элементов (`untra_dom::ResourceHost`) и сканера предзагрузки:
//! таблицы стилей, изображения, предзагрузки `link` (`as=script`, `as=fetch`, `as=font`,
//! `as=track`, `rel=prefetch`) и ресурсы `<audio>`/`<video>`. Ответ (после ORB у непрозрачных)
//! уходит документу (`untra_dom::subresource_done`, у медиа — `untra_dom::media_done`): события
//! `load`/`error` элементов; содержимое применяет `untra-dom`.

use crate::fetcher::{CancelOnDrop, StreamAbandon, StreamCancel};
use crate::loader::{
    CacheMode, Cancel, CredentialsMode, Destination, Flow, LoadError, LoadResult, RedirectMode, ReferrerPolicy, Reply, Request, RequestMode,
    RequestSource, ResourceLoader, StreamMsg, StreamTx, referrer_by,
};
use std::sync::Arc;
use crate::loader::Tainting;
use crate::navtiming::Load;
use untra_dom::{CrossOrigin, Delivery, Fetch, MediaLoad, MediaResponse, Subresource, TrackLoad, Window};
use untra_js::event_loop::{self, TaskSource};
use untra_js::{Gc, Root, Scope};
use untra_web::orb;
use url::Url;

/// Начало тела медиа, которое нужно документу (Chromium `net::kMaxBytesToSniff`: столько смотрит
/// ORB сетевого сервиса; сигнатуре контейнера хватает меньшего).
pub(crate) const MEDIA_SNIFF: usize = 1024;

/// Хозяин загрузок подресурсов страницы.
pub(crate) struct Resources {
    pub(crate) loader: Option<Arc<dyn ResourceLoader>>,
}

impl untra_dom::ResourceHost for Resources {
    fn stylesheet<'s>(&self, cx: &mut Scope<'s, '_>, window: Gc<'s, Window>, fetch: Fetch) {
        let policy = fetch.referrer_policy.as_deref().and_then(ReferrerPolicy::parse).or_else(|| document_policy(window));
        let initiator = link_initiator();
        let mut request = request(cx, window, fetch.url.clone(), Destination::Style, fetch.cross_origin, policy);
        // `@import`: реферер — адрес таблицы с правилом (Blink `StyleRuleImport::RequestStyleSheet`).
        if let Some(parent) = &fetch.referrer {
            request.referrer = referrer_by(request.referrer_policy, parent, &request.url);
        }
        let load = record(cx, window, &request, &fetch);
        let url = request.url.clone();
        let reply = deliver(cx, window, Subresource::Style, fetch.cross_origin, url, initiator.clone(), load.clone());
        let reply = crate::netlog_origin::mark(cx, Some(window), "parser", fetch.referrer.as_ref(), reply);
        self.send(cx, window, request, reply, &initiator, &load);
    }

    fn image<'s>(&self, cx: &mut Scope<'s, '_>, window: Gc<'s, Window>, fetch: Fetch) {
        let policy = fetch.referrer_policy.as_deref().and_then(ReferrerPolicy::parse_legacy).or_else(|| document_policy(window));
        let mut request = request(cx, window, fetch.url.clone(), Destination::Image, fetch.cross_origin, policy);
        // `url()` таблицы: реферер — адрес таблицы (Blink `CSSImageValue::PrepareFetch`).
        if let Some(sheet) = &fetch.referrer {
            request.referrer = referrer_by(request.referrer_policy, sheet, &request.url);
        }
        let load = record(cx, window, &request, &fetch);
        let (url, initiator) = (request.url.clone(), crate::csp::Initiator::NONE);
        let reply = deliver(cx, window, Subresource::Image, fetch.cross_origin, url, initiator.clone(), load.clone());
        let reply = crate::netlog_origin::mark(cx, Some(window), "parser", fetch.referrer.as_ref(), reply);
        self.send(cx, window, request, reply, &initiator, &load);
    }

    /// Ресурс `<audio>`/`<video>`: `Destination::Audio`/`Video`, режим по `crossorigin` (Blink
    /// `WebMediaPlayerImpl`, `UrlData::CorsMode`: без атрибута — `no-cors`), политика реферера
    /// документа; `Range` ставит сеть. Ответ — потоком: заголовки и начало тела (до
    /// [`MEDIA_SNIFF`] байт, у статуса не 200/206 — без тела) уходят задачей `Networking` в
    /// `untra_dom::media_done` (ORB, статус и контейнер проверяет документ), затем загрузка
    /// отменяется (как приостановка игрока Chrome после метаданных; долг — SPEC). Ошибка сети до
    /// первых байт, отброшенный ответ, не `http(s)` и не `blob:`, нет загрузчика — `None`.
    fn media<'s>(&self, cx: &mut Scope<'s, '_>, window: Gc<'s, Window>, fetch: Fetch, video: bool, load: MediaLoad) {
        let destination = if video { Destination::Video } else { Destination::Audio };
        // Цикл не простаивает, пока начало ответа не пришло и загрузка не отменена.
        let hold = event_loop::remote(cx, TaskSource::Networking, |_, _: Option<()>| Ok(()));
        let stop = StreamCancel(Cancel::default(), Flow::new(hold));
        // Обработчик брошен циклом (страница закрыта) — загрузка отменяется.
        let guard = StreamAbandon(stop.clone());
        let mut request = request(cx, window, fetch.url, destination, fetch.cross_origin, document_policy(window));
        let csp = untra_dom::csp_policies(cx, window);
        let allowed = crate::csp::allow(cx, &csp, destination, &request.url, &crate::csp::Initiator::NONE);
        // Запрет CSP записи не даёт: медиа проверяет его до загрузчика ресурсов (Blink
        // `HTMLMediaElement::IsSafeToLoadURL`; замер Chrome 157).
        let record =
            if allowed { Load::any_world(cx, Some(window), &request, fetch.initiator, fetch.render_blocking) } else { Load::none() };
        let mut load = Some(load);
        let mut head: Option<MediaResponse> = None;
        let redirects = csp.clone();
        let tx = event_loop::channel(cx, TaskSource::Networking, move |cx, m: StreamMsg| {
            if load.is_none() {
                return Ok(());
            }
            let response = match m {
                StreamMsg::Head(Err(_)) => {
                    record.finish(cx, None);
                    Some(None)
                }
                StreamMsg::Head(Ok(resp))
                    if !crate::csp::allow_redirects(cx, &redirects, destination, &resp, &crate::csp::Initiator::NONE) =>
                {
                    record.finish(cx, None);
                    Some(None)
                }
                StreamMsg::Head(Ok(mut resp)) => {
                    record.head(cx, &resp);
                    record.data(resp.body.len());
                    let (status, mut body) = (resp.status, std::mem::take(&mut resp.body));
                    let headers = resp.headers.clone();
                    let opaque = resp.tainting == Tainting::Opaque;
                    guard.0.1.drain(body.len());
                    if !matches!(status, 200 | 206) {
                        body.clear();
                    }
                    let r = MediaResponse { status, opaque, headers, body };
                    if !matches!(status, 200 | 206) || r.body.len() >= MEDIA_SNIFF {
                        Some(Some(r))
                    } else {
                        head = Some(r);
                        None
                    }
                }
                StreamMsg::Data(bytes) => {
                    guard.0.1.drain(bytes.len());
                    record.data(bytes.len());
                    let Some(r) = head.as_mut() else { return Ok(()) };
                    r.body.extend_from_slice(&bytes);
                    (r.body.len() >= MEDIA_SNIFF).then(|| head.take())
                }
                // Конец или срыв тела: что пришло — демуксеру (срыв до первых байт — ошибка сети).
                StreamMsg::End(totals) => {
                    record.end(cx, totals);
                    Some(head.take())
                }
                StreamMsg::Failed(_, totals) => {
                    record.broken(cx, totals);
                    Some(head.take().filter(|r| !r.body.is_empty()))
                }
            };
            if let Some(mut response) = response {
                if let Some(r) = &mut response {
                    r.body.truncate(MEDIA_SNIFF);
                }
                guard.0.cancel();
                if let Some(load) = load.take() {
                    untra_dom::media_done(cx, load, response);
                }
            }
            Ok(())
        });
        let tx = StreamTx::new(tx, stop.1.clone());
        // `WebAssociatedURLLoaderImpl::LoadAsynchronously` → `ThreadableLoader` кадра → подсказки
        // `FrameFetchContext::AddClientHintsIfNecessary` (`frame_fetch_context.cc:1001`).
        request.client_hints = hints(cx, window);
        match &self.loader {
            Some(loader) if allowed && (fetchable(&request.url) || local(cx, window, &request.url)) => {
                let reply = Reply::to_stream(tx).with_cancel(stop.0.clone());
                loader.start(request, crate::netlog_origin::mark(cx, Some(window), "parser", None, reply));
            }
            _ if allowed && request.url.scheme() == "blob" => {
                Reply::to_stream(tx).with_cancel(stop.0.clone()).send(crate::scripts::blob_response(&request));
            }
            // Передатчик брошен без ответа — ошибка сети.
            _ => drop(tx),
        }
    }

    /// Предзагрузка `link` (Blink `DetermineRequestDestination`): `as=script` — `Script`,
    /// `as=fetch` — `Empty` (`kRaw` → `empty`), `as=font` — `Font`, `as=track` — `Track`;
    /// `rel=prefetch` — `Prefetch` (Blink `PreloadHelper::PrefetchIfNeeded`, `Sec-Purpose` ставит
    /// сеть). Режим по `crossorigin` (Blink `PreloadHelper::PreloadIfNeeded`/`PrefetchIfNeeded`:
    /// без атрибута — `no-cors`).
    fn link<'s>(&self, cx: &mut Scope<'s, '_>, window: Gc<'s, Window>, fetch: Fetch, kind: Subresource) {
        let destination = match kind {
            Subresource::Script => Destination::Script,
            Subresource::Fetch => Destination::Empty,
            Subresource::Font => Destination::Font,
            Subresource::Track => Destination::Track,
            Subresource::Prefetch => Destination::Prefetch,
            // Таблица стилей и изображение идут через `stylesheet`/`image`.
            Subresource::Style | Subresource::Image => return,
        };
        let policy = fetch.referrer_policy.as_deref().and_then(ReferrerPolicy::parse).or_else(|| document_policy(window));
        let initiator = link_initiator();
        let request = request(cx, window, fetch.url.clone(), destination, fetch.cross_origin, policy);
        let load = record(cx, window, &request, &fetch);
        let reply = deliver(cx, window, kind, fetch.cross_origin, request.url.clone(), initiator.clone(), load.clone());
        let reply = crate::netlog_origin::mark(cx, Some(window), "parser", fetch.referrer.as_ref(), reply);
        self.send(cx, window, request, reply, &initiator, &load);
    }

    /// Шрифт `@font-face` (Blink `CSSFontFaceSrcValue::Fetch`, `FontResource::Fetch`):
    /// `Destination::Font`, режим по `crossorigin()` грани (без модификатора dom задаёт
    /// `anonymous`: `cors`, учётные данные того же происхождения); реферер — адрес таблицы с
    /// правилом и её политика (`MojoReferrerPolicyResolveDefault`), у `<style>` — документ, политика
    /// модификатора `referrerpolicy()` — выше. Срочность и заголовки назначения ставит сеть.
    fn font<'s>(&self, cx: &mut Scope<'s, '_>, window: Gc<'s, Window>, fetch: Fetch) {
        let policy = fetch.referrer_policy.as_deref().and_then(ReferrerPolicy::parse).or_else(|| document_policy(window));
        let mut request = request(cx, window, fetch.url.clone(), Destination::Font, fetch.cross_origin, policy);
        if let Some(sheet) = &fetch.referrer {
            request.referrer = referrer_by(request.referrer_policy, sheet, &request.url);
        }
        let load = record(cx, window, &request, &fetch);
        let (url, initiator) = (request.url.clone(), crate::csp::Initiator::NONE);
        let reply = deliver(cx, window, Subresource::Font, fetch.cross_origin, url, initiator.clone(), load.clone());
        let reply = crate::netlog_origin::mark(cx, Some(window), "parser", fetch.referrer.as_ref(), reply);
        self.send(cx, window, request, reply, &initiator, &load);
    }

    /// Файл `<track>` (Blink `TextTrackLoader::Load`): `Destination::Track`, без `crossorigin` —
    /// режим `same-origin` (чужой адрес отсекает документ до запроса, редирект на него — сеть:
    /// [`untra_dom::track_denied`]), с ним — `cors`. Тело
    /// уходит документу при любом статусе и типе (`RawResource::ShouldIgnoreHTTPStatusCodeErrors`).
    fn track<'s>(&self, cx: &mut Scope<'s, '_>, window: Gc<'s, Window>, fetch: Fetch, load: TrackLoad) {
        let mut request = request(cx, window, fetch.url.clone(), Destination::Track, fetch.cross_origin, document_policy(window));
        if fetch.cross_origin.is_none() {
            request.mode = RequestMode::SameOrigin;
        }
        let record = record(cx, window, &request, &fetch);
        let (csp, initiator, done) = (untra_dom::csp_policies(cx, window), crate::csp::Initiator::NONE, record.clone());
        let reply = reply_to(cx, window, false, move |cx, r| {
            let initiator = crate::csp::Initiator::NONE;
            let r = match r {
                Some(Err(LoadError(e))) if e.starts_with(SAME_ORIGIN_BLOCKED) => {
                    done.finish(cx, None);
                    untra_dom::track_denied(cx, load, &e[SAME_ORIGIN_BLOCKED.len()..]);
                    return Ok(());
                }
                r => r.and_then(Result::ok).filter(|r| crate::csp::allow_redirects(cx, &csp, Destination::Track, r, &initiator)),
            };
            done.finish(cx, r.as_ref().map(|r| (r, r.body.len() as u64)));
            untra_dom::track_done(cx, load, r.map(|r| r.body));
            Ok(())
        });
        self.send(cx, window, request, reply, &initiator, &record);
    }
}

/// Начало текста отказа сети по режиму `same-origin` (`NetError::Blocked`, `Display`: «request
/// blocked: …»), дальше — URL шага.
const SAME_ORIGIN_BLOCKED: &str = "request blocked: same-origin mode, different origin: ";

impl Resources {
    /// Запрос в сеть, у `blob:` — ответ хранилища blob URL на месте
    /// ([`crate::scripts::blob_response`]); без загрузчика, прочие схемы или запрет CSP окна — ответ
    /// отброшен (ошибка сети). Запрет CSP даёт запись загрузки `load` сразу (Blink
    /// `ResourceFetcher::CreateResourceForBlockedRequest`).
    fn send<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        window: Gc<'s, Window>,
        request: Request,
        reply: Reply,
        initiator: &crate::csp::Initiator,
        load: &Load,
    ) {
        let mut request = request;
        request.client_hints = hints(cx, window);
        let csp = untra_dom::csp_policies(cx, window);
        if !crate::csp::allow(cx, &csp, request.destination, &request.url, initiator) {
            return load.finish(cx, None);
        }
        if request.url.scheme() == "blob" {
            return reply.send(crate::scripts::blob_response(&request));
        }
        if let Some(loader) = &self.loader
            && (fetchable(&request.url) || local(cx, window, &request.url))
        {
            loader.start(request, crate::netlog_origin::mark(cx, Some(window), "parser", None, reply));
        }
    }
}

/// Загрузка запроса `fetch` окна; без записи — [`Fetch::untimed`].
fn record<'s>(cx: &mut Scope<'s, '_>, window: Gc<'s, Window>, request: &Request, fetch: &Fetch) -> Load {
    if fetch.untimed {
        return Load::none();
    }
    Load::new(cx, Some(window), request, fetch.initiator, fetch.render_blocking)
}

/// Сведения CSP запроса элемента `link` (таблица стилей, предзагрузка; Blink
/// `LinkLoadParameters`): `nonce` и `integrity` атрибутов, у `@import` — пусто; `link` от
/// разборщика — `kParserInserted` (`link_loader.cc:136`: `'strict-dynamic'` его запрещает).
fn link_initiator() -> crate::csp::Initiator {
    let attrs = untra_dom::take_link_attrs();
    crate::csp::Initiator::element(attrs.nonce, attrs.integrity, attrs.parser_inserted)
}

/// Идёт ли запрос подресурса в сеть: `http(s)`. `data:` Chrome разбирает сам; на `blob:` отвечает
/// хранилище blob URL ([`Resources::send`]); `file:` — [`local`].
pub(crate) fn fetchable(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
}

/// Локальный подресурс: `file:` у документа, загруженного из `file:`. `about:`-кадры такого документа
/// файлов не получают (долг).
fn local<'s>(cx: &mut Scope<'s, '_>, window: Gc<'s, Window>, url: &Url) -> bool {
    url.scheme() == "file" && window.url(cx).scheme() == "file"
}

/// Подсказки подресурса документа окна `window` (ADR 120).
pub(crate) fn hints<'s>(cx: &mut Scope<'s, '_>, window: Gc<'s, Window>) -> Option<untra_dom::client_hints_delegate::HintsPolicy> {
    Some(untra_dom::client_hints_delegate::subresource(cx, window))
}

/// Подсказки запроса воркера с происхождением `initiator`: только `Save-Data`, и при `Accept-CH` (Blink
/// `WorkerFetchContext::AddAdditionalRequestHeaders` — политики разрешений у воркера нет; главный скрипт —
/// `UpdateAdditionalHeadersForBrowserInitiatedRequest`). Верхний уровень — инициатор: по нему сеть берёт раздел
/// cookies, кэша и соединений.
pub(crate) fn worker_hints(initiator: &str) -> untra_dom::client_hints_delegate::HintsPolicy {
    use untra_dom::client_hints_delegate::{HintAllow, HintsPolicy};
    let save_data = HintAllow { name: "save-data".into(), all: true, origins: Vec::new() };
    HintsPolicy { top: initiator.into(), enabled: Vec::new(), allow: vec![save_data] }
}

/// Подсказки запроса `request` текущего глобального объекта: окна или воркера.
pub(crate) fn current_hints(cx: &mut Scope<'_, '_>, request: &Request) -> Option<untra_dom::client_hints_delegate::HintsPolicy> {
    match untra_js::current_global(cx).and_then(|g| g.downcast::<Window>()) {
        Some(window) => hints(cx, window),
        None => Some(worker_hints(request.initiator.as_deref().unwrap_or("null"))),
    }
}

/// Политика реферера документа окна — у запроса без своей (Blink `SetReferrer`,
/// `resource_request_utils.cc`).
pub(crate) fn document_policy(window: Gc<'_, Window>) -> Option<ReferrerPolicy> {
    window.referrer_policy().and_then(ReferrerPolicy::parse)
}

/// Запрос подресурса документа окна `window` (HTML «create a potential-CORS request»): без
/// `crossorigin` — `no-cors` с учётными данными, `anonymous` — `cors` того же происхождения,
/// `use-credentials` — `cors` с учётными данными. Политика `None` — `strict-origin-when-cross-origin`.
pub(crate) fn request<'s>(
    cx: &mut Scope<'s, '_>,
    window: Gc<'s, Window>,
    url: Url,
    destination: Destination,
    cross_origin: Option<CrossOrigin>,
    policy: Option<ReferrerPolicy>,
) -> Request {
    let (mode, credentials) = match cross_origin {
        None => (RequestMode::NoCors, CredentialsMode::Include),
        Some(CrossOrigin::Anonymous) => (RequestMode::Cors, CredentialsMode::SameOrigin),
        Some(CrossOrigin::UseCredentials) => (RequestMode::Cors, CredentialsMode::Include),
    };
    let referrer_policy = policy.unwrap_or_default();
    // `origin_text` документа `file:` — `null`, как у `data:`: локальному подресурсу нужен свой признак.
    let initiator = if local(cx, window, &url) { "file://".into() } else { window.origin_text(cx) };
    Request {
        referrer: Window::outgoing_referrer(window, cx).and_then(|doc| referrer_by(referrer_policy, &doc, &url)),
        url,
        method: "GET".into(),
        headers: Vec::new(),
        body: None,
        destination,
        mode,
        initiator: Some(initiator),
        credentials,
        redirect: RedirectMode::Follow,
        async_or_defer: false,
        synchronous: false,
        source: RequestSource::Fetch,
        use_cors_preflight: false,
        agent: None,
        exempt_headers: Vec::new(),
        referrer_policy,
        ancestors: Vec::new(),
        user_activation: false,
        body_from_history: false,
        downloads_sandboxed: false,
        cache: CacheMode::Default,
        client_hints: None,
    }
}

/// Политика реферера из заголовка `Referrer-Policy` (все поля через запятую; Blink
/// `SecurityPolicy::ReferrerPolicyFromHeaderValue` с `kDoNotSupportReferrerPolicyLegacyKeywords`):
/// последнее известное слово в нижнем регистре; неизвестное слово с символом вне `[A-Za-z-]`
/// отбрасывает весь заголовок.
pub(crate) fn header_referrer_policy(value: &str) -> Option<String> {
    let mut policy = None;
    for token in value.split(',').map(|t| t.trim_matches(|c: char| matches!(c, '\t'..='\r' | ' '))) {
        if ReferrerPolicy::parse(token).is_some() {
            policy = Some(token.to_ascii_lowercase());
        } else if !token.bytes().all(|b| b.is_ascii_alphabetic() || b == b'-') {
            return None;
        }
    }
    policy
}

/// Ответ подресурса `kind` окна `window` — документу задачей `Networking`
/// (`untra_dom::subresource_done`); отброшенный ответ и ошибка сети — `None`, непрозрачный ответ,
/// заблокированный ORB, — тоже: у всех назначений подресурсов, кроме `empty`, Chromium
/// (`OpaqueResponseBlockingAnalyzer::ShouldHandleBlockedResponseAs`) делает блок сетевой ошибкой;
/// у `empty` (предзагрузка `as=fetch` и `rel=prefetch`) — пустой ответ с тем же статусом
/// (`URLLoader::BlockResponseForOrb`: заголовки сняты, тело пусто). Шаги редиректа проверяет CSP
/// со сведениями элемента `initiator` (`nonce` действует и после редиректа). Запись загрузки `load`
/// — до событий элемента.
pub(crate) fn deliver<'s>(
    cx: &mut Scope<'s, '_>,
    window: Gc<'s, Window>,
    kind: Subresource,
    cross_origin: Option<CrossOrigin>,
    url: Url,
    initiator: crate::csp::Initiator,
    load: Load,
) -> Reply {
    let csp = untra_dom::csp_policies(cx, window);
    // `img` из `pagehide`, `visibilitychange` или `unload` — keepalive (Blink
    // `ImageLoader::DoUpdateFromElement`, `page_is_being_dismissed`).
    let keepalive = kind == Subresource::Image && window.page_dismissal(cx);
    let root = Root::new(window);
    reply_to(cx, window, keepalive, move |cx, r| {
        let destination = crate::csp::subresource(kind);
        let r = r.and_then(Result::ok).filter(|r| crate::csp::allow_redirects(cx, &csp, destination, r, &initiator));
        let blocked =
            r.as_ref().is_some_and(|r| r.tainting == Tainting::Opaque && !orb::allows(r.status, &r.headers, &r.body));
        // Блок ORB — ошибка сети; у назначения `empty` — ответ без тела.
        let r = r.filter(|_| !blocked || matches!(kind, Subresource::Fetch | Subresource::Prefetch));
        load.finish(cx, r.as_ref().map(|r| (r, if blocked { 0 } else { r.body.len() as u64 })));
        let delivery = r.map(|resp| {
            if blocked {
                return Delivery { status: resp.status, url: Some(resp.url), ..Delivery::default() };
            }
            Delivery {
                status: resp.status,
                content_type: resp.header("content-type").map(str::to_owned),
                nosniff: orb::nosniff(&resp.headers),
                cors_same_origin: resp.tainting != Tainting::Opaque,
                referrer_policy: resp.header_combined("referrer-policy").as_deref().and_then(header_referrer_policy),
                url: Some(resp.url),
                body: resp.body,
            }
        });
        let window = root.get(cx);
        untra_dom::subresource_done(cx, window, kind, cross_origin, &url, delivery);
        Ok(())
    })
}

/// Ответ загрузки документа окна `window` задачей `Networking`. Загрузка принадлежит документу, а не
/// скрипту, который её начал (Blink `ResourceFetcher` документа): доставка ждёт в контексте окна и
/// снимается с ним — запрос отменяется, кроме `keepalive`. Окно без контекста — в текущем.
fn reply_to<'s, F>(cx: &mut Scope<'s, '_>, window: Gc<'s, Window>, keepalive: bool, done: F) -> Reply
where
    F: for<'a, 'i> FnOnce(&mut Scope<'a, 'i>, Option<LoadResult>) -> Result<(), untra_js::JsValue<'a>> + 'static,
{
    let cancel = Cancel::default();
    let abandon = (!keepalive).then(|| CancelOnDrop(cancel.clone()));
    let mut wait = Some(move |cx: &mut Scope<'_, '_>| {
        event_loop::remote(cx, TaskSource::Networking, move |cx, r: Option<LoadResult>| {
            let _abandon = abandon;
            done(cx, r)
        })
    });
    let mut start = |cx: &mut Scope<'_, '_>| wait.take().map(|wait| wait(cx));
    let remote = untra_js::with_main_world_of(cx, window, &mut start).flatten().or_else(|| start(cx));
    Reply::to_loop(remote.expect("один вызов")).with_cancel(cancel).with_keepalive(keepalive)
}

#[cfg(test)]
mod tests {
    use super::header_referrer_policy;

    #[test]
    fn referrer_policy_header() {
        let p = |v: &str| header_referrer_policy(v);
        assert_eq!(p("no-referrer, Origin").as_deref(), Some("origin"));
        // Неизвестные, пустые и устаревшие слова пропускаются.
        assert_eq!(p("\torigin , , never, some-thing").as_deref(), Some("origin"));
        assert_eq!(p("unknown"), None);
        assert_eq!(p(""), None);
        // Символ вне `[A-Za-z-]` у неизвестного слова — весь заголовок недействителен.
        assert_eq!(p("origin, un_known"), None);
        assert_eq!(p("max-age=1, origin"), None);
        assert_eq!(p("no-referrer origin, origin"), None);
        assert_eq!(p("origin, \u{a0}same-origin"), None);
    }
}
