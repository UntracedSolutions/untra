//! HTTP-кэш как у Chrome: ключ с разделением по сайтам
//! (`HttpCache::GenerateCacheKey`), флаги загрузки и режимы транзакции
//! (`HttpCache::Transaction`, `http_cache_util.cc`), свежесть и возраст
//! (`HttpResponseHeaders`), `Vary` (`HttpVaryData`). Хранилище — в памяти
//! или в каталоге сессии, вытеснение давно не читанных при переполнении
//! (`MemBackendImpl::EvictIfNeeded`).

use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, RwLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use untra_url::{Origin, Url};
use wreq::header::{CACHE_CONTROL, HeaderName, HeaderValue, IF_MODIFIED_SINCE, IF_NONE_MATCH, PRAGMA};

use crate::{CacheMode, headers, subresource};

mod date;
pub(crate) use date::parse_date;

/// Предел кэша в памяти: `kMaxMemoryCacheSize` (2 % памяти, не больше 50 МБ).
pub const MEMORY_BYTES: u64 = 50 << 20;
/// Предел кэша на диске: `kDefaultCacheSize * 5 / 2` (`PreferredCacheSize`
/// при 2–20 ГБ свободного места).
pub const DISK_BYTES: u64 = 200 << 20;
/// Каталог кэша в каталоге сессии.
pub(crate) const DIR: &str = "http_cache";

const MICROS: i64 = 1_000_000;

/// Сейчас, мкс от эпохи Unix.
pub(crate) fn now() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_micros()).unwrap_or(i64::MAX),
        Err(e) => -i64::try_from(e.duration().as_micros()).unwrap_or(i64::MAX),
    }
}

/// Флаги загрузки, от которых зависит кэш (`net/base/load_flags.h`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Flags {
    pub disable: bool,
    pub bypass: bool,
    pub validate: bool,
    pub skip_validation: bool,
    pub only_from_cache: bool,
    /// `LOAD_SUPPORT_ASYNC_REVALIDATION`.
    pub allow_stale: bool,
}

impl Flags {
    /// Флаги режима Fetch (Blink `web_url_request.cc`, `mojom::FetchCacheMode`).
    pub(crate) fn of(mode: CacheMode) -> Flags {
        let f = Flags::default();
        match mode {
            CacheMode::Default => f,
            CacheMode::NoStore => Flags { disable: true, bypass: true, ..f },
            CacheMode::Disabled => Flags { disable: true, ..f },
            CacheMode::Reload => Flags { bypass: true, ..f },
            CacheMode::NoCache => Flags { validate: true, ..f },
            CacheMode::ForceCache => Flags { skip_validation: true, ..f },
            CacheMode::OnlyIfCached => Flags {
                only_from_cache: true,
                skip_validation: true,
                ..f
            },
        }
    }

    /// Режим запроса с заголовками автора: условный запрос режима `default`
    /// Blink переводит в `kValidateCache` (`FrameFetchContext`,
    /// `ResourceRequest::IsConditional`).
    pub(crate) fn for_request(mode: CacheMode, author: &[(String, String)]) -> Flags {
        if mode == CacheMode::Default && subresource::validates_cache(author) {
            Flags::of(CacheMode::NoCache)
        } else {
            Flags::of(mode)
        }
    }

    /// Заголовки сетевого стека по флагам запроса
    /// (`HttpNetworkTransaction::BuildRequestHeaders`): `Pragma` и
    /// `Cache-Control: no-cache` при обходе кэша, `Cache-Control: max-age=0`
    /// при проверке.
    pub(crate) fn network_headers(self) -> Vec<(HeaderName, HeaderValue)> {
        if self.bypass {
            vec![
                (PRAGMA, HeaderValue::from_static("no-cache")),
                (CACHE_CONTROL, HeaderValue::from_static("no-cache")),
            ]
        } else if self.validate {
            vec![(CACHE_CONTROL, HeaderValue::from_static("max-age=0"))]
        } else {
            Vec::new()
        }
    }

    /// Флаги, переходящие в предварительный запрос CORS
    /// (`RetrieveCacheFlags` в `preflight_controller.cc`): с ними кэш
    /// предварительных запросов не читается.
    pub(crate) fn preflight(self) -> Flags {
        Flags {
            disable: self.disable,
            bypass: self.bypass,
            validate: self.validate,
            ..Flags::default()
        }
    }

    pub(crate) fn any(self) -> bool {
        self != Flags::default()
    }
}

/// Вид запроса для префикса ключа (`GenerateCacheKey`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyKind {
    /// Подресурс.
    Resource,
    /// Документ подкадра (`s_`).
    SubframeDocument,
    /// Навигация главного кадра; инициатор другого сайта (или непрозрачный) —
    /// `cn_`, без инициатора (адресная строка) — без префикса.
    MainFrame { cross_site_initiator: bool },
}

/// Разделение кэша (`NetworkIsolationKey` и префиксы ключа): сайт верхнего
/// уровня, сайт кадра, префикс вида запроса.
pub(crate) struct Partition {
    prefix: &'static str,
    top: String,
    frame: String,
}

impl Partition {
    /// Непрозрачный сайт — ключа нет (`IsTransient`): запрос мимо кэша.
    pub(crate) fn new(kind: KeyKind, top: &Origin, frame: &Origin) -> Option<Partition> {
        Some(Partition {
            prefix: match kind {
                KeyKind::Resource | KeyKind::MainFrame { cross_site_initiator: false } => "",
                KeyKind::SubframeDocument => "s_",
                KeyKind::MainFrame { cross_site_initiator: true } => "cn_",
            },
            top: site(top)?,
            frame: site(frame)?,
        })
    }

    /// Ключ записи (`GenerateCacheKey`): учётные данные `1/` (разделение по
    /// ним выключено), идентификатор тела `0`, `_dk_`, префикс, сайты и URL без
    /// фрагмента и учётных данных (`HttpUtil::SpecForRequest`).
    pub(crate) fn key(&self, url: &Url) -> String {
        let mut u = url.clone();
        u.remove_fragment_identifier();
        u.set_user("");
        u.set_pass("");
        format!("1/0/_dk_{}{} {} {}", self.prefix, self.top, self.frame, u)
    }
}

/// Сериализация `SchemefulSite`: схема и регистрируемый домен (у IP и хоста
/// без него — хост), без порта; непрозрачное — `None`.
pub(crate) fn site(o: &Origin) -> Option<String> {
    match o {
        Origin::Tuple { scheme, host, .. } => {
            let h = subresource::registrable(host).unwrap_or_else(|| host.clone());
            Some(format!("{scheme}://{h}"))
        }
        Origin::Opaque => None,
    }
}

// ---- Заголовки ответа -------------------------------------------------------

/// Заголовки, значения которых не делятся по запятой (`HttpUtil::IsNonCoalescingHeader`).
const NON_COALESCING: &[&str] = &[
    "date",
    "expires",
    "last-modified",
    "location",
    "retry-after",
    "set-cookie",
    "www-authenticate",
    "proxy-authenticate",
    "strict-transport-security",
];

/// Значения заголовка `name` (`EnumerateHeader`): у делимых — части по
/// запятой вне кавычек, без пробелов по краям и пустых.
fn values<'a>(h: &'a [(String, String)], name: &str) -> Vec<&'a str> {
    let lws = |c: char| c == ' ' || c == '\t';
    let mut out = Vec::new();
    for (_, v) in h.iter().filter(|(n, _)| n.eq_ignore_ascii_case(name)) {
        if NON_COALESCING.contains(&name) {
            out.push(v.trim_matches(lws));
            continue;
        }
        let (mut quoted, mut escaped, mut start) = (false, false, 0);
        for (i, c) in v.char_indices() {
            if escaped {
                escaped = false;
            } else if quoted && c == '\\' {
                escaped = true;
            } else if c == '"' {
                quoted = !quoted;
            } else if c == ',' && !quoted {
                out.push(v[start..i].trim_matches(lws));
                start = i + 1;
            }
        }
        out.push(v[start..].trim_matches(lws));
    }
    out.retain(|s| !s.is_empty());
    out
}

fn first<'a>(h: &'a [(String, String)], name: &str) -> Option<&'a str> {
    values(h, name).into_iter().next()
}

/// `HasHeaderValue`: значение целиком, без учёта регистра.
fn has_value(h: &[(String, String)], name: &str, value: &str) -> bool {
    values(h, name).iter().any(|v| v.eq_ignore_ascii_case(value))
}

/// `ParseSeconds`: цифры с пробелами по краям, с насыщением.
fn parse_seconds(s: &str) -> Option<i64> {
    let s = s.trim_matches(' ');
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(s.parse::<i64>().unwrap_or(i64::MAX / MICROS).min(i64::MAX / MICROS) * MICROS)
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix).then(|| &s[prefix.len()..])
}

/// Время заголовка (`GetTimeValuedHeader`): `Expires: 0` — давно истёкшее.
fn time_header(h: &[(String, String)], name: &str) -> Option<i64> {
    let v = first(h, name)?;
    if name == "expires" && v == "0" {
        return Some(i64::MIN);
    }
    parse_date(v)
}

/// Сроки свежести и устаревания, мкс (`FreshnessLifetimes`); `i64::MAX` —
/// бесконечность.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Lifetimes {
    pub freshness: i64,
    pub staleness: i64,
}

/// `GetFreshnessLifetimes`: `no-cache`/`no-store` и `Pragma: no-cache` — ноль;
/// `max-age` (первое разобранное; `s-maxage` не применяется), иначе
/// `Expires` − `Date`, иначе десятая часть возраста `Last-Modified` у 200,
/// 203, 206 без `must-revalidate`, иначе бесконечность у 300, 301, 308, 410.
pub(crate) fn lifetimes(status: u16, h: &[(String, String)], response_time: i64) -> Lifetimes {
    let mut l = Lifetimes {
        freshness: 0,
        staleness: 0,
    };
    let cc = values(h, "cache-control");
    if cc.iter().any(|v| v.eq_ignore_ascii_case("no-cache") || v.eq_ignore_ascii_case("no-store")) {
        return l;
    }
    let (mut must_revalidate, mut max_age, mut swr) = (false, None, None);
    for v in &cc {
        if v.eq_ignore_ascii_case("must-revalidate") {
            must_revalidate = true;
        } else if let Some(rest) = strip_prefix_ci(v, "max-age=").filter(|_| max_age.is_none()) {
            max_age = parse_seconds(rest);
        } else if let Some(rest) = strip_prefix_ci(v, "stale-while-revalidate=").filter(|_| swr.is_none()) {
            swr = parse_seconds(rest);
        }
    }
    // Заголовок `immutable` отменял бы `Pragma` только с `kCacheControlImmutable`
    // (выключено).
    if has_value(h, "pragma", "no-cache") {
        return l;
    }
    l.staleness = if must_revalidate { 0 } else { swr.unwrap_or(0) };
    if let Some(m) = max_age {
        l.freshness = m;
        return l;
    }
    let date = time_header(h, "date").unwrap_or(response_time);
    if let Some(expires) = time_header(h, "expires") {
        if expires > date {
            l.freshness = expires.saturating_sub(date);
        }
        return l;
    }
    if matches!(status, 200 | 203 | 206)
        && !must_revalidate
        && let Some(lm) = time_header(h, "last-modified")
        && lm <= date
    {
        l.freshness = date.saturating_sub(lm) / 10;
        return l;
    }
    if matches!(status, 300 | 301 | 308 | 410) {
        l.freshness = i64::MAX;
        l.staleness = 0;
    }
    l
}

