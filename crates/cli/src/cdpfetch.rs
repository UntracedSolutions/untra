//! `Fetch.*` и `Network.setBlockedURLs` режима `untra cdp` в реальном пути загрузки цели (`CacheSwitch::start`).
//!
//! Chrome: обработчик — `content/browser/devtools/protocol/fetch_handler.cc`, перехват — `devtools_url_loader_interceptor.cc`
//! (идентификатор `interception-job-<N>.<redirects>`, `ERR_BLOCKED_BY_CLIENT` с `kInspector`); блокировка —
//! `InspectorNetworkAgent::setBlockedURLs` / `ShouldBlockRequest` (`inspector_network_agent.cc:2513`, `:1284`), проверка
//! в `BaseFetchContext` до отправки запроса. Запрос, подошедший под шаблон сессии, ждёт здесь вместе со своим `Reply`;
//! `continue`/`fulfill`/`fail` отвечают на него с потока CDP-команды, поток страницы не блокируется.
//!
//! Границы: этап `Response` недоступен (`Reply` создаёт только `page`, ответ загрузчика не перехватить): `Fetch.enable`
//! с `requestStage: Response` — ошибка, не молчаливый пропуск. Аутентификация (`handleAuth`) принимается, но запросов
//! авторизации не будет. Запрос ждёт первая по имени сессия с подошедшим шаблоном.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use serde_json::{Map, Value, json};
use untra_cdp::{CdpError, Hub, TargetEvent};
use untra_page::{Destination, LoadError, ReferrerPolicy, Reply, Request, RequestMode, RequestSource, Response, Tainting, Url};

use crate::cdpnet::base64;
use crate::cdpws::{Effective, Tap};
use crate::fullpage::CacheSwitch;

/// Ошибка сети заблокированного запроса (`net::ERR_BLOCKED_BY_CLIENT`).
pub(crate) const BLOCKED: &str = "net::ERR_BLOCKED_BY_CLIENT";

/// Класс ресурса для шаблонов: `blink::mojom::ResourceType`, как его собирает `AddInterceptedResourceType`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Document,
    Stylesheet,
    Image,
    Media,
    Font,
    Script,
    Xhr,
    Prefetch,
    Ping,
    Other,
    /// `CSPViolationReport`: страница таких запросов не шлёт.
    Csp,
}

/// Шаблон `Fetch.RequestPattern`: `urlPattern` (`base::MatchPattern`), типы (пусто — любые), этап `Request`.
struct Pattern {
    url: Vec<char>,
    classes: Vec<Class>,
}

impl Pattern {
    fn matches(&self, url: &str, class: Class) -> bool {
        (self.classes.is_empty() || self.classes.contains(&class)) && wildcard(&self.url, &url.chars().collect::<Vec<_>>())
    }
}

/// `base::MatchPattern`: `*` — любая последовательность, `?` — один символ, `\` — экранирование.
fn wildcard(p: &[char], s: &[char]) -> bool {
    let (mut pi, mut si) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while si < s.len() {
        match p.get(pi) {
            Some('*') => {
                star = Some((pi, si));
                pi += 1;
                continue;
            }
            Some('?') => {
                pi += 1;
                si += 1;
                continue;
            }
            Some('\\') if p.get(pi + 1) == Some(&s[si]) => {
                pi += 2;
                si += 1;
                continue;
            }
            Some(c) if *c != '\\' && *c == s[si] => {
                pi += 1;
                si += 1;
                continue;
            }
            _ => {}
        }
        match star {
            Some((sp, ss)) => {
                pi = sp + 1;
                si = ss + 1;
                star = Some((sp, ss + 1));
            }
            None => return false,
        }
    }
    p[pi..].iter().all(|c| *c == '*')
}

/// `Matches` агента blink для `urls`: звёзды неявно с обеих сторон, части ищутся по порядку.
fn contains_parts(url: &str, pattern: &str) -> bool {
    let mut pos = 0;
    for part in pattern.split('*').filter(|p| !p.is_empty()) {
        match url[pos..].find(part) {
            Some(i) => pos += i + part.len(),
            None => return false,
        }
    }
    true
}

/// Шаблон `Network.BlockPattern.urlPattern` (строка `URLPattern`): компоненты со `*`; не указанные `search`/`hash` — любые.
struct UrlPattern {
    scheme: String,
    host: String,
    port: String,
    path: String,
    search: Option<String>,
}

impl UrlPattern {
    fn parse(s: &str) -> Option<UrlPattern> {
        let s = s.split('#').next()?;
        let (scheme, rest) = s.split_once("://")?;
        if scheme.is_empty() || s.contains(['(', ')', '{', '}']) {
            return None;
        }
        let end = rest.find(['/', '?']).unwrap_or(rest.len());
        let (auth, tail) = rest.split_at(end);
        let (host, port) = match auth.rsplit_once(':') {
            Some((h, p)) if !p.is_empty() => (h, p),
            _ => (auth, ""),
        };
        if host.is_empty() {
            return None;
        }
        // `?` сразу после `:имя` — модификатор группы, не начало поиска.
        let split = tail.char_indices().find(|&(i, c)| {
            c == '?' && {
                let name = tail[..i].trim_end_matches(|n: char| n.is_ascii_alphanumeric() || n == '_');
                !(name.ends_with(':') && name.len() < i)
            }
        });
        let (path, search) = match split {
            Some((i, _)) => (&tail[..i], Some(tail[i + 1..].to_string())),
            None => (tail, None),
        };
        let path = if path.is_empty() { "/" } else { path };
        Some(UrlPattern { scheme: scheme.into(), host: host.into(), port: port.into(), path: path.into(), search })
    }

