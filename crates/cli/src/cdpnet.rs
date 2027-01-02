//! События `Network.*` режима `untra cdp` из журнала сети страницы (`Page::network_log`): значения только из
//! загрузки — URL, метод, заголовки автора, статус, заголовки и тело ответа, время. Чистые функции без страницы.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::time::Instant;

use serde_json::{Map, Value, json};
use untra_page::NetEntry;
use untra_profile::agent::AgentOverride;
use untra_profile::{Profile, derive};

use crate::netloader::facts::{Answer, Arrived, Facts, NetFacts, PostData, Wire, head_size, redirect_method};

/// Исход записи, чей `Reply` загрузчик бросил без ответа (`Tap::drop`): так он поступает с отменённым запросом. Паника задачи
/// сети выглядит так же: журнал их не различает.
const DROPPED: &str = "loader dropped the request";

/// `errorText` как у Chrome: имя `net::ERR_…` без пояснения и обёрток (`navigation failed: URL: `); текст без имени — как есть.
pub(crate) fn error_text(e: &str) -> &str {
    let Some(i) = e.find("net::ERR_") else { return e };
    let tail = &e[i..];
    let n = tail["net::ERR_".len()..].find(|c: char| !(c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')).map_or(tail.len(), |k| k + "net::ERR_".len());
    &tail[..n]
}

/// Как далеко событиями описан запрос.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Stage {
    Started,
    Responded,
    Closed,
}

/// Что уже сообщено клиенту по запросам текущей страницы (номер — `NetEntry::seq`).
#[derive(Clone, Default)]
pub struct NetCursor {
    pub enabled: bool,
    /// Изменения журнала, уже разобранные [`changes`] (`untra_page::NetWatch::revision`).
    pub rev: u64,
    /// Документ этого журнала (`untra_page::NetWatch::document`) у страницы движка; 0 — ещё не известен.
    pub document: u64,
    stages: BTreeMap<u64, Stage>,
    /// Что сообщено об идущих запросах с ответом.
    told: BTreeMap<u64, Told>,
    /// `loaderId` идущей навигации, о журнале которой уже сообщено [`started`] (до её возврата).
    early: Option<String>,
    /// Прошлый проход оставил запрос, сведения о котором ещё в пути ([`NetFacts::in_flight`]): его записи нужны ещё раз.
    held: bool,
}

impl NetCursor {
    /// Записи прошлого прохода разобраны все: отметку журнала можно сдвинуть.
    pub fn settled(&self) -> bool {
        !self.held
    }

    /// Страница заменена: журнал новый, нумерация с нуля.
    pub fn reset(&mut self) {
        self.stages.clear();
        self.told.clear();
        (self.rev, self.document) = (0, 0);
        self.early = None;
    }

    /// Навигация `loader_id` вернулась, её журнал принят командой: учёт с нуля, кроме сообщённого о нём [`started`].
    pub fn adopt(&mut self, loader_id: &str) {
        if self.early.as_deref() != Some(loader_id) {
            self.reset();
        }
        self.early = None;
    }

    /// `requestWillBeSent` запроса `seq` навигации `loader_id` уже ушёл ([`started`]).
    pub fn sent_early(&self, loader_id: &str, seq: u64) -> bool {
        self.early.as_deref() == Some(loader_id) && self.stages.contains_key(&seq)
    }

    /// `Network.enable`: прошлые запросы не сообщаются (Chrome шлёт события только о новых).
    pub fn enable(&mut self, existing: &[NetEntry]) {
        self.enabled = true;
        for e in existing {
            self.stages.insert(e.seq, Stage::Closed);
        }
    }
}

/// Заголовки устройства, которые Chrome показывает в самом `requestWillBeSent`: их ставят до сети blink и браузер.
#[derive(Clone)]
pub struct Agent {
    user_agent: String,
    /// `Accept-Language` команды `setUserAgentOverride`; язык профиля ставит сеть, и здесь его нет.
    language: Option<String>,
    /// Подсказки по умолчанию (`sec-ch-ua`, `-mobile`, `-platform`) — только надёжным адресам.
    hints: Vec<(&'static str, String)>,
    /// `DNT` и `Sec-GPC` включённых настроек профиля: их ставят и blink, и браузер.
    privacy: Vec<(&'static str, String)>,
}

impl Agent {
    pub fn of(p: &Profile) -> Agent {
        let dnt = p.navigator.dnt().map(|v| ("DNT", v.to_string()));
        let privacy = dnt.into_iter().chain(p.navigator.gpc().then(|| ("Sec-GPC", "1".to_string()))).collect();
        Agent { user_agent: p.net.user_agent.clone(), language: None, hints: hints(derive::ua_data(p).as_ref()), privacy }
    }

    /// То же у запроса, ушедшего с командой `setUserAgentOverride`; UA без метаданных — без подсказок. Настройки приватности
    /// команда не меняет.
    fn with(&self, a: &AgentOverride) -> Agent {
        let (user_agent, hints) = match a.user_agent() {
            Some(ua) => (ua.to_string(), hints(a.metadata.as_ref())),
            None => (self.user_agent.clone(), self.hints.clone()),
        };
        Agent { user_agent, language: a.accept_language(), hints, privacy: self.privacy.clone() }
    }

    fn hints_for(&self, url: &str) -> &[(&'static str, String)] {
        if trustworthy(url) { &self.hints } else { &[] }
    }
}

fn hints(ua: Option<&derive::UaData>) -> Vec<(&'static str, String)> {
    ["sec-ch-ua", "sec-ch-ua-mobile", "sec-ch-ua-platform"].into_iter().filter_map(|n| Some((n, ua?.header(n)?))).collect()
}

/// Secure Contexts, 3.1, для сетевых адресов: шифрованная схема или свой узел.
fn trustworthy(url: &str) -> bool {
    let Ok(u) = untra_page::Url::parse(url) else { return false };
    let local = |h: &str| {
        let h = h.trim_end_matches('.');
        let ip = h.trim_start_matches('[').trim_end_matches(']').parse::<std::net::IpAddr>();
        h == "localhost" || h.ends_with(".localhost") || ip.is_ok_and(|i| i.is_loopback())
    };
    matches!(u.scheme(), "https" | "wss") || matches!(u.scheme(), "http" | "ws") && u.host_str().is_some_and(local)
}

/// Кадр, загрузчик и документ, к которым относятся события.
pub struct NetScope<'a> {
    pub agent: &'a Agent,
    pub frame_id: &'a str,
    pub loader_id: &'a str,
    pub document_url: &'a str,
    /// Журнал начинается с запроса документа; у `about:` его нет, и первая запись — подресурс.
    pub requested: bool,
    /// Начало отсчёта `timestamp` (монотонные часы бэкенда).
    pub base: Instant,
    /// `timestamp` сейчас — для ответа, чей исход ещё не известен.
    pub now: f64,
    /// `initiator` запроса документа, начатого страницей (скрипт — `script`, клик и форма — `other`); `None` — `other`.
    pub document_initiator: Option<&'a Value>,
    /// Навигация началась жестом пользователя (`hasUserGesture`).
    pub user_gesture: bool,
    /// Тело `POST` запроса документа навигации (`request.hasPostData`, `postData`, `postDataEntries`); у редиректа в `GET` его нет.
    pub document_post: Option<&'a [u8]>,
    /// Сетевые сведения запросов вкладки; `None` — запроса в сети не было.
    pub facts: Option<&'a NetFacts>,
}

impl NetScope<'_> {
    /// Запрос документа самой загрузки; прочие запросы типа `document` — вложенных кадров.
    fn is_document(&self, e: &NetEntry) -> bool {
        self.requested && e.seq == 0
    }

    /// `documentURL` и `initiator.url` — без фрагмента (`inspector_network_agent.cc:1444`, `:1983`; `network_handler.cc:3285`).
    fn document(&self) -> &str {
        self.document_url.split('#').next().unwrap_or_default()
    }

    /// Сведения о записи; `None` — её запрос до загрузчика вкладки не дошёл.
    fn facts(&self, e: &NetEntry) -> Option<Facts> {
        self.facts?.bind(self.loader_id, e)
    }

    /// Заголовки устройства, с которыми ушёл запрос; до загрузчика не дошёл — последней команды.
    fn agent(&self, facts: Option<&Facts>) -> Cow<'_, Agent> {
        let command = facts.map_or_else(|| self.facts.and_then(NetFacts::agent), |f| f.agent.clone());
        command.map_or(Cow::Borrowed(self.agent), |a| Cow::Owned(self.agent.with(&a)))
    }

    /// Момент монотонных секунд сети (`untra_net::ticks_of`) по шкале `timestamp`.
    fn moment(&self, ticks: f64) -> f64 {
        ticks - untra_net::ticks_of(self.base)
    }
}

/// Номер запроса по `requestId`; `None` — чужой загрузчик, не наш формат или документ без запроса (`requested` —
/// [`NetScope::requested`]).
pub fn seq_of(request_id: &str, loader_id: &str, requested: bool) -> Option<u64> {
    if request_id == loader_id {
        return requested.then_some(0);
    }
    request_id.strip_prefix(loader_id)?.strip_prefix('.')?.parse().ok()
}

fn request_id(scope: &NetScope, seq: u64) -> String {
    id_of(scope.loader_id, seq, scope.requested)
}

/// `requestId` запроса `seq` загрузки `loader_id` (у документа — сам `loaderId`, как `devtools_navigation_token`);
/// `requested` — [`NetScope::requested`].
pub fn id_of(loader_id: &str, seq: u64, requested: bool) -> String {
    if seq == 0 && requested { loader_id.to_string() } else { format!("{loader_id}.{seq}") }
}

pub(crate) fn cdp_type(t: &str) -> &'static str {
    match t {
        "document" => "Document",
        "stylesheet" => "Stylesheet",
        "image" => "Image",
        "script" => "Script",
        "font" => "Font",
        "media" => "Media",
        "texttrack" => "TextTrack",
        "fetch" => "Fetch",
        "xhr" => "XHR",
        "ping" => "Ping",
        "manifest" => "Manifest",
        "eventsource" => "EventSource",
        _ => "Other",
    }
}

/// Заголовки объектом CDP: значения одного имени — через `\n`.
fn headers_object(h: &[(String, String)]) -> Value {
    let mut m = Map::new();
    for (k, v) in h {
        match m.get_mut(k) {
            Some(Value::String(s)) => *s = format!("{s}\n{v}"),
            _ => drop(m.insert(k.clone(), json!(v))),
        }
    }
    Value::Object(m)
}

pub(crate) fn header<'a>(h: &'a [(String, String)], name: &str) -> Option<&'a str> {
    h.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
}

/// `(mimeType, charset)` из `Content-Type`.
pub(crate) fn mime_charset(h: &[(String, String)]) -> (String, String) {
    let Some(ct) = header(h, "content-type") else { return (String::new(), String::new()) };
    let mut parts = ct.split(';');
    let mime = parts.next().unwrap_or("").trim().to_ascii_lowercase();
    let charset = parts
        .filter_map(|p| p.split_once('='))
        .find(|(k, _)| k.trim().eq_ignore_ascii_case("charset"))
        .map(|(_, v)| v.trim().trim_matches('"').to_string())
        .unwrap_or_default();
    (mime, charset)
}