/// `GetCurrentAge` (RFC 9111 4.2.3): исправленный начальный возраст плюс
/// время в кэше; `Age` — целое без знака до 2³²−1 с насыщением.
pub(crate) fn current_age(h: &[(String, String)], request_time: i64, response_time: i64, now: i64) -> i64 {
    let date = time_header(h, "date").unwrap_or(response_time);
    let age = first(h, "age")
        .filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()))
        .map(|v| v.parse::<u32>().unwrap_or(u32::MAX))
        .map_or(0, |s| i64::from(s) * MICROS);
    let apparent = response_time.saturating_sub(date).max(0);
    let corrected = age.saturating_add(response_time.saturating_sub(request_time));
    apparent
        .max(corrected)
        .saturating_add(now.saturating_sub(response_time))
}

/// Заголовки, которые не обновляет ответ 304 (`kNonUpdatedHeaders`,
/// `kNonUpdatedHeaderPrefixes`).
const NON_UPDATED: &[&str] = &[
    "connection",
    "proxy-connection",
    "keep-alive",
    "www-authenticate",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "content-location",
    "content-md5",
    "etag",
    "content-encoding",
    "content-range",
    "content-type",
    "content-length",
    "x-frame-options",
    "x-xss-protection",
];
const NON_UPDATED_PREFIXES: &[&str] = &["x-content-", "x-webkit-"];

/// `HttpResponseHeaders::Update`: обновляемые заголовки ответа 304, затем
/// прежние с не обновлёнными именами.
pub(crate) fn update(old: &[(String, String)], new: &[(String, String)]) -> Vec<(String, String)> {
    let mut out = Vec::with_capacity(old.len() + new.len());
    let mut updated = HashSet::new();
    for (n, v) in new {
        let name = n.to_ascii_lowercase();
        if NON_UPDATED.contains(&name.as_str()) || NON_UPDATED_PREFIXES.iter().any(|p| name.starts_with(p)) {
            continue;
        }
        updated.insert(name);
        out.push((n.clone(), v.clone()));
    }
    for (n, v) in old {
        if !updated.contains(&n.to_ascii_lowercase()) {
            out.push((n.clone(), v.clone()));
        }
    }
    out
}

/// Заголовки, которые не сохраняются (`HttpResponseHeaders::Persist` с
/// `SANS_COOKIES`, `SANS_CHALLENGES`, `SANS_HOP_BY_HOP`, `SANS_RANGES`,
/// `SANS_SECURITY_STATE`, `SANS_NON_CACHEABLE`).
const NOT_PERSISTED: &[&str] = &[
    "set-cookie",
    "set-cookie2",
    "clear-site-data",
    "www-authenticate",
    "proxy-authenticate",
    "connection",
    "proxy-connection",
    "keep-alive",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "content-range",
    "strict-transport-security",
];

/// Сохраняемые заголовки: без [`NOT_PERSISTED`] и имён из `no-cache="…"`.
fn persisted(h: &[(String, String)]) -> Vec<(String, String)> {
    let mut drop: HashSet<String> = NOT_PERSISTED.iter().map(|s| s.to_string()).collect();
    for v in values(h, "cache-control") {
        if let Some(list) = strip_prefix_ci(v, "no-cache=\"").and_then(|r| r.strip_suffix('"')) {
            for name in list.split(',') {
                let name = name.trim_matches(|c| c == ' ' || c == '\t');
                if !name.is_empty() {
                    drop.insert(name.to_ascii_lowercase());
                }
            }
        }
    }
    h.iter().filter(|(n, _)| !drop.contains(&n.to_ascii_lowercase())).cloned().collect()
}

// ---- Записи и хранилище -----------------------------------------------------

/// Сохранённый ответ (`HttpResponseInfo`): статус, заголовки, тело
/// (распакованное), времена запроса и ответа, данные `Vary`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Entry {
    pub status: u16,
    pub status_text: String,
    pub version: String,
    pub headers: Vec<(String, String)>,
    pub request_time: i64,
    pub response_time: i64,
    /// Значения заголовков запроса по `Vary` ответа (`HttpVaryData`); `None` —
    /// ответ без `Vary`.
    pub vary: Option<Vec<String>>,
    /// [`Transfer::decoded`](crate::Transfer::decoded) записанного ответа.
    #[serde(default)]
    pub decoded: bool,
    /// [`Transfer::encoded_body_size`](crate::Transfer::encoded_body_size)
    /// записанного ответа: длина тела до распаковки. `None` — запись без поля
    /// (создана до его появления).
    #[serde(default)]
    pub encoded_body_size: Option<u64>,
    /// Срок фоновой проверки (`stale_revalidate_timeout`), мкс от эпохи: ставит первая выдача устаревшей записи,
    /// снимает её обновление. Истёк — запись устаревшей больше не отдаётся.
    #[serde(default)]
    pub stale_revalidate_timeout: Option<i64>,
    #[serde(skip)]
    pub body: Vec<u8>,
}

impl Entry {
    fn size(&self, key: &str) -> u64 {
        self.size_with(key, self.body.len() as u64)
    }

    /// Размер записи при теле длиной `body_len` (тело не читают с диска).
    fn size_with(&self, key: &str, body_len: u64) -> u64 {
        let h: usize = self.headers.iter().map(|(n, v)| n.len() + v.len() + 4).sum();
        (key.len() + h) as u64 + body_len
    }

    /// `HttpVaryData::MatchesRequest`.
    fn vary_matches(&self, req: &[(String, String)]) -> bool {
        match &self.vary {
            None => true,
            Some(stored) => !has_value(&self.headers, "vary", "*") && vary_values(&self.headers, req).as_ref() == Some(stored),
        }
    }
}

/// Значение заголовка запроса (`HttpRequestHeaders::GetHeader`), нет — пусто.
fn request_value<'a>(req: &'a [(String, String)], name: &str) -> &'a str {
    req.iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map_or("", |(_, v)| v.as_str())
}

/// Данные `Vary` (`HttpVaryData::Init`): `*` — пустой список (не совпадёт
/// никогда), без `Vary` — `None`.
fn vary_values(resp: &[(String, String)], req: &[(String, String)]) -> Option<Vec<String>> {
    if has_value(resp, "vary", "*") {
        return Some(Vec::new());
    }
    let names = values(resp, "vary");
    if names.is_empty() {
        return None;
    }
    Some(names.iter().map(|n| request_value(req, n).to_string()).collect())
}

struct Slot {
    size: u64,
    used: u64,
    /// Номер записи под ключ: по нему чтение узнаёт, что запись с тех пор не сняли и не заменили.
    rev: u64,
    /// Запись в памяти; у кэша на диске — `None`.
    mem: Option<Arc<Entry>>,
}

#[derive(Default)]
struct Inner {
    slots: HashMap<String, Slot>,
    size: u64,
    tick: u64,
}

impl Inner {
    fn forget(&mut self, key: &str) {
        if let Some(old) = self.slots.remove(key) {
            self.size -= old.size;
        }
    }
}

/// Найденное в учёте; `mem` — `None` у записи на диске.
struct Found {
    mem: Option<Arc<Entry>>,
    used: u64,
    rev: u64,
}

/// Хранилище кэша сессии.
pub(crate) struct Cache {
    max: u64,
    dir: Option<PathBuf>,
    inner: Mutex<Inner>,
    /// Идущие транзакции по ключу (`HttpCache::ActiveEntry::headers_transaction_`).
    flights: Flights,
    /// Очереди работы с файлами записей.
    files: Arc<FileLocks>,
    #[cfg(test)]
    hook: Mutex<Option<tests::Hook>>,
    /// Файл блокировки каталога: держится, пока жив кэш.
    _lock: Option<fs::File>,
}

/// Работа с одним файлом идёт по очереди (`SimpleEntryImpl::pending_operations_`), с разными — разом: чтения
/// вместе, запись и удаление — одни. Поэтому файл не заменяется под открытым читателем (Windows отказала бы в
/// `MoveFileExW`), а поздняя запись не обгоняет удаление. Берётся до замка кэша, не наоборот; двух сразу не держат.
#[derive(Default)]
struct FileLocks(Mutex<HashMap<String, Arc<RwLock<()>>>>);

impl FileLocks {
    fn shared<T>(&self, file: &str, f: impl FnOnce() -> T) -> T {
        self.with(file, |l| {
            let _held = l.read().unwrap_or_else(|e| e.into_inner());
            f()
        })
    }

    fn exclusive<T>(&self, file: &str, f: impl FnOnce() -> T) -> T {
        self.with(file, |l| {
            let _held = l.write().unwrap_or_else(|e| e.into_inner());
            f()
        })
    }

    fn with<T>(&self, file: &str, f: impl FnOnce(&RwLock<()>) -> T) -> T {
        let map = || self.0.lock().unwrap_or_else(|e| e.into_inner());
        let l = map().entry(file.to_string()).or_default().clone();
        let out = f(&l);
        drop(l);
        // Последний уносит замок: новые владельцы появляются только под замком карты.
        let mut map = map();
        if map.get(file).is_some_and(|l| Arc::strong_count(l) == 1) {
            map.remove(file);
        }
        out
    }
}

type Flights = Arc<Mutex<HashMap<String, Arc<Flight>>>>;

/// Транзакция, занявшая ключ: остальные ждут её конца (`add_to_entry_queue`).
pub(crate) struct Flight {
    state: tokio::sync::watch::Sender<Phase>,
    /// Вытеснена транзакцией `Write` (`DoomEntry`): её запись под ключ не
    /// попадает, ответ достаётся ждавшим через `result`.
    displaced: AtomicBool,
    /// Снята чужим сбоем (`ProcessEntryFailure` -> `DoomActiveEntry`).
    doomed: AtomicBool,
    /// Ответ транзакции с недействительной записью — для уже ждавших
    /// (они подключены к её `ActiveEntry`, `DoomEntry` их не трогает).
    result: Mutex<Option<Arc<Entry>>>,
}

/// Фаза занявшей ключ транзакции.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Заголовков ответа сети ещё нет (`headers_transaction_`).
    Headers,
    /// Заголовки получены, тело читается и пишется (`Writers`).
    Writing,
    /// Ключ снят: записано, не пишется или брошено.
    Done,
}

impl Flight {
    /// Ждёт снятия ключа. Тайм-аут `timeout` — только на фазу заголовков
    /// (`ADD_TO_ENTRY` и `FINISH_HEADERS`, `OnCacheLockTimeout`); дальше Chrome
    /// присоединяет ждущего к `Writers`, у нас он ждёт конца записи без срока.
    /// `true` — вышел срок. Подписка видит последнее значение: пробуждение не теряется.
    pub(crate) async fn wait(&self, timeout: Duration) -> bool {
        let mut rx = self.state.subscribe();
        if tokio::time::timeout(timeout, rx.wait_for(|p| *p != Phase::Headers)).await.is_err() {
            return true;
        }
        let _ = rx.wait_for(|p| *p == Phase::Done).await;
        false
    }

