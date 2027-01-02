//! Запрос подресурса по Fetch (ADR 030): состояние по шагам редиректов и
//! вычисляемое на каждом шаге — `sec-fetch-site`, `origin`, `referer`,
//! учётные данные и контекст SameSite cookies, надёжность URL для client hints,
//! `sec-fetch-*` и `accept-encoding`.

use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
};

use untra_url::{Origin, Url};

use crate::{Credentials, Destination, NetError, RedirectMode, ReferrerPolicy, RequestMode, ResponseTainting as Tainting, Subresource};

/// Наибольшая длина реферера (Referrer Policy; Chrome `kMaxReferrerLength`):
/// длиннее — только происхождение.
const MAX_REFERRER: usize = 4096;

/// Срочность и инкрементальность по умолчанию (RFC 9218 §4): такой приоритет
/// Chrome заголовком не посылает.
const DEFAULT_PRIORITY: (u8, bool) = (3, false);

/// Состояние запроса подресурса между шагами редиректов.
pub(crate) struct State<'a> {
    sub: &'a Subresource,
    /// Происхождение запроса (инициатор).
    origin: Origin,
    /// Fetch «URL list»: все URL цепочки, включая текущий.
    chain: Vec<Url>,
    /// Fetch «tainted origin flag»: `origin` сериализуется как `null`.
    tainted: bool,
    tainting: Tainting,
    /// Текущий реферер (после применения политики на прошлом шаге).
    referrer: Option<Url>,
    policy: ReferrerPolicy,
    /// Заголовки автора без запрещённых, имена строчные, одно имя — одна строка.
    author: Vec<(String, String)>,
    /// Сайт верхнего уровня; чужой для инициатора — «site for cookies» пуст
    /// (предок кадра межсайтовый), подресурс всегда межсайтовый.
    top: Option<Origin>,
}

/// Вычисленное для одного шага (текущего URL).
pub(crate) struct Hop {
    pub fetch_site: &'static str,
    pub origin: Option<String>,
    pub referrer: Option<String>,
    /// Fetch «includeCredentials»: `cookie` в запрос и `Set-Cookie` из ответа.
    pub credentials: bool,
    /// Контекст cookies: тот же схемный сайт, что у документа (верхний уровень:
    /// «site for cookies» — сайт инициатора).
    pub same_site: bool,
    /// Потенциально надёжный URL: client hints и `sec-fetch-*` посылаются только ему.
    pub trustworthy: bool,
    /// `sec-fetch-storage-access` (см. [`storage_access`]).
    pub storage_access: Option<&'static str>,
    /// Криптографическая схема или localhost: полный `accept-encoding`.
    pub secure_encoding: bool,
    /// Хост URL: от него зависит шум `rtt`/`downlink`.
    pub host: String,
    /// Заголовки автора (см. [`author_headers`]).
    pub author: Vec<(String, String)>,
    /// `Range` идёт после заголовков Blink, на месте сетевого стека ([`range_after_cache`]);
    /// выставляет вызывающий, знающий метод и режим кэша.
    pub range_tail: bool,
    /// Нужен предварительный запрос CORS (Fetch «CORS-preflight flag» при
    /// tainting `cors`).
    pub preflight: Option<Preflight>,
}

/// Что спрашивает предварительный запрос и ключ его кэша.
pub(crate) struct Preflight {
    /// `Access-Control-Request-Method`.
    pub method: String,
    /// `Access-Control-Request-Headers`: Fetch «CORS-unsafe request-header
    /// names» — строчные, по возрастанию байтов, без повторов.
    pub headers: Vec<String>,
    /// Ключ кэша: сериализованное происхождение и URL без фрагмента;
    /// `None` — происхождение испорчено (`null`), результат не кэшируется
    /// (Chromium `kCorsPreflightCacheKeyTaintedOrigin`).
    pub key: Option<(String, String)>,
}

impl<'a> State<'a> {
    pub(crate) fn new(sub: &'a Subresource) -> Result<State<'a>, NetError> {
        let origin = parse_origin(&sub.initiator)?;
        let referrer = match &sub.referrer {
            Some(r) => Some(parse_url(r).ok_or_else(|| NetError::InvalidUrl(format!("referrer {r}")))?),
            None => None,
        };
        Ok(State {
            sub,
            origin,
            chain: Vec::new(),
            tainted: false,
            tainting: Tainting::Basic,
            referrer,
            policy: sub.referrer_policy,
            author: request_headers(sub),
            top: None,
        })
    }

    /// Mixed content: подресурс защищённого документа по `http://` к не
    /// надёжному узлу. Image/audio/video — «optionally blockable»: первый URL
    /// автоповышается до `https` (не для IP-адресов), `Some(новый URL)`.
    pub(crate) fn upgraded(&self, url: &Url) -> Option<Url> {
        if !self.mixed(url) || !matches!(self.sub.destination, Destination::Image | Destination::Audio | Destination::Video) {
            return None;
        }
        if host_ip(url.host()).is_some() {
            return None;
        }
        let mut u = parse_url(&url.as_str().replacen("http:", "https:", 1))?;
        // Порт по умолчанию http (80) при смене схемы не переносится.
        if url.has_port() && url.port() == 80 {
            u = parse_url(&u.as_str().replacen(":80", "", 1))?;
        }
        Some(u)
    }

    fn mixed(&self, url: &Url) -> bool {
        matches!(&self.origin, Origin::Tuple { scheme, .. } if scheme == "https") && url.protocol_is("http") && !potentially_trustworthy(url)
    }

    /// Сайт верхнего уровня кадра (`FetchRequest::top_frame`): Chromium
    /// `ComputeSiteForCookies` — пусто, если предок другого сайта.
    pub(crate) fn with_top_frame(mut self, top: Option<&str>) -> Result<State<'a>, NetError> {
        self.top = top.map(parse_origin).transpose()?;
        Ok(self)
    }

    /// Fetch «response tainting» после последнего шага.
    pub(crate) fn tainting(&self) -> Tainting {
        self.tainting
    }

    /// Fetch «CORS check» ответа шага (`cors`: итоговый ответ и каждый
    /// редирект): одно значение `Access-Control-Allow-Origin` — `*` без
    /// учётных данных или происхождение запроса; с `include` — ещё
    /// `Access-Control-Allow-Credentials: true`. Не `cors` — проверки нет.
    pub(crate) fn cors_check(&self, headers: &http::HeaderMap) -> Result<(), NetError> {
        if self.tainting != Tainting::Cors {
            return Ok(());
        }
        let fail = |why: &str| Err(NetError::Blocked(format!("CORS check: {why}")));
        let mut acao = headers.get_all("access-control-allow-origin").iter();
        let (Some(origin), None) = (acao.next(), acao.next()) else {
            return fail("no single Access-Control-Allow-Origin");
        };
        let include = self.sub.credentials == Credentials::Include;
        if !include && origin.as_bytes() == b"*" {
            return Ok(());
        }
        if origin.as_bytes() != self.serialized_origin().as_bytes() {
            return fail("Access-Control-Allow-Origin does not match the origin");
        }
        if include && headers.get("access-control-allow-credentials").map(|v| v.as_bytes()) != Some(b"true") {
            return fail("no Access-Control-Allow-Credentials: true");
        }
        Ok(())
    }