    fn matches(&self, url: &Url) -> bool {
        let w = |p: &str, s: &str| wildcard(&p.chars().collect::<Vec<_>>(), &s.chars().collect::<Vec<_>>());
        let port = url.port().map(|p| p.to_string()).unwrap_or_default();
        w(&self.scheme, url.scheme())
            && w(&self.host, url.host_str().unwrap_or(""))
            && w(&self.port, &port)
            && self.path_matches(url.path())
            && self.search.as_deref().is_none_or(|q| w(q, url.query().unwrap_or("")))
    }

    /// Путь: `*` — любая последовательность, `:имя` — один сегмент; модификаторы группы `?` (0..1), `+` (1..), `*` (0..).
    fn path_matches(&self, path: &str) -> bool {
        let segs: Vec<&str> = self.path.split('/').collect();
        if segs.iter().any(|s| s.starts_with(':')) {
            let parts: Vec<&str> = path.split('/').collect();
            return segments_match(&segs, &parts);
        }
        wildcard(&self.path.chars().collect::<Vec<_>>(), &path.chars().collect::<Vec<_>>())
    }
}

/// Сегменты шаблона с `:имя[?+*]` против сегментов пути.
fn segments_match(segs: &[&str], parts: &[&str]) -> bool {
    let Some((seg, rest)) = segs.split_first() else {
        return parts.is_empty();
    };
    if let Some(group) = seg.strip_prefix(':') {
        let modifier = group.chars().last().filter(|c| matches!(c, '?' | '+' | '*'));
        let (min, max) = match modifier {
            Some('?') => (0, 1),
            Some('+') => (1, usize::MAX),
            Some('*') => (0, usize::MAX),
            _ => (1, 1),
        };
        let mut taken = 0;
        loop {
            if taken >= min && segments_match(rest, &parts[taken..]) {
                return true;
            }
            if taken == max || taken == parts.len() || parts[taken].is_empty() {
                return false;
            }
            taken += 1;
        }
    }
    if *seg == "*" {
        return (1..=parts.len()).any(|n| segments_match(rest, &parts[n..]));
    }
    match parts.split_first() {
        Some((p, tail)) => wildcard(&seg.chars().collect::<Vec<_>>(), &p.chars().collect::<Vec<_>>()) && segments_match(rest, tail),
        None => false,
    }
}

/// Блок-список сессии (`Network.setBlockedURLs`) и включён ли у неё `Network` (без него агент blink не действует).
#[derive(Default)]
struct Blocking {
    enabled: bool,
    urls: Vec<String>,
    patterns: Vec<(UrlPattern, bool)>,
}

impl Blocking {
    fn blocks(&self, url: &Url) -> bool {
        if !self.enabled {
            return false;
        }
        // `ShouldBlockRequest`: первый подошедший шаблон решает (`block` — запретить или разрешить), затем `urls`.
        if let Some((_, block)) = self.patterns.iter().find(|(p, _)| p.matches(url)) {
            return *block;
        }
        self.urls.iter().any(|b| contains_parts(url.as_str(), b))
    }
}

struct Paused {
    session: String,
    request: Request,
    reply: Reply,
    /// `networkId` события — `requestId` запроса в `Network.*` (запись журнала сети), если он там описан.
    network: Option<String>,
}

/// Журнал сети, в который только что записан начатый запрос, и `loaderId` его загрузки: по ним `networkId`.
/// `None` — `Network` у цели не включён (событий `Network.*` о запросе не будет). Зовётся до `Fetch.requestPaused`:
/// бэкенд к этому моменту рассылает `requestWillBeSent` запроса (`CdpBackend::fetch_net_ids`).
pub(crate) type NetIds = Box<dyn Fn() -> Option<(untra_page::NetWatch, String, bool)> + Send + Sync>;

#[derive(Default)]
struct Inner {
    /// Шаблоны сессий, включивших `Fetch`.
    fetch: BTreeMap<String, Vec<Pattern>>,
    blocking: BTreeMap<String, Blocking>,
    paused: BTreeMap<String, Paused>,
    next: u64,
}

/// Состояние `Fetch` и блокировок цели.
pub(crate) struct FetchState {
    inner: Mutex<Inner>,
    /// Есть ли шаблоны или блок-списки: без них `start` не берёт замок.
    active: AtomicBool,
    hub: Arc<OnceLock<Arc<Hub>>>,
    target: OnceLock<String>,
    net_ids: OnceLock<NetIds>,
    /// Ответы без документа, подменённые `Fetch.fulfillRequest`: мимо загрузчика сети.
    pub(crate) downloads: crate::netloader::Downloads,
}

impl FetchState {
    pub(crate) fn new(hub: Arc<OnceLock<Arc<Hub>>>) -> FetchState {
        FetchState { inner: Mutex::new(Inner::default()), active: AtomicBool::new(false), hub, target: OnceLock::new(), net_ids: OnceLock::new(), downloads: Default::default() }
    }

    /// Цель создана: её идентификатор — `frameId` событий; `ids` — откуда брать `networkId`.
    pub(crate) fn bind(&self, target: &str, ids: NetIds) {
        let _ = self.target.set(target.to_string());
        let _ = self.net_ids.set(ids);
    }

