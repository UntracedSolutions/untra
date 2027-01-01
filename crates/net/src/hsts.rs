//! HSTS Chrome 157 (ADR 136): предзагруженный список и динамическое хранилище
//! `Strict-Transport-Security`, апгрейд `http:` до сети внутренним редиректом.
//!
//! Перенос логики Chromium 157.0.8103.78 (BSD-3, © The Chromium Authors,
//! `third_party/chromium-data/LICENSE`): `net/http/transport_security_state.cc`
//! (`GetSSLUpgradeDecision`, `GetDynamicSTSState`, `DecodeHSTSPreload`,
//! `AddHSTSHeader`), `net/http/http_security_headers.cc` (`ParseHSTSHeader`),
//! `net/http/http_util.cc` (`NameValuePairsIterator`, `StrictUnquote`),
//! `net/base/url_util.cc` (`IsCanonicalizedHostCompliant`),
//! `net/url_request/url_request_http_job.cc` (`Create`,
//! `ProcessStrictTransportSecurityHeader`), `net/url_request/redirect_util.cc`
//! (`SynthesizeRedirectHeaders`), `url_request_redirect_job.cc` (тайминги),
//! `net/http/transport_security_persister.cc` (когда пишется файл, что
//! пропускается при чтении).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use http::{HeaderMap, HeaderName, HeaderValue};
use serde::{Deserialize, Serialize};
use untra_url::Url;

use crate::{NetError, ResourceTiming, Transfer, transfer::ticks_of};

/// `kMaxHSTSAgeSecs` (`http_security_headers.h`): год.
const MAX_AGE_SECS: u32 = 86400 * 365;

/// `kMaxCommitInterval` (`transport_security_persister.cc`): файл пишется через
/// столько после первого несохранённого изменения и при завершении.
const COMMIT_INTERVAL: Duration = Duration::from_secs(10 * 60);

pub(crate) const FILE: &str = "transport_security.json";

/// Сжатый список из `build_hsts.rs` (формат там же).
static PRELOAD_BR: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/hsts_preload.br"));

const FLAG_BOTH: u8 = b'\n';
const FLAG_FORCE_ONLY: u8 = 1;
const FLAG_INCLUDE_ONLY: u8 = 2;
const FLAG_NONE: u8 = 3;

/// Распакованный список: имена с обратным порядком меток подряд, по
/// возрастанию байтов.
struct Preload {
    names: Vec<u8>,
    /// Конец каждого имени в `names`.
    ends: Vec<u32>,
    /// `(include_subdomains, force_https)` каждого имени.
    flags: Vec<(bool, bool)>,
}

impl Preload {
    fn decode(br: &[u8]) -> Preload {
        // Данные вшиты сборкой и от среды не зависят: ошибка здесь — дефект
        // `build_hsts.rs`, а пустой список молча отправил бы запросы открытым HTTP.
        let mut raw = Vec::new();
        brotli_decompressor::BrotliDecompress(&mut &br[..], &mut raw).expect("вшитый список HSTS: поток brotli из build_hsts.rs повреждён");
        let mut p = Preload { names: Vec::with_capacity(raw.len()), ends: Vec::new(), flags: Vec::new() };
        // Начало предыдущего имени в `names`.
        let mut prev = 0usize;
        let mut i = 0;
        while i < raw.len() {
            let common = usize::from(raw[i]);
            let len = raw[i + 1..]
                .iter()
                .position(|&b| b < 0x20)
                .expect("вшитый список HSTS: запись build_hsts.rs без байта флагов");
            let flag = raw[i + 1 + len];
            let start = p.names.len();
            assert!(common <= start - prev, "вшитый список HSTS: общий префикс длиннее предыдущего имени");
            p.names.extend_from_within(prev..prev + common);
            p.names.extend_from_slice(&raw[i + 1..i + 1 + len]);
            prev = start;
            p.ends.push(p.names.len() as u32);
            p.flags.push(match flag {
                FLAG_BOTH => (true, true),
                FLAG_FORCE_ONLY => (false, true),
                FLAG_INCLUDE_ONLY => (true, false),
                FLAG_NONE => (false, false),
                f => panic!("вшитый список HSTS: неизвестный байт флагов {f}"),
            });
            i += len + 2;
        }
        p
    }

    fn name(&self, i: usize) -> &[u8] {
        let start = if i == 0 { 0 } else { self.ends[i - 1] as usize };
        &self.names[start..self.ends[i] as usize]
    }

