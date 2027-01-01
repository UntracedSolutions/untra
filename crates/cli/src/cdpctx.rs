//! Cookies (`Network.*Cookies`, `Storage.*Cookies`), разбор `setUserAgentOverride` (ADR 161) и подтверждение значений
//! профиля для остальных `Emulation.set*Override` (`untra cdp`): язык, пояс и место берутся только из профиля.

use std::sync::Arc;

use serde_json::{Value, json};
use untra_cdp::CdpError;
use untra_net::cookies::{
    CookieDetails, CookieInfo, CookieJar, CookiePartitionKey, CookiePriority, CookieSource, CookieSourceScheme, MAX_COOKIE_ATTRIBUTE_VALUE_SIZE, MAX_COOKIE_NAME_PLUS_VALUE_SIZE,
    PORT_UNSPECIFIED, default_cookie_path,
};
use untra_profile::Profile;
use untra_profile::agent::AgentOverride;
use untra_profile::derive::{self, UaData};
use untra_url::Url;

/// `Network.Cookie` по сведениям хранилища: область (`host_only` → домен без точки), источник, приоритет и
/// неуказанный SameSite — как их помнит хранилище.
pub fn cookie_json(d: &CookieDetails) -> Value {
    let c = &d.info;
    let mut v = json!({
        "name": c.name, "value": c.value, "domain": d.domain(), "path": c.path,
        "expires": c.expires.map_or(-1.0, |e| (e as f64 * 1e6 + f64::from(d.expires_fraction_us)) / 1e6),
        "size": c.name.len() + c.value.len(),
        "httpOnly": c.http_only, "secure": c.secure, "session": c.expires.is_none(),
        "priority": d.priority.as_str(),
        "sourceScheme": d.source.scheme.as_str(),
        "sourcePort": d.source.port,
    });
    if !d.same_site_unspecified && !c.same_site.is_empty() {
        v["sameSite"] = json!(c.same_site);
    }
    match &d.partition_key {
        Some(key) if key.is_serializable() => {
            v["partitionKey"] = json!({"topLevelSite": key.top_level_site, "hasCrossSiteAncestor": key.has_cross_site_ancestor});
        }
        Some(key) => v["partitionKeyOpaque"] = json!(key.is_opaque()),
        None => {}
    }
    v
}

/// Порядок ответа `Network.getCookies`, полный, до раздела: у Chrome он не определён (`absl::flat_hash_map`).
fn sorted(mut v: Vec<CookieDetails>) -> Vec<CookieDetails> {
    v.sort_by_cached_key(|d| {
        let partition = d.partition_key.as_ref().map(|key| (key.top_level_site.clone(), key.has_cross_site_ancestor));
        (d.info.domain.clone(), d.info.path.clone(), d.info.name.clone(), !d.host_only, partition)
    });
    v
}

/// Все cookies хранилища в его порядке (`Storage.getCookies`, `Network.getAllCookies`; `CookieMonster::GetAllCookies`).
pub fn all(jar: &CookieJar) -> Vec<Value> {
    jar.get_all_cookie_details().iter().map(cookie_json).collect()
}

/// Cookies, которые уйдут в запросе на один из `urls` (`Network.getCookies`): неразделённые и раздела, в котором такой
/// запрос сделала бы страница `page` (`CookieRetrieverNetworkService::Retrieve`, network_handler.cc:275).
pub fn for_urls(jar: &CookieJar, urls: &[String], page: Option<&str>) -> Vec<CookieDetails> {
    let top = page.and_then(|p| CookiePartitionKey::top_level(&Url::parse(p)));
    let mut out: Vec<CookieDetails> = Vec::new();
    for u in urls {
        let url = Url::parse(u);
        // `SiteForCookies::IsSchemefullyFirstParty` сравнивает сайт `ws` как `http`, `wss` — как `https`.
        let site = match url.protocol() {
            "http" | "https" => CookiePartitionKey::top_level(&url),
            "ws" | "wss" => CookiePartitionKey::top_level(&Url::parse(&url.as_str().replacen("ws", "http", 1))),
            _ => continue,
        };
        let key = top.as_ref().map(|top| CookiePartitionKey::new(top.top_level_site.as_str(), Some(top) != site.as_ref()));
        for d in jar.cookies_for_url(&url, key.as_ref()) {
            let same = |o: &CookieDetails| {
                (&o.info.name, o.domain(), &o.info.path, o.info.secure, &o.partition_key)
                    == (&d.info.name, d.domain(), &d.info.path, d.info.secure, &d.partition_key)
            };
            if !out.iter().any(same) {
                out.push(d);
            }
        }
    }
    sorted(out)
}

fn string<'a>(p: &'a Value, k: &str) -> Result<Option<&'a str>, CdpError> {
    match p.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        Some(_) => Err(CdpError::invalid_params(format!("Failed to deserialize params.{k} - BINDINGS: string value expected"))),
    }
}

fn boolean(p: &Value, k: &str) -> Result<Option<bool>, CdpError> {
    match p.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(CdpError::invalid_params(format!("Failed to deserialize params.{k} - BINDINGS: boolean value expected"))),
    }
}

/// Поля `Network.CookieParam` с умолчаниями `NetworkHandler::SetCookies` (network_handler.cc:2411-2503).
struct CookieParam<'a> {
    name: &'a str,
    value: &'a str,
    url: &'a str,
    domain: &'a str,
    path: &'a str,
    secure: bool,
    http_only: bool,
    same_site: &'a str,
    expires: f64,
    priority: &'a str,
    source_scheme: Option<&'a str>,
    source_port: Option<i32>,
    /// `topLevelSite` и `hasCrossSiteAncestor`.
    partition_key: Option<(&'a str, bool)>,
}