    fn result(&self) -> Option<Arc<Entry>> {
        self.result.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// Владение ключом: при сбросе ключ освобождается, ждавшие просыпаются.
struct FlightGuard {
    flights: Flights,
    key: String,
    flight: Arc<Flight>,
}

impl FlightGuard {
    /// Запись под ключ не пойдёт: вытеснена или снята.
    fn detached(&self) -> bool {
        self.flight.displaced.load(Ordering::Acquire) || self.flight.doomed.load(Ordering::Acquire)
    }

    fn publish(&self, e: Arc<Entry>) {
        *self.flight.result.lock().unwrap_or_else(|e| e.into_inner()) = Some(e);
    }
}

impl Drop for FlightGuard {
    fn drop(&mut self) {
        {
            let mut map = self.flights.lock().unwrap_or_else(|e| e.into_inner());
            if map.get(&self.key).is_some_and(|f| Arc::ptr_eq(f, &self.flight)) {
                map.remove(&self.key);
            } else if self.flight.displaced.load(Ordering::Acquire) && self.flight.result().is_none() {
                // Вытесненный не дописал: `ProcessEntryFailure` снимает активную
                // запись ключа (`DoomActiveEntry`) — уже чужую.
                if let Some(f) = map.remove(&self.key) {
                    f.doomed.store(true, Ordering::Release);
                }
            }
        }
        self.flight.state.send_replace(Phase::Done);
    }
}

/// Ожидание очереди записи (`AddCacheLockTimeoutHandler`, 20 с).
pub(crate) const LOCK_TIMEOUT: Duration = Duration::from_secs(20);

/// Файл блокировки каталога кэша.
const LOCK: &str = "LOCK";

const MAGIC: &[u8; 8] = b"UNTRAHC1";

#[derive(Serialize, Deserialize)]
struct Stored {
    key: String,
    entry: Entry,
}

/// Имя файла записи: FNV-1a ключа.
fn file_name(key: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in key.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// Заголовок файла записи без тела: ключ, запись (пустое тело) и длина тела
/// (по размеру файла). Открытый файл стоит на начале тела.
fn read_head(path: &Path) -> io::Result<(String, Entry, u64, fs::File)> {
    let bad = |m: &str| io::Error::new(io::ErrorKind::InvalidData, m.to_string());
    let mut f = fs::File::open(path)?;
    let mut head = [0u8; 12];
    f.read_exact(&mut head)?;
    if &head[..8] != MAGIC {
        return Err(bad("not a cache entry"));
    }
    let len = u32::from_le_bytes([head[8], head[9], head[10], head[11]]) as usize;
    let mut meta = vec![0u8; len];
    f.read_exact(&mut meta)?;
    let stored: Stored = serde_json::from_slice(&meta).map_err(|e| bad(&e.to_string()))?;
    let body_len = f.metadata()?.len().checked_sub(12 + len as u64).ok_or_else(|| bad("file is shorter than its header"))?;
    Ok((stored.key, stored.entry, body_len, f))
}

/// Только заголовок и длина тела (учёт размера при открытии каталога).
fn read_meta(path: &Path) -> io::Result<(String, Entry, u64)> {
    let (key, entry, body_len, _) = read_head(path)?;
    Ok((key, entry, body_len))
}

fn read_file(path: &Path) -> io::Result<(String, Entry)> {
    let (key, mut entry, body_len, mut f) = read_head(path)?;
    entry.body.reserve(usize::try_from(body_len).unwrap_or(0));
    f.read_to_end(&mut entry.body)?;
    Ok((key, entry))
}

fn write_file(dir: &Path, key: &str, entry: &Entry) -> io::Result<()> {
    let meta = serde_json::to_vec(&Stored {
        key: key.to_string(),
        entry: entry.clone(),
    })
    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let len = u32::try_from(meta.len()).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "headers"))?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tmp.as_file().set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    tmp.write_all(MAGIC)?;
    tmp.write_all(&len.to_le_bytes())?;
    tmp.write_all(&meta)?;
    tmp.write_all(&entry.body)?;
    tmp.persist(dir.join(file_name(key))).map_err(|e| e.error)?;
    Ok(())
}

impl Cache {
    pub(crate) fn memory(max: u64) -> Cache {
        Cache {
            max,
            dir: None,
            inner: Mutex::new(Inner::default()),
            flights: Flights::default(),
            files: Arc::default(),
            #[cfg(test)]
            hook: Mutex::default(),
            _lock: None,
        }
    }

    /// Кэш в каталоге `dir`: записи прошлых сессий — по времени записи файла;
    /// повреждённые файлы удаляются. Каталог занят другим процессом
    /// (исключительная блокировка файла `LOCK`) — `None`.
    pub(crate) fn disk(dir: PathBuf, max: u64) -> io::Result<Option<Cache>> {
        fs::create_dir_all(&dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
        }
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(dir.join(LOCK))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(fs::TryLockError::WouldBlock) => return Ok(None),
            Err(fs::TryLockError::Error(e)) => return Err(e),
        }
        let mut found = Vec::new();
        for item in fs::read_dir(&dir)? {
            let item = item?;
            let path = item.path();
            let name = item.file_name();
            if name == LOCK {
                continue;
            }
            let valid = name.len() == 16 && name.to_str().is_some_and(|n| n.bytes().all(|b| b.is_ascii_hexdigit()));
            match read_meta(&path) {
                Ok((key, entry, body_len)) if valid && file_name(&key) == name.to_string_lossy() => {
                    let modified = item.metadata().and_then(|m| m.modified()).unwrap_or(UNIX_EPOCH);
                    let size = entry.size_with(&key, body_len);
                    found.push((modified, key, size));
                }
                _ => {
                    let _ = fs::remove_file(&path);
                }
            }
        }
        found.sort_by_key(|(m, _, _)| *m);
        let mut inner = Inner::default();
        for (_, key, size) in found {
            inner.tick += 1;
            inner.size += size;
            let used = inner.tick;
            inner.slots.insert(key, Slot { size, used, rev: used, mem: None });
        }
        let cache = Cache {
            max,
            dir: Some(dir),
            inner: Mutex::new(inner),
            flights: Flights::default(),
            files: Arc::default(),
            #[cfg(test)]
            hook: Mutex::default(),
            _lock: Some(lock),
        };
        let evicted = cache.evict(&mut cache.lock());
        cache.unlink(&evicted);
        Ok(Some(cache))
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Запись ключа и её номер. Файл читается в пуле блокирующих задач и без замка кэша: у сессии поток сети
    /// один, медленный диск остановил бы все её запросы (у Chrome — пул `SimpleEntryImpl`).
    async fn open(&self, key: &str) -> Option<(Arc<Entry>, u64)> {
        let found = self.find(key)?;
        if let Some(e) = found.mem {
            return Some((e, found.rev));
        }
        // Задача снята вместе с рантаймом — записи нет, но и файл цел.
        let read = tokio::task::spawn_blocking(self.reader(key)?).await.ok()?;
        self.opened(key, found, read)
    }

    #[cfg(test)]
    fn get(&self, key: &str) -> Option<Arc<Entry>> {
        let found = self.find(key)?;
        if found.mem.is_some() {
            return found.mem;
        }
        let read = self.reader(key)?();
        self.opened(key, found, read).map(|(e, _)| e)
    }

    fn find(&self, key: &str) -> Option<Found> {
        let mut inner = self.lock();
        inner.tick += 1;
        let used = inner.tick;
        let slot = inner.slots.get_mut(key)?;
        slot.used = used;
        Some(Found { mem: slot.mem.clone(), used, rev: slot.rev })
    }

    /// Чтение файла ключа: от кэша не зависит, его можно унести в другой поток.
    fn reader(&self, key: &str) -> Option<impl FnOnce() -> io::Result<(String, Entry)> + Send + use<>> {
        let file = file_name(key);
        let path = self.dir.as_ref()?.join(&file);
        let files = self.files.clone();
        Some(move || files.shared(&file, || read_file(&path)))
    }

    fn opened(&self, key: &str, found: Found, read: io::Result<(String, Entry)>) -> Option<(Arc<Entry>, u64)> {
        #[cfg(test)]
        self.on_disk(tests::Disk::Read, key);
        match read {
            Ok((k, e)) if k == key => Some((Arc::new(e), found.rev)),
            _ => {
                // Запись, которую за время чтения заменили или перечитывают, не снимается.
                self.remove_if(key, |s| s.is_none_or(|s| s.used == found.used));
                None
            }
        }
    }

    #[cfg(test)]
    fn put(&self, key: &str, entry: Entry) {
        self.put_if(key, entry, |_| true);
    }

    /// Новая запись под ключ. `live` решает по прежней в очереди файла, прямо перед записью: нет — ничего
    /// не меняется.
    fn put_if(&self, key: &str, entry: Entry, live: impl Fn(Option<&Slot>) -> bool) {
        let size = entry.size(key);
        // Запись больше восьмой части кэша не помещается (`MemEntryImpl`,
        // `SimpleBackendImpl::MaxFileSize`).
        if size > self.max / 8 {
            self.remove_if(key, live);
            return;
        }
        let Some(dir) = &self.dir else {
            let mut inner = self.lock();
            if live(inner.slots.get(key)) {
                self.insert(&mut inner, key, size, Some(Arc::new(entry)));
            }
            return;
        };
        let file = file_name(key);
        let evicted = self.files.exclusive(&file, || {
            if !live(self.lock().slots.get(key)) {
                return Vec::new();
            }
            #[cfg(test)]
            self.on_disk(tests::Disk::Write, key);
            if write_file(dir, key, &entry).is_err() {
                self.lock().forget(key);
                let _ = fs::remove_file(dir.join(&file));
                return Vec::new();
            }
            self.insert(&mut self.lock(), key, size, None)
        });
        self.unlink(&evicted);
    }

    /// Учёт записанного; возвращает вытесненные ключи, их файлы ещё на месте.
    fn insert(&self, inner: &mut Inner, key: &str, size: u64, mem: Option<Arc<Entry>>) -> Vec<String> {
        inner.forget(key);
        inner.tick += 1;
        let used = inner.tick;
        inner.slots.insert(key.to_string(), Slot { size, used, rev: used, mem });
        inner.size += size;
        self.evict(inner)
    }

    pub(crate) fn remove(&self, key: &str) {
        self.remove_if(key, |_| true);
    }

    /// Снять запись вместе с файлом, если `which` согласен. Запись, начатая раньше, дописывается и снимается
    /// тоже. Файл без записи в учёте удаляется.
    fn remove_if(&self, key: &str, which: impl Fn(Option<&Slot>) -> bool) {
        let forget = || {
            let mut inner = self.lock();
            let agreed = which(inner.slots.get(key));
            if agreed {
                inner.forget(key);
            }
            agreed
        };
        let Some(dir) = &self.dir else {
            forget();
            return;
        };
        let file = file_name(key);
        self.files.exclusive(&file, || {
            if forget() {
                #[cfg(test)]
                self.on_disk(tests::Disk::Remove, key);
                let _ = fs::remove_file(dir.join(&file));
            }
        });
    }

    /// Файлы вытесненных записей. Ключ, записанный за это время снова, остаётся.
    fn unlink(&self, evicted: &[String]) {
        for key in evicted {
            self.remove_if(key, |s| s.is_none());
        }
    }

    #[cfg(test)]
    fn on_disk(&self, op: tests::Disk, key: &str) {
        let hook = self.hook.lock().unwrap().clone();
        if let Some(hook) = hook {
            hook(op, key);
        }
    }