    /// `networkId` запроса: `devtools_request_id` (`devtools_url_loader_interceptor.cc:887`, `:1831-1832`) — тот же
    /// `requestId`, что в `Network.requestWillBeSent`. Его ставят, только если `Network` включён: у документа —
    /// `MaybeAssignResourceRequestId` (`devtools_instrumentation.cc:2748-2758`, `loaderId` навигации), у подресурса —
    /// агент blink через `probe::SetDevToolsIds` (`inspector_network_agent.cc:1520-1537`; проба действует, только пока
    /// агент включён, `:2425`, `:2432`). Запись запроса — последняя в журнале с тем же адресом и методом, ещё без ответа
    /// и не занятая другим ждущим запросом (журнал пишет её перед перехватом, `Logged::start`).
    fn network_id(&self, r: &Request, taken: impl Fn(&str) -> bool) -> Option<String> {
        let (watch, loader, requested) = self.net_ids.get()?()?;
        let mut url = r.url.clone();
        let _ = url.set_username("");
        let _ = url.set_password(None);
        let (_, entries) = watch.changes_since(0);
        entries
            .iter()
            .rev()
            .filter(|e| e.response.is_none() && e.duration_ms.is_none() && e.method == r.method && e.url == url.as_str())
            .map(|e| crate::cdpnet::id_of(&loader, e.seq, requested))
            .find(|id| !taken(id))
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn recount(&self, g: &Inner) {
        self.active.store(!g.fetch.is_empty() || g.blocking.values().any(|b| b.enabled && (!b.urls.is_empty() || !b.patterns.is_empty())), SeqCst);
    }

    /// `Network.enable`/`disable` сессии: `disable` сбрасывает блок-список (`InspectorNetworkAgent::disable`).
    pub(crate) fn net_enabled(&self, session: &str, on: bool) {
        let mut g = self.lock();
        let b = g.blocking.entry(session.to_string()).or_default();
        b.enabled = on;
        if !on {
            b.urls.clear();
            b.patterns.clear();
        }
        self.recount(&g);
    }

    /// `Network.setBlockedURLs`: заменяет блок-список сессии (пустой — снимает).
    pub(crate) fn set_blocked(&self, session: &str, p: &Value) -> Result<(), CdpError> {
        let mut patterns = Vec::new();
        if let Some(list) = p.get("urlPatterns") {
            for item in list.as_array().ok_or_else(|| CdpError::invalid_params("Invalid parameters: urlPatterns: array value expected"))? {
                let text = item.get("urlPattern").and_then(Value::as_str).ok_or_else(|| CdpError::invalid_params("Invalid parameters: urlPattern: string value expected"))?;
                let block = item.get("block").and_then(Value::as_bool).ok_or_else(|| CdpError::invalid_params("Invalid parameters: block: boolean value expected"))?;
                let pat = UrlPattern::parse(text).ok_or_else(|| CdpError::invalid_params(format!("Pattern \"{text}\" failed to parse as a URLPattern.")))?;
                patterns.push((pat, block));
            }
        }
        let mut urls = Vec::new();
        if let Some(list) = p.get("urls") {
            for u in list.as_array().ok_or_else(|| CdpError::invalid_params("Invalid parameters: urls: array value expected"))? {
                urls.push(u.as_str().ok_or_else(|| CdpError::invalid_params("Invalid parameters: urls: string value expected"))?.to_string());
            }
        }
        let mut g = self.lock();
        let b = g.blocking.entry(session.to_string()).or_default();
        (b.urls, b.patterns) = (urls, patterns);
        self.recount(&g);
        Ok(())
    }

    /// Сессия закрыта: шаблоны и блок-список сняты; её ждущие запросы возвращаются (отменённые страницей отброшены).
    pub(crate) fn close(&self, session: &str) -> Vec<(Request, Reply)> {
        let mut g = self.lock();
        g.fetch.remove(session);
        g.blocking.remove(session);
        self.recount(&g);
        take_paused(&mut g, Some(session))
    }

    /// Все ждущие запросы (страница закрыта): вызывающий бросает их через `CacheSwitch::abort`.
    pub(crate) fn release_all(&self) -> Vec<(Request, Reply)> {
        let mut g = self.lock();
        g.fetch.clear();
        self.recount(&g);
        take_paused(&mut g, None)
    }

    /// Запросы могут встать на паузу или быть отклонены.
    pub(crate) fn intercepts(&self) -> bool {
        self.active.load(SeqCst)
    }

    /// Блок или пауза. `Some` — запрос идёт дальше без изменений; `None` — им распорядились здесь.
    pub(crate) fn intercept(&self, request: Request, reply: Reply) -> Option<(Request, Reply)> {
        // `data:` до перехвата не доходит: Chrome отвечает на неё без сети. Запрос `file:`, которому загрузчик
        // откажет (`fileloader::access`), Chrome не выпускает из рендерера — паузы и `fulfillRequest` у него нет.
        let refused = request.url.scheme() == "file" && crate::fileloader::access(&request).is_none();
        if !self.active.load(SeqCst) || refused || request.url.scheme() == "data" {
            return Some((request, reply));
        }
        let class = class_of(&request);
        // Фрагмент в сравнении не участвует: сетевой стек его не знает.
        let mut bare = request.url.clone();
        bare.set_fragment(None);
        let url = bare.as_str();
        let pick = |g: &Inner| g.fetch.iter().find(|(_, ps)| ps.iter().any(|p| p.matches(url, class))).map(|(s, _)| s.clone());
        let busy: Vec<String> = {
            let mut g = self.lock();
            // Блок — в контексте загрузки подресурсов blink; документы навигации идут через браузер и сюда не доходят.
            if request.mode != RequestMode::Navigate && g.blocking.values().any(|b| b.blocks(&request.url)) {
                drop(g);
                reply.send(Err(LoadError(BLOCKED.into())));
                return None;
            }
            if pick(&g).is_none() {
                return Some((request, reply));
            }
            purge_cancelled(&mut g);
            g.paused.values().filter_map(|p| p.network.clone()).collect()
        };
        // Журнал (и состояние бэкенда) читается без замка `Fetch`.
        let network = self.network_id(&request, |id| busy.iter().any(|b| b == id));
        let event = {
            let mut g = self.lock();
            // Шаблоны могли смениться, пока читался журнал (`Fetch.disable`/`enable` другой команды).
            let Some(session) = pick(&g) else {
                return Some((request, reply));
            };
            g.next += 1;
            let id = format!("interception-job-{}.0", g.next);
            let ev = request_paused(&id, &request, reply.has_events(), self.target.get().map_or("", String::as_str), network.as_deref());
            g.paused.insert(id, Paused { session, request, reply, network });
            ev
        };
        if let Some(h) = self.hub.get() {
            let target = self.target.get().cloned().unwrap_or_default();
            h.publish(None, TargetEvent::Page { target, method: "Fetch.requestPaused".into(), params: event });
        }
        None
    }
}

/// Запрос, который страница уже отменила, ждать нечего.
fn purge_cancelled(g: &mut Inner) {
    g.paused.retain(|_, p| !p.reply.is_cancelled());
}

fn take_paused(g: &mut Inner, session: Option<&str>) -> Vec<(Request, Reply)> {
    purge_cancelled(g);
    let ids: Vec<String> = g.paused.iter().filter(|(_, p)| session.is_none_or(|s| p.session == s)).map(|(k, _)| k.clone()).collect();
    ids.into_iter().filter_map(|k| g.paused.remove(&k)).map(|p| (p.request, p.reply)).collect()
}

fn class_of(r: &Request) -> Class {
    match r.destination {
        Destination::Document | Destination::Iframe | Destination::Frame => Class::Document,
        Destination::Script => Class::Script,
        Destination::Style => Class::Stylesheet,
        Destination::Image => Class::Image,
        Destination::Font => Class::Font,
        Destination::Audio | Destination::Video | Destination::Track => Class::Media,
        Destination::Prefetch => Class::Prefetch,
        Destination::Worker | Destination::Manifest | Destination::Favicon => Class::Other,
        Destination::Empty => match r.source {
            RequestSource::Beacon => Class::Ping,
            _ => Class::Xhr,
        },
    }
}

/// `resourceType` события (`Network.ResourceType`). Как в `Network.requestWillBeSent`, кроме `importScripts`: там `Other`
/// (съёмка Chrome 157), здесь `Script` — что шлёт в `Fetch.requestPaused` Chrome, не снято; и кроме `EventSource` (`events`):
/// браузер знает о нём только `kXhr` (`request_conversion.cc:153`, `fetch_handler.cc:622`, `network_handler.cc:1353`).
fn resource_type(r: &Request, events: bool) -> &'static str {
    match r.destination {
        Destination::Document | Destination::Iframe | Destination::Frame => "Document",
        Destination::Script | Destination::Worker => "Script",
        Destination::Style => "Stylesheet",
        Destination::Image => "Image",
        Destination::Font => "Font",
        Destination::Track => "TextTrack",
        Destination::Audio | Destination::Video => "Media",
        Destination::Prefetch => "Fetch",
        Destination::Favicon => "Other",
        Destination::Manifest => "Manifest",
        Destination::Empty => match r.source {
            RequestSource::Fetch if !events => "Fetch",
            RequestSource::Fetch | RequestSource::Xhr => "XHR",
            RequestSource::Beacon => "Ping",
        },
    }
}