/// Чтение `CookieParam`.
fn read_param(p: &Value) -> Result<CookieParam<'_>, CdpError> {
    let bad = |k: &str, t: &str| CdpError::invalid_params(format!("Failed to deserialize params.{k} - BINDINGS: {t} value expected"));
    let req = |k: &str| string(p, k)?.ok_or_else(|| bad(k, "string"));
    let opt = |k: &str| Ok::<_, CdpError>(string(p, k)?.unwrap_or_default());
    let param = CookieParam {
        name: req("name")?,
        value: req("value")?,
        url: opt("url")?,
        domain: opt("domain")?,
        path: opt("path")?,
        secure: boolean(p, "secure")?.unwrap_or(false),
        http_only: boolean(p, "httpOnly")?.unwrap_or(false),
        same_site: opt("sameSite")?,
        expires: match p.get("expires") {
            None | Some(Value::Null) => -1.0,
            Some(v) => v.as_f64().ok_or_else(|| bad("expires", "double"))?,
        },
        priority: opt("priority")?,
        source_scheme: string(p, "sourceScheme")?,
        source_port: match p.get("sourcePort") {
            None | Some(Value::Null) => None,
            Some(v) => Some(v.as_i64().and_then(|n| i32::try_from(n).ok()).ok_or_else(|| bad("sourcePort", "int32"))?),
        },
        partition_key: read_partition_key(p)?,
    };
    Ok(param)
}

/// `partitionKey` (`Network.CookiePartitionKey`): `topLevelSite` и `hasCrossSiteAncestor`.
fn read_partition_key(p: &Value) -> Result<Option<(&str, bool)>, CdpError> {
    let Some(key) = p.get("partitionKey").filter(|k| !k.is_null()) else { return Ok(None) };
    let missing = |k: &str| CdpError::invalid_params(format!("Failed to deserialize params.partitionKey.{k} - BINDINGS: mandatory field missing"));
    let site = string(key, "topLevelSite")?.ok_or_else(|| missing("topLevelSite"))?;
    Ok(Some((site, boolean(key, "hasCrossSiteAncestor")?.ok_or_else(|| missing("hasCrossSiteAncestor"))?)))
}

/// `MakeCookieFromProtocolValues` (network_handler.cc:448-593); `Err` — текст ошибки Chrome.
fn make_cookie(p: &CookieParam) -> Result<CookieDetails, &'static str> {
    if p.url.is_empty() && p.domain.is_empty() {
        return Err("At least one of the url or domain needs to be specified");
    }
    let source_url = (!p.url.is_empty()).then(|| Url::parse(p.url));
    let mut secure = p.secure;
    let mut domain = p.domain;
    if let Some(u) = &source_url {
        if !matches!(u.protocol(), "http" | "https") {
            return Err("URL must have scheme http or https");
        }
        secure |= u.protocol_is("https");
        if domain.is_empty() {
            domain = u.host();
        }
    }
    // Ведущая точка — атрибут Domain; без неё значение — лишь хост URL, cookie только для хоста.
    let (url_host, domain_attr) = match domain.strip_prefix('.') {
        Some(host) => (host, domain),
        None => (domain, ""),
    };
    let url = Url::parse(&format!("{}://{url_host}", if secure { "https" } else { "http" }));
    // `CookiePartitionKey::FromUntrustedInput`: сайт берётся из любого URL, непрозрачный негоден; пустой — раздела нет.
    let partition_key = match p.partition_key {
        Some((site, cross)) if !site.is_empty() => {
            let key = CookiePartitionKey::top_level(&Url::parse(site)).ok_or("Deserializing cookie partition key failed")?;
            Some(CookiePartitionKey::new(key.top_level_site, cross))
        }
        _ => None,
    };
    // `IsCookiePartitionedValid`.
    if partition_key.is_some() && !secure {
        return Err("Sanitizing cookie failed");
    }
    let mut cookie = sanitized_cookie(p, &url, domain_attr, secure).ok_or("Sanitizing cookie failed")?;
    cookie.partition_key = partition_key;
    if let Some(s) = p.source_scheme {
        let scheme = match s {
            "Unset" => CookieSourceScheme::Unset,
            "NonSecure" => CookieSourceScheme::NonSecure,
            "Secure" => CookieSourceScheme::Secure,
            _ => return Err("Invalid cookie source scheme"),
        };
        if secure && scheme == CookieSourceScheme::NonSecure {
            return Err("Secure attribute cannot be set for a cookie with an insecure source scheme");
        }
        cookie.source.scheme = scheme;
    }
    if let Some(port) = p.source_port {
        if port != PORT_UNSPECIFIED && !(1..=65535).contains(&port) {
            return Err("Invalid source port");
        }
        if source_url.is_some_and(|u| u.has_port() && i32::from(u.port()) != port) {
            return Err("Source port does not match the url's specified port");
        }
        cookie.source.port = port;
    }
    Ok(cookie)
}

/// `ParsedCookie::ParseValueString(s) == s`: нет `\0`, `\r`, `\n`, `;` и пробелов по краям.
fn is_value_string(s: &str) -> bool {
    !s.contains(['\0', '\r', '\n', ';']) && s.trim_matches([' ', '\t']).len() == s.len()
}

/// Срок жизни cookie не больше 400 дней (`CanonicalCookie::ValidateAndAdjustExpiryDate`, canonical_cookie.cc:266).
const MAX_LIFETIME_US: i64 = 400 * 24 * 60 * 60 * 1_000_000;