fn ts(scope: &NetScope, e: &NetEntry, extra_ms: u64) -> f64 {
    e.started.saturating_duration_since(scope.base).as_secs_f64() + extra_ms as f64 / 1000.0
}

/// Тело запроса в `Network.Request` (`FormDataToString`, `inspector_network_agent.cc:902-935`): `hasPostData` — если оно есть,
/// содержимое — если хранится и не больше `maxPostDataSize`.
fn put_post(request: &mut Value, post: &PostData, facts: Option<&NetFacts>) {
    if *post == PostData::None {
        return;
    }
    request["hasPostData"] = json!(true);
    if let PostData::Bytes(b) = post
        && facts.is_none_or(|f| f.shows(b.len()))
    {
        if !b.is_empty() {
            request["postData"] = json!(text(b));
        }
        request["postDataEntries"] = json!([{"bytes": base64(b)}]);
    }
}

/// `String::FromUtf8WithLatin1Fallback`.
fn text(b: &[u8]) -> String {
    std::str::from_utf8(b).map_or_else(|_| b.iter().map(|&c| c as char).collect(), String::from)
}

/// Заголовки `Network.Request`: что поставлено до сетевой службы (съёмка 157) — автор, `User-Agent`, подсказки, `Referer`, у
/// документа `Upgrade-Insecure-Requests`, `Origin` — где его ставит не сеть. Остальное (`Host`, `Accept`, `Sec-Fetch-*`,
/// `Cookie`) Chrome показывает только в `requestWillBeSentExtraInfo`.
fn request_headers(scope: &NetScope, e: &NetEntry, facts: Option<&Facts>) -> Vec<(String, String)> {
    let mut out = e.request_headers.clone();
    let mut add = |n: &str, v: &str| {
        if header(&out, n).is_none() {
            out.push((n.into(), v.into()));
        }
    };
    let agent = scope.agent(facts);
    if let Some(l) = &agent.language {
        add("Accept-Language", l);
    }
    if let Some(f) = facts.filter(|f| f.worker_script) {
        // Скрипт воркера грузит браузер: из заголовков у него только этот, настройки приватности
        // (worker_script_fetcher.cc:109-129) и UA с языком команды.
        add("Accept", "*/*");
        for (n, v) in &agent.privacy {
            add(n, v);
        }
        if f.agent.as_ref().is_some_and(|a| a.user_agent().is_some()) {
            add("User-Agent", &agent.user_agent);
        }
        return out;
    }
    let document = e.resource_type == "document";
    if document {
        add("Upgrade-Insecure-Requests", "1");
    }
    add("User-Agent", &agent.user_agent);
    for (n, v) in &agent.privacy {
        add(n, v);
    }
    if !facts.is_some_and(|f| f.no_hints) {
        for (n, v) in agent.hints_for(&e.url) {
            add(n, v);
        }
    }
    if let Some(o) = facts.and_then(|f| f.origin.as_deref()) {
        add("Origin", o);
    }
    match e.referrer.as_deref() {
        Some(r) => add("Referer", r),
        // Политика `Referer` запретила: blink показывает пустое значение, у документа поля нет.
        None if !document && e.url.starts_with("http") => add("Referer", ""),
        None => {}
    }
    out
}

/// Заголовки запроса после перенаправления на `url`: blink собирает его заново — `User-Agent`, `DNT` с `Sec-GPC`
/// (`FrameFetchContext::PrepareRequest` зовётся и здесь) и `Referer`, браузер у документа
/// сохраняет все (и `Content-Type` с `Origin` после смены метода), пересчитывая подсказки (съёмка 157). `wire` — следующее звено.
fn redirected_headers(agent: &Agent, e: &NetEntry, headers: &mut Map<String, Value>, url: &str, same: bool, wire: Option<&Wire>) {
    let is = |k: &str, n: &str| k.eq_ignore_ascii_case(n);
    if e.resource_type == "document" {
        headers.retain(|k, _| !agent.hints.iter().any(|(n, _)| is(k, n)));
        headers.extend(agent.hints_for(url).iter().map(|(n, v)| (n.to_string(), json!(v))));
    } else {
        let kept = |k: &str| {
            let language = agent.language.is_some().then_some("accept-language");
            ["user-agent", "referer"].into_iter().chain(language).chain(agent.privacy.iter().map(|(n, _)| *n)).any(|n| is(k, n))
        };
        headers.retain(|k, _| kept(k));
    }
    match wire {
        Some(w) => {
            headers.retain(|k, _| !is(k, "referer"));
            if let Some(r) = header(&w.sent, "referer") {
                headers.insert("Referer".into(), json!(r));
            }
        }
        // Какой `Referer` ушёл на чужое происхождение, без звена не известно: поля нет, а не прежнее значение.
        None if !same => headers.retain(|k, _| !is(k, "referer")),
        None => {}
    }
}

fn will_be_sent(scope: &NetScope, e: &NetEntry, id: &str, facts: Option<&Facts>) -> Value {
    let ty = cdp_type(e.resource_type);
    let (url, fragment) = match e.url.split_once('#') {
        Some((u, f)) => (u, Some(f)),
        None => (e.url.as_str(), None),
    };
    let mut request = json!({"url": url, "method": e.method, "headers": headers_object(&request_headers(scope, e, facts))});
    // Документ — всегда `net::HIGHEST` (`network_handler.cc:3220`), и у отказа навигации, о запросе которой сведений нет.
    let priority = if e.resource_type == "document" { Some("VeryHigh") } else { facts.map(|f| f.priority) };
    if let Some(p) = priority.filter(|p| !p.is_empty()) {
        request["initialPriority"] = json!(p);
    }
    if let Some(f) = fragment {
        request["urlFragment"] = json!(format!("#{f}"));
    }
    let initiator = match e.resource_type {
        "document" if scope.is_document(e) => scope.document_initiator.cloned().unwrap_or_else(|| json!({"type": "other"})),
        "fetch" | "xhr" | "eventsource" | "ping" => json!({"type": "script"}),
        _ => json!({"type": "parser", "url": scope.document()}),
    };
    match (scope.document_post, e.resource_type, e.method.as_str()) {
        // Chromium `network_handler.cc:3820-3845`: тело есть — `hasPostData`, `postData` (не пусто), `postDataEntries` (`bytes` — base64).
        // `GetPostData` (`network_handler.cc:810-829`): у пустого тела записей нет.
        (Some(body), "document", "POST") if scope.is_document(e) => {
            request["hasPostData"] = json!(true);
            if !body.is_empty() {
                request["postData"] = json!(String::from_utf8_lossy(body));
                request["postDataEntries"] = json!([{"bytes": base64(body)}]);
            }
        }
        (_, "document", _) if scope.is_document(e) => {}
        _ => {
            if let Some(f) = facts {
                put_post(&mut request, &f.post, scope.facts);
            }
        }
    }
    // У документа `documentURL` — адрес его запроса (`network_handler.cc:3285`), а не конечный адрес после редиректов.
    let document = if e.resource_type == "document" { url } else { scope.document() };
    json!({"requestId": id, "loaderId": scope.loader_id, "documentURL": document, "request": request,
        "timestamp": ts(scope, e, 0), "wallTime": e.wall_time_us as f64 / 1e6, "initiator": initiator, "redirectHasExtraInfo": false,
        "type": ty, "frameId": scope.frame_id, "hasUserGesture": scope.user_gesture && scope.is_document(e)})
}

/// Ответ одного шага: где взять соединение, протокол и тайминги.
struct Step<'a> {
    version: &'a str,
    from_cache: bool,
    transfer: &'a untra_net::Transfer,
}

/// `GetProtocolAsString` (`inspector_network_agent.cc:2005-2028`) по версии из сети.
fn protocol(version: &str) -> Option<&'static str> {
    Some(match version {
        "HTTP/2.0" => "h2",
        "HTTP/1.1" => "http/1.1",
        "HTTP/1.0" => "http/1.0",
        "HTTP/0.9" => "http/0.9",
        _ => return None,
    })
}

/// `BuildObjectForTiming` (`inspector_network_agent.cc:873-901`): `requestTime` — по шкале `timestamp`, этапы — мс от него, `-1` — этапа не было.
fn timing(scope: &NetScope, t: &untra_net::ResourceTiming) -> Value {
    json!({"requestTime": scope.moment(t.request_time), "proxyStart": t.proxy_start, "proxyEnd": t.proxy_end, "dnsStart": t.dns_start, "dnsEnd": t.dns_end,
        "connectStart": t.connect_start, "connectEnd": t.connect_end, "sslStart": t.ssl_start, "sslEnd": t.ssl_end,
        "workerStart": -1, "workerReady": -1, "workerFetchStart": -1, "workerRespondWithSettled": -1,
        "sendStart": t.send_start, "sendEnd": t.send_end, "pushStart": 0, "pushEnd": 0,
        "receiveHeadersStart": t.receive_headers_start, "receiveHeadersEnd": t.receive_headers_end})
}

/// `IPAddressToIPAddressSpace` (`ip_address_space_util.cc:247-315`) для адреса соединения.
fn address_space(remote: Option<&str>) -> &'static str {
    use std::net::IpAddr;
    let Some(ip) = remote.and_then(|a| a.parse::<std::net::SocketAddr>().ok()).map(|a| a.ip().to_canonical()) else { return "Unknown" };
    if ip.is_loopback() || ip.is_unspecified() {
        return "Loopback";
    }
    let local = match ip {
        IpAddr::V4(a) => {
            let [x, y, ..] = a.octets();
            a.is_private() || a.is_link_local() || x == 0 || (x == 100 && y & 0xc0 == 64)
        }
        IpAddr::V6(a) => {
            let [x, y, ..] = a.segments();
            x & 0xfe00 == 0xfc00 || matches!(x & 0xffc0, 0xfe80 | 0xfec0) || (x, y) == (0x2001, 0x0db8) || (x == 0x3fff && y & 0xf000 == 0)
        }
    };
    if local { "Local" } else { "Public" }
}

fn without_fragment(url: &str) -> &str {
    url.split('#').next().unwrap_or_default()
}

/// Звенья запроса, ещё не описанные событиями; `quiet` — `ExtraInfo` о них не шлётся.
struct Wires<'a> {
    left: &'a [Wire],
    quiet: bool,
}

/// Навигация, перезапущенная по `Critical-CH`: проходы, ответ которых отброшен, и звенья последнего. Отброшенное — всё, что раньше
/// звеньев ответа `a` (`last` — адрес и статус его конца); у внутренних перенаправлений звеньев нет.
fn restarted<'a>(wire: &'a [Wire], a: &Answer, last: (&str, u16)) -> (Vec<&'a [Wire]>, &'a [Wire]) {
    let mut from = wire.len();
    for (url, status) in std::iter::once(last).chain(a.redirects.iter().rev().map(|r| (r.url.as_str(), r.status))) {
        let url = untra_url::without_userinfo(without_fragment(url)).into_owned();
        let own = |w: &Wire| w.reply.as_ref().is_some_and(|r| r.status == status) && without_fragment(&w.url) == url;
        from = wire[..from].iter().rposition(own).unwrap_or(from);
    }
    let (mut passes, mut at) = (Vec::new(), 0);
    for i in 1..wire.len().min(from + 1) {
        let critical = wire[i - 1].reply.as_ref().is_some_and(|r| header(&r.headers, "critical-ch").is_some());
        if critical && (i == from || without_fragment(&wire[i].url) == without_fragment(&wire[0].url)) {
            passes.push(&wire[at..i]);
            at = i;
        }
    }
    (passes, &wire[at..])
}