    /// Переполнение: давно не читанные уходят из учёта, пока не останется 90 % предела.
    fn evict(&self, inner: &mut Inner) -> Vec<String> {
        let mut evicted = Vec::new();
        if inner.size <= self.max {
            return evicted;
        }
        let target = self.max - self.max / 10;
        let mut order: Vec<(u64, String)> = inner.slots.iter().map(|(k, s)| (s.used, k.clone())).collect();
        order.sort();
        for (_, key) in order {
            if inner.size <= target {
                break;
            }
            inner.forget(&key);
            evicted.push(key);
        }
        evicted
    }
}

// ---- Транзакция -------------------------------------------------------------

/// Режим транзакции (`HttpCache::Transaction::Mode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    None,
    Read,
    Write,
    ReadWrite,
    /// Условный запрос автора: ответ 304 обновляет запись и уходит как есть.
    Update,
}

/// Запрос одного шага, как его видит кэш.
#[derive(Clone)]
pub(crate) struct Request<'a> {
    pub method: &'a str,
    pub has_body: bool,
    /// Ключ записи; `None` — непрозрачный сайт.
    pub key: Option<String>,
    /// Флаги запроса (режим Fetch и условные заголовки Blink).
    pub flags: Flags,
    /// Заголовки запроса без заголовков сетевого стека: флаги по ним
    /// (`GetLoadFlagsForExtraHeaders`), внешняя проверка, `Vary`.
    pub headers: Vec<(String, String)>,
}

/// Начало шага.
pub(crate) enum Begin {
    /// Ответ из кэша без сети.
    Hit(Arc<Entry>),
    /// То же, но запись устарела в пределах `stale-while-revalidate`: нужна фоновая проверка
    /// (`async_revalidation_requested`).
    Stale(Arc<Entry>),
    /// `ERR_CACHE_MISS`: только из кэша, а записи нет или её надо проверить.
    Miss,
    /// Нужна сеть.
    Network(Tx),
    /// По ключу идёт другая транзакция: ждать и повторить шаг ([`begin_wait`]).
    Wait(Arc<Flight>),
}

/// Сетевой шаг транзакции.
pub(crate) struct Tx {
    mode: Mode,
    method: String,
    key: Option<String>,
    disable: bool,
    entry: Option<Arc<Entry>>,
    /// Номер `entry` в хранилище: обновление по 304 пишется только поверх неё.
    rev: Option<u64>,
    headers: Vec<(String, String)>,
    /// Условные заголовки кэша (`ConditionalizeRequest`): `If-None-Match`,
    /// затем `If-Modified-Since` — в конец заголовков запроса.
    pub conditional: Vec<(HeaderName, HeaderValue)>,
    head: Option<Box<Head>>,
    /// Занятый ключ; снимается после записи или без неё.
    flight: Option<Box<FlightGuard>>,
    /// Шаг ждавшего вытесненной транзакции: работает с её ответом, в кэш не пишет.
    detached: bool,
}

impl Tx {
    /// Запись и снятие записи под ключ разрешены: не вытеснена `Write`, не снята
    /// чужим сбоем (запись doomed, `http_cache.cc:1046-1056`).
    fn writable(&self) -> bool {
        !self.detached && self.flight.as_ref().is_none_or(|g| !g.detached())
    }
}

/// Заголовок ответа сети.
#[derive(Debug, Clone)]
pub(crate) struct Head {
    pub status: u16,
    pub status_text: String,
    pub version: String,
    pub headers: Vec<(String, String)>,
    pub decoded: bool,
    pub request_time: i64,
    pub response_time: i64,
}

/// Что делать с ответом сети.
pub(crate) enum After {
    /// 304 подтвердил запись: ответ — запись с обновлёнными заголовками.
    Validated(Arc<Entry>),
    /// Ответ сети; `store` — записать после тела ([`Cache::store`]);
    /// `add` — заголовок, добавляемый к ответу.
    Forward { store: bool, add: Option<(String, String)> },
}

/// Флаги по заголовкам запроса (`GetLoadFlagsForExtraHeaders`): первая
/// совпавшая группа.
pub(crate) fn header_flags(req: &[(String, String)]) -> Flags {
    let has = |name: &str| req.iter().any(|(n, _)| n == name);
    let token = |name: &str, value: &str| {
        req.iter()
            .filter(|(n, _)| n == name)
            .any(|(_, v)| v.split(',').any(|t| t.trim_matches(|c| c == ' ' || c == '\t').eq_ignore_ascii_case(value)))
    };
    let mut f = Flags::default();
    if has("if-unmodified-since") || has("if-match") || has("if-range") {
        f.disable = true;
    } else if token("cache-control", "no-cache") || token("pragma", "no-cache") {
        f.bypass = true;
    } else if token("cache-control", "max-age=0") {
        f.validate = true;
    }
    f
}

/// Внешняя проверка (`ValidationHeaders::MaybeCreate`): значения
/// `If-Modified-Since` и `If-None-Match`; пустое — `Err`.
pub(crate) fn external_validation(req: &[(String, String)]) -> Result<Option<[Option<String>; 2]>, ()> {
    let mut out = [None, None];
    for (i, name) in ["if-modified-since", "if-none-match"].iter().enumerate() {
        if let Some((_, v)) = req.iter().find(|(n, _)| n == name) {
            if v.is_empty() {
                return Err(());
            }
            out[i] = Some(v.clone());
        }
    }
    Ok(out.iter().any(Option::is_some).then_some(out))
}

/// `ValidationHeaders::Match`: валидатор записи (если есть) равен значению запроса.
fn external_matches(values: &[Option<String>; 2], h: &[(String, String)]) -> bool {
    ["last-modified", "etag"]
        .iter()
        .zip(values)
        .all(|(resp, req)| match (req, first(h, resp)) {
            (Some(req), Some(have)) => have == req,
            _ => true,
        })
}

fn non_error(status: u16) -> bool {
    matches!(status / 100, 2 | 3)
}

fn invalidating(method: &str) -> bool {
    matches!(method, "PUT" | "DELETE" | "PATCH")
}

/// Начало шага (`DoGetBackendComplete`, `DoAddToEntryComplete`,
/// `BeginCacheValidation`). Без кэша (`cache` — `None`) запрос идёт мимо.
#[cfg(test)]
pub(crate) fn begin(cache: Option<&Cache>, r: Request<'_>) -> Begin {
    // Запись в памяти отдаётся сразу; на диске — только через `begin_wait`.
    let step = std::pin::pin!(begin_with(cache, r, None));
    match step.poll(&mut std::task::Context::from_waker(std::task::Waker::noop())) {
        std::task::Poll::Ready(b) => b,
        std::task::Poll::Pending => panic!("запись на диске"),
    }
}

/// [`begin`]; `inherited` — ответ вытесненной транзакции, в очереди которой
/// стоял запрос: он берёт его, а не запись кэша, и в кэш не пишет.
async fn begin_with(cache: Option<&Cache>, r: Request<'_>, inherited: Option<Arc<Entry>>) -> Begin {
    let mut flags = r.flags;
    let extra = header_flags(&r.headers);
    flags.disable |= extra.disable;
    flags.bypass |= extra.bypass;
    flags.validate |= extra.validate;
    let external = external_validation(&r.headers);
    let range = r.headers.iter().any(|(n, _)| n == "range");
    let external = match external {
        Ok(v) => v,
        Err(()) => {
            flags.disable = true;
            None
        }
    };
    // С внешней проверкой `Range` — мимо кэша и у Chrome; без неё диапазоны
    // (`PartialData`) не поддержаны — тоже мимо.
    if range {
        flags.disable = true;
    }
    let method = r.method;
    let pass = cache.is_none()
        || flags.disable
        || !(matches!(method, "GET" | "HEAD" | "DELETE" | "PATCH") || (method == "PUT" && r.has_body));
    // POST и мимо кэша снимает запись GET того же URL.
    let post_key = if method == "POST" { r.key.clone() } else { None };
    let key = r.key.filter(|_| !pass);
    let mut mode = Mode::None;
    if key.is_some() {
        mode = if flags.only_from_cache {
            if flags.bypass {
                return Begin::Miss;
            }
            Mode::Read
        } else if flags.bypass {
            Mode::Write
        } else {
            Mode::ReadWrite
        };
        if external.is_some() {
            mode = if matches!(mode, Mode::Write | Mode::ReadWrite) { Mode::Update } else { Mode::None };
        }
    }
    if invalidating(method) && !matches!(mode, Mode::ReadWrite | Mode::Write) {
        mode = Mode::None;
    }
    if method == "HEAD" && mode == Mode::Write {
        mode = Mode::None;
    }
    if flags.only_from_cache && !matches!(mode, Mode::Read | Mode::ReadWrite | Mode::Update) {
        return Begin::Miss;
    }
    let mut tx = Tx {
        mode,
        method: method.to_string(),
        key: if method == "POST" { post_key } else { key.clone() },
        disable: flags.disable,
        entry: None,
        rev: None,
        headers: r.headers,
        conditional: Vec::new(),
        head: None,
        flight: None,
        detached: inherited.is_some(),
    };
    let (Some(cache), Some(key)) = (cache, key) else {
        return Begin::Network(tx);
    };
    // Запись одна на ключ: пока транзакция не отдала заголовки и не дописала,
    // следующие ждут в хвосте (`ProcessAddToEntryQueue`).
    if mode != Mode::None && inherited.is_none() {
        match cache.enter(&key, mode == Mode::Write) {
            Ok(g) => tx.flight = Some(Box::new(g)),
            Err(f) => return Begin::Wait(f),
        }
    }
    let open_only = invalidating(method) || (method == "HEAD" && mode == Mode::ReadWrite);
    let found = match inherited {
        Some(e) => Some((e, None)),
        None => cache.open(&key).await.map(|(e, rev)| (e, Some(rev))),
    };
    let Some((entry, rev)) = found else {
        if mode == Mode::Read {
            return Begin::Miss;
        }
        if (open_only && mode != Mode::Write) || mode == Mode::Update {
            // Режим `NONE`: запись не нужна, ключ отпускается до отправки.
            tx.mode = Mode::None;
            tx.flight = None;
        }
        return Begin::Network(tx);
    };
    tx.rev = rev;
    match mode {
        Mode::Write => {
            tx.entry = Some(entry);
            Begin::Network(tx)
        }
        Mode::Update => {
            let fits = entry.status == 200 && external.as_ref().is_some_and(|v| external_matches(v, &entry.headers));
            if fits {
                tx.entry = Some(entry);
            } else {
                tx.mode = Mode::None;
                tx.flight = None;
            }
            Begin::Network(tx)
        }
        Mode::Read | Mode::ReadWrite => {
            let vary_mismatch = !entry.vary_matches(&tx.headers);
            let now = now();
            let required = if vary_mismatch {
                Validation::Synchronous
            } else if flags.skip_validation {
                Validation::None
            } else if invalidating(method) || flags.validate {
                Validation::Synchronous
            } else {
                requires_validation(&entry, now)
            };
            match required {
                Validation::None => return Begin::Hit(entry),
                Validation::Asynchronous
                    if flags.allow_stale
                        && mode == Mode::ReadWrite
                        && method == "GET"
                        && entry.stale_revalidate_timeout.is_none_or(|t| t >= now) =>
                {
                    if entry.stale_revalidate_timeout.is_none() && tx.writable() {
                        let mut marked = (*entry).clone();
                        marked.stale_revalidate_timeout = Some(now.saturating_add(STALE_REVALIDATE_TIMEOUT));
                        // Снятую за время чтения (POST того же URL) пометка не возвращает.
                        cache.put_if(&key, marked, |s| s.map(|s| s.rev) == rev);
                    }
                    return Begin::Stale(entry);
                }
                Validation::Asynchronous | Validation::Synchronous => {}
            }
            if mode == Mode::Read {
                return Begin::Miss;
            }
            match conditionalize(&entry, method, vary_mismatch) {
                Some(c) => tx.conditional = c,
                None => tx.mode = Mode::Write,
            }
            tx.entry = Some(entry);
            Begin::Network(tx)
        }
        Mode::None => Begin::Network(tx),
    }
}