/// `CanonicalCookie::CreateSanitizedCookie` (canonical_cookie.cc:540) для `url` из схемы и хоста.
fn sanitized_cookie(p: &CookieParam, url: &Url, domain_attr: &str, secure: bool) -> Option<CookieDetails> {
    let has_control = |s: &str| s.bytes().any(|b| b < 0x20 || b == 0x7f);
    if !is_value_string(p.name) || p.name.contains('=') || !is_value_string(p.value) || !is_value_string(p.path) || has_control(p.name) || has_control(p.value) {
        return None;
    }
    if p.name.is_empty() && (p.value.is_empty() || p.value.contains('=')) || p.name.len() + p.value.len() > MAX_COOKIE_NAME_PLUS_VALUE_SIZE {
        return None;
    }
    if !is_value_string(domain_attr) || has_control(domain_attr) || domain_attr.len() > MAX_COOKIE_ATTRIBUTE_VALUE_SIZE || !url.is_valid() {
        return None;
    }
    let host_only = cookie_scope(url.host(), domain_attr)?;
    // `CanonPathWithString`: указанный путь обязан начинаться с `/`.
    let raw_path = if p.path.is_empty() { default_cookie_path(url.path()) } else { p.path.to_string() };
    if !raw_path.starts_with('/') {
        return None;
    }
    let path = canonical_path(&raw_path);
    if !p.path.is_empty() && path.len() > MAX_COOKIE_ATTRIBUTE_VALUE_SIZE {
        return None;
    }
    // `IsCookiePrefixValid`; у безымянной cookie на префикс проверяется значение (`HasHiddenPrefixName`).
    let host_prefix = secure && domain_attr.is_empty() && raw_path == "/";
    let prefix_ok = match prefix(if p.name.is_empty() { p.value.trim_start_matches([' ', '\t']) } else { p.name }) {
        None => true,
        Some(_) if p.name.is_empty() => false,
        Some("__secure-") => secure,
        Some("__http-") => secure && p.http_only,
        Some("__host-http-") => host_prefix && p.http_only,
        Some(_) => host_prefix,
    };
    if !prefix_ok {
        return None;
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_micros() as i64;
    // `Time::FromSecondsSinceUnixEpoch`: микросекунды, остаток отбрасывается.
    let expires = (p.expires >= 0.0).then(|| ((p.expires * 1e6) as i64).min(now + MAX_LIFETIME_US));
    let info = CookieInfo {
        name: p.name.to_string(),
        value: p.value.to_string(),
        domain: url.host().to_string(),
        path,
        secure,
        http_only: p.http_only,
        // Неизвестное значение — `CookieSameSite::UNSPECIFIED`.
        same_site: if matches!(p.same_site, "Strict" | "Lax" | "None") { p.same_site.to_string() } else { String::new() },
        // 0 — начало эпохи: cookie уже истекла (хранилище удалит прежнюю); отрицательный — сессионная.
        expires: expires.map(|us| us / 1_000_000),
    };
    let mut cookie = CookieDetails::new(info, host_only);
    cookie.expires_fraction_us = expires.map_or(0, |us| (us % 1_000_000) as u32);
    cookie.source = CookieSource::from_url(url, secure);
    cookie.priority = match p.priority {
        "High" => CookiePriority::High,
        "Low" => CookiePriority::Low,
        _ => CookiePriority::Medium,
    };
    Some(cookie)
}

/// `GetCookieDomainWithString` (cookie_util.cc), когда хост URL получен из самого `domain_attr` (пустого или с ведущей
/// точкой): только для хоста (`true`) или доменная; `None` — отказ.
fn cookie_scope(host: &str, domain_attr: &str) -> Option<bool> {
    if host.is_empty() || host.starts_with('.') || host.ends_with("..") {
        return None;
    }
    let Some(attr) = domain_attr.strip_prefix('.') else { return Some(true) };
    if host.starts_with('[') || host.parse::<std::net::Ipv4Addr>().is_ok() {
        return host.eq_ignore_ascii_case(attr).then_some(true);
    }
    if attr.contains(['%', '/', '\\', '?', '#', '@', ':']) {
        return None;
    }
    match untra_net::registrable_domain(host) {
        Some(_) => Some(false),
        // Публичный суффикс и имя без точки: cookie только для хоста.
        None => (host == attr.to_ascii_lowercase()).then_some(true),
    }
}

/// `url::CanonicalizePath` пути cookie: `?` и `#` в нём — обычные знаки.
fn canonical_path(path: &str) -> String {
    let escaped = path.replace('?', "%3F").replace('#', "%23").replace('\t', "%09");
    Url::parse(&format!("http://h{escaped}")).path().to_string()
}

/// Префикс имени cookie (`kPrefixes`, cookie_util.cc), без учёта регистра.
fn prefix(name: &str) -> Option<&'static str> {
    ["__secure-", "__host-http-", "__http-", "__host-"].into_iter().find(|p| name.get(..p.len()).is_some_and(|h| h.eq_ignore_ascii_case(p)))
}

/// `Network.setCookies` / `Storage.setCookies`: все или ни одна (проверка до записи); причина отказа не называется
/// (network_handler.cc:2504-2509, 2546-2557). Отказ самого хранилища (`SameSite=None` без `Secure`) не ошибка.
pub fn set_all(jar: &CookieJar, cookies: &Value) -> Result<(), CdpError> {
    let list = cookies.as_array().ok_or_else(|| CdpError::invalid_params("Failed to deserialize params.cookies - BINDINGS: array value expected"))?;
    let params = list.iter().map(read_param).collect::<Result<Vec<_>, _>>()?;
    let parsed = params.iter().map(make_cookie).collect::<Result<Vec<_>, _>>().map_err(|_| CdpError::new(-32602, "Invalid cookie fields"))?;
    jar.import_cookie_details(parsed);
    Ok(())
}

/// `Network.setCookie` (network_handler.cc:2411-2462): неверные поля — ошибка с причиной; `success: false` — cookie не
/// приняло хранилище (`SameSite=None` без `Secure`, cookie_base.cc `IsSetPermittedInContext`).
pub fn set_one(jar: &CookieJar, p: &Value) -> Result<bool, CdpError> {
    let cookie = make_cookie(&read_param(p)?).map_err(|m| CdpError::new(-32602, m))?;
    let permitted = cookie.info.secure || cookie.info.same_site != "None";
    jar.import_cookie_details([cookie]);
    Ok(permitted)
}