impl<'a> Wires<'a> {

    /// Звено ответа `status` с `url`; `None` — ответа с провода не было (кэш, внутренний редирект).
    fn take(&mut self, url: &str, status: u16) -> Option<&'a Wire> {
        let bare = |u: &'a str| u.split('#').next().unwrap_or_default();
        let url = untra_url::without_userinfo(url.split('#').next().unwrap_or_default()).into_owned();
        let i = self.left.iter().position(|w| w.reply.as_ref().is_some_and(|r| r.status == status) && bare(&w.url) == url)?;
        let w = &self.left[i];
        self.left = &self.left[i + 1..];
        (!self.quiet && !w.sent.is_empty() && w.reply.as_ref().is_some_and(|r| !r.from_cache)).then_some(w)
    }

    /// Звено, ушедшее на `url` следующим.
    fn next(&self, url: &str) -> Option<&'a Wire> {
        let bare = |u: &str| untra_url::without_userinfo(u.split('#').next().unwrap_or_default()).into_owned();
        self.left.first().filter(|w| !w.sent.is_empty() && bare(&w.url) == bare(url))
    }
}

/// `Network.requestWillBeSentExtraInfo`: заголовки, как они ушли в соединение, у HTTP/2 — с псевдозаголовками (съёмка 157).
/// `started` — начало звена по шкале `timestamp`.
fn sent_extra(id: &str, w: &Wire, started: f64) -> (String, Value) {
    let v = json!({"requestId": id, "associatedCookies": [], "headers": headers_object(&w.sent), "connectTiming": {"requestTime": started}});
    ("Network.requestWillBeSentExtraInfo".to_string(), v)
}

/// Оба `ExtraInfo` звена с ответом — перед событием, которое на них ссылается (`hasExtraInfo`, `redirectHasExtraInfo`).
fn extra(id: &str, w: &Wire, started: f64) -> Vec<(String, Value)> {
    let Some(r) = &w.reply else { return Vec::new() };
    let v = json!({"requestId": id, "blockedCookies": [], "headers": headers_object(&r.headers), "resourceIPAddressSpace": address_space(r.transfer.remote_addr.as_deref()), "statusCode": r.status});
    vec![sent_extra(id, w, started), ("Network.responseReceivedExtraInfo".to_string(), v)]
}

/// Заголовки `Network.Response`: без `Set-Cookie`; у документа (событие браузера) повторы — через `\n`, имена разного регистра —
/// раздельно, как в ExtraInfo; у прочих (blink) — через `, ` под первым написанием имени (съёмка 157).
fn response_headers(ty: &str, h: &[(String, String)]) -> Value {
    let h: Vec<_> = h.iter().filter(|(k, _)| !k.eq_ignore_ascii_case("set-cookie")).cloned().collect();
    if ty == "document" {
        return headers_object(&h);
    }
    let mut out: Vec<(String, String)> = Vec::new();
    for (k, v) in h {
        match out.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case(&k)) {
            Some((_, all)) => *all = format!("{all}, {v}"),
            None => out.push((k, v)),
        }
    }
    headers_object(&out)
}

/// `Network.Response`; без `step` (о передаче ничего не известно) полей о ней нет.
fn response_object(scope: &NetScope, ty: &str, url: &str, (status, status_text): (u16, &str), headers: &[(String, String)], encoded: u64, step: Option<Step>) -> Value {
    let (mime, charset) = mime_charset(headers);
    // Документ на своём узле — тоже `secure` (съёмка 157).
    let secure = url.starts_with("https:") || url.starts_with("wss:") || ty == "document" && trustworthy(url);
    // Адрес — без фрагмента (`network_handler.cc:2947`, `inspector_network_agent.cc:1178`).
    let url = url.split('#').next().unwrap_or_default();
    let mut v = json!({"url": url, "status": status, "statusText": status_text, "headers": response_headers(ty, headers),
        "mimeType": mime, "charset": charset, "connectionReused": false, "connectionId": 0,
        "encodedDataLength": encoded, "securityState": if secure { "secure" } else { "insecure" }});
    let Some(s) = step else {
        // Ответ без HTTP: протокол — схема адреса.
        if let Some((scheme @ ("data" | "blob" | "file"), _)) = url.split_once(':') {
            v["protocol"] = json!(scheme);
        }
        return v;
    };
    v["connectionReused"] = json!(s.transfer.connection_reused);
    v["connectionId"] = json!(s.transfer.connection_id.unwrap_or(0));
    v["fromDiskCache"] = json!(s.from_cache);
    if let Some(p) = protocol(s.version) {
        v["protocol"] = json!(p);
    }
    if let Some(a) = s.transfer.remote_addr.as_deref().and_then(|a| a.parse::<std::net::SocketAddr>().ok()) {
        // `IPAddressToString` (`:779-786`): IPv6 — в скобках.
        v["remoteIPAddress"] = json!(if a.is_ipv6() { format!("[{}]", a.ip()) } else { a.ip().to_string() });
        v["remotePort"] = json!(a.port());
    }
    if let Some(t) = &s.transfer.timing {
        v["timing"] = timing(scope, t);
    }
    v
}

/// Строки ответа в написании провода: у журнала они — для страницы, имена строчные (`FetchResponse::headers`), а Chrome отдаёт
/// инспектору имена HTTP/1.1 как пришли (`web_url_response.cc:251-253`; съёмка 157). Звена с теми же строками нет (ответ подменён) —
/// строки журнала.
fn wire_lines<'a>(facts: Option<&'a Facts>, status: u16, shown: &'a [(String, String)]) -> &'a [(String, String)] {
    let key = |h: &'a [(String, String)]| {
        let mut k: Vec<_> = h.iter().map(|(n, v)| (n.to_ascii_lowercase(), v.as_str())).collect();
        k.sort_by(|a, b| a.0.cmp(&b.0));
        k
    };
    let want = key(shown);
    let replies = facts.into_iter().flat_map(|f| f.wire.iter().rev()).filter_map(|w| w.reply.as_ref());
    replies.map(|r| (r.status, r.headers.as_slice())).find(|(s, h)| *s == status && key(h) == want).map_or(shown, |(_, h)| h)
}

fn response_received(scope: &NetScope, e: &NetEntry, id: &str, facts: Option<&Facts>, extra: bool) -> Option<Value> {
    let r = e.response.as_ref()?;
    // Момент прихода заголовков, не конец загрузки.
    let ts = e.responded.map_or(scope.now, |r| r.saturating_duration_since(scope.base).as_secs_f64());
    let answer = facts.and_then(|f| f.answer.as_deref());
    let encoded = answer.and_then(|a| if a.from_cache { Some(0) } else { a.head_bytes }).unwrap_or(e.bytes);
    let step = answer.map(|a| Step { version: &a.version, from_cache: a.from_cache, transfer: &a.transfer });
    let headers = wire_lines(facts, r.status, &r.headers);
    let response = response_object(scope, e.resource_type, &r.url, (r.status, &r.status_text), headers, encoded, step);
    Some(json!({"requestId": id, "loaderId": scope.loader_id, "timestamp": ts, "type": cdp_type(e.resource_type),
        "response": response,
        "hasExtraInfo": extra, "frameId": scope.frame_id}))
}

/// Шаги редиректов запроса `e`: на каждый — `requestWillBeSent` с тем же `requestId`, новым адресом и ответом прошлого шага в
/// `redirectResponse` (`inspector_network_agent.cc:1375-1470`, `network_handler.cc:3187-3300`).
fn redirected(scope: &NetScope, e: &NetEntry, id: &str, facts: &Facts, a: &Answer, wires: &mut Wires) -> Vec<(String, Value)> {
    let first = will_be_sent(scope, e, id, Some(facts));
    let started = ts(scope, e, 0);
    let (mut at, mut request) = (started, first["request"].clone());
    let agent = scope.agent(Some(facts));
    let mut out = Vec::new();
    for (i, r) in a.redirects.iter().enumerate() {
        let (next, url) = (a.redirects.get(i + 1), r.location.as_str());
        // Начало шага — его запрос; из кэша — конец заголовков прошлого.
        let begin = next.map_or(&a.transfer, |n| &n.transfer).timing.as_ref().map(|t| t.request_time);
        let end = r.transfer.timing.as_ref().map(|t| t.request_time + t.receive_headers_end.max(0.0) / 1000.0);
        at = begin.or(end).map_or(at, |t| scope.moment(t).max(at));
        let method = request["method"].as_str().unwrap_or_default();
        if let Some(m) = redirect_method(method, r.status) {
            request["method"] = json!(m);
            if let Some(o) = request.as_object_mut() {
                o.retain(|k, _| !matches!(k.as_str(), "hasPostData" | "postData" | "postDataEntries"));
            }
        }
        let same = match (untra_page::Url::parse(&r.url), untra_page::Url::parse(url)) {
            (Ok(a), Ok(b)) => a.origin() == b.origin(),
            _ => false,
        };
        let wire = wires.take(&r.url, r.status);
        if let Some(h) = request["headers"].as_object_mut() {
            redirected_headers(&agent, e, h, url, same, wires.next(url));
        }
        let (bare, fragment) = url.split_once('#').map_or((url, None), |(u, f)| (u, Some(f)));
        request["url"] = json!(bare);
        if let Some(o) = request.as_object_mut() {
            o.remove("urlFragment");
        }
        if let Some(f) = fragment {
            request["urlFragment"] = json!(format!("#{f}"));
        }
        let mut v = first.clone();
        v["request"] = request.clone();
        v["timestamp"] = json!(at);
        v["wallTime"] = json!(e.wall_time_us as f64 / 1e6 + (at - started));
        if e.resource_type == "document" {
            v["documentURL"] = json!(bare);
        }
        // У ответа из кэша сведений о передаче нет вовсе ([`untra_net::Transfer`]).
        let step = Step { version: &r.version, from_cache: r.transfer == untra_net::Transfer::default(), transfer: &r.transfer };
        v["redirectResponse"] = response_object(scope, e.resource_type, &r.url, (r.status, &r.status_text), &r.headers, head_size(&r.version, &r.status_text, &r.headers, r.transfer.received_bytes).unwrap_or(0), Some(step));
        if let Some(w) = wire {
            out.extend(extra(id, w, r.transfer.timing.as_ref().map_or(started, |t| scope.moment(t.request_time))));
            v["redirectHasExtraInfo"] = json!(true);
        }
        out.push(("Network.requestWillBeSent".to_string(), v));
    }
    out
}