/// [`begin`] с ожиданием очереди ключа. Тайм-аут каждого ожидания — `timeout`
/// (`DoAddToEntry`: `AddCacheLockTimeoutHandler`); по нему запрос идёт мимо
/// кэша (`mode_ = NONE`; только из кэша — `ERR_CACHE_MISS`).
pub(crate) async fn begin_wait(cache: Option<&Cache>, r: Request<'_>, timeout: Duration) -> Begin {
    let mut r = r;
    let mut inherited = None;
    loop {
        match begin_with(cache, r.clone(), inherited.take()).await {
            Begin::Wait(f) => {
                if f.wait(timeout).await {
                    r.flags.disable = true;
                } else {
                    // Вытесненный первый оставил ответ ждавшим (`DoomEntry`).
                    inherited = f.result();
                }
            }
            b => return b,
        }
    }
}

/// Сколько запись отдаётся устаревшей без проверки, мкс (`kStaleRevalidateTimeout`, http_cache_transaction.cc:88).
const STALE_REVALIDATE_TIMEOUT: i64 = 60 * MICROS;

/// `net::ValidationType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Validation {
    None,
    /// Устарела в пределах `stale-while-revalidate`.
    Asynchronous,
    Synchronous,
}

/// `HttpResponseHeaders::RequiresValidation`.
fn requires_validation(e: &Entry, now: i64) -> Validation {
    let l = lifetimes(e.status, &e.headers, e.response_time);
    if l.freshness == 0 && l.staleness == 0 {
        return Validation::Synchronous;
    }
    let age = current_age(&e.headers, e.request_time, e.response_time, now);
    if l.freshness > age {
        Validation::None
    } else if l.freshness.saturating_add(l.staleness) > age {
        Validation::Asynchronous
    } else {
        Validation::Synchronous
    }
}

/// `ConditionalizeRequest`: только записи 200; первый `ETag` (у HTTP/1.1 и
/// новее) и первый `Last-Modified`; при несовпадении `Vary` — только `ETag`.
fn conditionalize(e: &Entry, method: &str, vary_mismatch: bool) -> Option<Vec<(HeaderName, HeaderValue)>> {
    if invalidating(method) || e.status != 200 {
        return None;
    }
    let old = matches!(e.version.as_str(), "HTTP/0.9" | "HTTP/1.0");
    let etag = first(&e.headers, "etag").filter(|_| !old);
    let lm = first(&e.headers, "last-modified").filter(|_| !vary_mismatch);
    if etag.is_none() && lm.is_none() {
        return None;
    }
    let mut out = Vec::new();
    for (name, v) in [(IF_NONE_MATCH, etag), (IF_MODIFIED_SINCE, lm)] {
        if let Some(v) = v {
            // Строки записи — Latin-1, на провод идут байты ответа (`SetHeader`, http_cache_transaction.cc:3367).
            out.push((name, HeaderValue::from_bytes(&headers::header_value_bytes(v)?).ok()?));
        }
    }
    Some(out)
}

impl Cache {
    /// Ответ сети на шаг `tx` (`DoSuccessfulSendRequest`,
    /// `DoUpdateCachedResponse`, `DoOverwriteCachedResponse`).
    pub(crate) fn response(&self, tx: &mut Tx, head: Head) -> After {
        let after = self.response_inner(tx, head);
        // Не пишем — ключ свободен сразу, ждавшие идут своим запросом
        // (`DoneWithEntry`/`ProcessEntryFailure`).
        if matches!(after, After::Forward { store: true, .. }) {
            if let Some(g) = &tx.flight {
                g.flight.state.send_replace(Phase::Writing);
            }
        } else {
            tx.flight = None;
        }
        after
    }

    /// Занять ключ или получить идущую транзакцию.
    /// `replace` — режим `WRITE` (`DoomEntry`): прежняя запись реестра
    /// вытесняется, её транзакции не ждут и не мешают, следующие встают за новой.
    fn enter(&self, key: &str, replace: bool) -> Result<FlightGuard, Arc<Flight>> {
        let mut map = self.flights.lock().unwrap_or_else(|e| e.into_inner());
        if !replace && let Some(f) = map.get(key) {
            return Err(f.clone());
        }
        if let Some(old) = map.get(key) {
            old.displaced.store(true, Ordering::Release);
        }
        let flight = Arc::new(Flight {
            state: tokio::sync::watch::channel(Phase::Headers).0,
            displaced: AtomicBool::new(false),
            doomed: AtomicBool::new(false),
            result: Mutex::new(None),
        });
        map.insert(key.to_string(), flight.clone());
        Ok(FlightGuard { flights: self.flights.clone(), key: key.to_string(), flight })
    }

    fn response_inner(&self, tx: &mut Tx, head: Head) -> After {
        let status = head.status;
        let forward = After::Forward { store: false, add: None };
        if invalidating(&tx.method) && tx.mode == Mode::Write {
            if non_error(status)
                && tx.entry.is_some()
                && tx.writable()
                && let Some(k) = &tx.key
            {
                self.remove(k);
            }
            return forward;
        }
        if !tx.disable
            && tx.method == "POST"
            && non_error(status)
            && tx.writable()
            && let Some(k) = &tx.key
        {
            self.remove(k);
        }
        let Some(key) = tx.key.clone() else { return forward };
        if matches!(tx.mode, Mode::ReadWrite | Mode::Update) && status == 304 {
            let Some(entry) = tx.entry.take() else { return forward };
            let mut merged = (*entry).clone();
            merged.headers = update(&entry.headers, &head.headers);
            merged.stale_revalidate_timeout = None;
            merged.request_time = head.request_time;
            merged.response_time = head.response_time;
            merged.vary = vary_values(&merged.headers, &tx.headers);
            let writable = tx.writable();
            if has_value(&merged.headers, "cache-control", "no-store") {
                if writable {
                    self.remove(&key);
                }
            } else {
                let mut stored = merged.clone();
                stored.headers = persisted(&stored.headers);
                match &tx.flight {
                    Some(g) if !writable => g.publish(Arc::new(stored)),
                    _ if writable => self.put_if(&key, stored, |s| tx.writable() && s.map(|s| s.rev) == tx.rev),
                    _ => {}
                }
            }
            if tx.mode == Mode::Update {
                // Как `UpdateSecurityHeadersBeforeForwarding`: CORP записи — в 304.
                let corp = first(&entry.headers, "cross-origin-resource-policy").map(|v| ("Cross-Origin-Resource-Policy".to_string(), v.to_string()));
                return After::Forward { store: false, add: corp };
            }
            return After::Validated(Arc::new(merged));
        }
        if matches!(tx.mode, Mode::ReadWrite | Mode::Update) {
            tx.mode = Mode::Write;
        }
        if tx.mode != Mode::Write {
            return forward;
        }
        // HEAD, `no-store`, вызов авторизации и части (диапазоны не
        // поддержаны) не пишутся; прежняя запись при этом снимается.
        if tx.method == "HEAD"
            || has_value(&head.headers, "cache-control", "no-store")
            || matches!(status, 206 | 401 | 407)
        {
            if (tx.method != "HEAD" || tx.entry.is_some()) && tx.writable() {
                self.remove(&key);
            }
            return forward;
        }
        if status == 304 {
            return forward;
        }
        tx.head = Some(Box::new(head));
        After::Forward { store: true, add: None }
    }

    /// Наибольшее тело, которое запись принимает (`put`: не более восьмой части кэша).
    pub(crate) fn entry_limit(&self) -> u64 {
        self.max / 8
    }

    /// Тело не дочитано до конца (сброс, ошибка, слишком большое): запись не
    /// фиксируется, прежняя запись ключа снимается, ключ освобождается.
    pub(crate) fn abandon(&self, tx: Tx) {
        if tx.writable()
            && tx.head.is_some()
            && let Some(key) = &tx.key
        {
            self.remove(key);
        }
    }