/// `Network.deleteCookies {name, url?, domain?, path?, partitionKey?}` (`NetworkHandler::DeleteCookies`,
/// network_handler.cc:2561-2604, и `FilterCookies`, :339-392): имя, домен вместе с точкой и непустой путь сравниваются
/// точно; без домена он — хост `url`. Без `partitionKey` удаляются только неразделённые.
pub fn delete(jar: &CookieJar, p: &Value) -> Result<(), CdpError> {
    let name = string(p, "name")?.ok_or_else(|| CdpError::invalid_params("Failed to deserialize params.name - BINDINGS: string value expected"))?;
    let (url, domain, path) = (string(p, "url")?, string(p, "domain")?, string(p, "path")?.unwrap_or_default());
    let partition = read_partition_key(p)?;
    if url.is_none() && domain.is_none() {
        return Err(CdpError::new(-32602, "At least one of the url and domain needs to be specified"));
    }
    let domain = match domain.filter(|d| !d.is_empty()) {
        Some(d) => d.to_string(),
        None => {
            let url = Url::parse(url.unwrap_or_default());
            if !matches!(url.protocol(), "http" | "https") {
                return Err(CdpError::new(-32602, "An http or https url URL must be specified"));
            }
            url.host().to_string()
        }
    };
    let in_partition = |d: &CookieDetails| match (&d.partition_key, partition) {
        (None, None) => true,
        (Some(key), Some((site, cross))) => key.is_serializable() && key.top_level_site == site && key.has_cross_site_ancestor == cross,
        _ => false,
    };
    for d in jar.get_all_cookie_details() {
        if d.info.name == name && d.domain() == domain && (path.is_empty() || d.info.path == path) && in_partition(&d) {
            jar.delete_cookie(&d);
        }
    }
    Ok(())
}

fn differs(what: &str) -> CdpError {
    CdpError::server(format!("{what} differs from the profile: overriding what the page sees outside the profile is not supported"))
}

/// `Emulation.setUserAgentOverride` / `Network.setUserAgentOverride` (ADR 161): команда целиком, `None` — снятие. Чего нет в
/// `userAgentMetadata` — из профиля. Порядок проверок и тексты — Chrome 157.
pub fn user_agent_override(profile: &Profile, p: &Value) -> Result<Option<Arc<AgentOverride>>, CdpError> {
    let ua = string(p, "userAgent")?.ok_or_else(|| CdpError::invalid_params("Failed to deserialize params.userAgent - BINDINGS: mandatory field missing"))?;
    let language = string(p, "acceptLanguage")?.unwrap_or_default();
    let platform = string(p, "platform")?.unwrap_or_default();
    let metadata = p.get("userAgentMetadata").filter(|v| !v.is_null()).map(|m| metadata(profile, m)).transpose()?;
    // Chrome отказывает только NUL, CR и LF; прочие управляющие наша сеть в заголовок не пишет — отказ честнее.
    for (k, v) in [("userAgent", ua), ("acceptLanguage", language)] {
        if v.chars().any(|c| c.is_ascii_control() && c != '\t') {
            return Err(refused(format!("Invalid characters found in {k}")));
        }
    }
    if let Some(m) = &metadata {
        if ua.is_empty() {
            return Err(refused("Empty userAgent invalid with userAgentMetadata provided"));
        }
        printable(m)?;
    }
    let a = AgentOverride { user_agent: ua.into(), accept_language: language.into(), platform: platform.into(), metadata };
    Ok((!a.is_empty()).then(|| Arc::new(a)))
}

/// Отказ обработчика Chrome: `Response::InvalidParams` — текст в `message`, без `data`.
fn refused(text: impl Into<String>) -> CdpError {
    CdpError::new(-32602, text)
}

/// `Emulation.UserAgentMetadata`, дополненные профилем.
fn metadata(profile: &Profile, m: &Value) -> Result<UaData, CdpError> {
    const MISSING: &str = "mandatory field missing";
    let own = derive::ua_data(profile).unwrap_or_default();
    let bad = |k: &str, t: &str| CdpError::invalid_params(format!("Failed to deserialize params.userAgentMetadata.{k} - BINDINGS: {t}"));
    let opt_str = |k: &str| match m.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(bad(k, "string value expected")),
    };
    let req_str = |k: &str| opt_str(k)?.ok_or_else(|| bad(k, MISSING));
    let opt_bool = |k: &str| match m.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(bad(k, "boolean value expected")),
    };
    let list = |k: &str| match m.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(a)) => Ok(Some(a)),
        Some(_) => Err(bad(k, "array expected")),
    };
    let pairs = |k: &str| {
        let pair = |b: &Value| match (b.get("brand").and_then(Value::as_str), b.get("version").and_then(Value::as_str)) {
            (Some(x), Some(v)) => Ok((x.to_string(), v.to_string())),
            _ => Err(bad(k, "string value expected")),
        };
        list(k)?.map(|a| a.iter().map(pair).collect::<Result<Vec<_>, _>>()).transpose()
    };
    let factor = |f: &Value| f.as_str().map(str::to_string).ok_or_else(|| bad("formFactors", "string value expected"));
    let form_factors = list("formFactors")?.map(|a| a.iter().map(factor).collect::<Result<Vec<_>, _>>()).transpose()?;
    Ok(UaData {
        brands: pairs("brands")?.unwrap_or(own.brands),
        full_version_list: pairs("fullVersionList")?.unwrap_or(own.full_version_list),
        full_version: opt_str("fullVersion")?.unwrap_or(own.full_version),
        platform: req_str("platform")?,
        platform_version: req_str("platformVersion")?,
        architecture: req_str("architecture")?,
        bitness: opt_str("bitness")?.unwrap_or(own.bitness),
        model: req_str("model")?,
        mobile: opt_bool("mobile")?.ok_or_else(|| bad("mobile", MISSING))?,
        wow64: opt_bool("wow64")?.unwrap_or(own.wow64),
        form_factors: form_factors.unwrap_or(own.form_factors),
    })
}