/// Проход навигации, отброшенный по `Critical-CH`: его перенаправления и внутреннее 307 на исходный адрес
/// (`CriticalClientHintsThrottle`: `net::URLRequest` не участвует, ответ собран браузером; съёмка 157). `next` — следующий проход.
fn restart(scope: &NetScope, e: &NetEntry, id: &str, facts: &Facts, mut wires: Wires, next: &[Wire]) -> Vec<(String, Value)> {
    let Some((last, hops)) = wires.left.split_last() else { return Vec::new() };
    let Some(reply) = &last.reply else { return Vec::new() };
    let hop = |w: &Wire| {
        let r = w.reply.as_ref().filter(|r| (300..400).contains(&r.status))?;
        let location = untra_page::Url::parse(&w.url).ok()?.join(header(&r.headers, "location")?).ok()?.to_string();
        let (url, status_text, version) = (w.url.clone(), r.status_text.clone(), r.version.clone());
        Some(untra_net::Redirect { url, status: r.status, location, status_text, version, headers: r.headers.clone(), transfer: r.transfer.clone() })
    };
    let dropped = Answer {
        version: reply.version.clone(),
        from_cache: reply.from_cache,
        redirects: hops.iter().filter_map(hop).collect(),
        transfer: reply.transfer.clone(),
        head_bytes: None,
    };
    let mut out = redirected(scope, e, id, facts, &dropped, &mut wires);
    let timing = reply.transfer.timing.as_ref();
    let begin = timing.map_or(ts(scope, e, 0), |t| scope.moment(t.request_time));
    if let Some(w) = wires.take(&last.url, reply.status) {
        out.extend(extra(id, w, begin));
    }
    let mut v = will_be_sent(scope, e, id, Some(facts));
    let to = v["request"]["url"].as_str().unwrap_or_default().to_string();
    let head = format!("HTTP/1.1 307 Internal Redirect\nLocation: {to}");
    let step = Step { version: "HTTP/1.1", from_cache: false, transfer: &untra_net::Transfer::default() };
    let status = (307, "Internal Redirect");
    let mut internal = response_object(scope, e.resource_type, &last.url, status, &[("Location".into(), to)], head.len() as u64, Some(step));
    (internal["remoteIPAddress"], internal["remotePort"]) = (json!(""), json!(0));
    let started = next.first().and_then(|w| w.reply.as_ref()?.transfer.timing.as_ref()).map(|t| t.request_time);
    let ended = timing.map(|t| t.request_time + t.receive_headers_end.max(0.0) / 1000.0);
    let at = started.or(ended).map_or(begin, |t| scope.moment(t).max(begin));
    v["wallTime"] = json!(e.wall_time_us as f64 / 1e6 + (at - ts(scope, e, 0)));
    (v["timestamp"], v["redirectResponse"], v["redirectHasExtraInfo"]) = (json!(at), internal, json!(false));
    out.push(("Network.requestWillBeSent".to_string(), v));
    out
}

/// Ответ записи, о которой уже сказано: шаги редиректов и `responseReceived`. Пусто — ответа ещё нет.
fn responded(scope: &NetScope, e: &NetEntry, id: &str, facts: Option<&Facts>) -> Vec<(String, Value)> {
    let Some(r) = &e.response else { return Vec::new() };
    let answer = facts.and_then(|f| f.answer.as_deref());
    let mut wires = Wires { left: facts.map_or(&[], |f| f.wire.as_slice()), quiet: false };
    let mut out = Vec::new();
    if let (Some(f), Some(a)) = (facts, answer) {
        if e.resource_type == "document" {
            let (passes, left) = restarted(&f.wire, a, (&r.url, r.status));
            for (i, pass) in passes.iter().enumerate() {
                let next = passes.get(i + 1).map_or(left, |p| p);
                out.extend(restart(scope, e, id, f, Wires { left: pass, quiet: i > 0 }, next));
            }
            // После перезапуска Chrome `ExtraInfo` этого запроса уже не связывает (съёмка 157).
            wires = Wires { left, quiet: !passes.is_empty() };
        }
        out.extend(redirected(scope, e, id, f, a, &mut wires));
    }
    let last = wires.take(&r.url, r.status);
    if let Some(w) = last {
        let begin = answer.and_then(|a| a.transfer.timing.as_ref()).map_or(ts(scope, e, 0), |t| scope.moment(t.request_time));
        out.extend(extra(id, w, begin));
    }
    let Some(p) = response_received(scope, e, id, facts, last.is_some()) else { return Vec::new() };
    out.push(("Network.responseReceived".to_string(), p));
    out
}

/// Новые события `Network.*` по журналу. `main_only` — только начало навигации (запрос и ответ документа):
/// их шлют до `Page.frameNavigated`; остальное — после фиксации. Документ вложенного кадра идёт
/// с `frameId` главного, как все ресурсы кадров: чей запрос, запись журнала не говорит ([`NetEntry`]).
pub fn events(cur: &mut NetCursor, entries: &[NetEntry], scope: &NetScope, main_only: bool) -> Vec<(String, Value)> {
    // Вытесненные из журнала записи из учёта убираются: рост ограничен журналом.
    if let Some(first) = entries.first() {
        cur.stages = cur.stages.split_off(&first.seq);
    }
    report(cur, entries, scope, main_only)
}

/// [`events`] по изменённым записям журнала (`untra_page::NetWatch::changes_since` с `cur.rev`), а не по всему: до
/// первой из них могут идти незавершённые запросы, поэтому учёт по ней не урезается; завершённая запись больше не
/// меняется — её учёт снимается (кроме прохода `main_only`: он не сдвигает курсор, и записи придут ещё раз).
pub fn changes(cur: &mut NetCursor, entries: &[NetEntry], scope: &NetScope, main_only: bool) -> Vec<(String, Value)> {
    let out = report(cur, entries, scope, main_only);
    if !main_only && !cur.held {
        for e in entries.iter().filter(|e| e.duration_ms.is_some()) {
            if cur.stages.get(&e.seq) == Some(&Stage::Closed) {
                cur.stages.remove(&e.seq);
            }
        }
    }
    out
}

/// Начатые запросы журнала навигации `scope.loader_id`, которую команда ещё не приняла: `requestWillBeSent` и
/// пришедший ответ (исход — после фиксации, проходом [`changes`]). Шлётся, когда перехват `Fetch` ставит запрос этой
/// загрузки на паузу: у Chrome `requestWillBeSent` документа уходит при старте запроса навигации, до перехвата
/// (`navigation_request.cc:6166` → `network_handler.cc:3187`), подресурса — из blink до загрузки (`resource_fetcher.cc:2820`).
/// Курсор переходит на этот журнал один раз за навигацию; [`NetCursor::adopt`] при её возврате учёт сохраняет.
pub fn started(cur: &mut NetCursor, entries: &[NetEntry], scope: &NetScope) -> Vec<(String, Value)> {
    if cur.early.as_deref() != Some(scope.loader_id) {
        cur.reset();
        cur.early = Some(scope.loader_id.to_string());
    }
    let mut out = Vec::new();
    for e in entries {
        if cur.stages.contains_key(&e.seq) {
            continue;
        }
        let id = request_id(scope, e.seq);
        let facts = scope.facts(e);
        if facts.is_none() && scope.facts.is_some_and(|f| f.in_flight(e)) {
            continue;
        }
        out.push(("Network.requestWillBeSent".to_string(), will_be_sent(scope, e, &id, facts.as_ref())));
        let answer = responded(scope, e, &id, facts.as_ref());
        cur.stages.insert(e.seq, if answer.is_empty() { Stage::Started } else { Stage::Responded });
        if !answer.is_empty() {
            cur.told.insert(e.seq, Told::new(scope, e));
        }
        out.extend(answer);
    }
    out
}

fn report(cur: &mut NetCursor, entries: &[NetEntry], scope: &NetScope, main_only: bool) -> Vec<(String, Value)> {
    let mut out = Vec::new();
    cur.held = false;
    for e in entries {
        if main_only && !scope.is_document(e) {
            break;
        }
        let stage = cur.stages.get(&e.seq).copied();
        if stage == Some(Stage::Closed) {
            continue;
        }
        let id = request_id(scope, e.seq);
        let mut st = stage;
        let facts = scope.facts(e);
        if st.is_none() {
            // Порядок запросов сохраняется: следующие ждут вместе с этим.
            if facts.is_none() && scope.facts.is_some_and(|f| f.in_flight(e)) {
                cur.held = true;
                break;
            }
            out.push(("Network.requestWillBeSent".to_string(), will_be_sent(scope, e, &id, facts.as_ref())));
            st = Some(Stage::Started);
        }
        if st == Some(Stage::Started) {
            let answer = responded(scope, e, &id, facts.as_ref());
            if !answer.is_empty() {
                cur.told.insert(e.seq, Told::new(scope, e));
                out.extend(answer);
                st = Some(Stage::Responded);
            }
        }
        if !main_only && st == Some(Stage::Responded) {
            out.extend(source_events(scope, e, &id, facts.as_ref(), cur.told.entry(e.seq).or_default()));
        }
        if !main_only && let Some(d) = e.duration_ms {
            // Запрос ушёл, ответа нет: проводные заголовки больше сообщить некогда. Редиректы упавшего запроса не описаны — их звеньев тоже нет.
            if st == Some(Stage::Started)
                && let Some([w]) = facts.as_ref().map(|f| f.wire.as_slice())
                && !w.sent.is_empty()
            {
                out.push(sent_extra(&id, w, ts(scope, e, 0)));
            }
            let told = cur.told.remove(&e.seq).unwrap_or_default();
            let mut ts = ts(scope, e, d).max(told.at);
            if st == Some(Stage::Responded) && !facts.as_ref().is_some_and(|f| f.blocked(e)) {
                let body = arrived(e, facts.as_ref());
                if let Some(at) = body.at {
                    ts = ts.max(at.saturating_duration_since(scope.base).as_secs_f64());
                }
                out.extend(data_received(&id, ts, &told, &body, e.failed.is_none()));
            }
            out.push(match &e.failed {
                Some(text) => (
                    "Network.loadingFailed".to_string(),
                    loading_failed(&id, ts, e.resource_type, text),
                ),
                None => {
                    let cached = facts.as_ref().and_then(|f| f.answer.as_ref()).is_some_and(|a| a.from_cache);
                    let blocked = facts.as_ref().is_some_and(|f| f.blocked(e));
                    let encoded = if cached || blocked { 0 } else { facts.and_then(|f| received(&f)).unwrap_or(e.bytes) };
                    ("Network.loadingFinished".to_string(), json!({"requestId": id, "timestamp": ts, "encodedDataLength": encoded}))
                }
            });
            st = Some(Stage::Closed);
        }
        cur.stages.insert(e.seq, st.unwrap_or(Stage::Started));
    }
    if !main_only && let Some(facts) = scope.facts {
        for (&seq, _) in cur.stages.iter().filter(|s| *s.1 == Stage::Responded) {
            let Some(body) = facts.arrived(scope.loader_id, seq) else { continue };
            let told = cur.told.entry(seq).or_default();
            if told.source {
                continue;
            }
            let ts = body.at.map_or(scope.now, |at| at.saturating_duration_since(scope.base).as_secs_f64()).max(told.at);
            if let Some(e) = data_received(&request_id(scope, seq), ts, told, &body, false) {
                out.push(e);
                *told = Told { decoded: body.decoded, encoded: body.encoded, at: ts, ..*told };
            }
        }
    }
    out
}

/// Пришедшее тело. Ответ не из сети (`data:`, подмена `Fetch`): известен только размер.
fn arrived(e: &NetEntry, facts: Option<&Facts>) -> Arrived {
    let kept = || e.response.as_ref().and_then(|r| r.body.as_ref()).map_or(0, |b| b.len() as u64);
    let whole = || Arrived { decoded: if e.failed.is_none() { e.bytes.max(kept()) } else { 0 }, ..Arrived::default() };
    facts.and_then(Facts::arrived).unwrap_or_else(whole)
}