/// `initialPriority` по `TypeToPriority` (`resource_fetcher.cc:177`) и приоритетам по умолчанию Blink.
pub(crate) fn priority(r: &Request) -> &'static str {
    match r.destination {
        // `FetchParameters::MakeSynchronous` (`fetch_parameters.cc:104-112`).
        _ if r.synchronous => "VeryHigh",
        Destination::Document | Destination::Iframe | Destination::Frame | Destination::Style | Destination::Font => "VeryHigh",
        Destination::Script if r.async_or_defer => "Low",
        // Главный скрипт воркера запрашивает браузер (`net::IDLE`), модули-зависимости (`cors`) — Blink; съёмка Chrome 157.
        Destination::Worker if r.mode == RequestMode::SameOrigin => "VeryLow",
        // `ComputeLoadPriority` понижает `sendBeacon` (`resource_fetcher.cc:650-656`).
        Destination::Empty if r.source == RequestSource::Beacon => "VeryLow",
        Destination::Script | Destination::Worker | Destination::Empty | Destination::Favicon => "High",
        Destination::Manifest => "Medium",
        Destination::Image | Destination::Track | Destination::Audio | Destination::Video => "Low",
        Destination::Prefetch => "VeryLow",
    }
}

fn referrer_policy(p: ReferrerPolicy) -> &'static str {
    match p {
        ReferrerPolicy::NoReferrer => "no-referrer",
        ReferrerPolicy::NoReferrerWhenDowngrade => "no-referrer-when-downgrade",
        ReferrerPolicy::SameOrigin => "same-origin",
        ReferrerPolicy::Origin => "origin",
        ReferrerPolicy::StrictOrigin => "strict-origin",
        ReferrerPolicy::OriginWhenCrossOrigin => "origin-when-cross-origin",
        ReferrerPolicy::StrictOriginWhenCrossOrigin => "strict-origin-when-cross-origin",
        ReferrerPolicy::UnsafeUrl => "unsafe-url",
    }
}