    /// Fetch «byte-serializing a request origin».
    fn serialized_origin(&self) -> String {
        if self.tainted {
            "null".to_string()
        } else {
            self.origin.serialize()
        }
    }

    /// Fetch «main fetch» и «HTTP-network-or-cache fetch» для текущего URL `url`
    /// (первый шаг или после редиректа): режим, tainting, реферер, `origin`,
    /// учётные данные, `sec-fetch-site`.
    pub(crate) fn hop(&mut self, url: &Url, method: &str) -> Result<Hop, NetError> {
        self.chain.push(url.clone());
        let target = Origin::from_url(url);
        // Blockable mixed content (скрипты, стили, fetch и прочее) — отказ до сети;
        // image/audio/video повышены до https до первого шага (`upgraded`).
        // IP-адрес не повышается и блокируется для всех назначений
        // (`MixedContentChecker`: `!strict && !HostIsIPAddress()`).
        if self.mixed(url)
            && !(matches!(self.sub.destination, Destination::Image | Destination::Audio | Destination::Video)
                && host_ip(url.host()).is_none())
        {
            return Err(NetError::Blocked(format!("mixed content: {url}")));
        }
        if !(same_origin(&target, &self.origin) && self.tainting == Tainting::Basic) {
            self.tainting = match self.sub.mode {
                RequestMode::SameOrigin => {
                    return Err(NetError::Blocked(format!(
                        "same-origin mode, different origin: {url}"
                    )));
                }
                RequestMode::NoCors if self.sub.redirect != RedirectMode::Follow => {
                    return Err(NetError::Blocked(format!(
                        "no-cors mode to another origin without following redirects: {url}"
                    )));
                }
                RequestMode::NoCors => Tainting::Opaque,
                RequestMode::Cors => Tainting::Cors,
            };
        }
        let preflight = if self.tainting == Tainting::Cors {
            let headers = cors_unsafe_names(&self.author);
            // Fetch «HTTP fetch» шаг 4.1 (Chromium `NeedsPreflight`,
            // `kCorsWithForcedPreflight`).
            (self.sub.use_cors_preflight || !cors_safelisted_method(method) || !headers.is_empty()).then(|| {
                let mut wire = url.clone();
                wire.remove_fragment_identifier();
                Preflight {
                    method: method.to_string(),
                    headers,
                    key: (!self.tainted).then(|| (self.serialized_origin(), wire.as_str().to_string())),
                }
            })
        } else {
            None
        };
        let credentials = match self.sub.credentials {
            Credentials::Include => true,
            Credentials::SameOrigin => self.tainting == Tainting::Basic,
            Credentials::Omit => false,
        };
        self.referrer = self
            .referrer
            .take()
            .and_then(|r| referrer(self.policy, &r, url))
            .and_then(|r| parse_url(&r));
        let same_site = same_site(&target, &self.origin)
            && self.top.as_ref().is_none_or(|t| !t.is_opaque() && same_site(&target, t) && same_site(&self.origin, t));
        let trustworthy = potentially_trustworthy(url);
        Ok(Hop {
            fetch_site: fetch_site(&self.origin, &self.chain),
            origin: self.origin_header(url, method),
            referrer: self.referrer.as_ref().map(Url::to_string),
            credentials,
            same_site,
            trustworthy,
            storage_access: storage_access(self.sub.credentials == Credentials::Include, trustworthy, same_site),
            secure_encoding: url.protocol_is("https") || is_localhost(url),
            host: url.host().to_string(),
            author: self.author.clone(),
            range_tail: false,
            preflight,
        })
    }

    /// Fetch «HTTP-redirect fetch» шаг 12 (Chromium `RedirectUtil::UpdateHttpRequest`):
    /// редирект сменил метод (на GET) — тело снято, и заголовки тела автора
    /// («request-body-header name») тоже. `content-length` — не автора: его
    /// ставит клиент только при теле или у POST/PUT.
    pub(crate) fn drop_body_headers(&mut self) {
        const BODY: &[&str] = &["content-encoding", "content-language", "content-location", "content-type"];
        self.author.retain(|(n, _)| !BODY.contains(&n.as_str()));
    }

    /// Fetch «HTTP-redirect fetch» шаги 11–14 перед переходом `from` → `to`:
    /// учётные данные в URL, флаг испорченного происхождения, политика реферера
    /// из `Referrer-Policy` ответа.
    pub(crate) fn redirect(
        &mut self,
        from: &Url,
        to: &Url,
        policy_header: Option<&str>,
    ) -> Result<(), NetError> {
        let to_origin = Origin::from_url(to);
        let from_origin = Origin::from_url(from);
        if to.includes_credentials()
            && ((self.sub.mode == RequestMode::Cors && !same_origin(&to_origin, &self.origin))
                || self.tainting == Tainting::Cors)
        {
            return Err(NetError::Blocked(format!(
                "credentials in the redirect URL: {to}"
            )));
        }
        // Fetch «HTTP-redirect fetch» шаг 14: чужое происхождение — снять
        // `authorization` автора (CORS non-wildcard request-header name).
        if !same_origin(&to_origin, &from_origin) {
            self.author.retain(|(n, _)| n != "authorization");
        }
        if !same_origin(&to_origin, &from_origin) && !same_origin(&self.origin, &from_origin) {
            self.tainted = true;
        }
        if let Some(p) = policy_header.and_then(parse_referrer_policy) {
            self.policy = p;
        }
        Ok(())
    }