    /// Запись ответа сети с телом `body` (`WriteResponseInfoToEntry`);
    /// `encoded` — длина сырого тела (до распаковки), известна после его конца.
    pub(crate) fn store(&self, tx: Tx, body: Vec<u8>, encoded: Option<u64>) {
        // Ключ освобождается после записи: `tx.flight` сбрасывается в конце.
        let writable = tx.writable();
        let (Some(key), Some(head)) = (tx.key, tx.head.map(|h| *h)) else { return };
        let vary = vary_values(&head.headers, &tx.headers);
        let entry = Entry {
            status: head.status,
            status_text: head.status_text,
            version: head.version,
            headers: persisted(&head.headers),
            request_time: head.request_time,
            response_time: head.response_time,
            vary,
            decoded: head.decoded,
            encoded_body_size: encoded,
            stale_revalidate_timeout: None,
            body,
        };
        // Вытесненная или снятая запись под ключ не попадает; ответ — ждавшим.
        match &tx.flight {
            Some(g) if !writable => g.publish(Arc::new(entry)),
            _ if writable => self.put_if(&key, entry, |_| tx.flight.as_ref().is_none_or(|g| !g.detached())),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Работа с файлом записи и наблюдатель теста: зовётся перед записью и удалением, после чтения.
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub(super) enum Disk {
        Read,
        Write,
        Remove,
    }

    pub(super) type Hook = Arc<dyn Fn(Disk, &str) + Send + Sync>;

    const WAIT: Duration = Duration::from_secs(5);

    /// Остановить первую работу `op` с ключом `key`: приёмник скажет, что она началась, отправитель держит её,
    /// пока жив.
    fn stall(c: &Cache, op: Disk, key: &'static str) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
        let (started, wait) = std::sync::mpsc::channel();
        let (go, held) = std::sync::mpsc::channel::<()>();
        let once = Mutex::new(Some((started, held)));
        *c.hook.lock().unwrap() = Some(Arc::new(move |o: Disk, k: &str| {
            if (o, k) == (op, key) {
                let first = once.lock().unwrap().take();
                if let Some((started, held)) = first {
                    let _ = started.send(());
                    let _ = held.recv();
                }
            }
        }));
        (wait, go)
    }

    fn h(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect()
    }

    const S: i64 = MICROS;
    /// Sun, 06 Nov 1994 08:49:37 GMT
    const T0: i64 = 784_111_777 * S;

    fn request(key: &str, flags: Flags) -> Request<'static> {
        Request { method: "GET", has_body: false, key: Some(key.to_string()), flags, headers: Vec::new() }
    }

    /// `stale-while-revalidate`: устаревшее отдаётся без проверки только с флагом, в своём окне и не дольше
    /// `kStaleRevalidateTimeout` после первой выдачи.
    #[test]
    fn stale_entry_is_served_within_window() {
        let stale = Flags { allow_stale: true, ..Flags::default() };
        let served = |cc: &str, age: i64, timeout: Option<i64>, flags: Flags| {
            let cache = Cache::memory(1 << 20);
            let at = now() - age * MICROS;
            let e = Entry { request_time: at, response_time: at, stale_revalidate_timeout: timeout, ..entry(&[("cache-control", cc)], None) };
            cache.put("k", e);
            let got = begin(Some(&cache), request("k", flags));
            let mark = cache.get("k").and_then(|e| e.stale_revalidate_timeout);
            (matches!(got, Begin::Hit(_)), matches!(got, Begin::Stale(_)), mark)
        };
        let cc = "max-age=10, stale-while-revalidate=100";
        assert_eq!(served(cc, 5, None, stale), (true, false, None), "свежая");
        assert_eq!(served(cc, 50, None, Flags::default()), (false, false, None), "без флага");
        assert_eq!(served(cc, 200, None, stale), (false, false, None), "за окном");
        assert_eq!(served("max-age=10", 50, None, stale), (false, false, None), "без директивы");
        assert_eq!(served(cc, 50, None, Flags { validate: true, ..stale }), (false, false, None), "проверка обязательна");
        let (hit, is_stale, mark) = served(cc, 50, None, stale);
        assert!(!hit && is_stale);
        assert!(mark.is_some_and(|t| (55 * MICROS..=60 * MICROS).contains(&(t - now()))), "{mark:?}");
        let later = now() + 30 * MICROS;
        assert_eq!(served(cc, 50, Some(later), stale), (false, true, Some(later)), "срок не продлевается");
        let past = now() - MICROS;
        assert_eq!(served(cc, 50, Some(past), stale), (false, false, Some(past)), "срок вышел");
    }

    #[tokio::test]
    async fn queue_timeout_goes_around_the_cache() {
        let cache = Cache::memory(1 << 20);
        let Begin::Network(first) = begin(Some(&cache), request("k", Flags::default())) else { panic!() };
        // Ключ занят: ожидание по тайм-ауту (`AddCacheLockTimeoutHandler`) — мимо кэша.
        let t = Duration::from_millis(40);
        let Begin::Network(second) = begin_wait(Some(&cache), request("k", Flags::default()), t).await else {
            panic!("мимо кэша — сеть")
        };
        assert_eq!(second.mode, Mode::None);
        assert!(second.flight.is_none());
        // Только из кэша — `ERR_CACHE_MISS`.
        let only = Flags { only_from_cache: true, ..Flags::default() };
        assert!(matches!(begin_wait(Some(&cache), request("k", only), t).await, Begin::Miss));
        // Первый брошен — ключ свободен, ждавший не ждёт тайм-аута.
        drop(first);
        let Begin::Network(third) = begin_wait(Some(&cache), request("k", Flags::default()), Duration::from_secs(60)).await else {
            panic!()
        };
        assert_eq!(third.mode, Mode::ReadWrite);
    }

    #[tokio::test]
    async fn waiter_wakes_when_first_drops() {
        let cache = Arc::new(Cache::memory(1 << 20));
        let Begin::Network(first) = begin(Some(&cache), request("k", Flags::default())) else { panic!() };
        let c = cache.clone();
        let w = tokio::spawn(async move {
            matches!(begin_wait(Some(&c), request("k", Flags::default()), Duration::from_secs(60)).await, Begin::Network(_))
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(!w.is_finished());
        drop(first);
        assert!(tokio::time::timeout(Duration::from_secs(5), w).await.unwrap().unwrap());
    }

    #[tokio::test]
    async fn writing_phase_has_no_timeout() {
        let cache = Arc::new(Cache::memory(1 << 20));
        let Begin::Network(mut first) = begin(Some(&cache), request("k", Flags::default())) else { panic!() };
        let head = Head {
            status: 200,
            status_text: "OK".into(),
            version: "HTTP/1.1".into(),
            headers: Vec::new(),
            decoded: false,
            request_time: 0,
            response_time: 0,
        };
        assert!(matches!(cache.response(&mut first, head), After::Forward { store: true, .. }));
        let c = cache.clone();
        let w = tokio::spawn(async move {
            // Срок 40 мс — на заголовки; тело первого дольше срока.
            begin_wait(Some(&c), request("k", Flags::default()), Duration::from_millis(40)).await
        });
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!w.is_finished());
        cache.store(first, Vec::new(), None);
        let Begin::Network(second) = tokio::time::timeout(Duration::from_secs(5), w).await.unwrap().unwrap() else {
            panic!()
        };
        // Не мимо кэша: срок не вышел.
        assert_ne!(second.mode, Mode::None);
    }

    #[test]
    fn write_mode_displaces_the_queue_head() {
        let cache = Cache::memory(1 << 20);
        let Begin::Network(first) = begin(Some(&cache), request("k", Flags::default())) else { panic!() };
        // `reload` не ждёт идущего (`DoomEntry`) и встаёт в реестр сам.
        let reload = Flags { bypass: true, ..Flags::default() };
        let Begin::Network(second) = begin(Some(&cache), request("k", reload)) else { panic!("Write не ждёт") };
        assert_eq!(second.mode, Mode::Write);
        // Следующий — за вторым.
        assert!(matches!(begin(Some(&cache), request("k", Flags::default())), Begin::Wait(_)));
        drop(second);
        assert!(matches!(begin(Some(&cache), request("k", Flags::default())), Begin::Network(_)));
        drop(first);
    }

    #[test]
    fn open_only_without_entry_releases_the_key() {
        let cache = Cache::memory(1 << 20);
        let mut r = request("k", Flags::default());
        r.method = "DELETE";
        let Begin::Network(tx) = begin(Some(&cache), r) else { panic!() };
        assert_eq!(tx.mode, Mode::None);
        assert!(matches!(begin(Some(&cache), request("k", Flags::default())), Begin::Network(_)));
    }

    #[test]
    fn invalidating_write_keeps_the_key_without_entry() {
        // PUT/DELETE/PATCH с `reload` (режим `WRITE`) создают запись и держат её
        // до ответа (`DoDoomEntry` -> `DoCreateEntry`), ключ не отпускается.
        let cache = Cache::memory(1 << 20);
        let mut r = request("k", Flags { bypass: true, ..Flags::default() });
        r.method = "DELETE";
        let Begin::Network(tx) = begin(Some(&cache), r) else { panic!() };
        assert_eq!(tx.mode, Mode::Write);
        assert!(tx.flight.is_some());
        assert!(matches!(begin(Some(&cache), request("k", Flags::default())), Begin::Wait(_)));
    }

    #[test]
    fn displaced_failure_dooms_the_active_entry() {
        // Вытесненный не дописал: `ProcessEntryFailure` снимает активную запись
        // ключа — запись `Write` перестаёт быть в реестре и не пишется.
        let cache = Cache::memory(1 << 20);
        let Begin::Network(first) = begin(Some(&cache), request("k", Flags::default())) else { panic!() };
        let reload = Flags { bypass: true, ..Flags::default() };
        let Begin::Network(mut second) = begin(Some(&cache), request("k", reload)) else { panic!() };
        drop(first);
        assert!(matches!(begin(Some(&cache), request("k", Flags::default())), Begin::Network(_)));
        let head = Head {
            status: 200,
            status_text: "OK".into(),
            version: "HTTP/1.1".into(),
            headers: Vec::new(),
            decoded: false,
            request_time: 0,
            response_time: 0,
        };
        assert!(matches!(cache.response(&mut second, head), After::Forward { store: true, .. }));
        cache.store(second, b"x".to_vec(), None);
        assert!(cache.get("k").is_none());
    }

    #[test]
    fn dates_in_http_formats() {
        for s in [
            "Sun, 06 Nov 1994 08:49:37 GMT",
            "Sunday, 06-Nov-94 08:49:37 GMT",
            "Sun Nov  6 08:49:37 1994",
            "Sun, 06 Nov 1994 08:49:37",
            "06 Nov 1994 09:49:37 +0100",
            "Sun, 06 Nov 1994 03:49:37 EST",
            "Sun, 06 Nov 1994 09:49:37 GMT+0100",
            "06 Nov 1994 10:49:37 +2",
            // Не пояс: 3 цифры и больше 4; второе число и число после названия, кроме GMT.
            "06 Nov 1994 08:49:37 +010",
            "06 Nov 1994 08:49:37 +99999999",
            "06 Nov 1994 08:49:37 -9999999999999999999",
            "06 Nov 1994 09:49:37 +0100 +0500",
            "06 Nov 1994 03:49:37 EST+0300",
        ] {
            assert_eq!(parse_date(s), Some(T0), "{s}");
        }
        assert_eq!(parse_date("Thu, 01 Jan 1970 00:00:00 GMT"), Some(0));
        assert_eq!(parse_date("Mon, 01 Jan 2035 00:00:00 GMT"), Some(2_051_222_400 * S));
        assert_eq!(parse_date("Wed, 31 Dec 1969 23:59:59 GMT"), Some(-S));
        for bad in ["", "0", "-1", "garbage", "Sun, 06 Nov 1994", "32 Nov 1994 08:49:37"] {
            if bad == "Sun, 06 Nov 1994" {
                // Дата без времени — полночь.
                assert_eq!(parse_date(bad), Some(T0 - (8 * 3600 + 49 * 60 + 37) * S));
                continue;
            }
            assert_eq!(parse_date(bad), None, "{bad}");
        }
    }

    /// Виды дат, которые принимает `PR_ParseTimeString` сверх HTTP: порядок слов, даты числами, пояса, доли.
    #[test]
    fn dates_like_pr_parse_time_string() {
        for s in [
            "08:49:37 06-Nov-1994",
            "1994-11-06T08:49:37Z",
            "1994-11-06 08:49:37",
            "94/11/06 08:49:37",
            "11/06/94 08:49:37",
            "11-6-1994 8:49:37 AM",
            "Sunday, November 6, 1994 8:49:37am",
            "6 Nov 1994 04:49:37 AST",
            "6 Nov 1994 05:19:37 NST",
            "6 Nov 1994 09:49:37 BST",
            "6 Nov 1994 09:49:37 MET",
            "6 Nov 1994 10:49:37 EET",
            "6 Nov 1994 17:49:37-JST (Sunday)",
            "6 Nov 1994 01:49:37 PDT",
            "Sun Nov 6 09:49:37 +0100 1994",
            // Сверх обычного — перенос в следующую единицу.
            "5 Nov 1994 32:49:37 GMT",
            "6 Nov 1994 08:48:97 GMT",
        ] {
            assert_eq!(parse_date(s), Some(T0), "{s}");
        }
        let day = |s: &str| parse_date(s).map(|t| t - (T0 - (8 * 3600 + 49 * 60 + 37) * S));
        assert_eq!(day("16/11/94"), Some(10 * 86_400 * S), "первое больше 12 — день");
        assert_eq!(day("31 Nov 1994"), Some(25 * 86_400 * S), "31 ноября — 1 декабря");
        assert_eq!(day("6 Nov 1994 12:30 PM"), Some(45_000 * S));
        assert_eq!(day("6 Nov 1994 12:30 am"), Some(1800 * S));
        assert_eq!(day("6 Nov 1994 00:00:01.25"), Some(1_250_000));
        assert_eq!(day("6 Nov 1994 00:00:00.12345678"), Some(123_456));
        assert_eq!(parse_date("16/16/94"), None);
        assert_eq!(parse_date("Mon, 05 mars 1970 00:00:00 GMT"), Some(63 * 86_400 * S), "март по трём буквам");
        assert_eq!(parse_date(&format!("{}6 Nov 1994", "x ".repeat(1001))), None, "больше 1000 слов");
    }

    /// Год больше 32767 — не дата (prtime.cc:1039): `Expires` с ним не делает ответ свежим.
    #[test]
    fn year_limit_of_dates() {
        assert_eq!(parse_date("Fri, 01 Jan 32767 00:00:00 GMT"), Some(971_859_427_200 * S));
        for bad in ["Sat, 01 Jan 32768 00:00:00 GMT", "Fri, 01 Jan 99999 00:00:00 GMT"] {
            assert_eq!(parse_date(bad), None, "{bad}");
            let list = h(&[("date", "Sun, 06 Nov 1994 08:49:37 GMT"), ("expires", bad)]);
            assert_eq!(lifetimes(200, &list, T0).freshness, 0, "{bad}");
        }
    }

    #[test]
    fn freshness_like_chrome() {
        let date = "Sun, 06 Nov 1994 08:49:37 GMT";
        let l = |status, list: &[(&str, &str)]| lifetimes(status, &h(list), T0);
        assert_eq!(l(200, &[("cache-control", "max-age=10")]).freshness, 10 * S);
        // `s-maxage` не применяется; первое `max-age` выигрывает.
        assert_eq!(l(200, &[("cache-control", "s-maxage=50")]).freshness, 0);
        assert_eq!(l(200, &[("cache-control", "max-age=5, max-age=7")]).freshness, 5 * S);
        assert_eq!(l(200, &[("cache-control", "MAX-AGE= 3 ")]).freshness, 3 * S);
        // Неразобранное `max-age` не мешает следующему.
        assert_eq!(l(200, &[("cache-control", "max-age=x, max-age=4")]).freshness, 4 * S);
        assert_eq!(l(200, &[("cache-control", "max-age=10, no-cache")]).freshness, 0);
        assert_eq!(l(200, &[("cache-control", "max-age=10"), ("pragma", "no-cache")]).freshness, 0);
        assert_eq!(l(200, &[("cache-control", "max-age=10, stale-while-revalidate=5")]).staleness, 5 * S);
        assert_eq!(
            l(200, &[("cache-control", "max-age=10, stale-while-revalidate=5, must-revalidate")]).staleness,
            0
        );
        assert_eq!(
            l(200, &[("date", date), ("expires", "Sun, 06 Nov 1994 09:49:37 GMT")]).freshness,
            3600 * S
        );
        assert_eq!(l(200, &[("date", date), ("expires", "0")]).freshness, 0);
        // `Expires` в прошлом — ноль без эвристики.
        assert_eq!(
            l(200, &[("date", date), ("expires", "Sun, 06 Nov 1994 07:49:37 GMT"), ("last-modified", "Sat, 01 Jan 1994 00:00:00 GMT")]).freshness,
            0
        );
        let lm = [("date", date), ("last-modified", "Sun, 06 Nov 1994 06:49:37 GMT")];
        assert_eq!(l(200, &lm).freshness, 720 * S);
        assert_eq!(l(404, &lm).freshness, 0);
        assert_eq!(l(301, &[]).freshness, i64::MAX);
        assert_eq!(l(302, &[]).freshness, 0);
    }

    #[test]
    fn age_counts_header_and_delay() {
        let list = h(&[("date", "Sun, 06 Nov 1994 08:49:37 GMT"), ("age", "100")]);
        assert_eq!(current_age(&list, T0 - 2 * S, T0, T0 + 10 * S), 112 * S);
        let list = h(&[("age", "99999999999")]);
        assert_eq!(current_age(&list, T0, T0, T0), i64::from(u32::MAX) * S);
        let list = h(&[("date", "Sun, 06 Nov 1994 08:48:37 GMT")]);
        assert_eq!(current_age(&list, T0, T0, T0), 60 * S);
    }

    #[test]
    fn update_keeps_entity_headers() {
        let old = h(&[("etag", "\"a\""), ("content-type", "text/plain"), ("cache-control", "max-age=1"), ("x-a", "1")]);
        let new = h(&[("etag", "\"b\""), ("cache-control", "max-age=9"), ("content-type", "text/html"), ("x-content-type-options", "nosniff")]);
        assert_eq!(
            update(&old, &new),
            h(&[("cache-control", "max-age=9"), ("etag", "\"a\""), ("content-type", "text/plain"), ("x-a", "1")])
        );
    }

    /// Имена — в регистре провода; записи прежнего вида — строчные.
    #[test]
    fn header_names_are_case_insensitive() {
        let old = h(&[("etag", "\"a\""), ("cache-control", "max-age=1"), ("x-a", "1"), ("X-B", "2")]);
        let new = h(&[("ETag", "\"b\""), ("Cache-Control", "max-age=9"), ("X-Content-Type-Options", "nosniff"), ("x-b", "3")]);
        assert_eq!(update(&old, &new), h(&[("Cache-Control", "max-age=9"), ("x-b", "3"), ("etag", "\"a\""), ("x-a", "1")]));
        let list = h(&[("Set-Cookie", "a=1"), ("CACHE-CONTROL", "no-cache=\"x-secret\""), ("X-Secret", "1"), ("ETag", "\"a\"")]);
        assert_eq!(persisted(&list), h(&[("CACHE-CONTROL", "no-cache=\"x-secret\""), ("ETag", "\"a\"")]));
        assert_eq!(values(&h(&[("Expires", "Sun, 06 Nov 1994"), ("X-L", "a, b")]), "expires"), ["Sun, 06 Nov 1994"]);
        assert_eq!(lifetimes(200, &h(&[("Cache-Control", "max-age=5")]), T0).freshness, 5 * S);
    }

    /// Файл записи, сделанный до имён в регистре провода, читается и обновляется ответом 304.
    #[test]
    fn entry_of_the_former_kind_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let meta = br#"{"key":"k","entry":{"status":200,"status_text":"OK","version":"HTTP/1.1","headers":[["cache-control","max-age=5"],["etag","\"a\""]],"request_time":1,"response_time":2,"vary":null,"decoded":false,"encoded_body_size":4}}"#;
        let len = u32::try_from(meta.len()).unwrap().to_le_bytes();
        let path = dir.path().join(file_name("k"));
        fs::write(&path, [MAGIC.as_slice(), &len, meta, b"body"].concat()).unwrap();
        let (key, e) = read_file(&path).unwrap();
        assert_eq!((key.as_str(), e.body.as_slice()), ("k", &b"body"[..]));
        assert_eq!((lifetimes(e.status, &e.headers, e.response_time).freshness, first(&e.headers, "etag")), (5 * S, Some("\"a\"")));
        assert_eq!(update(&e.headers, &h(&[("Cache-Control", "max-age=7")])), h(&[("Cache-Control", "max-age=7"), ("etag", "\"a\"")]));
    }

    #[test]
    fn persisted_drops_transient_and_listed() {
        let list = h(&[
            ("set-cookie", "a=1"),
            ("cache-control", "no-cache=\"X-Secret, x-other\""),
            ("x-secret", "1"),
            ("connection", "close"),
            ("etag", "\"a\""),
        ]);
        assert_eq!(persisted(&list), h(&[("cache-control", "no-cache=\"X-Secret, x-other\""), ("etag", "\"a\"")]));
    }

    #[test]
    fn values_split_outside_quotes() {
        let list = h(&[("etag", "\"a,b\", \"c\""), ("expires", "Sun, 06 Nov 1994")]);
        assert_eq!(values(&list, "etag"), vec!["\"a,b\"", "\"c\""]);
        assert_eq!(values(&list, "expires"), vec!["Sun, 06 Nov 1994"]);
    }

    #[test]
    fn extra_header_flags_first_group_wins() {
        assert_eq!(header_flags(&h(&[("if-match", "x"), ("pragma", "no-cache")])), Flags { disable: true, ..Flags::default() });
        assert_eq!(header_flags(&h(&[("cache-control", "max-age=0, NO-CACHE")])), Flags { bypass: true, ..Flags::default() });
        assert_eq!(header_flags(&h(&[("cache-control", "max-age=0")])), Flags { validate: true, ..Flags::default() });
        assert_eq!(header_flags(&h(&[("cache-control", "max-age=00")])), Flags::default());
    }

    #[test]
    fn key_splits_by_sites() {
        let o = |s: &str| Origin::from_url(&Url::parse(s));
        let p = Partition::new(KeyKind::Resource, &o("https://www.a.test"), &o("https://b.a.test:8443")).unwrap();
        let url = Url::parse("https://u:p@c.test/x?q#f");
        assert_eq!(p.key(&url), "1/0/_dk_https://a.test https://a.test https://c.test/x?q");
        let p = Partition::new(KeyKind::SubframeDocument, &o("http://127.0.0.1:1"), &o("https://c.test")).unwrap();
        assert_eq!(p.key(&url), "1/0/_dk_s_http://127.0.0.1 https://c.test https://c.test/x?q");
        let c = o("https://c.test");
        let p = Partition::new(KeyKind::MainFrame { cross_site_initiator: true }, &c, &c).unwrap();
        assert_eq!(p.key(&url), "1/0/_dk_cn_https://c.test https://c.test https://c.test/x?q");
        let p = Partition::new(KeyKind::MainFrame { cross_site_initiator: false }, &c, &c).unwrap();
        assert_eq!(p.key(&url), "1/0/_dk_https://c.test https://c.test https://c.test/x?q");
        assert!(Partition::new(KeyKind::Resource, &Origin::Opaque, &c).is_none());
    }

    fn entry(headers: &[(&str, &str)], vary: Option<Vec<String>>) -> Entry {
        Entry {
            status: 200,
            status_text: "OK".into(),
            version: "HTTP/1.1".into(),
            headers: h(headers),
            request_time: now(),
            response_time: now(),
            vary,
            decoded: false,
            encoded_body_size: None,
            stale_revalidate_timeout: None,
            body: b"body".to_vec(),
        }
    }

    #[test]
    fn store_evicts_least_recently_used() {
        let c = Cache::memory(8 * 300);
        let big = |n: u8| Entry {
            body: vec![n; 200],
            ..entry(&[], None)
        };
        for k in ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l"] {
            c.put(k, big(1));
            if k != "a" {
                // `a` читается всё время — уходит не он.
                assert!(c.get("a").is_some());
            }
        }
        assert!(c.get("a").is_some());
        assert!(c.get("b").is_none());
        assert!(c.lock().size <= 8 * 300);
        // Больше восьмой части — не пишется.
        c.put("big", Entry { body: vec![0; 400], ..entry(&[], None) });
        assert!(c.get("big").is_none());
    }