/// Строки метаданных — печатный ASCII (`emulation_handler.cc:116`), `formFactors` — из списка Blink
/// (`inspector_emulation_agent.cc`).
fn printable(m: &UaData) -> Result<(), CdpError> {
    let pairs = m.brands.iter().chain(&m.full_version_list).flat_map(|(b, v)| [("brand", b), ("brand version", v)]);
    let fields = [
        ("full version", &m.full_version),
        ("platform", &m.platform),
        ("platform version", &m.platform_version),
        ("architecture", &m.architecture),
        ("model", &m.model),
        ("bitness", &m.bitness),
    ];
    let factors = m.form_factors.iter().map(|f| ("form factor", f));
    if let Some((what, _)) = pairs.chain(fields).chain(factors).find(|(_, v)| !v.bytes().all(|b| (0x20..0x7f).contains(&b))) {
        return Err(refused(format!("Invalid {what} string")));
    }
    const FACTORS: [&str; 7] = ["Desktop", "Automotive", "Mobile", "Tablet", "XR", "EInk", "Watch"];
    if m.form_factors.iter().any(|f| !FACTORS.contains(&f.as_str())) {
        return Err(refused("Can't specify UserAgentMetadata with invalid form factors."));
    }
    Ok(())
}

/// `Emulation.setLocaleOverride {locale?}`: пусто — снятие; иначе язык профиля.
pub fn check_locale(profile: &Profile, p: &Value) -> Result<(), CdpError> {
    let Some(l) = string(p, "locale")?.filter(|s| !s.is_empty()) else { return Ok(()) };
    let norm = |s: &str| s.replace('_', "-").to_ascii_lowercase();
    match profile.locale.languages.first() {
        Some(own) if norm(own) == norm(l) => Ok(()),
        _ => Err(differs("Locale")),
    }
}

/// `Emulation.setTimezoneOverride {timezoneId}`: пусто — снятие; иначе пояс профиля.
pub fn check_timezone(profile: &Profile, p: &Value) -> Result<(), CdpError> {
    let tz = string(p, "timezoneId")?.ok_or_else(|| CdpError::invalid_params("Failed to deserialize params.timezoneId - BINDINGS: string value expected"))?;
    if tz.is_empty() || tz == profile.locale.timezone { Ok(()) } else { Err(differs("Time zone")) }
}