    /// Fetch «append a request `Origin` header».
    fn origin_header(&self, url: &Url, method: &str) -> Option<String> {
        let serialized = self.serialized_origin();
        if self.tainting == Tainting::Cors {
            return Some(serialized);
        }
        // Blink `FetchParameters::SetCrossOriginAccessControl` (fetch_parameters.cc:85-86):
        // элемент с `crossorigin`, шрифт, модуль ставят `Origin` и на same-origin GET;
        // `fetch()`/XHR (назначение пусто) — нет; манифест — нет (manifest_fetcher.cc:27-45
        // только SetMode(kCors), Origin добавляет CorsURLLoader лишь cross-origin).
        if self.sub.mode == RequestMode::Cors
            && !matches!(self.sub.destination, Destination::Empty | Destination::Manifest)
        {
            return Some(serialized);
        }
        if matches!(method, "GET" | "HEAD") {
            return None;
        }
        if self.sub.mode == RequestMode::Cors {
            return Some(serialized);
        }
        let null = match self.policy {
            ReferrerPolicy::NoReferrer => true,
            ReferrerPolicy::NoReferrerWhenDowngrade
            | ReferrerPolicy::StrictOrigin
            | ReferrerPolicy::StrictOriginWhenCrossOrigin => {
                matches!(&self.origin, Origin::Tuple { scheme, .. } if scheme == "https")
                    && !url.protocol_is("https")
            }
            ReferrerPolicy::SameOrigin => !same_origin(&Origin::from_url(url), &self.origin),
            ReferrerPolicy::Origin
            | ReferrerPolicy::OriginWhenCrossOrigin
            | ReferrerPolicy::UnsafeUrl => false,
        };
        Some(if null { "null".to_string() } else { serialized })
    }
}

/// Fetch «forbidden request-header» (имена с `proxy-` и `sec-` — тоже;
/// `x-http-method(-override)`, `x-method-override` с методом CONNECT, TRACE,
/// TRACK). Тот же список у `Headers` в `untra-web`; здесь — для запросов не
/// со страницы.
fn forbidden(name: &str, value: &str) -> bool {
    const NAMES: &[&str] = &[
        "accept-charset", "accept-encoding", "access-control-request-headers", "access-control-request-method",
        "connection", "content-length", "cookie", "cookie2", "date", "dnt", "expect", "host", "keep-alive",
        "origin", "referer", "set-cookie", "te", "trailer", "transfer-encoding", "upgrade", "user-agent", "via",
    ];
    if NAMES.contains(&name) || name.starts_with("proxy-") || name.starts_with("sec-") {
        return true;
    }
    matches!(name, "x-http-method" | "x-http-method-override" | "x-method-override")
        && value.split(',').any(|m| {
            ["connect", "trace", "track"].iter().any(|f| m.trim_matches(|c| c == ' ' || c == '\t').eq_ignore_ascii_case(f))
        })
}

/// `sec-fetch-storage-access` (`SetSecFetchStorageAccessHeader`,
/// `sec_header_helpers.cc:201-222`): `SetFetchMetadataHeaders` зовёт его только
/// потенциально надёжному URL (`:278-282`); при учётных данных не `include`
/// заголовка нет (`:203-204`), как и при первой стороне (`GetStatusForThirdPartyContext`
/// пуст, `net/base/network_delegate.cc:145`, `url_request.cc:1450-1464`:
/// `kOmittedSameSite`). Значение — `StorageAccessStatus` (`cookie_util.h:47-59`):
/// сторонние cookie разрешены, у контекста есть доступ к неразделённым — `active`
/// (`CookieSettingsBase::GetStorageAccessStatus` вне refs; снимок Chrome 157 linux).
pub(crate) fn storage_access(include: bool, trustworthy: bool, first_party: bool) -> Option<&'static str> {
    (include && trustworthy && !first_party).then_some("active")
}

/// Заголовки автора для запроса: имена строчные, запрещённые отброшены,
/// значения одного имени — через `, ` на месте первого (Fetch «combine»).
pub(crate) fn author_headers(list: &[(String, String)]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    for (n, v) in list {
        let n = n.to_ascii_lowercase();
        let v = v.trim_matches(|c| matches!(c, ' ' | '\t' | '\r' | '\n'));
        if forbidden(&n, v) {
            continue;
        }
        match at.get(&n) {
            Some(&i) => {
                let old = &mut out[i].1;
                old.push_str(", ");
                old.push_str(v);
            }
            None => {
                at.insert(n.clone(), out.len());
                out.push((n, v.to_string()));
            }
        }
    }
    out
}

/// Медиа ставит `range: bytes=0-` сам (своего `Range` у автора нет):
/// Blink `ResourceMultiBufferDataProvider`, заголовок идёт в карту автора.
fn injects_range(sub: &Subresource) -> bool {
    matches!(sub.destination, crate::Destination::Audio | crate::Destination::Video)
        && !author_headers(&sub.headers).iter().any(|(n, _)| n == "range")
}

/// Blink ставит `Origin` в свою карту (`SetCrossOriginAccessControl`) у загрузок с
/// режимом `cors` по пути загрузки; не ставит у `fetch()`/XHR (`Empty`), манифеста,
/// WebBundle и медиа (`manifest_fetcher.cc:30`, `web_bundle_loader.cc:41`,
/// `resource_multi_buffer_data_provider.cc:141` — только `SetMode(kCors)`).
pub(crate) fn blink_sets_origin(sub: &Subresource) -> bool {
    use crate::Destination::{Audio, Empty, Manifest, Video, WebBundle};
    sub.mode == RequestMode::Cors && !matches!(sub.destination, Empty | Manifest | WebBundle | Audio | Video)
}

/// Главный скрипт обычного или общего воркера: запрос строит браузер в режиме `same-origin` (worker_script_fetcher.cc);
/// зависимости графа модулей с тем же назначением (`cors`) — Blink.
pub(crate) fn worker_main_script(sub: &Subresource) -> bool {
    matches!(sub.destination, crate::Destination::Worker | crate::Destination::SharedWorker) && sub.mode == RequestMode::SameOrigin
}

/// Заголовок `Range` с одним допустимым диапазоном (`HttpUtil::ParseRangeHeader`,
/// `PartialData::Init`): `bytes=a-b`, `bytes=a-`, `bytes=-n`; `a <= b`.
pub(crate) fn valid_range(value: &str) -> bool {
    let v = value.trim();
    let Some(rest) = v.get(..5).filter(|p| p.eq_ignore_ascii_case("bytes")).map(|_| v[5..].trim_start()) else {
        return false;
    };
    let Some(spec) = rest.strip_prefix('=') else { return false };
    if spec.contains(',') {
        return false;
    }
    let Some((first, last)) = spec.split_once('-') else { return false };
    let num = |t: &str| t.trim().parse::<u64>().ok();
    let (first, last) = (first.trim(), last.trim());
    match (first.is_empty(), last.is_empty()) {
        (true, true) => false,
        (true, false) => num(last).is_some_and(|n| n > 0), // `HttpByteRange::IsValid`: суффикс > 0
        (false, true) => num(first).is_some(),
        (false, false) => matches!((num(first), num(last)), (Some(a), Some(b)) if a <= b),
    }
}