    fn get(&self, name: &[u8]) -> Option<(bool, bool)> {
        let mut lo = 0;
        let mut hi = self.ends.len();
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            match self.name(mid).cmp(name) {
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
                std::cmp::Ordering::Equal => return Some(self.flags[mid]),
            }
        }
        None
    }

    /// `GetStaticSTSState`: решает самая длинная запись на границе метки;
    /// родитель действует только с `include_subdomains` (`HSTSPreloadDecoder`).
    /// Сборка считается своевременной (`IsBuildTimely`, ADR 136).
    fn upgrades(&self, host: &str) -> bool {
        let key: Vec<&str> = host.rsplit('.').collect();
        let key = key.join(".");
        let mut suffix = key.as_str();
        let mut exact = true;
        loop {
            if let Some((include_subdomains, force_https)) = self.get(suffix.as_bytes()) {
                return force_https && (exact || include_subdomains);
            }
            match suffix.rsplit_once('.') {
                Some((rest, _)) => suffix = rest,
                None => return false,
            }
            exact = false;
        }
    }
}

fn preload() -> &'static Preload {
    static P: OnceLock<Preload> = OnceLock::new();
    P.get_or_init(|| Preload::decode(PRELOAD_BR))
}

/// `IsCanonicalizedHostCompliant` (`url_util.cc`) над хостом в нижнем регистре.
fn compliant(host: &str) -> bool {
    let b = host.as_bytes();
    if b.is_empty() || b.len() > 254 || (b.len() == 254 && b[253] != b'.') {
        return false;
    }
    let alnum = |c: u8| c.is_ascii_alphanumeric();
    let (mut in_component, mut started_alnum, mut label) = (false, false, 0usize);
    for &c in b {
        label += 1;
        if !in_component {
            started_alnum = alnum(c);
            if !started_alnum && c != b'-' && c != b'_' {
                return false;
            }
            in_component = true;
        } else if c == b'.' {
            in_component = false;
            if label > 64 || label == 1 {
                return false;
            }
            label = 0;
        } else if !alnum(c) && c != b'-' && c != b'_' {
            return false;
        }
    }
    label <= 63 && started_alnum
}

/// Ключ хоста (`CanonicalizeHost`): нижний регистр без хвостовой точки;
/// `None` — не DNS-имя (IP в скобках, пустые метки, недопустимые знаки).
fn canonical(host: &str) -> Option<String> {
    let lower = host.to_ascii_lowercase();
    if !compliant(&lower) {
        return None;
    }
    Some(lower.strip_suffix('.').map(str::to_string).unwrap_or(lower))
}

/// `IsLocalHostname`: `localhost`, `*.localhost` (с одной хвостовой точкой).
fn is_localhost(host: &str) -> bool {
    let h = host.to_ascii_lowercase();
    let h = h.strip_suffix('.').unwrap_or(&h);
    h == "localhost" || h.ends_with(".localhost")
}

fn is_ip(host: &str) -> bool {
    crate::subresource::host_ip(host).is_some()
}

/// `ParseHSTSHeader`: `(max-age, includeSubDomains)`; `None` — заголовок отвергнут.
pub(crate) fn parse(value: &[u8]) -> Option<(u32, bool)> {
    let mut max_age = None;
    let mut include_subdomains = false;
    for pair in values(value) {
        let (name, value, quoted) = name_value(pair)?;
        if name.eq_ignore_ascii_case(b"max-age") {
            if max_age.is_some() {
                return None;
            }
            max_age = Some(max_age_value(&value)?);
        } else if name.eq_ignore_ascii_case(b"includeSubDomains") {
            if include_subdomains || !value.is_empty() || quoted {
                return None;
            }
            include_subdomains = true;
        } else if !is_token(name) || (!value.is_empty() && !quoted && !is_token(&value)) {
            return None;
        }
    }
    Some((max_age?, include_subdomains))
}

/// `MaxAgeToLimitedInt` с `ParseUint32(NON_NEGATIVE)`: только цифры,
/// переполнение и превышение — предел.
fn max_age_value(s: &[u8]) -> Option<u32> {
    if s.is_empty() || !s.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let mut n: u64 = 0;
    for &c in s {
        n = n * 10 + u64::from(c - b'0');
        if n > u64::from(MAX_AGE_SECS) {
            return Some(MAX_AGE_SECS);
        }
    }
    Some(n as u32)
}

/// `HttpUtil::IsToken` (RFC 7230 3.2.6).
fn is_token(s: &[u8]) -> bool {
    !s.is_empty() && s.iter().all(|&c| c > 0x20 && c < 0x7F && !b"()<>@,;:\\\"/[]?={}".contains(&c))
}

fn trim_lws(mut s: &[u8]) -> &[u8] {
    while let [b' ' | b'\t', rest @ ..] = s {
        s = rest;
    }
    while let [rest @ .., b' ' | b'\t'] = s {
        s = rest;
    }
    s
}

/// `ValuesIterator(';')` со `StringTokenizer`: `;` внутри кавычек (с `\` —
/// экранированием) не делит; пустые после обрезки пропускаются.
fn values(s: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut parts = Vec::new();
    let (mut start, mut in_quote, mut escape) = (0, false, false);
    for (i, &c) in s.iter().enumerate() {
        if in_quote {
            if escape {
                escape = false;
            } else if c == b'\\' {
                escape = true;
            } else if c == b'"' {
                in_quote = false;
            }
        } else if c == b';' {
            parts.push(&s[start..i]);
            start = i + 1;
        } else {
            in_quote = c == b'"';
        }
    }
    parts.push(&s[start..]);
    parts.into_iter().map(trim_lws).filter(|p| !p.is_empty())
}