/// `Network.eventSourceMessageReceived` о событиях после сообщённых (`inspector_network_agent.cc:1904`). Перед событиями
/// куска — его `dataReceived`: инспектор узнаёт о куске раньше разборщика событий (`resource_loader.cc:1041`, `:1054`).
/// Байты — по выдаче странице, а не по приходу из сети: занятой странице кусок ещё не сообщён. Байты сети по кускам известны
/// у несжатого тела; у сжатого все пришедшие — с первым куском.
fn source_events(scope: &NetScope, e: &NetEntry, id: &str, facts: Option<&Facts>, told: &mut Told) -> Vec<(String, Value)> {
    let new = &e.events[e.events.partition_point(|m| m.revision <= told.event)..];
    if new.is_empty() {
        return Vec::new();
    }
    let moment = |at: Instant| at.saturating_duration_since(scope.base).as_secs_f64();
    let body = arrived(e, facts);
    let plain = body.encoded == body.decoded;
    let mut out = Vec::new();
    for m in new {
        let part = Arrived { decoded: m.received, encoded: if plain { m.received.min(body.encoded) } else { body.encoded }, at: None };
        (told.at, told.event) = (moment(m.at).max(told.at), m.revision);
        if let Some(e) = data_received(id, told.at, told, &part, false) {
            out.push(e);
            (told.decoded, told.encoded) = (part.decoded, part.encoded.max(told.encoded));
        }
        let Some(event) = &m.event else { continue };
        let v = json!({"requestId": id, "timestamp": told.at, "eventName": event, "eventId": m.id, "data": m.data});
        out.push(("Network.eventSourceMessageReceived".to_string(), v));
    }
    out
}

/// Сообщённое о теле идущего запроса; `at` — время последнего события: страница узнаёт об ответе позже загрузчика, а события
/// одного запроса идут по времени.
#[derive(Clone, Copy, Debug, Default)]
struct Told {
    decoded: u64,
    encoded: u64,
    at: f64,
    /// Последняя сообщённая запись о потоке `EventSource` (`untra_page::NetEvent::revision`).
    event: u64,
    /// Ответ `EventSource`: до исхода его байты сообщает [`source_events`].
    source: bool,
}

impl Told {
    fn new(scope: &NetScope, e: &NetEntry) -> Told {
        Told { at: e.responded.map_or(scope.now, |r| r.saturating_duration_since(scope.base).as_secs_f64()), source: e.resource_type == "eventsource", ..Told::default() }
    }
}

/// `Network.dataReceived` о части тела, пришедшей после `told`: распакованные байты и байты сети. Байты сети без распакованных —
/// только в конце удавшегося запроса, перед исходом (`DidReceiveData`, `DidFinishLoading`, `inspector_network_agent.cc:1725`, `:1789`).
fn data_received(id: &str, ts: f64, told: &Told, body: &Arrived, finished: bool) -> Option<(String, Value)> {
    let (decoded, encoded) = (body.decoded.saturating_sub(told.decoded), body.encoded.saturating_sub(told.encoded));
    (decoded > 0 || finished && encoded > 0)
        .then(|| ("Network.dataReceived".to_string(), json!({"requestId": id, "timestamp": ts, "dataLength": decoded, "encodedDataLength": encoded})))
}

/// `encodedDataLength` исхода: голова и тело, а у скрипта воркера — одна голова (съёмка Chrome 157: классический и модульный
/// `Worker`; `importScripts` и модули-зависимости — как обычные запросы).
fn received(f: &Facts) -> Option<u64> {
    let head = f.answer.as_ref().and_then(|a| a.head_bytes).filter(|_| f.worker_script);
    head.or(f.received)
}

/// `Network.loadingFailed`; у блокировки клиентом — `blockedReason` (`BuildBlockedReason`, `inspector_network_agent.cc:498`):
/// `ERR_BLOCKED_BY_CLIENT` в этом движке ставят только `Fetch.failRequest` и `Network.setBlockedURLs` — оба `inspector`
/// (`extended_error_code = kInspector`, `devtools_url_loader_interceptor.cc:1368`); `ERR_BLOCKED_BY_RESPONSE` — `other`.
fn loading_failed(id: &str, ts: f64, resource_type: &str, text: &str) -> Value {
    let name = if text == DROPPED { "net::ERR_ABORTED" } else { error_text(text) };
    let mut v = json!({"requestId": id, "timestamp": ts, "type": cdp_type(resource_type), "errorText": name, "canceled": name == "net::ERR_ABORTED"});
    match name {
        "net::ERR_BLOCKED_BY_CLIENT" => v["blockedReason"] = json!("inspector"),
        "net::ERR_BLOCKED_BY_RESPONSE" => v["blockedReason"] = json!("other"),
        _ => {}
    }
    v
}

/// `Network.getRequestPostData`: `(postData, base64Encoded)`; не текст — в base64, пустое — тоже (съёмка 157).
pub fn request_post(b: &[u8]) -> (String, bool) {
    if b.is_empty() {
        return (String::new(), true);
    }
    std::str::from_utf8(b).map_or_else(|_| (base64(b), true), |s| (s.to_string(), false))
}

/// Объявленная кодировка делает тело текстом при любом типе (`CreateResourceTextDecoder`, `inspector_page_agent.cc:269`), но
/// только у этих видов запроса (`IsPossiblyTextResourceType`, `network_resources_data.cc:45`).
fn declared_utf8(resource_type: &str, charset: &str) -> bool {
    matches!(resource_type, "document" | "fetch" | "xhr" | "script" | "stylesheet" | "manifest") && (charset.eq_ignore_ascii_case("utf-8") || charset.eq_ignore_ascii_case("utf8"))
}

/// `Network.getResponseBody`: `(body, base64Encoded)`; `streamed` — тело потокового ответа ([`NetFacts::body`]), его журнал
/// не держит; отдаётся после конца запроса. `None` — тела нет (идёт, вытеснено, урезано).
pub fn response_body(e: &NetEntry, streamed: Option<&[u8]>) -> Option<(String, bool)> {
    let r = e.response.as_ref()?;
    let body = match &r.body {
        Some(b) => b.as_slice(),
        None => streamed.filter(|_| e.duration_ms.is_some() && e.failed.is_none())?,
    };
    let (mime, charset) = mime_charset(&r.headers);
    let textual = mime.starts_with("text/") || mime.contains("json") || mime.contains("javascript") || mime.contains("xml") || mime.is_empty() || declared_utf8(e.resource_type, &charset);
    match std::str::from_utf8(body) {
        Ok(s) if textual => Some((s.to_string(), false)),
        _ => Some((base64(body), true)),
    }
}

/// События одного момента — секунды от начала отсчёта ([`NetScope::base`]).
pub type Timed = (f64, Vec<(String, Value)>);

/// Моменты событий журнала сети — их `timestamp`. Исход известен до миллисекунды (`NetEntry::duration_ms` — разность
/// округлённых вниз), поэтому его момент — нижняя граница: исход, по которому наступил `load`, не позже `load`.
/// У `ExtraInfo` момента нет: он — следующего события того же запроса.
pub fn timed(events: Vec<(String, Value)>) -> Vec<Timed> {
    let end = |m: &str| matches!(m, "Network.loadingFinished" | "Network.loadingFailed");
    let mut next: BTreeMap<String, f64> = BTreeMap::new();
    let mut out: Vec<Timed> = events
        .into_iter()
        .rev()
        .map(|e| {
            let id = e.1["requestId"].as_str().unwrap_or_default().to_string();
            let at = match e.1["timestamp"].as_f64() {
                Some(t) => t - if end(&e.0) { 0.001 } else { 0.0 },
                None => next.get(&id).copied().unwrap_or_default(),
            };
            next.insert(id, at);
            (at, vec![e])
        })
        .collect();
    out.reverse();
    out
}

/// Сеть и жизненный цикл страницы в порядке моментов: перед событием жизненного цикла — вся сеть не позже него, остальная
/// — после. Порядок внутри `net` и внутри `life` прежний, стадии одного запроса не меняются местами.
pub fn interleave(net: Vec<Timed>, life: Vec<Timed>) -> Vec<(String, Value)> {
    let mut last: BTreeMap<String, f64> = BTreeMap::new();
    let mut net: Vec<Timed> = net
        .into_iter()
        .map(|(at, events)| {
            let id = events.first().and_then(|e| e.1["requestId"].as_str()).unwrap_or_default();
            let seen = last.entry(id.to_string()).or_insert(at);
            *seen = seen.max(at);
            (*seen, events)
        })
        .collect();
    let mut out = Vec::new();
    for (at, events) in life {
        let (before, after): (Vec<Timed>, _) = net.into_iter().partition(|n| n.0 <= at);
        net = after;
        out.extend(before.into_iter().flat_map(|n| n.1));
        out.extend(events);
    }
    out.extend(net.into_iter().flat_map(|n| n.1));
    out
}