/// `Range` валидного диапазона у GET при включённом кэше сетевой стек снимает и
/// возвращает в конец дополнительных заголовков (`http_cache_transaction.cc:2920-2929`,
/// `PartialData::SetHeaders`/`RestoreHeaders`, `partial_data.cc:76-92`): на провод он идёт
/// после `accept-language`, перед `priority`, а не в карте Blink. Остаётся на месте
/// (`LOAD_DISABLE_CACHE`), если кэш отключён режимом (`no-store`), заголовками
/// `If-Unmodified-Since`/`If-Match`/`If-Range` (`GetLoadFlagsForExtraHeaders`,
/// `http_cache_util.cc:32-36`), внешней проверкой `If-Modified-Since`/`If-None-Match`
/// вместе с `Range` или пустой (`http_cache_transaction.cc:2907-2916`).
pub(crate) fn range_after_cache(author: &[(String, String)], method: &str, cache_disabled: bool) -> bool {
    use crate::cache::{external_validation, header_flags};
    method == "GET"
        && !cache_disabled
        && !header_flags(author).disable
        && external_validation(author).is_ok_and(|v| v.is_none())
        && author.iter().any(|(n, v)| n == "range" && valid_range(v))
}

/// Заголовки запроса: автора и те, что ставятся по назначению — `range:
/// bytes=0-` медиа (если автор не задал свой) и
/// `sec-purpose: prefetch` предзагрузки.
pub(crate) fn request_headers(sub: &Subresource) -> Vec<(String, String)> {
    let mut out = author_headers(&sub.headers);
    match sub.destination {
        _ if injects_range(sub) => {
            out.push(("range".into(), "bytes=0-".into()));
        }
        crate::Destination::Prefetch => out.push(("sec-purpose".into(), "prefetch".into())),
        _ => {}
    }
    out
}

/// `ServiceWorkerRegistration.updateViaCache` (`blink::mojom::ServiceWorkerUpdateViaCache`;
/// умолчание `register()` — `imports`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum UpdateViaCache {
    #[default]
    Imports,
    All,
    None,
}

/// Срок, после которого скрипты service worker идут мимо кэша
/// (`ServiceWorkerConsts::kServiceWorkerScriptMaxCacheAge`, service_worker_consts.h:111).
const SERVICE_WORKER_SCRIPT_MAX_CACHE_AGE: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

/// Режим кэша запроса скрипта service worker (`ShouldValidateBrowserCacheForScript`,
/// `ShouldBypassCacheDueToUpdateViaCache`, service_worker_loader_helpers.cc:219-243;
/// зовёт service_worker_new_script_loader.cc:164-173): проверка кэша (`LOAD_VALIDATE_CACHE` —
/// [`crate::CacheMode::NoCache`], сеть ставит `Cache-Control: max-age=0`, http_network_transaction.cc:1486-1487), если её требует
/// `update_via_cache` (`imports` — у главного скрипта, `none` — всегда), с прошлой проверки
/// через сеть прошло больше 24 ч (`None` — проверки не было: у новой регистрации
/// `last_update_check` — нулевое время) или включён `force_bypass`
/// (`force_bypass_cache_for_scripts`); иначе — [`crate::CacheMode::Default`].
/// `main_script` — главный скрипт ([`Destination::ServiceWorker`]), иначе `importScripts`.
pub fn service_worker_script_cache(
    main_script: bool,
    update_via_cache: UpdateViaCache,
    since_last_check: Option<std::time::Duration>,
    force_bypass: bool,
) -> crate::CacheMode {
    let by_mode = match update_via_cache {
        UpdateViaCache::Imports => main_script,
        UpdateViaCache::None => true,
        UpdateViaCache::All => false,
    };
    let stale = since_last_check.is_none_or(|t| t > SERVICE_WORKER_SCRIPT_MAX_CACHE_AGE);
    if by_mode || stale || force_bypass {
        crate::CacheMode::NoCache
    } else {
        crate::CacheMode::Default
    }
}

/// Условные заголовки автора (Blink `ResourceRequest::HasCacheValidatorFields`
/// → `kValidateCache`): сетевой стек ставит `Cache-Control: max-age=0`.
pub(crate) fn validates_cache(author: &[(String, String)]) -> bool {
    const CONDITIONAL: &[&str] = &["if-match", "if-modified-since", "if-none-match", "if-range", "if-unmodified-since"];
    author.iter().any(|(n, _)| CONDITIONAL.contains(&n.as_str()))
}

/// Fetch «CORS-unsafe request-header byte».
fn cors_unsafe_byte(b: u8) -> bool {
    (b < 0x20 && b != b'\t') || b"\"():<>?@[\\]{}".contains(&b) || b == 0x7f
}

/// `IsSimilarToDoubleABNF`: `1*DIGIT ["." 1*DIGIT]`.
fn similar_to_double(v: &str) -> bool {
    match v.split_once('.') {
        None => !v.is_empty() && v.bytes().all(|c| c.is_ascii_digit()),
        Some((a, b)) => {
            !a.is_empty()
                && !b.is_empty()
                && a.bytes().all(|c| c.is_ascii_digit())
                && b.bytes().all(|c| c.is_ascii_digit())
        }
    }
}

/// Fetch «CORS-safelisted request-header».
fn cors_safelisted(name: &str, value: &str) -> bool {
    if value.len() > 128 {
        return false;
    }
    match name {
        "accept" => !value.bytes().any(cors_unsafe_byte),
        "accept-language" | "content-language" => {
            value.bytes().all(|b| b.is_ascii_alphanumeric() || b" *,-.;=".contains(&b))
        }
        "content-type" => {
            let essence = value.split(';').next().unwrap_or("").trim_matches(|c| c == ' ' || c == '\t');
            !value.bytes().any(cors_unsafe_byte)
                && ["application/x-www-form-urlencoded", "multipart/form-data", "text/plain"]
                    .iter()
                    .any(|e| essence.eq_ignore_ascii_case(e))
        }
        "range" => value.strip_prefix("bytes=").is_some_and(|r| {
            let (a, b) = r.split_once('-').unwrap_or(("", "x"));
            !a.is_empty() && a.bytes().all(|c| c.is_ascii_digit()) && b.bytes().all(|c| c.is_ascii_digit())
                && a.parse::<u64>().is_ok_and(|a| b.is_empty() || b.parse::<u64>().is_ok_and(|b| a <= b))
        }),
        // Расширение Chromium 157 (`cors.cc`, `IsCorsSafelistedHeader`): подсказки клиента.
        "device-memory" | "dpr" | "downlink" => similar_to_double(value),
        "width" | "viewport-width" | "rtt" => !value.is_empty() && value.bytes().all(|c| c.is_ascii_digit()),
        "ect" => ["4g", "slow-2g", "2g", "3g"].contains(&value),
        "save-data" => value.eq_ignore_ascii_case("on"),
        "sec-ch-ua"
        | "sec-ch-ua-arch"
        | "sec-ch-ua-platform"
        | "sec-ch-ua-model"
        | "sec-ch-ua-mobile"
        | "sec-ch-ua-full-version"
        | "sec-ch-ua-platform-version"
        | "sec-ch-prefers-color-scheme"
        | "sec-ch-ua-bitness"
        | "sec-ch-viewport-height"
        | "sec-ch-device-memory"
        | "sec-ch-dpr"
        | "sec-ch-width"
        | "sec-ch-viewport-width"
        | "sec-ch-ua-full-version-list"
        | "sec-ch-ua-wow64"
        | "sec-ch-prefers-reduced-motion"
        | "sec-ch-ua-form-factors"
        | "sec-ch-prefers-reduced-transparency" => true,
        _ => false,
    }
}

