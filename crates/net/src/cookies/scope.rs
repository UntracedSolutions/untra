//! Область действия cookie: домен, путь, право на `Secure`, префиксы имён
//! (`net/cookies/cookie_util.cc`; RFC 6265bis, разделы о доменах, путях и префиксах).

use untra_url::Url;

use crate::{
    registrable_domain,
    subresource::{host_ip, is_localhost},
};

/// `GURL::SchemeIsCryptographic`.
pub(super) fn is_cryptographic(url: &Url) -> bool {
    matches!(url.protocol(), "https" | "wss")
}

/// Может ли `url` ставить и получать `Secure` cookies (`ProvisionalAccessScheme`).
pub(super) fn may_use_secure(url: &Url) -> bool {
    is_cryptographic(url) || is_localhost(url)
}

/// Домен, внутри которого `Domain` может расширить область (`GetEffectiveDomain`).
pub(super) fn effective_domain(scheme: &str, host: &str) -> Option<String> {
    if matches!(scheme, "http" | "https" | "ws" | "wss") {
        return registrable_domain(host);
    }
    let host = without_dot(host);
    (!host.is_empty()).then(|| host.to_string())
}

/// Домен cookie без ведущей точки и признак «только хост» для значения атрибута `Domain` (пусто —
/// атрибута нет); `None` — cookie отвергнута (`GetCookieDomainWithString`).
pub(super) fn cookie_domain(url: &Url, attribute: &str) -> Option<(String, bool)> {
    let host = url.host();
    if host.is_empty() || host.ends_with("..") {
        return None;
    }
    // Хост нестандартной схемы разборщик URL не канонизирует.
    if !url.is_standard() && canonical_host(host).is_none_or(|h| h != host || h.starts_with('.')) {
        return None;
    }
    let is_ip = host_ip(host).is_some();
    let names_host = host.eq_ignore_ascii_case(attribute) || host.eq_ignore_ascii_case(without_dot(attribute));
    if attribute.is_empty() || (is_ip && names_host) {
        return Some((host.to_string(), true));
    }
    if is_ip || attribute.contains('%') {
        return None;
    }
    let canonical = canonical_host(attribute)?;
    let domain = without_dot(&canonical);
    match effective_domain(url.protocol(), host) {
        // Публичный суффикс и имя без точки: `Domain` может назвать только сам хост.
        None => names_host.then(|| (host.to_string(), true)),
        Some(own) => {
            let inside = effective_domain(url.protocol(), domain) == Some(own) && is_subdomain(host, domain);
            inside.then(|| (domain.to_string(), false))
        }
    }
}

/// `CanonicalizeHost`: хост так, как его записал бы разбор `http:`-URL. `None` — не хост.
fn canonical_host(raw: &str) -> Option<String> {
    let bracketed = raw.starts_with('[') && raw.ends_with(']');
    if raw.contains(['/', '\\', '?', '#', '@']) || (raw.contains(':') && !bracketed) {
        return None;
    }
    let url = Url::parse(&format!("http://{raw}/"));
    (!url.host().is_empty()).then(|| url.host().to_string())
}

fn without_dot(domain: &str) -> &str {
    domain.strip_prefix('.').unwrap_or(domain)
}

/// Домен импортированной записи в виде, в котором он хранится.
pub(super) fn plain_domain(domain: &str) -> String {
    domain.trim().trim_start_matches('.').to_ascii_lowercase()
}

/// Хост ли это с точностью до регистра и точки в начале.
pub(super) fn is_canonical_domain(domain: &str) -> bool {
    let plain = plain_domain(domain);
    canonical_host(&plain).is_some_and(|host| host == plain)
}

/// Хост без регистрируемого домена — публичный суффикс или IP-адрес: `GetCookieDomainWithString`
/// оставляет cookie на нём «только хост». Исключение — `localhost`: импорт сохраняет его область.
pub(super) fn is_host_only_domain(domain: &str) -> bool {
    domain != "localhost" && registrable_domain(domain).is_none()
}

/// Равен ли `name` домену `parent` или лежит под ним (`net::IsSubdomainOf`).
pub(super) fn is_subdomain(name: &str, parent: &str) -> bool {
    name.strip_suffix(parent).is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
}

/// Виден ли путь запроса `path` из области `cookie_path` (`IsOnPath`).
pub(super) fn is_on_path(cookie_path: &str, path: &str) -> bool {
    path.strip_prefix(cookie_path)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/') || cookie_path.ends_with('/'))
}

/// Путь записи в виде пути URL (`url::CanonicalizePath`); табуляция кодируется, а не выбрасывается.
pub(super) fn encoded_path(url: &Url, path: &str) -> Option<String> {
    untra_url::url_utils::set_pathname(url, &path.replace('\t', "%09")).map(|url| url.path().to_string())
}

/// Префикс имени и чего он требует сверх `Secure`: вида «только хост» и `HttpOnly` (`kPrefixes`).
/// Длинный — раньше короткого.
const PREFIXES: [(&str, bool, bool); 4] = [
    ("__Secure-", false, false),
    ("__Host-Http-", true, true),
    ("__Http-", false, true),
    ("__Host-", true, false),
];

/// Имя бывает только у cookie вида «только хост» (`__Host-`, `__Host-Http-`).
pub(super) fn is_host_only_name(name: &str) -> bool {
    PREFIXES.iter().find(|(prefix, ..)| has_prefix(name, prefix)).is_some_and(|&(_, needs_host, _)| needs_host)
}

fn has_prefix(s: &str, prefix: &str) -> bool {
    s.as_bytes().get(..prefix.len()).is_some_and(|head| head.eq_ignore_ascii_case(prefix.as_bytes()))
}

/// Соблюдены ли правила префикса имени (`IsCookiePrefixValid`, `HasHiddenPrefixName`).
/// `host_shape` — путь `/` назван явно, а домен — нет.
pub(super) fn prefix_rules_hold(name: &str, value: &str, secure: bool, http_only: bool, host_shape: bool) -> bool {
    if name.is_empty() {
        // Такое значение сервер прочёл бы как имя с префиксом.
        let value = value.trim_start_matches([' ', '\t']);
        return !PREFIXES.iter().any(|(prefix, ..)| has_prefix(value, prefix));
    }
    match PREFIXES.iter().find(|(prefix, ..)| has_prefix(name, prefix)) {
        Some(&(_, needs_host, needs_http)) => secure && (host_shape || !needs_host) && (http_only || !needs_http),
        None => true,
    }
}

/// Годится ли значение `Domain` для `__Host-`: его нет или оно повторяет IP-адрес хоста
/// (`HasValidHostPrefixAttributes`).
pub(super) fn is_undomained(url: &Url, attribute: &str) -> bool {
    attribute.is_empty() || (host_ip(url.host()).is_some() && url.host() == attribute)
}