    #[test]
    fn disk_store_survives_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DIR);
        let c = Cache::disk(path.clone(), DISK_BYTES).unwrap().unwrap();
        let e = entry(&[("etag", "\"x\"")], Some(vec!["gzip".into()]));
        c.put("k1", e.clone());
        c.put("k2", e.clone());
        c.remove("k2");
        fs::write(path.join("0123456789abcdef"), b"junk").unwrap();
        // Каталог занят — второго кэша на диске нет.
        assert!(Cache::disk(path.clone(), DISK_BYTES).unwrap().is_none());
        drop(c);
        let c = Cache::disk(path.clone(), DISK_BYTES).unwrap().unwrap();
        assert_eq!(c.get("k1").as_deref(), Some(&e));
        assert!(c.get("k2").is_none());
        assert!(!path.join("0123456789abcdef").exists());
        assert!(path.join(LOCK).exists());
    }

    /// Чтение файла одной записи не держит остальные; запись, заменённая за это время, остаётся.
    #[cfg(unix)]
    #[test]
    fn slow_file_does_not_block_other_keys() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DIR);
        let c = Cache::disk(path.clone(), DISK_BYTES).unwrap().unwrap();
        let e = entry(&[("etag", "\"x\"")], None);
        c.put("a", e.clone());
        c.put("b", e.clone());
        // На месте файла «a» — канал: чтение стоит, пока открыт пишущий конец.
        let file = path.join(file_name("a"));
        fs::remove_file(&file).unwrap();
        assert!(std::process::Command::new("mkfifo").arg(&file).status().unwrap().success());
        std::thread::scope(|s| {
            let slow = s.spawn(|| c.get("a"));
            // Открытие возвращается, когда читатель уже открыл канал.
            let writer = fs::OpenOptions::new().write(true).open(&file).unwrap();
            let (tx, rx) = std::sync::mpsc::channel();
            let (c, e) = (&c, &e);
            s.spawn(move || {
                let _ = tx.send(c.get("b"));
                c.put("a", e.clone());
            });
            let got = rx.recv_timeout(std::time::Duration::from_secs(5)).expect("чтение «a» держит замок кэша");
            assert_eq!(got.as_deref(), Some(e));
            drop(writer);
            assert!(slow.join().unwrap().is_none());
        });
        assert_eq!(c.get("a").as_deref(), Some(&e));
    }

    /// Запись, удаление и вытеснение одного файла не держат остальные ключи.
    #[test]
    fn slow_write_and_delete_do_not_block_other_keys() {
        type Work = fn(&Cache, Entry);
        let e = entry(&[("etag", "\"x\"")], None);
        let max = 8 * e.size("k0");
        let works: [(Disk, Work); 3] = [
            (Disk::Write, |c, e| c.put("k0", e)),
            (Disk::Remove, |c, _| c.remove("k0")),
            // Девятая запись вытесняет самую старую.
            (Disk::Remove, |c, e| c.put("k8", e)),
        ];
        for (op, work) in works {
            let dir = tempfile::tempdir().unwrap();
            let c = Cache::disk(dir.path().join(DIR), max).unwrap().unwrap();
            for k in ["k0", "k1", "k2", "k3", "k4", "k5", "k6"] {
                c.put(k, e.clone());
            }
            c.put("k7", e.clone());
            std::thread::scope(|s| {
                let (started, go) = stall(&c, op, "k0");
                let (c, e) = (&c, &e);
                let slow = s.spawn(move || work(c, e.clone()));
                started.recv_timeout(WAIT).unwrap();
                let (tx, rx) = std::sync::mpsc::channel();
                s.spawn(move || {
                    let got = c.get("k7");
                    c.remove("k6");
                    c.put("k5", e.clone());
                    let _ = tx.send(got);
                });
                let got = rx.recv_timeout(WAIT).expect("работа с «k0» держит замок кэша");
                assert_eq!(got.as_deref(), Some(e));
                drop(go);
                slow.join().unwrap();
            });
            assert_eq!(c.get("k0").is_some(), op == Disk::Write, "{op:?}");
            assert!(c.get("k6").is_none() && c.get("k5").is_some(), "{op:?}");
            assert!(c.files.0.lock().unwrap().is_empty());
            // Учёт совпадает с файлами каталога.
            let left = c.lock().slots.len();
            assert_eq!(c.lock().size, left as u64 * e.size("k0"), "{op:?}");
            assert_eq!(fs::read_dir(dir.path().join(DIR)).unwrap().count(), left + 1, "{op:?}");
        }
    }

    /// Порядок работ с одним ключом: удаление и вторая запись, пришедшие во время записи, — после неё.
    #[test]
    fn work_on_one_key_keeps_its_order() {
        let old = entry(&[("etag", "\"old\"")], None);
        let new = entry(&[("etag", "\"new\"")], None);
        for last in [None, Some(&new)] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join(DIR);
            let c = Cache::disk(path.clone(), DISK_BYTES).unwrap().unwrap();
            std::thread::scope(|s| {
                let (started, go) = stall(&c, Disk::Write, "a");
                s.spawn(|| c.put("a", old.clone()));
                started.recv_timeout(WAIT).unwrap();
                s.spawn(|| match last {
                    None => c.remove("a"),
                    Some(e) => c.put("a", e.clone()),
                });
                // Второй работе — время дойти до очереди; итог от него не зависит.
                std::thread::sleep(Duration::from_millis(20));
                drop(go);
            });
            assert_eq!(c.get("a").as_deref(), last);
            assert_eq!(path.join(file_name("a")).exists(), last.is_some());
        }
    }

    /// Битый файл записи снимается вместе с ней; запись, отменённая до своей очереди, ничего не меняет.
    #[test]
    fn broken_file_is_dropped_and_dead_write_is_not_made() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DIR);
        let disk = Cache::disk(path.clone(), DISK_BYTES).unwrap().unwrap();
        let e = entry(&[("etag", "\"x\"")], None);
        disk.put("a", e.clone());
        fs::write(path.join(file_name("a")), b"junk").unwrap();
        assert!(disk.get("a").is_none());
        assert!(disk.lock().slots.is_empty() && disk.lock().size == 0);
        assert!(!path.join(file_name("a")).exists());
        for c in [disk, Cache::memory(MEMORY_BYTES)] {
            c.put("a", e.clone());
            c.put_if("a", entry(&[], None), |_| false);
            c.put_if("a", Entry { body: vec![0; 26 << 20], ..entry(&[], None) }, |_| false);
            assert_eq!(c.get("a").as_deref(), Some(&e));
        }
    }

    /// Чтение файла не занимает поток сети: другие задачи того же рантайма идут.
    #[cfg(unix)]
    #[tokio::test]
    async fn slow_read_does_not_stop_the_runtime() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DIR);
        let c = Cache::disk(path.clone(), DISK_BYTES).unwrap().unwrap();
        c.put("k", entry(&[("cache-control", "max-age=60")], None));
        let file = path.join(file_name("k"));
        fs::remove_file(&file).unwrap();
        assert!(std::process::Command::new("mkfifo").arg(&file).status().unwrap().success());
        let (tx, rx) = std::sync::mpsc::channel();
        let feeder = std::thread::spawn(move || {
            // Чтение началось и стоит, пока открыт пишущий конец.
            let writer = fs::OpenOptions::new().write(true).open(&file).unwrap();
            let moved = rx.recv_timeout(WAIT).is_ok();
            drop(writer);
            moved
        });
        let (got, ()) = tokio::join!(begin_wait(Some(&c), request("k", Flags::default()), WAIT), async {
            let _ = tx.send(());
        });
        assert!(matches!(got, Begin::Network(_)), "битый файл — запрос в сеть");
        assert!(feeder.join().unwrap(), "чтение файла держало рантайм");
    }

    fn head(status: u16) -> Head {
        Head {
            status,
            status_text: String::new(),
            version: "HTTP/1.1".into(),
            headers: h(&[("cache-control", "max-age=10")]),
            decoded: false,
            request_time: now(),
            response_time: now(),
        }
    }

    /// Запись, снятую после чтения (POST того же URL), не возвращают ни пометка `stale-while-revalidate`,
    /// ни обновление по 304.
    #[tokio::test]
    async fn removed_entry_is_not_written_back() {
        let dir = tempfile::tempdir().unwrap();
        let c = Arc::new(Cache::disk(dir.path().join(DIR), DISK_BYTES).unwrap().unwrap());
        let at = now() - 50 * MICROS;
        let e = entry(&[("cache-control", "max-age=10, stale-while-revalidate=100"), ("etag", "\"x\"")], None);
        let e = Entry { request_time: at, response_time: at, ..e };
        c.put("k", e.clone());
        let weak = Arc::downgrade(&c);
        *c.hook.lock().unwrap() = Some(Arc::new(move |op: Disk, k: &str| {
            if op == Disk::Read
                && let Some(c) = weak.upgrade()
            {
                c.remove(k);
            }
        }));
        let stale = Flags { allow_stale: true, ..Flags::default() };
        assert!(matches!(begin_wait(Some(&c), request("k", stale), WAIT).await, Begin::Stale(_)));
        *c.hook.lock().unwrap() = None;
        assert!(c.get("k").is_none(), "пометка вернула снятую запись");

        for c in [c, Arc::new(Cache::memory(MEMORY_BYTES))] {
            c.put("k", e.clone());
            let Begin::Network(mut tx) = begin_wait(Some(&c), request("k", Flags::default()), WAIT).await else { panic!() };
            c.remove("k");
            assert!(matches!(c.response(&mut tx, head(304)), After::Validated(_)));
            assert!(c.get("k").is_none(), "304 вернул снятую запись");
        }
    }

    /// Длина сырого тела переживает перезапуск; запись без поля (создана до его появления) —
    /// `None`, не 0.
    #[test]
    fn encoded_body_size_on_disk_and_old_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DIR);
        let c = Cache::disk(path.clone(), DISK_BYTES).unwrap().unwrap();
        c.put("new", Entry { encoded_body_size: Some(31), ..entry(&[], None) });
        c.put("zero", Entry { encoded_body_size: Some(0), ..entry(&[], None) });
        // Старый файл: тот же формат, но в метаданных нет поля.
        let mut value = serde_json::to_value(Stored { key: "old".into(), entry: entry(&[], None) }).unwrap();
        assert!(value["entry"].as_object_mut().unwrap().remove("encoded_body_size").is_some());
        let meta = serde_json::to_vec(&value).unwrap();
        let mut bytes = MAGIC.to_vec();
        bytes.extend_from_slice(&(meta.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&meta);
        bytes.extend_from_slice(b"body");
        fs::write(path.join(file_name("old")), bytes).unwrap();
        drop(c);
        let c = Cache::disk(path, DISK_BYTES).unwrap().unwrap();
        assert_eq!(c.get("new").unwrap().encoded_body_size, Some(31));
        assert_eq!(c.get("zero").unwrap().encoded_body_size, Some(0));
        let old = c.get("old").unwrap();
        assert_eq!((old.encoded_body_size, old.body.as_slice()), (None, b"body".as_slice()));
    }

    /// Размер записей при открытии каталога — по длине файла, тело не читается.
    #[test]
    fn reopen_counts_body_by_file_length() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DIR);
        let c = Cache::disk(path.clone(), DISK_BYTES).unwrap().unwrap();
        let mut e = entry(&[("etag", "\"x\"")], None);
        e.body = vec![7; 5000];
        c.put("k1", e.clone());
        drop(c);
        let c = Cache::disk(path.clone(), DISK_BYTES).unwrap().unwrap();
        assert_eq!(c.lock().size, e.size("k1"));
        let (k, meta, len) = read_meta(&path.join(file_name("k1"))).unwrap();
        assert_eq!((k.as_str(), meta.body.len(), len), ("k1", 0, 5000));
        assert_eq!(c.get("k1").as_deref(), Some(&e));
    }

    #[test]
    fn vary_matches_request_values() {
        let e = entry(&[("vary", "Accept-Encoding, x-a")], vary_values(&h(&[("vary", "Accept-Encoding, x-a")]), &h(&[("accept-encoding", "gzip")])));
        assert_eq!(e.vary, Some(vec!["gzip".to_string(), String::new()]));
        assert!(e.vary_matches(&h(&[("accept-encoding", "gzip"), ("x-b", "1")])));
        assert!(!e.vary_matches(&h(&[("accept-encoding", "br")])));
        assert!(!e.vary_matches(&h(&[("accept-encoding", "gzip"), ("x-a", "1")])));
        let star = entry(&[("vary", "*")], Some(Vec::new()));
        assert!(!star.vary_matches(&[]));
    }
}