/// Fetch «CORS-safelisted method».
pub(crate) fn cors_safelisted_method(method: &str) -> bool {
    matches!(method, "GET" | "HEAD" | "POST")
}

/// Fetch «CORS-unsafe request-header names» (Chromium
/// `CorsUnsafeNotForbiddenRequestHeaderNames`; запрещённые уже отброшены):
/// не из safelist, а если значений safelist в сумме больше 1024 байт — и они;
/// строчные, отсортированы, без повторов.
fn cors_unsafe_names(author: &[(String, String)]) -> Vec<String> {
    let mut unsafe_names = Vec::new();
    let mut potentially = Vec::new();
    let mut total = 0;
    for (n, v) in author {
        if cors_safelisted(n, v) {
            potentially.push(n.to_ascii_lowercase());
            total += v.len();
        } else {
            unsafe_names.push(n.to_ascii_lowercase());
        }
    }
    if total > 1024 {
        unsafe_names.extend(potentially);
    }
    unsafe_names.sort();
    unsafe_names.dedup();
    unsafe_names
}

/// Абсолютный URL (Blink `KURL(NullURL(), s)`); невалидный — `None`.
pub(crate) fn parse_url(s: &str) -> Option<Url> {
    Some(Url::parse(s)).filter(Url::is_valid)
}

/// Происхождение из сериализации ASCII (`SecurityOrigin::Create`); `null` — непрозрачное.
pub(crate) fn parse_origin(s: &str) -> Result<Origin, NetError> {
    if s == "null" {
        return Ok(Origin::Opaque);
    }
    let url = parse_url(s).ok_or_else(|| NetError::InvalidUrl(format!("origin {s}")))?;
    Ok(Origin::from_url(&url))
}

/// Одно происхождение. Непрозрачное у Chrome уникально, а здесь каждое
/// получено заново (из `null` или из URL), поэтому ни с чем не совпадает.
pub(crate) fn same_origin(a: &Origin, b: &Origin) -> bool {
    !a.is_opaque() && a == b
}

/// Литеральный адрес в хосте URL. Хост канонический (Chrome
/// `CanonicalizeHost`): IPv4 — четыре десятичных числа, IPv6 — в скобках;
/// иначе — имя.
pub(crate) fn host_ip(host: &str) -> Option<IpAddr> {
    match host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        Some(v6) => v6.parse::<Ipv6Addr>().ok().map(IpAddr::V6),
        None => host.parse::<Ipv4Addr>().ok().map(IpAddr::V4),
    }
}

/// Значение `priority` (RFC 9218): `u=N` и `, i` при инкрементальной загрузке;
/// приоритет по умолчанию не посылается.
pub(crate) fn priority(urgency: u8, incremental: bool) -> Option<String> {
    if (urgency, incremental) == DEFAULT_PRIORITY {
        return None;
    }
    // `SerializePriorityFieldValue` (quic_stream_priority.cc:19-30): срочность по
    // умолчанию (3) и `incremental=false` опускаются; булево `true` — ключ без значения.
    let mut members = Vec::with_capacity(2);
    if urgency != DEFAULT_PRIORITY.0 && urgency <= 7 {
        members.push(format!("u={urgency}"));
    }
    if incremental != DEFAULT_PRIORITY.1 {
        members.push("i".to_string());
    }
    // Пустое значение Chrome не посылает (spdy_http_utils.cc:234).
    (!members.is_empty()).then(|| members.join(", "))
}

/// Потенциально надёжный URL (Secure Contexts): `https`, `wss`, `file`,
/// loopback и `localhost` по `http`/`ws`.
pub(crate) fn potentially_trustworthy(url: &Url) -> bool {
    match url.protocol() {
        "https" | "wss" | "file" => true,
        "http" | "ws" => is_localhost(url),
        _ => false,
    }
}

/// Локальный хост (Chrome `net::IsLocalhost`): `localhost`, `*.localhost`, loopback.
pub(crate) fn is_localhost(url: &Url) -> bool {
    let host = url.host();
    match host_ip(host) {
        Some(a) => a.is_loopback(),
        None if host.is_empty() => false,
        None => {
            let d = host.trim_end_matches('.').to_ascii_lowercase();
            d == "localhost" || d.ends_with(".localhost")
        }
    }
}

/// HTML «same site» (схемный): одна схема и один регистрируемый домен (у IP,
/// `localhost` и публичного суффикса — тот же хост); непрозрачное — ни с чем.
pub(crate) fn same_site(a: &Origin, b: &Origin) -> bool {
    match (a, b) {
        (Origin::Tuple { scheme: sa, host: ha, .. }, Origin::Tuple { scheme: sb, host: hb, .. }) => {
            sa == sb && (ha == hb || registrable(ha).is_some_and(|r| Some(r) == registrable(hb)))
        }
        // Непрозрачное здесь всегда получено заново и само с собой не
        // сравнивается (у `nested` предки отобраны по `!is_opaque`), поэтому
        // два непрозрачных — разные сайты.
        _ => false,
    }
}

/// Регистрируемый домен хоста ([`crate::registrable_domain`]); у IP и
/// публичного суффикса — нет.
pub(crate) fn registrable(h: &str) -> Option<String> {
    if h.is_empty() || host_ip(h).is_some() {
        return None;
    }
    // Не `domain_str`: тот отрезает конечную точку, а Chrome её сохраняет.
    let h = h.to_ascii_lowercase();
    let d = crate::registry::domain_and_registry(&h, crate::registry::Private::Include);
    (!d.is_empty()).then(|| d.to_string())
}

/// `sec-fetch-site` (Fetch Metadata): `same-origin`, если каждый URL цепочки
/// того же происхождения, что инициатор; иначе `same-site`, если того же
/// схемного сайта; иначе `cross-site`.
pub(crate) fn fetch_site(initiator: &Origin, chain: &[Url]) -> &'static str {
    let mut value = "same-origin";
    for u in chain {
        let o = Origin::from_url(u);
        if same_origin(&o, initiator) {
            continue;
        }
        if !same_site(initiator, &o) {
            return "cross-site";
        }
        value = "same-site";
    }
    value
}