/// `Fetch.requestPaused` (`FetchHandler::RequestIntercepted`, `fetch_handler.cc:585-626`): этапа ответа нет, поэтому без
/// `response*`; `networkId` — при включённом `Network`; `redirectedRequestId` — только у шага редиректа (здесь шагов нет:
/// редиректы ведёт сеть внутри загрузки, долг).
fn request_paused(id: &str, r: &Request, events: bool, frame: &str, network: Option<&str>) -> Value {
    let mut headers = Map::new();
    let mut all: Vec<(&str, &str)> = r.headers.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    if let Some(referrer) = &r.referrer {
        all.push(("Referer", referrer));
    }
    for (k, v) in all {
        match headers.get_mut(k) {
            Some(Value::String(s)) => {
                s.push('\n');
                s.push_str(v);
            }
            _ => {
                headers.insert(k.to_string(), json!(v));
            }
        }
    }
    let (url, fragment) = match r.url.as_str().split_once('#') {
        Some((u, f)) => (u, Some(f)),
        None => (r.url.as_str(), None),
    };
    let mut request = json!({"url": url, "method": r.method, "headers": headers, "initialPriority": priority(r), "referrerPolicy": referrer_policy(r.referrer_policy)});
    if let Some(f) = fragment {
        request["urlFragment"] = json!(format!("#{f}"));
    }
    if let Some(body) = &r.body {
        request["hasPostData"] = json!(true);
        if !body.is_empty() {
            request["postData"] = json!(String::from_utf8_lossy(body));
            request["postDataEntries"] = json!([{"bytes": base64(body)}]);
        }
    }
    let mut ev = json!({"requestId": id, "request": request, "frameId": frame, "resourceType": resource_type(r, events)});
    if let Some(n) = network {
        ev["networkId"] = json!(n);
    }
    ev
}

fn decode_base64(s: &str, what: &str) -> Result<Vec<u8>, CdpError> {
    let bad = || CdpError::invalid_params(format!("Invalid parameters: {what}: string value expected"));
    let mut out = Vec::with_capacity(s.len() / 4 * 3);
    let (mut acc, mut bits) = (0u32, 0);
    for c in s.trim_end_matches('=').bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'\r' | b'\n' => continue,
            _ => return Err(bad()),
        };
        acc = acc << 6 | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Ok(out)
}

/// `Fetch.HeaderEntry[]` с проверкой `IsValidHeaderName`/`IsValidHeaderValue` (`ValidateHeaders`).
fn header_entries(v: &Value, request: bool) -> Result<Vec<(String, String)>, CdpError> {
    let list = v.as_array().ok_or_else(|| CdpError::invalid_params("Invalid parameters: headers: array value expected"))?;
    let mut out = Vec::with_capacity(list.len());
    for e in list {
        let name = e.get("name").and_then(Value::as_str).ok_or_else(|| CdpError::invalid_params("Invalid parameters: name: string value expected"))?;
        let value = e.get("value").and_then(Value::as_str).ok_or_else(|| CdpError::invalid_params("Invalid parameters: value: string value expected"))?;
        let token = !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b));
        if !token || value.bytes().any(|b| matches!(b, 0 | b'\r' | b'\n')) {
            return Err(CdpError::invalid_params(format!("Invalid header: {name}")));
        }
        if request && !request_header_safe(name, value) {
            return Err(CdpError::invalid_params(format!("Unsafe header: {name}")));
        }
        out.push((name.to_string(), value.to_string()));
    }
    Ok(out)
}

/// `network::IsRequestHeaderSafe` (`header_util.cc:73`).
fn request_header_safe(name: &str, value: &str) -> bool {
    const UNSAFE: [&str; 9] = ["content-length", "host", "trailer", "te", "upgrade", "cookie2", "keep-alive", "transfer-encoding", "set-cookie"];
    let n = name.to_ascii_lowercase();
    if UNSAFE.contains(&n.as_str()) || n == "available-dictionary" || n.starts_with("proxy-") {
        return false;
    }
    let tokens = || value.split(',').map(|t| t.trim().to_ascii_lowercase());
    match n.as_str() {
        "accept-encoding" => !tokens().any(|t| matches!(t.split(';').next().unwrap_or("").trim(), "dcb" | "dcz" | "*")),
        "connection" => tokens().all(|t| t == "close" || t == "keep-alive"),
        "x-http-method" | "x-http-method-override" | "x-method-override" => !tokens().any(|t| matches!(t.as_str(), "connect" | "trace" | "track")),
        _ => true,
    }
}

/// `Network.ErrorReason` → ошибка сети (`NetErrorFromString`).
fn net_error(reason: &str) -> Option<&'static str> {
    Some(match reason {
        "Failed" => "net::ERR_FAILED",
        "Aborted" => "net::ERR_ABORTED",
        "TimedOut" => "net::ERR_TIMED_OUT",
        "AccessDenied" => "net::ERR_ACCESS_DENIED",
        "ConnectionClosed" => "net::ERR_CONNECTION_CLOSED",
        "ConnectionReset" => "net::ERR_CONNECTION_RESET",
        "ConnectionRefused" => "net::ERR_CONNECTION_REFUSED",
        "ConnectionAborted" => "net::ERR_CONNECTION_ABORTED",
        "ConnectionFailed" => "net::ERR_CONNECTION_FAILED",
        "NameNotResolved" => "net::ERR_NAME_NOT_RESOLVED",
        "InternetDisconnected" => "net::ERR_INTERNET_DISCONNECTED",
        "AddressUnreachable" => "net::ERR_ADDRESS_UNREACHABLE",
        "BlockedByClient" => BLOCKED,
        "BlockedByResponse" => "net::ERR_BLOCKED_BY_RESPONSE",
        _ => return None,
    })
}