/// `ParseNameValuePair` (значения необязательны, `STRICT_QUOTES`):
/// имя, раскавыченное значение, было ли оно в кавычках.
fn name_value(pair: &[u8]) -> Option<(&[u8], Vec<u8>, bool)> {
    let Some(eq) = pair.iter().position(|&c| c == b'=') else {
        return Some((trim_lws(pair), Vec::new(), false));
    };
    if eq == 0 {
        return None;
    }
    let name = trim_lws(&pair[..eq]);
    if name.contains(&b'"') {
        return None;
    }
    let value = trim_lws(&pair[eq + 1..]);
    if value.is_empty() {
        return None;
    }
    if value[0] != b'"' {
        return Some((name, value.to_vec(), false));
    }
    Some((name, strict_unquote(value)?, true))
}

/// `HttpUtil::StrictUnquote`.
fn strict_unquote(s: &[u8]) -> Option<Vec<u8>> {
    if s.len() < 2 || s[0] != b'"' || s[s.len() - 1] != b'"' {
        return None;
    }
    let mut out = Vec::with_capacity(s.len());
    let mut escape = false;
    for &c in &s[1..s.len() - 1] {
        if c == b'\\' && !escape {
            escape = true;
            continue;
        }
        if c == b'"' && !escape {
            return None;
        }
        escape = false;
        out.push(c);
    }
    (!escape).then_some(out)
}

/// Запись динамического хранилища (`STSState`).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
struct Entry {
    /// Конец действия, секунды Unix.
    expiry: f64,
    include_subdomains: bool,
}

fn now_secs() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// Состояние HSTS сессии: хосты из `Strict-Transport-Security` поверх
/// предзагруженного списка. На диске — `<session_dir>/transport_security.json`
/// (при постоянных cookies). Пишется, когда пишет Chrome
/// (`TransportSecurityPersister`): любое изменение помечает состояние, запись —
/// через [`COMMIT_INTERVAL`] после первого из них и в [`Store::flush`].
pub(crate) struct Store {
    state: Mutex<State>,
    path: Option<PathBuf>,
    /// Запись в файл: снимок берётся под этим замком, поэтому более старый
    /// снимок не ложится поверх нового.
    io: Mutex<()>,
}

#[derive(Default)]
struct State {
    hosts: HashMap<String, Entry>,
    /// Номер последнего изменения и номер изменения, дошедшего до диска.
    changed: u64,
    saved: u64,
    /// Отложенная запись; завершённая (в том числе вместе со своим runtime) — не ждёт.
    timer: Option<tokio::task::AbortHandle>,
    /// Последняя ошибка файла: чтения при создании или записи.
    error: Option<String>,
}

impl Store {
    pub(crate) fn memory() -> Arc<Store> {
        Arc::new(Store { state: Mutex::default(), path: None, io: Mutex::default() })
    }