/// `Emulation.setGeolocationOverride`: без параметров — «положения нет» (снятие); координаты в профиле не заданы.
pub fn check_geolocation(p: &Value) -> Result<(), CdpError> {
    match p.as_object() {
        Some(o) if o.values().any(|v| !v.is_null()) => Err(differs("Geolocation")),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use untra_net::cookies::PartitionNonce;

    /// `Network.setCookie` в пустое хранилище: ответ и что записано.
    fn set(p: Value) -> (Result<bool, String>, Vec<Value>) {
        let jar = CookieJar::new();
        let r = set_one(&jar, &p).map_err(|e| e.message);
        (r, all(&jar))
    }

    /// Единственная записанная cookie.
    fn stored(p: Value) -> Value {
        let (r, mut have) = set(p.clone());
        assert_eq!((r, have.len()), (Ok(true), 1), "{p}");
        have.remove(0)
    }

    fn refused(p: Value) -> String {
        let (r, have) = set(p.clone());
        assert!(have.is_empty(), "{p}: {have:?}");
        r.unwrap_err()
    }

    #[test]
    fn host_prefix_with_dotless_domain_is_accepted() {
        let c = stored(json!({"name": "__Host-s", "value": "1", "domain": "github.test", "secure": true, "path": "/"}));
        assert_eq!((&c["domain"], &c["secure"], &c["path"]), (&json!("github.test"), &json!(true), &json!("/")), "{c}");
        for bad in [
            json!({"name": "__Host-s", "value": "1", "domain": ".github.test", "secure": true, "path": "/"}),
            json!({"name": "__Host-s", "value": "1", "domain": "github.test", "path": "/"}),
            json!({"name": "__host-s", "value": "1", "domain": "github.test", "secure": true, "path": "/a"}),
            json!({"name": "__Secure-s", "value": "1", "domain": "github.test"}),
            json!({"name": "__Http-s", "value": "1", "domain": "github.test", "secure": true}),
            json!({"name": "", "value": "__Host-s", "domain": "github.test", "secure": true}),
        ] {
            assert_eq!(refused(bad), "Sanitizing cookie failed");
        }
    }

    #[test]
    fn leading_dot_decides_the_scope() {
        for (domain, want) in [
            ("example.com", "example.com"),
            ("EXAMPLE.com", "example.com"),
            (".example.com", ".example.com"),
            (".a.example.com", ".a.example.com"),
            // Публичный суффикс и имя без точки — только хост.
            (".github.io", "github.io"),
            (".localhost", "localhost"),
        ] {
            assert_eq!(stored(json!({"name": "a", "value": "1", "domain": domain}))["domain"], json!(want), "{domain}");
        }
        // `domain` не сверяется с `url`; путь `url` не используется.
        let c = stored(json!({"name": "a", "value": "1", "url": "http://other.test/x/y", "domain": "example.com"}));
        assert_eq!((&c["domain"], &c["path"]), (&json!("example.com"), &json!("/")), "{c}");
        for bad in ["..example.com", ".", ".exa%6dple.com", ".example.com:80"] {
            assert_eq!(refused(json!({"name": "a", "value": "1", "domain": bad})), "Sanitizing cookie failed", "{bad}");
        }
        assert_eq!(refused(json!({"name": "a", "value": "1"})), "At least one of the url or domain needs to be specified");
    }

    #[test]
    fn ip_domain_is_host_only() {
        for domain in ["127.0.0.1", ".127.0.0.1"] {
            assert_eq!(stored(json!({"name": "a", "value": "1", "domain": domain}))["domain"], json!("127.0.0.1"), "{domain}");
        }
        assert_eq!(stored(json!({"name": "a", "value": "1", "domain": "[::1]"}))["domain"], json!("[::1]"));
    }

    #[test]
    fn https_url_makes_the_cookie_secure() {
        let c = stored(json!({"name": "a", "value": "1", "url": "https://example.com/x/y"}));
        assert_eq!((&c["secure"], &c["domain"], &c["path"]), (&json!(true), &json!("example.com"), &json!("/")), "{c}");
        assert_eq!((&c["sourceScheme"], &c["sourcePort"]), (&json!("Secure"), &json!(443)), "{c}");
        let c = stored(json!({"name": "a", "value": "1", "url": "http://example.com/"}));
        assert_eq!((&c["secure"], &c["sourceScheme"], &c["sourcePort"]), (&json!(false), &json!("NonSecure"), &json!(80)), "{c}");
    }

    #[test]
    fn only_http_and_https_urls() {
        for url in ["ws://example.com/", "wss://example.com/", "ftp://example.com/", "about:blank"] {
            assert_eq!(refused(json!({"name": "a", "value": "1", "url": url})), "URL must have scheme http or https", "{url}");
        }
    }

    #[test]
    fn zero_expires_is_expired_and_negative_is_session() {
        let jar = CookieJar::new();
        let param = |expires: f64| json!({"name": "a", "value": "1", "domain": "example.com", "expires": expires});
        assert!(set_one(&jar, &param(-1.0)).unwrap());
        assert_eq!((&all(&jar)[0]["session"], &all(&jar)[0]["expires"]), (&json!(true), &json!(-1.0)));
        assert!(set_one(&jar, &param(0.0)).unwrap());
        assert!(all(&jar).is_empty(), "истёкшая cookie удаляет прежнюю");
        // Не дальше 400 дней (canonical_cookie.cc:266).
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
        let e = stored(param(now + 1e9))["expires"].as_f64().unwrap() - now;
        assert!((e - 400.0 * 86400.0).abs() < 60.0, "{e}");
    }

    #[test]
    fn priority_and_source_are_kept() {
        let base = json!({"name": "a", "value": "1", "domain": "example.com"});
        let with = |extra: Value| {
            let mut p = base.clone();
            p.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            p
        };
        for (priority, want) in [("High", "High"), ("Low", "Low"), ("Medium", "Medium"), ("nope", "Medium")] {
            assert_eq!(stored(with(json!({"priority": priority})))["priority"], json!(want));
        }
        let c = stored(with(json!({"sourceScheme": "Unset", "sourcePort": -1})));
        assert_eq!((&c["sourceScheme"], &c["sourcePort"]), (&json!("Unset"), &json!(-1)), "{c}");
        assert_eq!(refused(with(json!({"sourceScheme": "x"}))), "Invalid cookie source scheme");
        assert_eq!(refused(with(json!({"sourcePort": 0}))), "Invalid source port");
        assert_eq!(
            refused(with(json!({"secure": true, "sourceScheme": "NonSecure"}))),
            "Secure attribute cannot be set for a cookie with an insecure source scheme"
        );
        assert_eq!(
            refused(json!({"name": "a", "value": "1", "url": "http://example.com:8080/", "sourcePort": 81})),
            "Source port does not match the url's specified port"
        );
    }

    #[test]
    fn same_site_none_without_secure_is_dropped_by_the_store() {
        let p = json!({"name": "a", "value": "1", "domain": "example.com", "sameSite": "None"});
        assert_eq!(set(p.clone()), (Ok(false), vec![]));
        let jar = CookieJar::new();
        set_all(&jar, &json!([p, {"name": "b", "value": "2", "domain": "example.com"}])).unwrap();
        assert_eq!(all(&jar).iter().map(|c| c["name"].clone()).collect::<Vec<_>>(), [json!("b")]);
    }

    #[test]
    fn path_is_validated_and_escaped() {
        let path = |p: &str| json!({"name": "a", "value": "1", "domain": "example.com", "path": p});
        assert_eq!(stored(path("/a b?c#d"))["path"], json!("/a%20b%3Fc%23d"));
        for bad in ["a", "/a;b", "/a ", "/a\n"] {
            assert_eq!(refused(path(bad)), "Sanitizing cookie failed", "{bad:?}");
        }
    }

    #[test]
    fn set_all_writes_everything_or_nothing_and_reads_back_its_own_output() {
        let jar = CookieJar::new();
        let good = json!({"name": "a", "value": "1", "domain": "example.com"});
        let e = set_all(&jar, &json!([good, {"name": "__Host-b", "value": "1", "domain": ".example.com", "secure": true}])).unwrap_err();
        assert_eq!((e.code, e.message.as_str(), e.data), (-32602, "Invalid cookie fields", None));
        assert!(all(&jar).is_empty());
        let list = json!([
            good,
            {"name": "__Host-b", "value": "1", "domain": "example.com", "secure": true, "path": "/", "httpOnly": true, "sameSite": "Strict"},
            {"name": "c", "value": "1", "domain": ".example.com", "priority": "High"},
        ]);
        set_all(&jar, &list).unwrap();
        let copy = CookieJar::new();
        set_all(&copy, &json!(all(&jar))).unwrap();
        assert_eq!(all(&jar).len(), 3);
        assert_eq!(all(&copy), all(&jar));
    }

    /// Раздел cookie (CHIPS) переживает чтение и запись обратно (network_handler.cc:249-261, 524-546).
    #[test]
    fn partition_survives_reading_and_writing_back() {
        let url = Url::parse("https://widget.example/");
        let jar = CookieJar::new();
        for (value, site) in [("1", "https://a.example"), ("2", "https://b.example")] {
            let key = CookiePartitionKey::new(site, true);
            jar.set_cookie_partitioned(&format!("id={value}; Secure; SameSite=None; Partitioned"), &url, Some(&key));
        }
        let have = all(&jar);
        assert_eq!(have[0]["partitionKey"], json!({"topLevelSite": "https://a.example", "hasCrossSiteAncestor": true}));
        assert_eq!(have[0].get("partitionKeyOpaque"), None);
        let copy = CookieJar::new();
        set_all(&copy, &json!(have)).unwrap();
        assert_eq!(all(&copy), have);
        assert_eq!(copy.get_cookie_header(&url), "");
    }

    #[test]
    fn partition_key_is_checked() {
        let with = |key: Value| json!({"name": "a", "value": "1", "domain": "widget.example", "secure": true, "partitionKey": key});
        let key = |site: &str, cross: bool| json!({"topLevelSite": site, "hasCrossSiteAncestor": cross});
        assert_eq!(stored(with(key("https://www.a.example:8443/x", false)))["partitionKey"], key("https://a.example", false));
        assert_eq!(stored(with(key("", true))).get("partitionKey"), None);
        for bad in ["null", "nonsense", "data:text/html,x"] {
            assert_eq!(refused(with(key(bad, true))), "Deserializing cookie partition key failed", "{bad}");
        }
        let mut open = with(key("https://a.example", true));
        open["secure"] = json!(false);
        assert_eq!(refused(open), "Sanitizing cookie failed");
        for bad in [json!({"topLevelSite": "https://a.example"}), json!({"hasCrossSiteAncestor": true})] {
            let e = read_param(&with(bad)).err().unwrap();
            assert_eq!(e.message, "Invalid parameters");
            assert!(e.data.unwrap().contains("mandatory field missing"));
        }
        let e = set_all(&CookieJar::new(), &json!([with(key("null", true))])).unwrap_err();
        assert_eq!((e.code, e.message.as_str()), (-32602, "Invalid cookie fields"));
    }

    /// Непрозрачный сайт верхнего уровня не называется, а анонимный кадр отличим от него.
    #[test]
    fn unserializable_partition_is_only_flagged() {
        for (key, opaque) in [
            (CookiePartitionKey::opaque(PartitionNonce::new(), true), true),
            (CookiePartitionKey::with_nonce("https://a.example", PartitionNonce::new()), false),
        ] {
            let jar = CookieJar::new();
            jar.set_cookie_partitioned("id=1; Secure; Partitioned", &Url::parse("https://widget.example/"), Some(&key));
            let have = all(&jar);
            assert_eq!((have[0].get("partitionKey"), &have[0]["partitionKeyOpaque"]), (None, &json!(opaque)));
        }
    }

    /// Cookie хоста и доменная с одним именем — две записи.
    #[test]
    fn host_and_domain_cookies_are_both_listed() {
        let jar = CookieJar::new();
        let list = json!([{"name": "a", "value": "1", "domain": "example.com"}, {"name": "a", "value": "1", "domain": ".example.com"}]);
        set_all(&jar, &list).unwrap();
        let domains = |found: Vec<CookieDetails>| {
            let mut v: Vec<String> = found.iter().map(CookieDetails::domain).collect();
            v.sort();
            v
        };
        let twice = ["https://example.com/".to_string(), "https://example.com/x".to_string()];
        assert_eq!(domains(for_urls(&jar, &twice, None)), [".example.com", "example.com"]);
        assert_eq!(domains(for_urls(&jar, &["https://m.example.com/".to_string()], None)), [".example.com"]);
    }

    /// `Network.getCookies` видит раздел своей страницы.
    #[test]
    fn cookies_of_urls_come_from_the_partition_of_the_page() {
        let jar = CookieJar::new();
        let widget = Url::parse("https://widget.example/");
        jar.set_cookie("id=0; Secure; SameSite=None; Path=/x", &widget);
        for (site, cross) in [("https://a.example", true), ("https://b.example", true), ("https://widget.example", false)] {
            jar.set_cookie_partitioned("id=1; Secure; Partitioned", &widget, Some(&CookiePartitionKey::new(site, cross)));
        }
        let seen = |page: Option<&str>| {
            let found = for_urls(&jar, &["https://widget.example/x".to_string()], page);
            found.into_iter().map(|d| d.partition_key.map(|k| k.top_level_site)).collect::<Vec<_>>()
        };
        assert_eq!(seen(None), [None]);
        assert_eq!(seen(Some("about:blank")), [None]);
        for (page, site) in [
            ("https://www.a.example/", "https://a.example"),
            ("https://b.example/", "https://b.example"),
            ("https://www.widget.example/", "https://widget.example"),
        ] {
            assert_eq!(seen(Some(page)), [Some(site.to_string()), None], "{page}");
        }
    }

    fn names_of(jar: &CookieJar, url: &str) -> Vec<String> {
        for_urls(jar, &[url.to_string()], None).iter().map(|d| format!("{}={}{}", d.info.name, d.info.value, d.info.path)).collect()
    }

    /// Отбор — по самим cookies, не по строке заголовка: безымянная видна, та же пара с чужим путём — нет.
    #[test]
    fn cookies_of_urls_are_selected_by_scope() {
        let jar = CookieJar::new();
        let page = Url::parse("https://example.com/");
        for line in ["bare; Path=/", "a=1; Path=/", "a=1; Path=/admin", "x=y; Path=/"] {
            jar.set_cookie(line, &page);
        }
        assert_eq!(names_of(&jar, "https://example.com/"), ["=bare/", "a=1/", "x=y/"]);
        assert_eq!(names_of(&jar, "https://example.com/admin"), ["=bare/", "a=1/", "x=y/", "a=1/admin"]);
    }

    /// `ws` и `wss` — схемы с cookies (`IsCookieableScheme`); раздел у них — как у `http` и `https`.
    #[test]
    fn cookies_of_websocket_urls() {
        let jar = CookieJar::new();
        let page = Url::parse("https://example.com/");
        jar.set_cookie("s=1; Secure", &page);
        jar.set_cookie("n=1", &page);
        jar.set_cookie_partitioned("p=1; Secure; Partitioned", &page, Some(&CookiePartitionKey::new("https://example.com", false)));
        let seen = |url: &str| {
            let found = for_urls(&jar, &[url.to_string()], Some("https://example.com/"));
            found.into_iter().map(|d| d.info.name).collect::<Vec<_>>()
        };
        assert_eq!(seen("wss://example.com/chat"), ["n", "p", "s"]);
        assert_eq!(seen("ws://example.com/chat"), ["n"]);
        assert_eq!(seen("ftp://example.com/chat"), [""; 0]);
    }

    /// `CookieMonster::GetAllCookies`: длинный путь раньше, при равной длине — раньше созданная.
    #[test]
    fn all_cookies_are_listed_by_path_length_and_age() {
        let jar = CookieJar::new();
        for (name, path, domain) in [("b", "/", "z.test"), ("a", "/", "a.test"), ("c", "/long", "m.test")] {
            jar.set_cookie(&format!("{name}=1; Path={path}"), &Url::parse(&format!("http://{domain}/")));
        }
        let names: Vec<Value> = all(&jar).iter().map(|c| c["name"].clone()).collect();
        assert_eq!(names, ["c", "b", "a"]);
    }

    /// Просмотр — не доступ (`CookieOptions::MakeAllInclusive`): предел по-прежнему вытесняет давно не читанную.
    #[test]
    fn listing_cookies_does_not_protect_them_from_eviction() {
        let day = 24 * 60 * 60 * 1_000_000u64;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_micros() as u64;
        let records: Vec<Value> = (0..180u64)
            .map(|i| {
                let at = now - 20 * day + i;
                json!({"name": format!("c{i}"), "value": "1", "domain": "example.com", "path": if i == 0 { "/old" } else { "/rest" },
                    "secure": false, "httpOnly": false, "sameSite": "Lax", "hostOnly": true, "creationUs": at, "lastAccessUs": at})
            })
            .collect();
        let file = std::env::temp_dir().join(format!("untra-cdp-cookies-{}.json", std::process::id()));
        std::fs::write(&file, json!(records).to_string()).unwrap();
        let jar = CookieJar::new();
        let loaded = jar.load_from_file(&file);
        let _ = std::fs::remove_file(&file);
        assert_eq!(loaded.unwrap(), 180);
        assert_eq!(names_of(&jar, "http://example.com/old"), ["c0=1/old"]);
        jar.set_cookie("last=1; Path=/", &Url::parse("http://example.com/"));
        assert!(jar.get_all_cookies().len() < 180);
        assert_eq!(names_of(&jar, "http://example.com/old"), ["last=1/"]);
    }

    /// `Network.deleteCookies` трогает только cookie с тем же доменом, путём и разделом (network_handler.cc:339-392).
    #[test]
    fn delete_matches_domain_path_and_partition_exactly() {
        let key = |site: &str, cross: bool| json!({"topLevelSite": site, "hasCrossSiteAncestor": cross});
        let left = |p: Value| {
            let jar = CookieJar::new();
            let list = json!([
                {"name": "a", "value": "host", "domain": "example.com"},
                {"name": "a", "value": "dot", "domain": ".example.com"},
                {"name": "a", "value": "admin", "domain": "example.com", "path": "/admin"},
                {"name": "a", "value": "other", "domain": "other.test"},
                {"name": "a", "value": "p1", "domain": "example.com", "secure": true, "partitionKey": key("https://top.test", true)},
                {"name": "a", "value": "p2", "domain": "example.com", "secure": true, "partitionKey": key("https://top.test", false)},
                {"name": "b", "value": "b", "domain": "example.com"},
            ]);
            set_all(&jar, &list).unwrap();
            delete(&jar, &p).unwrap();
            let mut left: Vec<String> = all(&jar).iter().map(|c| c["value"].as_str().unwrap().to_string()).collect();
            left.sort();
            left.join(" ")
        };
        for (p, want) in [
            (json!({"name": "a", "domain": "example.com"}), "b dot other p1 p2"),
            (json!({"name": "a", "domain": ".example.com"}), "admin b host other p1 p2"),
            (json!({"name": "a", "domain": "EXAMPLE.com"}), "admin b dot host other p1 p2"),
            (json!({"name": "a", "url": "https://example.com/"}), "b dot other p1 p2"),
            (json!({"name": "a", "url": "https://example.com/", "domain": ""}), "b dot other p1 p2"),
            (json!({"name": "a", "url": "https://example.com/", "domain": "other.test"}), "admin b dot host p1 p2"),
            (json!({"name": "a", "domain": "example.com", "path": "/admin"}), "b dot host other p1 p2"),
            (json!({"name": "a", "domain": "example.com", "path": ""}), "b dot other p1 p2"),
            (json!({"name": "a", "domain": "example.com", "partitionKey": key("https://top.test", true)}), "admin b dot host other p2"),
            (json!({"name": "a", "domain": "example.com", "partitionKey": key("https://no.test", true)}), "admin b dot host other p1 p2"),
        ] {
            assert_eq!(left(p.clone()), want, "{p}");
        }
    }

    #[test]
    fn delete_needs_an_http_url_or_a_domain() {
        let jar = CookieJar::new();
        set_all(&jar, &json!([{"name": "a", "value": "1", "domain": "example.com"}])).unwrap();
        for p in [json!({"name": "a", "url": "ftp://example.com/"}), json!({"name": "a", "url": ""}), json!({"name": "a", "domain": ""})] {
            assert_eq!(delete(&jar, &p).unwrap_err().message, "An http or https url URL must be specified", "{p}");
        }
        assert_eq!(delete(&jar, &json!({"name": "a"})).unwrap_err().message, "At least one of the url and domain needs to be specified");
        assert_eq!(all(&jar).len(), 1);
    }

    /// Срок отдаётся и принимается с долей секунды.
    #[test]
    fn expires_keeps_the_fraction() {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as f64;
        let c = stored(json!({"name": "a", "value": "1", "domain": "example.com", "expires": now + 100.25}));
        assert_eq!(c["expires"], json!(now + 100.25));
        assert_eq!(stored(c.clone()), c);
    }

    /// Восстановленная cookie и новый `Set-Cookie` того же хоста — одна запись.
    #[test]
    fn restored_cookie_is_replaced_by_set_cookie() {
        let jar = CookieJar::new();
        set_all(&jar, &json!([{"name": "a", "value": "1", "domain": "example.com", "path": "/"}])).unwrap();
        jar.set_cookie("a=2; Path=/", &Url::parse("http://example.com/"));
        let have = all(&jar);
        assert_eq!((have.len(), &have[0]["value"], &have[0]["domain"]), (1, &json!("2"), &json!("example.com")), "{have:?}");
    }
}