/// `net::GetHttpReasonPhrase`.
fn reason_phrase(code: i64) -> &'static str {
    match code {
        100 => "Continue",
        101 => "Switching Protocols",
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        203 => "Non-Authoritative Information",
        204 => "No Content",
        205 => "Reset Content",
        206 => "Partial Content",
        300 => "Multiple Choices",
        301 => "Moved Permanently",
        302 => "Found",
        303 => "See Other",
        304 => "Not Modified",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        406 => "Not Acceptable",
        408 => "Request Timeout",
        409 => "Conflict",
        410 => "Gone",
        412 => "Precondition Failed",
        413 => "Request Entity Too Large",
        415 => "Unsupported Media Type",
        416 => "Requested Range Not Satisfiable",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ => "",
    }
}

fn not_enabled() -> CdpError {
    CdpError::server("Fetch domain is not enabled")
}

fn invalid_id() -> CdpError {
    CdpError::invalid_params("Invalid InterceptionId.")
}

fn request_id(p: &Value) -> Result<&str, CdpError> {
    p.get("requestId").and_then(Value::as_str).ok_or_else(|| CdpError::invalid_params("Invalid parameters: requestId: string value expected"))
}

impl CacheSwitch {
    /// `Fetch.*` сессии. `None` — метод не `Fetch.*`.
    pub(crate) fn fetch_command(&self, session: &str, method: &str, p: &Value) -> Option<Result<Value, CdpError>> {
        let r = match method {
            "Fetch.enable" => self.fetch_enable(session, p),
            "Fetch.disable" => {
                let back = {
                    let mut g = self.fetch.lock();
                    g.fetch.remove(session);
                    self.fetch.recount(&g);
                    take_paused(&mut g, Some(session))
                };
                self.resume(back);
                Ok(json!({}))
            }
            "Fetch.continueRequest" => self.fetch_continue(session, p),
            "Fetch.failRequest" => self.fetch_fail(session, p),
            "Fetch.fulfillRequest" => self.fetch_fulfill(session, p),
            // Этапа `Response` нет: тело ответа брать не у чего (тексты `CanGetResponseBody`, `devtools_url_loader_interceptor.cc:1261`).
            "Fetch.getResponseBody" | "Fetch.takeResponseBodyAsStream" => self.known(session, p).and_then(|()| {
                Err(CdpError::server("Can only get response body on HeadersReceived pattern matched requests."))
            }),
            "Fetch.continueResponse" => self.known(session, p).and_then(|()| Err(CdpError::server("Invalid state for continueInterceptedRequest"))),
            "Fetch.continueWithAuth" => self.known(session, p).and_then(|()| Err(CdpError::invalid_params("authChallengeResponse not expected."))),
            _ => return None,
        };
        Some(r)
    }

    /// Домен включён у сессии и запрос с таким номером ждёт её.
    fn known(&self, session: &str, p: &Value) -> Result<(), CdpError> {
        let g = self.fetch.lock();
        if !g.fetch.contains_key(session) {
            return Err(not_enabled());
        }
        let id = request_id(p)?;
        match g.paused.get(id) {
            Some(j) if j.session == session => Ok(()),
            _ => Err(invalid_id()),
        }
    }

    /// Забирает ждущий запрос сессии (`Fetch` включён, номер известен).
    fn take(&self, session: &str, id: &str, check: impl FnOnce(&Request) -> Result<(), CdpError>) -> Result<Paused, CdpError> {
        let mut g = self.fetch.lock();
        if !g.fetch.contains_key(session) {
            return Err(not_enabled());
        }
        purge_cancelled(&mut g);
        match g.paused.get(id) {
            Some(j) if j.session == session => check(&j.request).map(|()| g.paused.remove(id).expect("present")),
            _ => Err(invalid_id()),
        }
    }

    /// Ждущие запросы идут дальше без изменений (`Fetch.disable`, закрытие сессии: `InterceptionJob::Detach`, `devtools_url_loader_interceptor.cc:1326`).
    pub(crate) fn resume(&self, back: Vec<(Request, Reply)>) {
        for (request, reply) in back {
            self.forward(request, reply);
        }
    }

    /// Ждущие запросы бросаются как `net::ERR_ABORTED` (страница закрыта: загрузчик отсоединён).
    pub(crate) fn abort(&self, back: Vec<(Request, Reply)>) {
        for (_, reply) in back {
            reply.send(Err(LoadError("net::ERR_ABORTED".into())));
        }
    }