    /// Хранилище в файле `path`: читается сразу. Как у Chrome (`LoadState`,
    /// `Deserialize`), нечитаемый файл — пустое состояние, негодная запись
    /// пропускается, истёкшая отбрасывается; что не прочитано — в [`Store::error`].
    pub(crate) fn file(path: PathBuf) -> Arc<Store> {
        let mut state = State::default();
        match load(&path) {
            Ok((hosts, 0)) => state.hosts = hosts,
            Ok((hosts, bad)) => {
                state.hosts = hosts;
                state.error = Some(format!("{}: пропущено негодных записей: {bad}", path.display()));
            }
            Err(e) => state.error = Some(format!("{}: {e}", path.display())),
        }
        Arc::new(Store { state: Mutex::new(state), path: Some(path), io: Mutex::default() })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Последняя ошибка файла; успешная запись её снимает.
    pub(crate) fn error(&self) -> Option<String> {
        self.lock().error.clone()
    }

    /// `StateIsDirty` → `ImportantFileWriter::ScheduleWrite`: ждущая запись
    /// возьмёт и это изменение. Без runtime tokio — только [`Store::flush`].
    fn dirty(self: &Arc<Self>, state: &mut State) {
        if self.path.is_none() {
            return;
        }
        state.changed += 1;
        if state.timer.as_ref().is_some_and(|t| !t.is_finished()) {
            return;
        }
        let Ok(rt) = tokio::runtime::Handle::try_current() else { return };
        let store = Arc::downgrade(self);
        let task = rt.spawn(async move {
            tokio::time::sleep(COMMIT_INTERVAL).await;
            let Some(store) = store.upgrade() else { return };
            // Изменение во время записи заводит новый отсчёт.
            store.lock().timer = None;
            // Ошибка остаётся в `error`, изменение — несохранённым.
            let _ = tokio::task::spawn_blocking(move || store.flush()).await;
        });
        state.timer = Some(task.abort_handle());
    }

    /// Записать несохранённые изменения сейчас. После ошибки они остаются
    /// несохранёнными: повтор — по следующему изменению или вызову.
    pub(crate) fn flush(&self) -> Result<(), NetError> {
        let Some(path) = &self.path else { return Ok(()) };
        let _io = self.io.lock().unwrap_or_else(PoisonError::into_inner);
        let (hosts, changed) = {
            let state = self.lock();
            if state.changed == state.saved {
                return Ok(());
            }
            (state.hosts.clone(), state.changed)
        };
        let result = write(path, &hosts);
        let mut state = self.lock();
        match &result {
            Ok(()) => {
                state.saved = changed;
                state.error = None;
            }
            Err(e) => state.error = Some(format!("{}: {e}", path.display())),
        }
        result.map_err(|e| NetError::Cookies(format!("{}: {e}", path.display())))
    }

    /// `GetDynamicSTSState`: самая длинная подходящая запись (точная или
    /// родитель с `includeSubDomains`); истёкшие по пути удаляются.
    fn dynamic(self: &Arc<Self>, host: &str) -> Option<Entry> {
        let mut state = self.lock();
        let now = now_secs();
        let mut suffix = host;
        let mut exact = true;
        loop {
            if let Some(&e) = state.hosts.get(suffix) {
                if now > e.expiry {
                    state.hosts.remove(suffix);
                    self.dirty(&mut state);
                } else if exact || e.include_subdomains {
                    return Some(e);
                }
            }
            suffix = suffix.split_once('.')?.1;
            exact = false;
        }
    }

    /// `GetSSLUpgradeDecision`: сначала динамическое состояние (`localhost`
    /// — без апгрейда, `kIgnoreHSTSForLocalhost`), затем список.
    fn covers(self: &Arc<Self>, host: &str) -> bool {
        match self.dynamic(host) {
            Some(_) => !is_localhost(host),
            None => preload().upgrades(host),
        }
    }

    /// Хост под HSTS: ошибку его сертификата обойти нельзя.
    pub(crate) fn enforced(self: &Arc<Self>, url: &Url) -> bool {
        canonical(url.host()).is_some_and(|h| self.covers(&h))
    }

    /// `URLRequestHttpJob::Create`: для `http:` хоста под HSTS — внутренний
    /// редирект 307 на `https:` вместо кэша и сети. `origin` — заголовок
    /// `Origin` запроса. `kHstsTopLevelNavigationsOnly` выключен: все запросы.
    pub(crate) fn upgrade(self: &Arc<Self>, url: &Url, origin: Option<&HeaderValue>) -> Option<Internal> {
        let start = (Instant::now(), now_secs());
        if !url.protocol_is("http") {
            return None;
        }
        let host = canonical(url.host())?;
        if !self.covers(&host) {
            return None;
        }
        // `UpgradeSchemeToCryptographic`: только схема; порт по умолчанию
        // снимает канонизация.
        let mut to = url.clone();
        if !to.set_protocol("https") {
            return None;
        }
        Some(redirect(&to, origin, start))
    }

    /// `ProcessStrictTransportSecurityHeader`: первый `Strict-Transport-Security`
    /// ответа по `https:` (сертификат проверен — иначе ответа нет), не IP и не
    /// `localhost`. `max-age=0` снимает запись. Вызывается на каждый ответ, о
    /// котором узнаёт `URLRequestHttpJob::NotifyHeadersComplete`: и на 401 перед
    /// повтором с учётными данными, и на ответ предварительного запроса CORS.
    pub(crate) fn note(self: &Arc<Self>, url: &Url, headers: &HeaderMap) {
        if !url.protocol_is("https") || is_ip(url.host()) || is_localhost(url.host()) {
            return;
        }
        let Some(value) = headers.get("strict-transport-security") else { return };
        let (Some((max_age, include_subdomains)), Some(host)) = (parse(value.as_bytes()), canonical(url.host())) else {
            return;
        };
        let mut state = self.lock();
        if max_age == 0 {
            state.hosts.remove(&host);
        } else {
            state.hosts.insert(host, Entry { expiry: now_secs() + f64::from(max_age), include_subdomains });
        }
        self.dirty(&mut state);
    }
}

/// Живые записи файла и число негодных; нет файла — пусто.
fn load(path: &Path) -> Result<(HashMap<String, Entry>, usize), String> {
    let data = match std::fs::read(path) {
        Ok(d) => d,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((HashMap::new(), 0)),
        Err(e) => return Err(e.to_string()),
    };
    let raw: HashMap<String, serde_json::Value> = serde_json::from_slice(&data).map_err(|e| e.to_string())?;
    let total = raw.len();
    let mut hosts: HashMap<String, Entry> =
        raw.into_iter().filter_map(|(h, v)| Some((h, serde_json::from_value(v).ok()?))).collect();
    let bad = total - hosts.len();
    let now = now_secs();
    hosts.retain(|_, e| now <= e.expiry);
    Ok((hosts, bad))
}

/// Атомарная запись (`ImportantFileWriter`: временный файл, сброс на диск,
/// rename), права 0600.
fn write(path: &Path, hosts: &HashMap<String, Entry>) -> std::io::Result<()> {
    use std::io::Write;
    let sorted: std::collections::BTreeMap<&String, &Entry> = hosts.iter().collect();
    let json = serde_json::to_string_pretty(&sorted)?;
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tmp.as_file().set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    tmp.write_all(json.as_bytes())?;
    tmp.as_file().sync_data()?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

/// Синтезированный ответ внутреннего редиректа.
pub(crate) struct Internal {
    pub(crate) status: u16,
    pub(crate) status_text: String,
    pub(crate) version: String,
    pub(crate) headers: HeaderMap,
    /// Строки в порядке и регистре `SynthesizeRedirectHeaders` (redirect_util.cc:112-130).
    pub(crate) lines: Vec<(String, String)>,
    pub(crate) transfer: Transfer,
}

/// `URLRequestRedirectJob` с `SynthesizeRedirectHeaders(307, "HSTS")`.
/// Тайминг: без соединения (`-1`), отправка и заголовки — момент синтеза.
fn redirect(to: &Url, origin: Option<&HeaderValue>, (start, wall): (Instant, f64)) -> Internal {
    let mut lines = vec![
        ("Location".to_string(), to.to_string()),
        ("Cross-Origin-Resource-Policy".to_string(), "Cross-Origin".to_string()),
        ("Non-Authoritative-Reason".to_string(), "HSTS".to_string()),
    ];
    if let Some(o) = origin {
        lines.push(("Access-Control-Allow-Origin".to_string(), o.as_bytes().iter().map(|&b| char::from(b)).collect()));
        lines.push(("Access-Control-Allow-Credentials".to_string(), "true".to_string()));
    }
    let mut headers = HeaderMap::with_capacity(lines.len());
    for (n, v) in &lines {
        if let (Ok(n), Ok(v)) = (HeaderName::from_bytes(n.as_bytes()), HeaderValue::from_str(v)) {
            headers.append(n, v);
        }
    }
    let at = Instant::now().saturating_duration_since(start).as_secs_f64() * 1000.0;
    let timing = ResourceTiming {
        request_time: ticks_of(start),
        wall_time: wall,
        proxy_start: -1.0,
        proxy_end: -1.0,
        dns_start: -1.0,
        dns_end: -1.0,
        connect_start: -1.0,
        ssl_start: -1.0,
        ssl_end: -1.0,
        connect_end: -1.0,
        send_start: at,
        send_end: at,
        receive_headers_start: at,
        receive_headers_end: at,
        receive_body_end: -1.0,
    };
    Internal {
        status: 307,
        status_text: "Internal Redirect".to_string(),
        version: "HTTP/1.1".to_string(),
        headers,
        lines,
        transfer: Transfer {
            timing: Some(timing),
            received_bytes: Some(0),
            sent_bytes: Some(0),
            encoded_body_size: Some(0),
            ..Transfer::default()
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_header() {
        // http_security_headers_unittest.cc: ValidSTSHeaders, BogusHeaders.
        assert_eq!(parse(b"max-age=243"), Some((243, false)));
        assert_eq!(parse(b"  Max-agE    = 567"), Some((567, false)));
        assert_eq!(parse(b"  mAx-aGe    = 890      "), Some((890, false)));
        assert_eq!(parse(b"max-age=123;incLudesUbdOmains"), Some((123, true)));
        assert_eq!(parse(b"incLudesUbdOmains; max-age=123"), Some((123, true)));
        assert_eq!(parse(b"   incLudesUbdOmains; max-age=123"), Some((123, true)));
        assert_eq!(parse(b"   incLudesUbdOmains; max-age=123; pumpkin=kitten"), Some((123, true)));
        assert_eq!(parse(b"   pumpkin=894; incLudesUbdOmains; max-age=123  "), Some((123, true)));
        assert_eq!(parse(b"   pumpkin; incLudesUbdOmains; max-age=123  "), Some((123, true)));
        assert_eq!(parse(b"   pumpkin; incLudesUbdOmains; max-age=\"123\"  "), Some((123, true)));
        assert_eq!(parse(b"animal=\"squirrel; distinguished\"; incLudesUbdOmains; max-age=123"), Some((123, true)));
        assert_eq!(parse(b"max-age=394082;  incLudesUbdOmains"), Some((394082, true)));
        assert_eq!(parse(b"max-age=39408299  ;incLudesUbdOmains"), Some((MAX_AGE_SECS, true)));
        assert_eq!(parse(b"max-age=394082038  ; incLudesUbdOmains"), Some((MAX_AGE_SECS, true)));
        assert_eq!(parse(b"max-age=394082038  ; incLudesUbdOmains;"), Some((MAX_AGE_SECS, true)));
        assert_eq!(parse(b";; max-age=394082038  ; incLudesUbdOmains; ;"), Some((MAX_AGE_SECS, true)));
        assert_eq!(parse(b";; max-age=394082038  ;"), Some((MAX_AGE_SECS, false)));
        assert_eq!(parse(b";;    ; ; max-age=394082038;;; includeSubdomains     ;;  ;"), Some((MAX_AGE_SECS, true)));
        assert_eq!(parse(b"incLudesUbdOmains   ; max-age=394082038 ;;"), Some((MAX_AGE_SECS, true)));
        assert_eq!(parse(b"  max-age=0  ;  incLudesUbdOmains   "), Some((0, true)));
        assert_eq!(parse(b"max-age=3488923;"), Some((3488923, false)));
        assert_eq!(parse(b"max-age=999999999999999999999999999999999999999999999  ;  incLudesUbdOmains   "), Some((MAX_AGE_SECS, true)));
        for bad in [
            &b""[..],
            b"    ",
            b"abc",
            b"  abc",
            b"  abc   ",
            b"max-age",
            b"  max-age",
            b"  max-age  ",
            b"max-age=",
            b"   max-age=",
            b"   max-age  =",
            b"   max-age=   ",
            b"   max-age  =     ",
            b"   max-age  =     xy",
            b"   max-age  =     3488a923",
            b"max-age=3488a923  ",
            b"max-ag=3488923",
            b"max-aged=3488923",
            b"max-age==3488923",
            b"amax-age=3488923",
            b"max-age=-3488923",
            b"max-age=+3488923",
            b"max-age=13####",
            b"max-age=9223372036854775807#####",
            b"max-age=18446744073709551615####",
            b"max-age=999999999999999999999999$.&#!",
            b"max-age=3488923     e",
            b"max-age=3488923     includesubdomain",
            b"max-age=3488923includesubdomains",
            b"max-age=3488923=includesubdomains",
            b"max-age=3488923 includesubdomainx",
            b"max-age=3488923 includesubdomain=",
            b"max-age=3488923 includesubdomain=true",
            b"max-age=3488923 includesubdomainsx",
            b"max-age=3488923 includesubdomains x",
            b"max-age=34889.23 includesubdomains",
            b"max-age=34889 includesubdomains",
            b";;;; ;;;",
            b";;;; includeSubDomains;;;",
            b"   includeSubDomains;  ",
            b";",
            b"max-age; ;",
            // Далее — по коду `ParseHSTSHeader` и `NameValuePairsIterator`.
            b"max-age=123; includeSubDomains=\"true\"",
            b"max-age=123; includeSubDomains; includeSubDomains",
            b"max-age=123; max-age=456",
            b"max-age=\"123",
            b"max-age=\"123\"\"",
            b"max-age=123; \"pumpkin\"=kitten",
            b"max-age=123; pumpkin=\"kitten",
            b"max-age=123; pumpkin=kit\"ten\"",
            b"max-age=123; [pumpkin]=kitten",
            b"max-age=123; pumpkin=[kitten]",
        ] {
            assert_eq!(parse(bad), None, "{}", String::from_utf8_lossy(bad));
        }
    }

    #[test]
    fn preload_lookup() {
        let p = preload();
        assert!(p.ends.len() > 90_000);
        // `include_subdomains`: имя и поддомены.
        assert!(p.upgrades("accounts.google.com"));
        assert!(p.upgrades("a.b.accounts.google.com"));
        // Без `include_subdomains`: только само имя.
        assert_eq!(p.get(b"com.gmail"), Some((false, true)));
        assert!(p.upgrades("gmail.com"));
        assert!(!p.upgrades("x.gmail.com"));
        // Не граница метки.
        assert!(!p.upgrades("xaccounts.google.com"));
        assert!(!p.upgrades("example.com"));
        assert!(!p.upgrades("com"));
    }

    #[test]
    fn host_canonicalization() {
        assert_eq!(canonical("Accounts.Google.COM.").as_deref(), Some("accounts.google.com"));
        assert_eq!(canonical("a..com"), None);
        assert_eq!(canonical("a.com.."), None);
        assert_eq!(canonical("[::1]"), None);
        assert_eq!(canonical("-a.-b"), None);
        assert!(is_localhost("localhost") && is_localhost("a.LOCALHOST.") && !is_localhost("localhost.com"));
    }

    #[test]
    fn upgrade_keeps_port_and_drops_default() {
        let s = Store::memory();
        let i = s.upgrade(&Url::parse("http://accounts.google.com/a?b#c"), None).unwrap();
        assert_eq!(i.lines[0].1, "https://accounts.google.com/a?b#c");
        let i = s.upgrade(&Url::parse("http://accounts.google.com:80/"), None).unwrap();
        assert_eq!(i.lines[0].1, "https://accounts.google.com/");
        let i = s.upgrade(&Url::parse("http://accounts.google.com:8080/"), None).unwrap();
        assert_eq!(i.lines[0].1, "https://accounts.google.com:8080/");
        assert!(s.upgrade(&Url::parse("https://accounts.google.com/"), None).is_none());
        assert!(s.upgrade(&Url::parse("http://example.com/"), None).is_none());
    }

    #[test]
    fn synthesized_headers() {
        let s = Store::memory();
        let origin = HeaderValue::from_static("https://a.example");
        let i = s.upgrade(&Url::parse("http://accounts.google.com/"), Some(&origin)).unwrap();
        let names: Vec<&str> = i.lines.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(
            names,
            [
                "Location",
                "Cross-Origin-Resource-Policy",
                "Non-Authoritative-Reason",
                "Access-Control-Allow-Origin",
                "Access-Control-Allow-Credentials"
            ]
        );
        assert_eq!((i.status, i.status_text.as_str()), (307, "Internal Redirect"));
        let t = i.transfer.timing.unwrap();
        assert_eq!((t.dns_start, t.connect_start, t.ssl_start), (-1.0, -1.0, -1.0));
        assert!(t.send_start >= 0.0 && t.send_start == t.receive_headers_end);
    }

    #[test]
    fn dynamic_store() {
        let s = Store::memory();
        let mut h = HeaderMap::new();
        h.insert("strict-transport-security", HeaderValue::from_static("max-age=100; includeSubDomains"));
        let url = Url::parse("http://b.a.test/");
        assert!(s.upgrade(&url, None).is_none());
        // Только `https:`, не IP и не `localhost`.
        s.note(&Url::parse("http://a.test/"), &h);
        s.note(&Url::parse("https://127.0.0.1/"), &h);
        s.note(&Url::parse("https://x.localhost/"), &h);
        assert!(s.lock().hosts.is_empty());
        s.note(&Url::parse("https://a.test/"), &h);
        assert!(s.upgrade(&url, None).is_some());
        // Точная запись без поддоменов у потомка не закрывает родителя.
        h.insert("strict-transport-security", HeaderValue::from_static("max-age=100"));
        s.note(&Url::parse("https://b.a.test/"), &h);
        assert!(s.upgrade(&Url::parse("http://c.b.a.test/"), None).is_some());
        // `max-age=0` снимает запись.
        h.insert("strict-transport-security", HeaderValue::from_static("max-age=0"));
        s.note(&Url::parse("https://a.test/"), &h);
        assert!(s.upgrade(&Url::parse("http://c.b.a.test/"), None).is_none());
        assert!(s.upgrade(&url, None).is_some());
        // Истёкшая запись удаляется при поиске.
        s.lock().hosts.insert("old.test".into(), Entry { expiry: now_secs() - 1.0, include_subdomains: false });
        assert!(s.upgrade(&Url::parse("http://old.test/"), None).is_none());
        assert!(!s.lock().hosts.contains_key("old.test"));
    }

    /// Дочерняя запись без `includeSubDomains`: действует на само имя, а для
    /// потомков решает родитель; без родителя потомков не касается.
    #[test]
    fn child_without_subdomains() {
        let s = Store::memory();
        let up = |host: &str| s.upgrade(&Url::parse(&format!("http://{host}/")), None).is_some();
        s.note(&Url::parse("https://b.a.test/"), &sts("max-age=100"));
        assert!(up("b.a.test") && !up("c.b.a.test") && !up("a.test"));
        s.note(&Url::parse("https://a.test/"), &sts("max-age=100; includeSubDomains"));
        assert!(up("c.b.a.test") && up("a.test"));
        s.note(&Url::parse("https://a.test/"), &sts("max-age=100"));
        assert!(up("b.a.test") && !up("c.b.a.test") && !up("x.a.test"));
    }

    fn sts(v: &'static str) -> HeaderMap {
        HeaderMap::from_iter([(HeaderName::from_static("strict-transport-security"), HeaderValue::from_static(v))])
    }

    fn on_disk(path: &Path) -> HashMap<String, Entry> {
        load(path).unwrap().0
    }

    #[test]
    fn persisted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let s = Store::file(path.clone());
        s.note(&Url::parse("https://a.test/"), &sts("max-age=1000"));
        s.flush().unwrap();
        assert_eq!(s.error(), None);
        let s = Store::file(path);
        assert!(s.upgrade(&Url::parse("http://a.test/"), None).is_some());
        assert!(s.upgrade(&Url::parse("http://b.a.test/"), None).is_none());
    }

    /// Короткий `max-age`, продлённый ответом, на диске истекает тогда же, когда в памяти.
    #[test]
    fn short_max_age_is_extended_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let s = Store::file(path.clone());
        let url = Url::parse("https://a.test/");
        s.note(&url, &sts("max-age=100"));
        s.flush().unwrap();
        let first = on_disk(&path)["a.test"];
        s.note(&url, &sts("max-age=200"));
        s.flush().unwrap();
        let disk = on_disk(&path)["a.test"];
        assert!(disk.expiry > first.expiry + 90.0);
        // Разбор JSON может ошибиться в последнем бите f64.
        assert!((disk.expiry - s.lock().hosts["a.test"].expiry).abs() < 0.001);
    }

    /// Запись — через `COMMIT_INTERVAL` после первого изменения, со всеми
    /// изменениями к этому моменту; следующее изменение заводит новый отсчёт.
    #[tokio::test(start_paused = true)]
    async fn written_on_schedule() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let s = Store::file(path.clone());
        let unsaved = |s: &Store| {
            let state = s.lock();
            state.changed != state.saved
        };
        let written = async |s: &Arc<Store>| {
            while unsaved(s) {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        };
        s.note(&Url::parse("https://a.test/"), &sts("max-age=100"));
        tokio::time::sleep(COMMIT_INTERVAL / 2).await;
        s.note(&Url::parse("https://b.test/"), &sts("max-age=100"));
        assert!(!path.exists());
        let start = tokio::time::Instant::now();
        written(&s).await;
        assert!(start.elapsed() < COMMIT_INTERVAL, "{:?}", start.elapsed());
        assert_eq!(on_disk(&path).len(), 2);
        s.note(&Url::parse("https://a.test/"), &sts("max-age=0"));
        assert_eq!(on_disk(&path).len(), 2);
        written(&s).await;
        assert_eq!(on_disk(&path).len(), 1);
    }

    /// Параллельные изменения и записи: в файле остаётся последнее состояние.
    #[test]
    fn concurrent_writes_keep_last_state() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        let s = Store::file(path.clone());
        std::thread::scope(|t| {
            for n in 0..4 {
                let s = &s;
                t.spawn(move || {
                    for i in 0..10 {
                        s.note(&Url::parse(&format!("https://h{n}-{i}.test/")), &sts("max-age=1000"));
                        s.flush().unwrap();
                        // Своё изменение к возврату на диске, чьим бы снимком оно ни легло.
                        assert!(on_disk(&s.path.clone().unwrap()).contains_key(&format!("h{n}-{i}.test")));
                    }
                });
            }
        });
        let disk = on_disk(&path);
        assert_eq!(disk.len(), 40);
        assert!(s.lock().hosts.keys().all(|h| disk.contains_key(h)));
    }

    #[test]
    fn failed_write_is_retried() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("s");
        let path = sub.join(FILE);
        // Каталога нет: запись не удаётся, состояние в памяти действует.
        let s = Store::file(path.clone());
        s.note(&Url::parse("https://a.test/"), &sts("max-age=1000"));
        assert!(matches!(s.flush(), Err(NetError::Cookies(m)) if m.contains(FILE)));
        assert!(s.error().is_some_and(|e| e.contains(FILE)));
        assert!(s.upgrade(&Url::parse("http://a.test/"), None).is_some());
        std::fs::create_dir(&sub).unwrap();
        s.note(&Url::parse("https://b.test/"), &sts("max-age=1000"));
        s.flush().unwrap();
        assert_eq!(s.error(), None);
        assert_eq!(on_disk(&path).len(), 2);
    }