pub(crate) fn base64(b: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            out.push(if i <= c.len() { A[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::Arc;
    use untra_page::NetResponse;

    pub(crate) fn entry(seq: u64, ty: &'static str, url: &str, done: bool) -> NetEntry {
        NetEntry {
            seq,
            request_headers: vec![],
            referrer: (seq > 0).then(|| "http://h/".to_string()),
            started: Instant::now(),
            wall_time_us: 1_700_000_000_000_000,
            responded: done.then(Instant::now),
            response: done.then(|| NetResponse {
                url: url.to_string(),
                status: 200,
                status_text: "OK".into(),
                headers: vec![("Content-Type".into(), "text/html; charset=utf-8".into()), ("X".into(), "1".into()), ("X".into(), "2".into())],
                body: Some(Arc::new(b"<p>".to_vec())),
            }),
            method: "GET".into(),
            url: url.to_string(),
            status: done.then_some(200),
            resource_type: ty,
            import_scripts: false,
            failed: None,
            bytes: 3,
            start_ms: 0,
            duration_ms: done.then_some(5),
            events: vec![],
        }
    }

    static AGENT: std::sync::LazyLock<Agent> =
        std::sync::LazyLock::new(|| Agent { user_agent: "ua".into(), language: None, hints: vec![("sec-ch-ua", "c".into())], privacy: vec![] });

    fn scope(base: Instant) -> NetScope<'static> {
        NetScope { agent: &AGENT, frame_id: "F", loader_id: "L", document_url: "http://h/", requested: true, base, now: 9.0, document_initiator: None, user_gesture: false, document_post: None, facts: None }
    }

    fn names(v: &[(String, Value)]) -> Vec<&str> {
        v.iter().map(|(m, _)| m.as_str()).collect()
    }

    #[test]
    fn data_events_carry_only_the_new_bytes() {
        let body = |decoded, encoded| Arrived { decoded, encoded, at: None };
        let new = |(decoded, encoded): (u64, u64), b: &Arrived, finished| data_received("r", 1.0, &Told { decoded, encoded, ..Told::default() }, b, finished).map(|(_, p)| (p["dataLength"].as_u64().unwrap(), p["encodedDataLength"].as_u64().unwrap()));
        assert_eq!(new((0, 0), &body(50, 7), false), Some((50, 7)));
        assert_eq!(new((50, 7), &body(80, 9), false), Some((30, 2)));
        assert_eq!(new((80, 9), &body(80, 12), false), None, "байты сети без распакованных ждут конца");
        assert_eq!(new((80, 9), &body(80, 12), true), Some((0, 3)));
        assert_eq!(new((0, 0), &body(0, 0), true), None, "пустое тело");
    }

    /// Съёмка 157: запрос из обработчика — до события, картинка стиля — после `DOMContentLoaded`, исход, по которому
    /// наступил `load`, — до `load`, хотя его момент известен до миллисекунды; стадии запроса не расходятся.
    #[test]
    fn network_and_lifecycle_by_moment() {
        let e = |m: &str, id: &str, ts: f64| (format!("Network.{m}"), json!({"requestId": id, "timestamp": ts}));
        let life = |n: &str, at: f64| (at, vec![(n.to_string(), json!({})), (format!("lc {n}"), json!({}))]);
        let net = timed(vec![
            e("requestWillBeSent", "handler", 1.0),
            e("requestWillBeSent", "image", 2.0005),
            e("responseReceived", "image", 2.9998),
            e("loadingFinished", "image", 3.0005),
            e("requestWillBeSent", "late", 3.1),
        ]);
        let out = interleave(net, vec![life("DCL", 2.0), life("load", 3.0)]);
        let got: Vec<String> = out.iter().map(|(m, p)| p["requestId"].as_str().map_or(m.clone(), |id| format!("{} {id}", m.trim_start_matches("Network.")))).collect();
        let want = ["requestWillBeSent handler", "DCL", "lc DCL", "requestWillBeSent image", "responseReceived image", "loadingFinished image", "load", "lc load", "requestWillBeSent late"];
        assert_eq!(got, want);
        // Ответ в 5,0008 и исход «5,0011»: граница исхода раньше ответа, но его место — за ответом.
        let net = timed(vec![e("requestWillBeSent", "a", 4.0), e("responseReceived", "a", 5.0008), e("loadingFinished", "a", 5.0011)]);
        let out = interleave(net, vec![life("load", 5.0005)]);
        assert_eq!(names(&out), ["Network.requestWillBeSent", "load", "lc load", "Network.responseReceived", "Network.loadingFinished"]);
    }

    #[test]
    fn manifest_type() {
        assert_eq!(cdp_type("manifest"), "Manifest");
        assert_eq!(cdp_type("other"), "Other");
    }

    #[test]
    fn document_first_then_rest_in_order() {
        let base = Instant::now();
        let es = vec![entry(0, "document", "http://h/", true), entry(1, "script", "http://h/a.js", true), entry(2, "fetch", "http://h/f", true)];
        let mut cur = NetCursor::default();
        cur.enable(&[]);
        let pre = events(&mut cur, &es, &scope(base), true);
        assert_eq!(names(&pre), ["Network.requestWillBeSent", "Network.responseReceived"]);
        assert_eq!(pre[0].1["requestId"], "L");
        assert_eq!(pre[0].1["loaderId"], "L");
        assert_eq!(pre[0].1["type"], "Document");
        assert_eq!(pre[0].1["frameId"], "F");
        assert_eq!(pre[1].1["response"]["status"], 200);
        assert_eq!(pre[1].1["response"]["mimeType"], "text/html");
        assert_eq!(pre[1].1["response"]["charset"], "utf-8");
        assert_eq!(pre[1].1["response"]["headers"]["X"], "1\n2");
        let post = events(&mut cur, &es, &scope(base), false);
        assert_eq!(
            names(&post),
            ["Network.dataReceived", "Network.loadingFinished", "Network.requestWillBeSent", "Network.responseReceived", "Network.dataReceived",
                "Network.loadingFinished", "Network.requestWillBeSent", "Network.responseReceived", "Network.dataReceived", "Network.loadingFinished"]
        );
        assert_eq!(post[2].1["requestId"], "L.1");
        assert_eq!(post[2].1["initiator"]["type"], "parser");
        assert_eq!(post[2].1["request"]["headers"]["Referer"], "http://h/");
        assert_eq!(post[6].1["initiator"]["type"], "script");
        assert_eq!(post[6].1["type"], "Fetch");
        assert!(events(&mut cur, &es, &scope(base), false).is_empty());
    }

    #[test]
    fn pending_then_finished_and_failed() {
        let base = Instant::now();
        let mut cur = NetCursor::default();
        cur.enable(&[]);
        let mut es = vec![entry(0, "document", "http://h/", true), entry(1, "xhr", "http://h/x", false)];
        let first = events(&mut cur, &es, &scope(base), false);
        assert_eq!(names(&first), ["Network.requestWillBeSent", "Network.responseReceived", "Network.dataReceived", "Network.loadingFinished", "Network.requestWillBeSent"]);
        es[1].failed = Some("boom".into());
        es[1].duration_ms = Some(7);
        let second = events(&mut cur, &es, &scope(base), false);
        assert_eq!(names(&second), ["Network.loadingFailed"]);
        assert_eq!(second[0].1["errorText"], "boom");
        assert_eq!(second[0].1["type"], "XHR");
    }

    /// По изменённым записям: ответ ранее начатого запроса, пришедший после начала следующего, не теряется и не
    /// повторяет `requestWillBeSent`; завершённая запись из учёта уходит.
    #[test]
    fn changed_entries_keep_earlier_pending_requests() {
        let base = Instant::now();
        let mut cur = NetCursor::default();
        cur.enable(&[]);
        let mut es = vec![entry(0, "document", "http://h/", true), entry(1, "xhr", "http://h/x", false)];
        assert_eq!(names(&changes(&mut cur, &es, &scope(base), true)), ["Network.requestWillBeSent", "Network.responseReceived"]);
        let first = changes(&mut cur, &es, &scope(base), false);
        assert_eq!(names(&first), ["Network.dataReceived", "Network.loadingFinished", "Network.requestWillBeSent"]);
        // Изменилась только запись 2 (новая), затем — только 1 (ответ и исход).
        let second = changes(&mut cur, &[entry(2, "image", "http://h/i.png", false)], &scope(base), false);
        assert_eq!(names(&second), ["Network.requestWillBeSent"]);
        es[1] = entry(1, "xhr", "http://h/x", true);
        let third = changes(&mut cur, &es[1..], &scope(base), false);
        assert_eq!(names(&third), ["Network.responseReceived", "Network.dataReceived", "Network.loadingFinished"]);
        assert_eq!(third[0].1["requestId"], "L.1");
        assert_eq!(cur.stages.keys().copied().collect::<Vec<_>>(), [2]);
    }

    #[test]
    fn a_worker_script_counts_only_its_head() {
        let mut f = answer(false, untra_net::Transfer::default(), Vec::new());
        f.received = Some(265);
        f.answer = f.answer.map(|a| std::sync::Arc::new(Answer { head_bytes: Some(71), ..(*a).clone() }));
        assert_eq!(received(&f), Some(265));
        assert_eq!(received(&Facts { worker_script: true, ..f }), Some(71));
    }

    #[test]
    fn frame_documents_are_reported_and_pre_enable_requests_are_skipped() {
        let base = Instant::now();
        let es = vec![entry(0, "document", "http://h/", true), entry(1, "document", "http://h/frame", true), entry(2, "image", "http://h/i.png", true)];
        let mut cur = NetCursor::default();
        cur.enable(&es[..1]);
        let ev = events(&mut cur, &es, &scope(base), false);
        let sent: Vec<_> = ev.iter().filter(|(m, _)| m == "Network.requestWillBeSent").map(|e| &e.1).collect();
        assert_eq!(sent.iter().map(|p| &p["requestId"]).collect::<Vec<_>>(), ["L.1", "L.2"]);
        // Съёмка Chrome 157: `documentURL` — адрес самого документа кадра, инициатор — разбор родителя (у родителя из сети; у `about:blank` — `script`, SPEC).
        assert_eq!((&sent[0]["type"], &sent[0]["documentURL"], &sent[0]["initiator"]["type"]), (&json!("Document"), &json!("http://h/frame"), &json!("parser")));
        assert!(ev.iter().any(|(m, p)| m == "Network.loadingFinished" && p["requestId"] == "L.1"), "{ev:?}");
    }

    #[test]
    fn stages_follow_journal_eviction_and_response_time_is_head_time() {
        let base = Instant::now();
        let mut cur = NetCursor::default();
        cur.enable(&[]);
        let mut es: Vec<_> = (0..5).map(|i| entry(i, "fetch", "http://h/f", true)).collect();
        events(&mut cur, &es, &scope(base), false);
        assert_eq!(cur.stages.len(), 5);
        es.drain(..3);
        events(&mut cur, &es, &scope(base), false);
        assert_eq!(cur.stages.keys().copied().collect::<Vec<_>>(), [3, 4]);
        // `timestamp` ответа — по приходу заголовков, а не по `duration_ms`.
        let mut e = entry(7, "fetch", "http://h/g", true);
        e.responded = Some(base + std::time::Duration::from_millis(30));
        e.duration_ms = Some(900);
        let p = response_received(&scope(base), &e, "L.7", None, false).unwrap();
        assert_eq!(p["timestamp"], 0.03);
    }

    /// Съёмка Chrome 157 (Linux, HTTP/1.1): один ответ в трёх местах — три словаря.
    #[test]
    fn repeated_headers_fold_as_in_chrome() {
        let h = [("X-Many", "one"), ("Set-Cookie", "a=1"), ("x-many", "two"), ("set-cookie", "b=2"), ("X-Many", "three"), ("Set-Cookie", "c=3"), ("x-low", "l")];
        let h: Vec<_> = h.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let raw = json!({"X-Many": "one\nthree", "x-many": "two", "Set-Cookie": "a=1\nc=3", "set-cookie": "b=2", "x-low": "l"});
        assert_eq!(headers_object(&h), raw);
        assert_eq!(response_headers("document", &h), json!({"X-Many": "one\nthree", "x-many": "two", "x-low": "l"}));
        assert_eq!(response_headers("fetch", &h), json!({"X-Many": "one, two, three", "x-low": "l"}));
        assert_eq!(response_headers("script", &h[2..]), json!({"x-many": "two, three", "x-low": "l"}));
    }

    fn answer(from_cache: bool, transfer: untra_net::Transfer, redirects: Vec<untra_net::Redirect>) -> Facts {
        let a = Answer { version: "HTTP/2.0".into(), from_cache, redirects, transfer, head_bytes: None };
        Facts { post: PostData::Bytes(Arc::new(b"x".to_vec())), answer: Some(Arc::new(a)), ..Facts::default() }
    }

    #[test]
    fn transfer_fields_come_from_the_network_only() {
        let e = entry(3, "fetch", "https://h/f", true);
        let s = scope(Instant::now());
        let get = |f: Option<&Facts>| response_received(&s, &e, "L.3", f, false).unwrap()["response"].clone();
        // О передаче ничего не известно — полей нет.
        let r = get(None);
        assert!(r["protocol"].is_null() && r["fromDiskCache"].is_null() && r["timing"].is_null() && r["remoteIPAddress"].is_null(), "{r}");
        let t = untra_net::Transfer { connection_id: Some(7), connection_reused: true, remote_addr: Some("[::1]:443".into()), ..Default::default() };
        let r = get(Some(&answer(false, t, vec![])));
        assert_eq!((&r["protocol"], &r["connectionId"], &r["connectionReused"]), (&json!("h2"), &json!(7), &json!(true)));
        assert_eq!((&r["remoteIPAddress"], &r["remotePort"], &r["fromDiskCache"]), (&json!("[::1]"), &json!(443), &json!(false)));
        // Из кэша: байтов сети нет, таймингов и адреса тоже.
        let r = get(Some(&answer(true, Default::default(), vec![])));
        assert_eq!((&r["fromDiskCache"], &r["encodedDataLength"], &r["connectionId"]), (&json!(true), &json!(0), &json!(0)));
        assert!(r["timing"].is_null() && r["remoteIPAddress"].is_null(), "{r}");
    }

    /// `DNT` и `Sec-GPC` видны в `requestWillBeSent` документа, подресурса и скрипта воркера и остаются после перенаправления,
    /// с командой `setUserAgentOverride` тоже; без настроек их нет.
    #[test]
    fn privacy_headers_are_in_the_provisional_request() {
        let mut profile = untra_profile::load(include_str!("../../profile/examples/windows-x64-cft157-ref.json")).unwrap();
        let hop = untra_net::Redirect {
            url: "http://h/a".into(),
            status: 302,
            location: "http://h/b".into(),
            status_text: "Found".into(),
            version: "HTTP/1.1".into(),
            headers: vec![],
            transfer: Default::default(),
        };
        let f = answer(false, Default::default(), vec![hop]);
        let worker = Facts { worker_script: true, ..answer(false, Default::default(), vec![]) };
        let command = AgentOverride { user_agent: "own".into(), ..Default::default() };
        let commanded = |f: &Facts| Facts { agent: Some(std::sync::Arc::new(command.clone())), ..f.clone() };
        let (f_own, worker_own) = (commanded(&f), commanded(&worker));
        let mut seen = |dnt: Option<&str>, gpc: Option<bool>| {
            profile.navigator.do_not_track = dnt.map(str::to_string);
            profile.navigator.global_privacy_control = gpc;
            let agent = Agent::of(&profile);
            let both = |h: &Value| (h["DNT"].as_str().map(str::to_string), h["Sec-GPC"].as_str().map(str::to_string));
            let mut out = Vec::new();
            for ty in ["document", "fetch"] {
                let e = entry(3, ty, "http://h/a", true);
                let scope = NetScope { agent: &agent, ..scope(e.started) };
                out.push(both(&headers_object(&request_headers(&scope, &e, None))));
                for f in [&f, &f_own] {
                    out.push(both(&responded(&scope, &e, "L.3", Some(f))[0].1["request"]["headers"]));
                }
            }
            let e = entry(4, "script", "http://h/w.js", true);
            for f in [&worker, &worker_own] {
                out.push(both(&headers_object(&request_headers(&NetScope { agent: &agent, ..scope(e.started) }, &e, Some(f)))));
            }
            out
        };
        let want = |dnt: Option<&str>, gpc: Option<&str>| vec![(dnt.map(str::to_string), gpc.map(str::to_string)); 8];
        assert_eq!(seen(Some("1"), Some(true)), want(Some("1"), Some("1")));
        assert_eq!(seen(Some("0"), None), want(Some("0"), None));
        assert_eq!(seen(None, Some(false)), want(None, None));
    }

    /// Шаг на чужое происхождение теряет `Authorization` и `Referer`; `303` — метод и тело с его заголовками.
    #[test]
    fn redirect_steps_rewrite_the_request() {
        let mut e = entry(3, "fetch", "http://h/a", true);
        e.method = "PUT".into();
        e.request_headers = [("Authorization", "k"), ("Content-Type", "t/t"), ("X-A", "1")].map(|(k, v)| (k.to_string(), v.to_string())).to_vec();
        let hop = |url: &str, status, to: &str| untra_net::Redirect {
            url: url.into(),
            status,
            location: to.into(),
            status_text: "S".into(),
            version: "HTTP/1.1".into(),
            headers: vec![],
            transfer: Default::default(),
        };
        let f = answer(false, Default::default(), vec![hop("http://h/a", 308, "http://h/b"), hop("http://h/b", 303, "http://o/c")]);
        let out = responded(&scope(e.started), &e, "L.3", Some(&f));
        assert_eq!(names(&out), ["Network.requestWillBeSent", "Network.requestWillBeSent", "Network.responseReceived"]);
        let (one, two) = (&out[0].1["request"], &out[1].1["request"]);
        assert_eq!((&one["method"], &one["url"], &one["postData"]), (&json!("PUT"), &json!("http://h/b"), &json!("x")));
        assert_eq!(one["headers"], json!({"User-Agent": "ua", "Referer": "http://h/"}));
        assert_eq!((&two["method"], &two["url"], &two["hasPostData"]), (&json!("GET"), &json!("http://o/c"), &Value::Null));
        assert_eq!(two["headers"], json!({"User-Agent": "ua"}));
        // Команда `setUserAgentOverride`, с которой запрос ушёл, — на каждом шаге.
        let agent = AgentOverride { user_agent: "own".into(), accept_language: "it,es".into(), ..Default::default() };
        let commanded = Facts { agent: Some(std::sync::Arc::new(agent)), ..f.clone() };
        let own = responded(&scope(e.started), &e, "L.3", Some(&commanded));
        assert_eq!(own[1].1["request"]["headers"], json!({"User-Agent": "own", "Accept-Language": "it,es;q=0.9"}));
        // Документ сохраняет заголовки и после смены метода; подсказки — по надёжности нового адреса.
        e.resource_type = "document";
        let mut f = answer(false, Default::default(), vec![hop("http://h/a", 303, "https://h/b"), hop("https://h/b", 302, "http://127.1.2.3/")]);
        f.wire = std::sync::Arc::new(["http://h/a", "https://h/b"].map(|u| Wire { url: u.into(), sent: vec![("referer".into(), format!("{u}#"))], reply: None }).to_vec());
        let doc = responded(&scope(e.started), &e, "L.3", Some(&f));
        let kept = json!({"Authorization": "k", "Content-Type": "t/t", "X-A": "1", "Upgrade-Insecure-Requests": "1", "User-Agent": "ua", "sec-ch-ua": "c"});
        assert_eq!((&doc[0].1["request"]["headers"], &doc[1].1["request"]["headers"]), (&kept, &kept));
        assert!(!trustworthy("http://h/") && !trustworthy("http://localhost.h/") && trustworthy("http://a.localhost/") && trustworthy("http://[::1]:1/"));
        assert_eq!((&out[1].1["redirectResponse"]["status"], &out[1].1["redirectResponse"]["url"]), (&json!(303), &json!("http://h/b")));
    }

    /// Имена в `responseReceived` — как на проводе, и у ответа из кэша; подменённый ответ — свой.
    #[test]
    fn response_names_keep_wire_spelling() {
        use crate::netloader::facts::WireReply;
        let pairs = |h: &[(&str, &str)]| -> Vec<(String, String)> { h.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect() };
        let mut e = entry(3, "fetch", "http://h/b", true);
        e.response.as_mut().unwrap().headers = pairs(&[("link", "l"), ("x-a", "1"), ("x-a", "2"), ("set-cookie", "c")]);
        let mut f = answer(false, Default::default(), vec![]);
        let headers = pairs(&[("Link", "l"), ("X-A", "1"), ("Set-Cookie", "c"), ("x-a", "2")]);
        for from_cache in [false, true] {
            let reply = WireReply { status: 200, status_text: String::new(), version: "HTTP/1.1".into(), headers: headers.clone(), from_cache, transfer: Default::default() };
            f.wire = Arc::new(vec![Wire { url: "http://h/b".into(), sent: vec![], reply: Some(reply) }]);
            let get = |e: &NetEntry| response_received(&scope(e.started), e, "L.3", Some(&f), false).unwrap()["response"]["headers"].clone();
            e.resource_type = "fetch";
            assert_eq!(get(&e), json!({"Link": "l", "X-A": "1, 2"}));
            e.resource_type = "document";
            assert_eq!(get(&e), json!({"Link": "l", "X-A": "1", "x-a": "2"}));
        }
        e.resource_type = "fetch";
        e.response.as_mut().unwrap().headers = pairs(&[("link", "own")]);
        let p = response_received(&scope(e.started), &e, "L.3", Some(&f), false).unwrap();
        assert_eq!(p["response"]["headers"], json!({"link": "own"}));
    }

    /// `ExtraInfo` — перед событием, которое на него ссылается; у ответа из кэша и внутреннего редиректа его нет (съёмка 157).
    #[test]
    fn wire_headers_come_before_the_event_that_names_them() {
        use crate::netloader::facts::WireReply;
        let pairs = |h: &[(&str, &str)]| -> Vec<(String, String)> { h.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect() };
        let wire = |url: &str, sent: &[(&str, &str)], status, from_cache| Wire {
            url: url.into(),
            sent: pairs(sent),
            reply: Some(WireReply { status, status_text: String::new(), version: "HTTP/2.0".into(), headers: pairs(&[("set-cookie", "a=1"), ("set-cookie", "b=2"), ("x", "1"), ("x", "2")]), from_cache, transfer: untra_net::Transfer { remote_addr: Some("10.0.0.1:443".into()), ..Default::default() } }),
        };
        let mut e = entry(3, "fetch", "http://h/b", true);
        e.response.as_mut().unwrap().headers = pairs(&[("Set-Cookie", "a=1"), ("X", "1"), ("X", "2")]);
        let s = scope(e.started);
        let hop = |url: &str, status, to: &str| untra_net::Redirect {
            url: url.into(),
            status,
            location: to.into(),
            status_text: String::new(),
            version: "HTTP/2.0".into(),
            headers: vec![],
            transfer: Default::default(),
        };
        let mut f = answer(false, Default::default(), vec![hop("http://h/a", 307, "http://h/b#f")]);
        let sent = [(":method", "GET"), ("cookie", "a=1; b=2")];
        f.wire = Arc::new(vec![wire("http://h/a", &[], 307, false), wire("http://h/b#f", &sent, 200, false)]);
        let out = responded(&s, &e, "L.3", Some(&f));
        assert_eq!(names(&out), ["Network.requestWillBeSent", "Network.requestWillBeSentExtraInfo", "Network.responseReceivedExtraInfo", "Network.responseReceived"]);
        assert_eq!(out[0].1["redirectHasExtraInfo"], false);
        assert_eq!(out[1].1["headers"], json!({":method": "GET", "cookie": "a=1; b=2"}));
        assert_eq!(out[2].1["headers"], json!({"set-cookie": "a=1\nb=2", "x": "1\n2"}));
        assert_eq!((&out[2].1["statusCode"], &out[2].1["resourceIPAddressSpace"]), (&json!(200), &json!("Local")));
        assert_eq!((&out[3].1["hasExtraInfo"], &out[3].1["response"]["headers"]), (&json!(true), &json!({"X": "1, 2"})));
        // Момент — следующего события запроса.
        let at = timed(out);
        assert_eq!(at[1].0, at[3].0);
        f.wire = Arc::new(vec![wire("http://h/b", &sent, 200, true)]);
        let out = responded(&s, &e, "L.3", Some(&f));
        assert_eq!((out.len(), &out[1].1["hasExtraInfo"]), (2, &json!(false)));

        // Ответа не было: заголовки — перед отказом.
        let mut e = entry(3, "fetch", "http://h/b", false);
        (e.failed, e.duration_ms) = (Some("net::ERR_EMPTY_RESPONSE".into()), Some(1));
        let facts = NetFacts::default();
        assert!(facts.bind("L", &e).is_none());
        let out = report(&mut NetCursor::default(), std::slice::from_ref(&e), &s, false);
        assert_eq!(names(&out), ["Network.requestWillBeSent", "Network.loadingFailed"]);
    }

    /// Смена `setUserAgentOverride` по пути запроса: событие ждёт его сведений и показывает ту команду, с которой он ушёл, —
    /// и когда страница новую ещё не получила (тайм-аут), и после снятия.
    #[test]
    fn event_shows_the_agent_the_request_left_with() {
        let agent = |ua: &str| Some(std::sync::Arc::new(AgentOverride { user_agent: ua.into(), ..Default::default() }));
        for (old, new) in [(None, agent("new")), (agent("old"), agent("new")), (agent("old"), None)] {
            let facts = NetFacts::default();
            facts.enable(0);
            let url = untra_page::Url::parse("http://h/b").unwrap();
            facts.asked(&untra_page::Request::navigation(untra_page::Url::parse("http://h/other").unwrap()));
            if old.is_some() {
                facts.set_agent(old.clone());
            }
            let e = entry(3, "fetch", "http://h/b", false);
            facts.set_agent(new);
            let s = NetScope { facts: Some(&facts), ..scope(e.started) };
            let mut cur = NetCursor::default();
            assert!(report(&mut cur, std::slice::from_ref(&e), &s, false).is_empty() && !cur.settled());
            facts.asked(&untra_page::Request { agent: old.clone(), ..untra_page::Request::navigation(url) });
            let out = report(&mut cur, std::slice::from_ref(&e), &s, false);
            assert_eq!(names(&out), ["Network.requestWillBeSent"]);
            assert_eq!(out[0].1["request"]["headers"]["User-Agent"], old.as_ref().map_or("ua", |a| a.user_agent.as_str()));
        }
    }

    #[test]
    fn address_spaces_as_chrome() {
        for (a, want) in [
            ("127.0.0.1:1", "Loopback"), ("[::1]:1", "Loopback"), ("0.0.0.0:1", "Loopback"), ("0.1.0.0:1", "Local"), ("172.31.0.1:1", "Local"),
            ("172.32.0.1:1", "Public"), ("100.127.0.1:1", "Local"), ("100.128.0.1:1", "Public"), ("[fd00::1]:1", "Local"), ("[fec0::1]:1", "Local"),
            ("[2001:db8::1]:1", "Local"), ("[2606:4700::1]:1", "Public"), ("8.8.8.8:1", "Public"), ("x", "Unknown"),
        ] {
            assert_eq!(address_space(Some(a)), want, "{a}");
        }
    }

    /// Запрос с телом (документ кадра тоже), о котором загрузчик ещё не записал, и всё за ним ждут следующего прохода; без повторов.
    #[test]
    fn request_with_a_body_on_its_way_is_held() {
        ["fetch", "document"].into_iter().for_each(held);
    }

    fn held(ty: &'static str) {
        let facts = NetFacts::default();
        facts.enable(0);
        let mut r = untra_page::Request::navigation(untra_page::Url::parse("http://h/").unwrap());
        facts.asked(&r);
        let mut post = entry(1, ty, "http://h/p", false);
        post.method = "POST".into();
        let es = [entry(0, "document", "http://h/", true), post, entry(2, "image", "http://h/i", false)];
        let mut s = scope(es[0].started);
        s.facts = Some(&facts);
        let mut cur = NetCursor::default();
        cur.enable(&[]);
        assert_eq!(names(&changes(&mut cur, &es, &s, false)), ["Network.requestWillBeSent", "Network.responseReceived", "Network.dataReceived", "Network.loadingFinished"]);
        assert!(!cur.settled());
        r.url = untra_page::Url::parse("http://h/p").unwrap();
        r.method = "POST".into();
        r.body = Some(b"b".to_vec());
        r.initiator = Some("http://o".into());
        r.referrer = Some("http://o/".into());
        facts.asked(&r);
        let out = changes(&mut cur, &es, &s, false);
        assert_eq!(names(&out), ["Network.requestWillBeSent"]);
        let sent = &out[0].1["request"];
        assert_eq!((&sent["postData"], &sent["headers"]["Origin"], &sent["initialPriority"]), (&json!("b"), &json!("http://o"), &json!("VeryHigh")), "{ty}");
        // Картинка ждёт сведений об `Origin`.
        assert!(!cur.settled());
        (r.url, r.method, r.body) = (untra_page::Url::parse("http://h/i").unwrap(), "GET".into(), None);
        r.destination = untra_page::Destination::Image;
        facts.asked(&r);
        assert_eq!(names(&changes(&mut cur, &es, &s, false)), ["Network.requestWillBeSent"]);
        assert!(cur.settled());
        // Запись закрыта без сведений (поток страницы погиб, загрузчик или брокер отказал): ждать нечего.
        let lost = NetEntry { failed: Some("x".into()), duration_ms: Some(1), ..entry(3, ty, "http://h/d", false) };
        assert_eq!(names(&changes(&mut cur, &[lost], &s, false)), ["Network.requestWillBeSent", "Network.loadingFailed"]);
        assert!(cur.settled());
    }

    /// События `EventSource`: после `dataReceived` пришедшего тела, до исхода, каждое один раз.
    #[test]
    fn event_source_messages() {
        let base = Instant::now();
        let s = scope(base);
        let event = |revision, event: &str| {
            Arc::new(untra_page::NetEvent { revision, at: base, event: Some(event.into()), id: "7".into(), data: "d".into(), received: 3 })
        };
        let mut cur = NetCursor::default();
        let open = NetEntry { duration_ms: None, status: None, events: vec![event(3, "message")], ..entry(1, "eventsource", "http://h/sse", true) };
        let out = changes(&mut cur, std::slice::from_ref(&open), &s, false);
        let message = "Network.eventSourceMessageReceived";
        assert_eq!(names(&out), ["Network.requestWillBeSent", "Network.responseReceived", "Network.dataReceived", message]);
        assert_eq!((&out[0].1["type"], &out[1].1["type"]), (&json!("EventSource"), &json!("EventSource")));
        let v = &out[3].1;
        assert_eq!((&v["requestId"], &v["eventName"], &v["eventId"], &v["data"]), (&json!("L.1"), &json!("message"), &json!("7"), &json!("d")));
        assert!(v["timestamp"].as_f64() >= out[2].1["timestamp"].as_f64());
        let end = NetEntry { duration_ms: Some(5), events: vec![event(3, "message"), event(4, "tick")], ..open };
        let out = changes(&mut cur, &[end], &s, false);
        assert_eq!(names(&out), [message, "Network.loadingFinished"]);
        assert_eq!(out[0].1["eventName"], "tick");
    }

    /// Байты из сети, ещё не отданные странице: о `EventSource` молчим до выдачи куска, о `fetch()` сообщаем сразу.
    #[test]
    fn event_source_bytes_wait_for_the_page() {
        let (head, data, message) = (["Network.requestWillBeSent", "Network.responseReceived"], "Network.dataReceived", "Network.eventSourceMessageReceived");
        for (ty, waiting) in [("eventsource", &[][..]), ("fetch", &[data][..])] {
            let facts = NetFacts::default();
            facts.enable(0);
            let mut e = NetEntry { duration_ms: None, status: None, ..entry(1, ty, "http://h/sse", true) };
            let mut s = scope(e.started);
            let mut r = untra_page::Request::navigation(untra_page::Url::parse("http://h/sse").unwrap());
            r.destination = untra_page::Destination::Empty;
            facts.asked(&r);
            facts.amend(facts.last(), |f| {
                f.answer = answer(false, Default::default(), vec![]).answer;
                f.arrived = Arrived { decoded: 20, encoded: 20, at: None };
            });
            s.facts = Some(&facts);
            let mut cur = NetCursor::default();
            let out = changes(&mut cur, std::slice::from_ref(&e), &s, false);
            assert_eq!(names(&out), [&head[..], waiting].concat(), "{ty}");
            if ty == "eventsource" {
                let event = |revision, event: Option<&str>| {
                    Arc::new(untra_page::NetEvent { revision, at: s.base, event: event.map(Into::into), id: String::new(), data: "d".into(), received: 9 })
                };
                e.events = vec![event(3, None), event(4, Some("message"))];
                let out = changes(&mut cur, &[e], &s, false);
                assert_eq!((names(&out), &out[0].1["dataLength"]), (vec![data, message], &json!(9)));
            }
        }
    }

    /// Куски, пришедшие к одному проходу: `dataReceived` каждого — прямо перед его событиями, остаток тела — после них.
    #[test]
    fn event_source_chunks_take_turns() {
        let base = Instant::now();
        let s = scope(base);
        let event = |revision, received, message: bool| {
            Arc::new(untra_page::NetEvent { revision, at: base, event: message.then(|| "message".into()), id: String::new(), data: "d".into(), received })
        };
        let events = vec![event(3, 9, false), event(4, 9, true), event(5, 9, true), event(6, 14, false), event(7, 20, false), event(8, 20, true)];
        let end = NetEntry { bytes: 26, duration_ms: Some(5), events, ..entry(1, "eventsource", "http://h/sse", true) };
        let out = changes(&mut NetCursor::default(), &[end], &s, false);
        let (data, message) = ("Network.dataReceived", "Network.eventSourceMessageReceived");
        assert_eq!(names(&out)[2..], [data, message, message, data, data, message, data, "Network.loadingFinished"]);
        let sizes: Vec<u64> = out.iter().filter(|e| e.0 == data).map(|e| e.1["dataLength"].as_u64().unwrap()).collect();
        assert_eq!(sizes, [9, 5, 6, 6]);
    }

    #[test]
    fn dropped_request_is_aborted() {
        let v = loading_failed("L.1", 1.0, "fetch", DROPPED);
        assert_eq!((&v["errorText"], &v["canceled"]), (&json!("net::ERR_ABORTED"), &json!(true)));
    }

    #[test]
    fn request_ids_and_bodies() {
        assert_eq!((seq_of("L", "L", true), seq_of("L", "L", false)), (Some(0), None));
        assert_eq!(seq_of("L.7", "L", true), Some(7));
        assert_eq!(seq_of("M.7", "L", true), None);
        let e = entry(0, "document", "http://h/", true);
        assert_eq!(response_body(&e, None), Some(("<p>".to_string(), false)));
        assert_eq!(response_body(&entry(0, "document", "http://h/", false), None), None);
        assert_eq!(base64(b"M"), "TQ==");
        assert_eq!(base64(b"Ma"), "TWE=");
        assert_eq!(base64(b"Man"), "TWFu");
    }

    /// Двоичный тип с `charset=utf-8` — текст, пока байты верны; без `charset` и у картинки — base64.
    #[test]
    fn declared_charset_makes_text() {
        let of = |ty: &'static str, mime: &str, body: &[u8]| {
            let mut e = entry(0, ty, "http://h/", true);
            let r = e.response.as_mut().unwrap();
            r.headers = vec![("Content-Type".into(), mime.into())];
            r.body = Some(Arc::new(body.to_vec()));
            response_body(&e, None).unwrap()
        };
        let octet = "application/octet-stream; charset=utf-8";
        assert_eq!(of("fetch", octet, b"Man"), ("Man".to_string(), false));
        assert_eq!(of("fetch", octet, b"\xff"), ("/w==".to_string(), true));
        assert_eq!(of("fetch", "application/octet-stream", b"Man"), ("TWFu".to_string(), true));
        assert_eq!(of("image", "image/png; charset=utf-8", b"Man"), ("TWFu".to_string(), true));
    }
}