    fn fetch_enable(&self, session: &str, p: &Value) -> Result<Value, CdpError> {
        let mut patterns = Vec::new();
        match p.get("patterns") {
            None | Some(Value::Null) => patterns.push(Pattern { url: vec!['*'], classes: Vec::new() }),
            Some(list) => {
                for item in list.as_array().ok_or_else(|| CdpError::invalid_params("Invalid parameters: patterns: array value expected"))? {
                    let mut classes = Vec::new();
                    if let Some(t) = item.get("resourceType").and_then(Value::as_str).filter(|t| !t.is_empty()) {
                        classes.extend(match t {
                            "Document" => vec![Class::Document],
                            "Stylesheet" => vec![Class::Stylesheet],
                            "Image" => vec![Class::Image],
                            "Media" => vec![Class::Media],
                            "Font" => vec![Class::Font],
                            "Script" => vec![Class::Script],
                            "XHR" | "EventSource" => vec![Class::Xhr],
                            "Fetch" => vec![Class::Xhr, Class::Prefetch],
                            "Ping" => vec![Class::Ping],
                            "CSPViolationReport" => vec![Class::Csp],
                            "Other" => vec![Class::Other],
                            _ => return Err(CdpError::invalid_params(format!("Unknown resource type in fetch filter: '{t}'"))),
                        });
                    }
                    match item.get("requestStage").and_then(Value::as_str).unwrap_or("Request") {
                        "Request" => {}
                        "Response" => return Err(CdpError::server("Response stage interception is not supported")),
                        s => return Err(CdpError::invalid_params(format!("Unsupported request stage '{s}'"))),
                    }
                    let url = item.get("urlPattern").and_then(Value::as_str).unwrap_or("*");
                    patterns.push(Pattern { url: url.chars().collect(), classes });
                }
            }
        }
        if patterns.is_empty() && p.get("handleAuth").and_then(Value::as_bool).unwrap_or(false) {
            return Err(CdpError::invalid_params("Can't specify empty patterns with handleAuth set"));
        }
        let mut g = self.fetch.lock();
        g.fetch.insert(session.to_string(), patterns);
        self.fetch.recount(&g);
        Ok(json!({}))
    }

    fn fetch_continue(&self, session: &str, p: &Value) -> Result<Value, CdpError> {
        if !self.fetch.lock().fetch.contains_key(session) {
            return Err(not_enabled());
        }
        let headers = p.get("headers").filter(|h| !h.is_null()).map(|h| header_entries(h, true)).transpose()?;
        let id = request_id(p)?;
        let post = p.get("postData").and_then(Value::as_str).map(|s| decode_base64(s, "postData")).transpose()?;
        let url = p.get("url").and_then(Value::as_str).map(|u| Url::parse(u).map_err(|_| CdpError::server("Invalid modified URL"))).transpose()?;
        // Навигация идёт в сеть без заголовков автора (`FetchRequest::navigate` их не берёт): подмена невыполнима — ошибка, не пропуск.
        let job = self.take(session, id, |r| match (&headers, r.mode) {
            (Some(_), RequestMode::Navigate) => Err(CdpError::server("Overriding headers of navigation requests is not supported")),
            _ => Ok(()),
        })?;
        let (mut request, reply) = (job.request, job.reply);
        if let Some(u) = url {
            // Признак документа `file:` (`fileloader`) в сеть не уходит: происхождение такого документа — `null`.
            if u.scheme() != "file" && request.initiator.as_deref() == Some(crate::fileloader::FILE_INITIATOR) {
                request.initiator = Some("null".into());
            }
            request.url = u;
        }
        if let Some(m) = p.get("method").and_then(Value::as_str) {
            request.method = m.to_string();
        }
        if let Some(b) = post {
            request.body = Some(b);
        }
        match headers {
            // Подмена заголовков идёт после проверок Blink (CORS, запреты Fetch для страницы) — прямо в сетевой запрос
            // (`DevToolsURLLoaderInterceptor`, `continueRequest`): `Origin`, `Referer`, `User-Agent`, `Cookie`, `Via`,
            // `Date`, `Sec-*` и прочие запрещённые странице уходят как есть (съёмка Chrome 157).
            // Для загрузчика сети это те же заголовки сессии, что у `Network.setExtraHTTPHeaders`: путь мимо запретов.
            Some(h) => {
                let carrier = Tap::default();
                carrier.set(Effective { headers: h.clone(), sockets: false });
                request.headers = h;
                crate::cdpws::resume(Some(&Arc::new(carrier)), request, |r| self.forward(r, reply));
            }
            None => self.forward(request, reply),
        }
        Ok(json!({}))
    }

    fn fetch_fail(&self, session: &str, p: &Value) -> Result<Value, CdpError> {
        if !self.fetch.lock().fetch.contains_key(session) {
            return Err(not_enabled());
        }
        let reason = p.get("errorReason").and_then(Value::as_str).ok_or_else(|| CdpError::invalid_params("Invalid parameters: errorReason: string value expected"))?;
        let err = net_error(reason).ok_or_else(|| CdpError::invalid_params("Unknown errorReason"))?;
        let job = self.take(session, request_id(p)?, |_| Ok(()))?;
        job.reply.send(Err(LoadError(err.into())));
        Ok(json!({}))
    }