    /// `TransportSecurityPersister::Deserialize`: битый файл — пусто, негодная
    /// запись не мешает остальным; следующая запись файл заменяет.
    #[test]
    fn damaged_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(FILE);
        std::fs::write(&path, b"{\"a.test\": {\"exp\xff").unwrap();
        let s = Store::file(path.clone());
        assert!(s.lock().hosts.is_empty());
        assert!(s.error().is_some_and(|e| e.contains(FILE)));
        s.note(&Url::parse("https://a.test/"), &sts("max-age=1000"));
        s.flush().unwrap();
        assert_eq!((on_disk(&path).len(), s.error()), (1, None));

        let live = now_secs() + 1000.0;
        let json = format!(r#"{{"a.test": 1, "b.test": {{"expiry": {live}, "include_subdomains": true}}, "c.test": {{"expiry": 1.0, "include_subdomains": true}}}}"#);
        std::fs::write(&path, json).unwrap();
        let s = Store::file(path);
        assert_eq!(s.lock().hosts.keys().collect::<Vec<_>>(), ["b.test"]);
        assert!(s.error().is_some());
    }

    #[test]
    #[should_panic(expected = "вшитый список HSTS")]
    fn damaged_preload_is_loud() {
        Preload::decode(&PRELOAD_BR[..PRELOAD_BR.len() / 2]);
    }
}
