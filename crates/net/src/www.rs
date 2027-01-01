//! Соседнее имя `www` при отказе сертификата по имени (`SSLErrorHandler`,
//! `CommonNameMismatchHandler`).

use std::time::Duration;

use untra_url::Url;

use crate::registry;

/// Срок пробы (съёмка Chrome 157: поток сбрасывается на 3000 мс).
pub(crate) const PROBE_TIMEOUT: Duration = Duration::from_millis(3000);

fn strip_www(host: &str) -> &str {
    host.strip_prefix("www.").unwrap_or(host)
}

/// `GetWWWSubDomainMatch`: имя сертификата, которое отличается от `host`
/// только меткой `www.`; wildcard не годится, у обоих имён известный реестр.
fn www_match(host: &str, dns_names: &[String]) -> Option<String> {
    if !registry::has_known_registry(host) {
        return None;
    }
    dns_names.iter().map(|n| n.to_ascii_lowercase()).find(|n| {
        n.len() != host.len()
            && (strip_www(n) == host || strip_www(host) == n)
            && registry::has_known_registry(n)
    })
}

/// `url` с соседним именем из `dns_names`; порт, путь, запрос и фрагмент те же.
pub(crate) fn suggested_url(url: &Url, dns_names: &[String]) -> Option<Url> {
    let host = www_match(url.host(), dns_names)?;
    let mut to = url.clone();
    to.set_host(&host);
    (to.host() == host).then_some(to)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn suggest(url: &str, names: &[&str]) -> Option<String> {
        let names: Vec<String> = names.iter().map(|s| s.to_string()).collect();
        suggested_url(&Url::parse(url), &names).map(|u| u.to_string())
    }

    #[test]
    fn exact_pair_both_ways() {
        assert_eq!(
            suggest("https://example.com:8443/p?q=1&r=%20#f", &["other.com", "WWW.example.com"]).as_deref(),
            Some("https://www.example.com:8443/p?q=1&r=%20#f")
        );
        assert_eq!(suggest("https://www.example.com/", &["example.com"]).as_deref(), Some("https://example.com/"));
        assert_eq!(suggest("https://a.example.co.uk/", &["www.a.example.co.uk"]).as_deref(), Some("https://www.a.example.co.uk/"));
    }

    #[test]
    fn no_pair() {
        assert_eq!(suggest("https://example.com/", &["*.example.com"]), None);
        assert_eq!(suggest("https://example.com/", &["example.com", "m.example.com", "www.other.com"]), None);
        assert_eq!(suggest("https://www.example.com/", &["www.www.example.org"]), None);
        // Реестр неизвестен или имя — сам реестр.
        assert_eq!(suggest("https://site.test/", &["www.site.test"]), None);
        assert_eq!(suggest("https://localhost/", &["www.localhost"]), None);
        assert_eq!(suggest("https://com/", &["www.com"]), None);
        assert_eq!(suggest("https://127.0.0.1/", &["www.127.0.0.1"]), None);
    }
}