    fn fetch_fulfill(&self, session: &str, p: &Value) -> Result<Value, CdpError> {
        if !self.fetch.lock().fetch.contains_key(session) {
            return Err(not_enabled());
        }
        let id = request_id(p)?;
        let code = p.get("responseCode").and_then(Value::as_i64).ok_or_else(|| CdpError::invalid_params("Invalid parameters: responseCode: integer value expected"))?;
        let phrase = match p.get("responsePhrase").and_then(Value::as_str) {
            Some(s) => s.to_string(),
            None => reason_phrase(code).to_string(),
        };
        if phrase.is_empty() || !(100..=999).contains(&code) {
            return Err(CdpError::invalid_params("Invalid http status code or phrase"));
        }
        let listed = p.get("responseHeaders").filter(|h| !h.is_null());
        let binary = p.get("binaryResponseHeaders").and_then(Value::as_str);
        let mut headers = Vec::new();
        match (listed, binary) {
            (Some(_), Some(_)) => return Err(CdpError::invalid_params("Only one of responseHeaders or binaryHeaders may be present")),
            (Some(h), None) => headers = header_entries(h, false)?,
            (None, Some(b)) => {
                for line in String::from_utf8_lossy(&decode_base64(b, "binaryResponseHeaders")?).split('\0').filter(|l| !l.is_empty()) {
                    if let Some((k, v)) = line.split_once(':') {
                        headers.push((k.trim().to_string(), v.trim().to_string()));
                    }
                }
            }
            (None, None) => {}
        }
        let body = p.get("body").and_then(Value::as_str).map(|b| decode_base64(b, "body")).transpose()?.unwrap_or_default();
        let job = self.take(session, id, |_| Ok(()))?;
        let r = &job.request;
        let cross = r.initiator.as_deref().is_some_and(|o| o != r.url.origin().ascii_serialization());
        let tainting = match (cross, r.mode) {
            (true, RequestMode::NoCors) => Tainting::Opaque,
            (true, RequestMode::Cors) => Tainting::Cors,
            _ => Tainting::Basic,
        };
        let status = u16::try_from(code).unwrap_or(200);
        if matches!(r.destination, Destination::Document) {
            self.fetch.downloads.record(r.url.as_str(), r.url.as_str(), (status, &phrase), &headers, Some(body.clone()));
            if let Some(e) = crate::netloader::no_document(status) {
                job.reply.send(Err(e));
                return Ok(json!({}));
            }
        }
        job.reply.send(Ok(Response { status, status_text: phrase, headers, body, url: r.url.clone(), redirects: Vec::new(), tainting, nav: None }));
        Ok(json!({}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(p: &str, s: &str) -> bool {
        wildcard(&p.chars().collect::<Vec<_>>(), &s.chars().collect::<Vec<_>>())
    }

    /// Blink понижает `sendBeacon` (`resource_fetcher.cc:650-656`): так же он идёт и по сети (`u=4`).
    #[test]
    fn beacons_are_very_low() {
        let of = |source| priority(&Request { source, destination: Destination::Empty, ..Request::navigation(Url::parse("http://h/").unwrap()) });
        assert_eq!([RequestSource::Beacon, RequestSource::Fetch, RequestSource::Xhr].map(of), ["VeryLow", "High", "High"]);
    }

    #[test]
    fn match_pattern() {
        assert!(w("*", "http://a/b"));
        assert!(w("*s.js", "http://a/s.js"));
        assert!(!w("*s.js", "http://a/s.json"));
        assert!(w("http://a/?.js", "http://a/s.js"));
        assert!(!w("http://a/?.js", "http://a/.js"));
        assert!(w("a*b*c", "aXbYc"));
        assert!(!w("a*b*c", "aXbY"));
    }

    #[test]
    fn blocked_urls_parts() {
        assert!(contains_parts("http://a/s.js", "s.js"));
        assert!(contains_parts("http://a/x/s.js", "*x*s.js"));
        assert!(!contains_parts("http://a/s.js", "s.js*x"));
    }

    #[test]
    fn url_pattern() {
        let p = UrlPattern::parse("http://127.0.0.1:8080/*.js").unwrap();
        assert!(p.matches(&Url::parse("http://127.0.0.1:8080/a/s.js").unwrap()));
        assert!(!p.matches(&Url::parse("http://127.0.0.1:8081/s.js").unwrap()));
        assert!(!p.matches(&Url::parse("https://127.0.0.1:8080/s.js").unwrap()));
        assert!(UrlPattern::parse("s.js").is_none());
    }

    #[test]
    fn url_pattern_modifiers() {
        let m = |p: &str, u: &str| UrlPattern::parse(p).unwrap().matches(&Url::parse(u).unwrap());
        assert!(m("http://h/books/:id?", "http://h/books"));
        assert!(m("http://h/books/:id?", "http://h/books/1"));
        assert!(!m("http://h/books/:id?", "http://h/books/1/2"));
        assert!(!m("http://h/books/:id", "http://h/books"));
        assert!(m("http://h/books/:id+", "http://h/books/1/2"));
        assert!(!m("http://h/books/:id+", "http://h/books"));
        assert!(m("http://h/books/:id*", "http://h/books"));
        assert!(m("http://h/books/:id*", "http://h/books/1/2/3"));
        assert!(m("http://h/:a/x/*", "http://h/q/x/y/z"));
    }

    #[test]
    fn request_header_safety() {
        assert!(!request_header_safe("Host", "x"));
        assert!(!request_header_safe("content-length", "1"));
        assert!(!request_header_safe("Proxy-Foo", "1"));
        assert!(!request_header_safe("Accept-Encoding", "gzip, *"));
        assert!(!request_header_safe("Accept-Encoding", "dcb;q=1"));
        assert!(request_header_safe("Accept-Encoding", "gzip, br"));
        assert!(!request_header_safe("Connection", "upgrade"));
        assert!(request_header_safe("Connection", "keep-alive, close"));
        assert!(!request_header_safe("X-HTTP-Method-Override", "TRACE"));
        assert!(request_header_safe("X-HTTP-Method-Override", "PUT"));
        assert!(request_header_safe("Cookie", "a=b"));
    }

    #[test]
    fn base64_decode() {
        assert_eq!(decode_base64("aGVsbG8=", "x").unwrap(), b"hello");
        assert_eq!(decode_base64(&base64(b"\x00\xffab"), "x").unwrap(), b"\x00\xffab");
        assert!(decode_base64("a$b", "x").is_err());
    }
}