/// Fetch «determine request's referrer» с шага 3: реферер для цели `target`
/// по политике `policy` из источника `source` (URL документа или прежний
/// реферер). Не http(s) — без реферера (Blink); без фрагмента и учётных
/// данных; длиннее [`MAX_REFERRER`] — только происхождение.
pub(crate) fn referrer(policy: ReferrerPolicy, source: &Url, target: &Url) -> Option<String> {
    if !source.protocol_is_in_http_family() {
        return None;
    }
    let source_origin = Origin::from_url(source);
    let origin_only = format!("{}/", source_origin.serialize());
    let mut full = source.clone();
    full.remove_fragment_identifier();
    full.set_user("");
    full.set_pass("");
    let full = if full.as_str().len() > MAX_REFERRER {
        origin_only.clone()
    } else {
        full.as_str().to_string()
    };
    let same = same_origin(&source_origin, &Origin::from_url(target));
    // Понижение — только по схеме `https` (`URLRequestJob::ComputeReferrerForPolicy`:
    // `SchemeIsCryptographic`; Blink `SecurityPolicy::ShouldHideReferrer`:
    // `ProtocolIs("https")`), а не по потенциальной надёжности: https →
    // http://localhost — понижение, http://localhost → http — нет.
    let downgrade = source.protocol_is("https") && !target.protocol_is("https");
    match policy {
        ReferrerPolicy::NoReferrer => None,
        ReferrerPolicy::UnsafeUrl => Some(full),
        ReferrerPolicy::Origin => Some(origin_only),
        ReferrerPolicy::NoReferrerWhenDowngrade => (!downgrade).then_some(full),
        ReferrerPolicy::SameOrigin => same.then_some(full),
        ReferrerPolicy::OriginWhenCrossOrigin => Some(if same { full } else { origin_only }),
        ReferrerPolicy::StrictOrigin => (!downgrade).then_some(origin_only),
        ReferrerPolicy::StrictOriginWhenCrossOrigin => {
            if same {
                Some(full)
            } else {
                (!downgrade).then_some(origin_only)
            }
        }
    }
}

/// Referrer Policy «parse a referrer policy from a `Referrer-Policy` header»:
/// последнее известное значение списка; регистр не важен (как Chrome).
pub(crate) fn parse_referrer_policy(value: &str) -> Option<ReferrerPolicy> {
    value.split(',').rev().find_map(|t| {
        Some(match t.trim().to_ascii_lowercase().as_str() {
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
    })
}

/// `Set-Cookie` ответа на межсайтовый запрос: принимается только с
/// `SameSite=None` (без атрибута — `Lax` по умолчанию; у повторов — последний),
/// как отказ Chrome `EXCLUDE_SAMESITE_*`.
pub(crate) fn cross_site_cookie_allowed(line: &str) -> bool {
    let mut value = None;
    for attr in line.split(';').skip(1) {
        let (name, v) = attr.split_once('=').unwrap_or((attr, ""));
        if name.trim().eq_ignore_ascii_case("samesite") {
            value = Some(v.trim());
        }
    }
    value.is_some_and(|v| v.eq_ignore_ascii_case("none"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Destination;

    fn u(s: &str) -> Url {
        parse_url(s).unwrap()
    }

    fn sub(mode: RequestMode, credentials: Credentials) -> Subresource {
        Subresource {
            destination: Destination::Empty,
            mode,
            credentials,
            initiator: "https://a.example.com".into(),
            referrer: Some("https://u:p@a.example.com/doc?q=1#frag".into()),
            referrer_policy: ReferrerPolicy::StrictOriginWhenCrossOrigin,
            async_or_defer: false,
            synchronous: false,
            headers: Vec::new(),
            redirect: crate::RedirectMode::Follow,
            source: crate::RequestSource::Fetch,
            use_cors_preflight: false,
        }
    }

    #[test]
    fn fetch_site_by_chain() {
        let init = Origin::from_url(&u("https://a.example.com"));
        let site = |c: &[&str]| fetch_site(&init, &c.iter().map(|s| u(s)).collect::<Vec<_>>());
        assert_eq!(site(&["https://a.example.com/x"]), "same-origin");
        assert_eq!(site(&["https://b.example.com/x"]), "same-site");
        assert_eq!(site(&["http://a.example.com/x"]), "cross-site", "схемный сайт");
        assert_eq!(site(&["https://a.example.com:8443/x"]), "same-site", "порт не важен сайту");
        assert_eq!(site(&["https://other.test/x"]), "cross-site");
        // Цепочка: худшее из всех шагов, возврат не исправляет.
        assert_eq!(site(&["https://b.example.com/", "https://a.example.com/"]), "same-site");
        assert_eq!(site(&["https://other.test/", "https://a.example.com/"]), "cross-site");
        // Публичный суффикс и IP — сайт по хосту.
        let gh = Origin::from_url(&u("https://x.github.io"));
        assert_eq!(fetch_site(&gh, &[u("https://y.github.io/")]), "cross-site");
        let ip = Origin::from_url(&u("https://127.0.0.1:1"));
        assert_eq!(fetch_site(&ip, &[u("https://127.0.0.1:2/")]), "same-site");
        assert_eq!(fetch_site(&ip, &[u("https://127.0.0.2:1/")]), "cross-site");
        let opaque = Origin::Opaque;
        assert_eq!(fetch_site(&opaque, &[u("https://a.example.com/")]), "cross-site");
    }

    #[test]
    fn referrer_policies() {
        use ReferrerPolicy::*;
        let src = u("https://u:p@a.test/p?q#f");
        let r = |p, t: &str| referrer(p, &src, &u(t));
        let full = Some("https://a.test/p?q".to_string());
        let origin = Some("https://a.test/".to_string());
        assert_eq!(r(StrictOriginWhenCrossOrigin, "https://a.test/s.js"), full);
        assert_eq!(r(StrictOriginWhenCrossOrigin, "https://b.test/s.js"), origin);
        assert_eq!(r(StrictOriginWhenCrossOrigin, "http://b.test/s.js"), None);
        // Понижение — по схеме https, не по надёжности.
        assert_eq!(r(StrictOriginWhenCrossOrigin, "http://localhost/s.js"), None, "https → localhost");
        assert_eq!(r(NoReferrerWhenDowngrade, "http://127.0.0.1/s.js"), None, "https → loopback");
        let local = u("http://localhost/p");
        assert_eq!(referrer(StrictOriginWhenCrossOrigin, &local, &u("http://b.test/")).as_deref(), Some("http://localhost/"));
        assert_eq!(referrer(NoReferrerWhenDowngrade, &local, &u("http://b.test/")).as_deref(), Some("http://localhost/p"));
        assert_eq!(referrer(StrictOrigin, &local, &u("http://b.test/")).as_deref(), Some("http://localhost/"));
        assert_eq!(r(NoReferrer, "https://a.test/"), None);
        assert_eq!(r(UnsafeUrl, "http://b.test/"), full);
        assert_eq!(r(Origin, "https://a.test/"), origin);
        assert_eq!(r(NoReferrerWhenDowngrade, "https://b.test/"), full);
        assert_eq!(r(NoReferrerWhenDowngrade, "http://b.test/"), None);
        assert_eq!(r(SameOrigin, "https://b.test/"), None);
        assert_eq!(r(SameOrigin, "https://a.test/x"), full);
        assert_eq!(r(OriginWhenCrossOrigin, "http://b.test/"), origin);
        assert_eq!(r(StrictOrigin, "https://a.test/x"), origin);
        assert_eq!(r(StrictOrigin, "http://a.test/x"), None);
        assert_eq!(referrer(UnsafeUrl, &u("about:blank"), &u("https://b.test/")), None);
        let long = u(&format!("https://a.test/{}", "x".repeat(MAX_REFERRER)));
        assert_eq!(referrer(UnsafeUrl, &long, &u("https://a.test/")), origin);
        // Применение к уже вычисленному значению ничего не меняет.
        for t in ["https://a.test/s.js", "https://b.test/s.js", "http://b.test/s.js"] {
            let once = r(StrictOriginWhenCrossOrigin, t);
            let again = once.as_deref().and_then(|v| referrer(StrictOriginWhenCrossOrigin, &u(v), &u(t)));
            assert_eq!(once, again, "{t}");
        }
    }

    #[test]
    fn referrer_policy_header() {
        assert_eq!(parse_referrer_policy("no-referrer"), Some(ReferrerPolicy::NoReferrer));
        assert_eq!(parse_referrer_policy("unsafe-url, bogus"), Some(ReferrerPolicy::UnsafeUrl));
        assert_eq!(parse_referrer_policy("origin, Same-Origin"), Some(ReferrerPolicy::SameOrigin));
        assert_eq!(parse_referrer_policy("bogus, "), None);
    }

    #[test]
    fn priority_values() {
        assert_eq!(priority(0, false).as_deref(), Some("u=0"));
        assert_eq!(priority(1, true).as_deref(), Some("u=1, i"));
        assert_eq!(priority(3, false), None, "по умолчанию не посылается");
        assert_eq!(priority(3, true).as_deref(), Some("i"), "u по умолчанию опускается");
        for u in 0..=7u8 {
            let plain = (u != 3).then(|| format!("u={u}"));
            assert_eq!(priority(u, false), plain, "u={u}");
            let inc = if u == 3 { "i".to_string() } else { format!("u={u}, i") };
            assert_eq!(priority(u, true), Some(inc), "u={u} incremental");
        }
    }

    #[test]
    fn literal_host_addresses() {
        let ip = |s: &str| host_ip(u(s).host());
        assert_eq!(ip("http://0x7f.1/"), Some(IpAddr::V4(Ipv4Addr::LOCALHOST)), "IPv4 канонизирует Chrome");
        assert_eq!(ip("http://[0:0::1]/"), Some(IpAddr::V6(Ipv6Addr::LOCALHOST)));
        assert_eq!(ip("http://a.test/"), None);
        assert_eq!(registrable("[::1]"), None);
        assert_eq!(registrable("www.a.test").as_deref(), Some("a.test"));
    }

    #[test]
    fn opaque_origin_is_unique() {
        let o = Origin::from_url(&u("data:text/plain,x"));
        assert!(o.is_opaque() && !same_origin(&o, &o) && !same_site(&o, &o));
        let file = parse_origin("file:///tmp/a.html").unwrap();
        assert_eq!(file.serialize(), "file://", "Chrome SecurityOrigin::Create");
    }

    #[test]
    fn trustworthy_and_localhost() {
        assert!(potentially_trustworthy(&u("https://a.test/")));
        assert!(potentially_trustworthy(&u("http://127.0.0.5/")));
        assert!(potentially_trustworthy(&u("http://[::1]/")));
        assert!(potentially_trustworthy(&u("http://x.localhost/")));
        assert!(!potentially_trustworthy(&u("http://a.test/")));
        assert!(!potentially_trustworthy(&u("http://10.0.0.1/")));
    }

    #[test]
    fn mixed_content_blocked_or_upgraded() {
        let mut s = sub(RequestMode::NoCors, Credentials::Include);
        s.destination = Destination::Script;
        let mut st = State::new(&s).unwrap();
        assert!(matches!(st.hop(&u("http://b.test/s.js"), "GET"), Err(NetError::Blocked(_))));
        assert!(st.hop(&u("http://127.0.0.1/s.js"), "GET").is_ok());
        assert!(State::new(&s).unwrap().upgraded(&u("http://b.test/s.js")).is_none());
        s.destination = Destination::Image;
        let st = State::new(&s).unwrap();
        assert_eq!(st.upgraded(&u("http://b.test/i.png")).unwrap().as_str(), "https://b.test/i.png");
        assert_eq!(st.upgraded(&u("http://b.test:80/i.png")).unwrap().as_str(), "https://b.test/i.png");
        assert!(st.upgraded(&u("http://10.0.0.1/i.png")).is_none());
        // Картинка по http:// на IP — не повышается и блокируется (в том числе на редиректе).
        let mut st = State::new(&s).unwrap();
        assert!(matches!(st.hop(&u("http://10.0.0.1/i.png"), "GET"), Err(NetError::Blocked(_))));
        assert!(st.hop(&u("http://b.test/i.png"), "GET").is_ok());
        assert!(st.upgraded(&u("http://localhost/i.png")).is_none());
    }

    #[test]
    fn same_site_context_needs_top_frame_site() {
        // Фрейм a.example.com внутри другого сайта: «site for cookies» пуст,
        // запрос к своему сайту — межсайтовый контекст.
        let s = sub(RequestMode::NoCors, Credentials::Include);
        let hop = |top: Option<&str>| {
            State::new(&s).unwrap().with_top_frame(top).unwrap().hop(&u("https://a.example.com/x"), "GET").unwrap().same_site
        };
        assert!(!hop(Some("https://b.test")));
        assert!(hop(Some("https://www.example.com")));
        assert!(hop(None));
    }

    #[test]
    fn origin_and_credentials_by_mode() {
        // `cors` к тому же происхождению: tainting basic — без `origin`, cookies
        // при `same-origin`; к другому — `origin` и без cookies.
        let s = sub(RequestMode::Cors, Credentials::SameOrigin);
        let mut st = State::new(&s).unwrap();
        let h = st.hop(&u("https://a.example.com/f"), "GET").unwrap();
        assert_eq!((h.origin, h.credentials, h.fetch_site), (None, true, "same-origin"));
        assert_eq!(h.referrer.as_deref(), Some("https://a.example.com/doc?q=1"));
        // Элемент с `crossorigin`/шрифт/модуль: `origin` и на same-origin GET.
        for d in [Destination::Script, Destination::Font, Destination::Image, Destination::Style] {
            let mut e = s.clone();
            e.destination = d;
            let h = State::new(&e).unwrap().hop(&u("https://a.example.com/f"), "GET").unwrap();
            assert_eq!(h.origin.as_deref(), Some("https://a.example.com"), "{d:?}");
        }
        let mut st = State::new(&s).unwrap();
        let h = st.hop(&u("https://b.example.com/f"), "GET").unwrap();
        assert_eq!(h.origin.as_deref(), Some("https://a.example.com"));
        assert_eq!((h.credentials, h.fetch_site, h.same_site), (false, "same-site", true));
        assert_eq!(h.referrer.as_deref(), Some("https://a.example.com/"));
        // `no-cors` GET — без `origin`; POST — с ним (кроме понижения по политике).
        let s = sub(RequestMode::NoCors, Credentials::Include);
        let mut st = State::new(&s).unwrap();
        let h = st.hop(&u("https://other.test/s.js"), "GET").unwrap();
        assert_eq!((h.origin, h.credentials, h.same_site), (None, true, false));
        let mut st = State::new(&s).unwrap();
        let h = st.hop(&u("https://other.test/s.js"), "POST").unwrap();
        assert_eq!(h.origin.as_deref(), Some("https://a.example.com"));
        // Понижение до http (картинка: optionally blockable, повышение — до шага).
        let mut img = s.clone();
        img.destination = Destination::Image;
        let mut st = State::new(&img).unwrap();
        let h = st.hop(&u("http://other.test/s.js"), "POST").unwrap();
        assert_eq!((h.origin.as_deref(), h.referrer), (Some("null"), None));
        assert!(!h.trustworthy && !h.secure_encoding);
        // `same-origin` к другому происхождению — сетевая ошибка.
        let s = sub(RequestMode::SameOrigin, Credentials::SameOrigin);
        let mut st = State::new(&s).unwrap();
        assert!(matches!(st.hop(&u("https://b.example.com/"), "GET"), Err(NetError::Blocked(_))));
        // `omit` — без cookies даже к своему происхождению.
        let s = sub(RequestMode::Cors, Credentials::Omit);
        let mut st = State::new(&s).unwrap();
        assert!(!st.hop(&u("https://a.example.com/"), "GET").unwrap().credentials);
    }

    #[test]
    fn redirect_rules() {
        // Через другое происхождение и обратно: `sec-fetch-site` помнит цепочку,
        // реферер остаётся урезанным, `origin` испорчен (`null`), tainting
        // `cors` не возвращается к basic — cookies `same-origin` не идут.
        let s = sub(RequestMode::Cors, Credentials::SameOrigin);
        let mut st = State::new(&s).unwrap();
        let a = u("https://a.example.com/f");
        let b = u("https://other.test/r");
        st.hop(&a, "GET").unwrap();
        st.redirect(&a, &b, None).unwrap();
        let h = st.hop(&b, "GET").unwrap();
        assert_eq!((h.origin.as_deref(), h.fetch_site), (Some("https://a.example.com"), "cross-site"));
        st.redirect(&b, &a, None).unwrap();
        let h = st.hop(&a, "GET").unwrap();
        assert_eq!((h.origin.as_deref(), h.fetch_site), (Some("null"), "cross-site"));
        assert_eq!((h.referrer.as_deref(), h.credentials), (Some("https://a.example.com/"), false));
        // `Referrer-Policy` ответа-редиректа меняет политику дальше.
        let s = sub(RequestMode::NoCors, Credentials::Include);
        let mut st = State::new(&s).unwrap();
        st.hop(&a, "GET").unwrap();
        st.redirect(&a, &a, Some("no-referrer")).unwrap();
        assert_eq!(st.hop(&a, "GET").unwrap().referrer, None);
        // Учётные данные в URL редиректа `cors` к другому происхождению — ошибка.
        let s = sub(RequestMode::Cors, Credentials::SameOrigin);
        let mut st = State::new(&s).unwrap();
        st.hop(&a, "GET").unwrap();
        let bad = u("https://x:y@other.test/");
        assert!(matches!(st.redirect(&a, &bad, None), Err(NetError::Blocked(_))));
    }

    #[test]
    fn redirect_strips_authorization_cross_origin() {
        let mut s = sub(RequestMode::Cors, Credentials::SameOrigin);
        s.headers = vec![("Authorization".into(), "Bearer t".into()), ("X-A".into(), "1".into())];
        let a = u("https://a.example.com/f");
        let mut st = State::new(&s).unwrap();
        st.hop(&a, "GET").unwrap();
        st.redirect(&a, &u("https://a.example.com/g"), None).unwrap();
        assert!(st.author.iter().any(|(n, _)| n == "authorization"), "то же происхождение");
        st.redirect(&a, &u("https://other.test/r"), None).unwrap();
        assert!(!st.author.iter().any(|(n, _)| n == "authorization"));
        assert!(st.author.iter().any(|(n, _)| n == "x-a"));
    }

    #[test]
    fn cross_site_set_cookie() {
        assert!(cross_site_cookie_allowed("a=1; Secure; SameSite=None"));
        assert!(cross_site_cookie_allowed("a=1; samesite = none ; Secure"));
        assert!(!cross_site_cookie_allowed("a=1; Secure"));
        assert!(!cross_site_cookie_allowed("a=1; SameSite=Lax"));
        assert!(!cross_site_cookie_allowed("a=1; SameSite=None; SameSite=Strict"));
        assert!(!cross_site_cookie_allowed("a=1; SameSite=bogus"));
    }

    #[test]
    fn client_hints_are_cors_safelisted() {
        let h = |n: &str, v: &str| vec![(n.to_string(), v.to_string())];
        for (n, v) in [("save-data", "on"), ("device-memory", "8"), ("dpr", "1.5"), ("rtt", "50"), ("ect", "4g"), ("sec-ch-ua-arch", "x86")] {
            assert!(cors_unsafe_names(&h(n, v)).is_empty(), "{n}: {v}");
        }
        for (n, v) in [("save-data", "off"), ("dpr", "1."), ("rtt", "5.0"), ("ect", "5g"), ("width", ""), ("x-save-data", "on")] {
            assert_eq!(cors_unsafe_names(&h(n, v)), [n.to_string()], "{n}: {v}");
        }
    }
}
