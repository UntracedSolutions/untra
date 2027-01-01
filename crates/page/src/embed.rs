//! Можно ли показать ответ навигации в кадре (Chromium `AncestorThrottle`): CSP
//! `frame-ancestors` ответа, без неё — `X-Frame-Options`.

use crate::loader::Response;
use url::Url;

/// Причина запрета показа ответа `r` в кадре с предками `ancestors` (URL происхождения
/// предков, от родителя вверх) — текст консоли Chrome (адрес — без логина и пароля: текст идёт в stderr и журнал ошибок); `None` — показ разрешён.
pub(crate) fn blocked(r: &Response, ancestors: &[Url]) -> Option<String> {
    let url = &r.url;
    let shown = untra_url::without_userinfo(url.as_str());
    // Действующая политика с `frame-ancestors` заменяет `X-Frame-Options`.
    let mut has_csp = false;
    for policy in r.headers.iter().filter(|(n, _)| n.eq_ignore_ascii_case("content-security-policy")) {
        for p in policy.1.split(',') {
            let Some(sources) = frame_ancestors(p) else { continue };
            has_csp = true;
            if !ancestors.iter().all(|a| list_matches(&sources, a, url)) {
                let list = sources.join(" ");
                let directive = if list.is_empty() { "frame-ancestors".to_string() } else { format!("frame-ancestors {list}") };
                return Some(format!(
                    "Refused to frame '{shown}' because an ancestor violates the following Content Security Policy directive: \"{directive}\"."
                ));
            }
        }
    }
    if has_csp {
        return None;
    }
    let xfo = r.header_combined("x-frame-options")?;
    match x_frame_options(&xfo) {
        Xfo::Deny => Some(format!("Refused to display '{shown}' in a frame because it set 'X-Frame-Options' to 'deny'.")),
        Xfo::SameOrigin if ancestors.iter().any(|a| a.origin() != url.origin()) => Some(format!(
            "Refused to display '{shown}' in a frame because it set 'X-Frame-Options' to 'sameorigin'."
        )),
        Xfo::Conflict => Some(format!(
            "Refused to display '{shown}' in a frame because it set multiple 'X-Frame-Options' headers with conflicting values ('{xfo}'). Falling back to 'deny'."
        )),
        Xfo::SameOrigin | Xfo::AllowAll | Xfo::Invalid => None,
    }
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Xfo {
    Deny,
    SameOrigin,
    Conflict,
    AllowAll,
    /// Неверное значение (и `ALLOW-FROM`): показ разрешён.
    Invalid,
}

/// Chromium `ParseXFrameOptions`: значения через запятую без регистра; разные (в том числе
/// `ALLOWALL` и неверное) — конфликт.
fn x_frame_options(v: &str) -> Xfo {
    let mut out = None;
    for t in v.split(',') {
        // `base::TrimWhitespaceASCII`.
        let t = t.trim_matches([' ', '\t', '\n', '\x0B', '\x0C', '\r']);
        let x = if t.eq_ignore_ascii_case("deny") {
            Xfo::Deny
        } else if t.eq_ignore_ascii_case("allowall") {
            Xfo::AllowAll
        } else if t.eq_ignore_ascii_case("sameorigin") {
            Xfo::SameOrigin
        } else {
            Xfo::Invalid
        };
        match out {
            None => out = Some(x),
            Some(o) if o != x => return Xfo::Conflict,
            Some(_) => {}
        }
    }
    out.unwrap_or(Xfo::Invalid)
}

/// Список источников директивы `frame-ancestors` политики `p` (первое вхождение).
fn frame_ancestors(p: &str) -> Option<Vec<String>> {
    p.split(';').find_map(|d| {
        let mut it = d.split_ascii_whitespace();
        let name = it.next()?;
        name.eq_ignore_ascii_case("frame-ancestors").then(|| it.map(str::to_string).collect())
    })
}

/// CSP3 «Does url match source list in origin»: `'none'` (и пустой список) — ничего.
fn list_matches(sources: &[String], url: &Url, own: &Url) -> bool {
    if sources.is_empty() || (sources.len() == 1 && sources[0].eq_ignore_ascii_case("'none'")) {
        return false;
    }
    sources.iter().any(|s| matches(s, url, own))
}

/// CSP3 «scheme-part match».
fn scheme_part(expr: &str, scheme: &str) -> bool {
    expr.eq_ignore_ascii_case(scheme)
        || (expr.eq_ignore_ascii_case("http") && scheme == "https")
        || (expr.eq_ignore_ascii_case("ws") && scheme == "wss")
}

/// CSP3 «Does url match expression in origin» для происхождения предка `url`; `own` —
/// URL ответа (происхождение защищаемого ресурса).
fn matches(expr: &str, url: &Url, own: &Url) -> bool {
    let scheme = url.scheme();
    if expr == "*" {
        return matches!(scheme, "http" | "https" | "ws" | "wss") || scheme == own.scheme();
    }
    if expr.eq_ignore_ascii_case("'self'") {
        return url.origin() == own.origin()
            || (own.scheme() == "http"
                && scheme == "https"
                && url.host_str() == own.host_str()
                && url.port().is_none()
                && own.port().is_none());
    }
    if expr.starts_with('\'') {
        return false;
    }
    if let Some(s) = expr.strip_suffix(':')
        && !s.is_empty()
        && !s.contains(['/', ':'])
    {
        return scheme_part(s, scheme);
    }
    let (expr_scheme, rest) = match expr.split_once("://") {
        Some((s, r)) => (Some(s), r),
        None => (None, expr),
    };
    match expr_scheme {
        Some(s) if !scheme_part(s, scheme) => return false,
        None if !scheme_part(own.scheme(), scheme) => return false,
        _ => {}
    }
    let hostport = rest.split('/').next().unwrap_or("");
    let (host, port) = match hostport.rfind(':') {
        Some(i) if !hostport[..i].contains('[') || hostport[..i].ends_with(']') => (&hostport[..i], Some(&hostport[i + 1..])),
        _ => (hostport, None),
    };
    let Some(url_host) = url.host_str() else { return false };
    let host_ok = if host == "*" {
        true
    } else if let Some(suffix) = host.strip_prefix("*.") {
        url_host.len() > suffix.len() + 1
            && url_host.to_ascii_lowercase().ends_with(&format!(".{}", suffix.to_ascii_lowercase()))
    } else {
        url_host.eq_ignore_ascii_case(host)
    };
    if !host_ok {
        return false;
    }
    match port {
        None => url.port().is_none(),
        Some("*") => true,
        Some(p) => {
            let actual = url.port_or_known_default();
            p.parse::<u16>().is_ok_and(|p| Some(p) == actual || (p == 80 && actual == Some(443)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resp(url: &str, headers: &[(&str, &str)]) -> Response {
        Response {
            nav: None,
            status: 200,
            status_text: String::new(),
            headers: headers.iter().map(|(n, v)| (n.to_string(), v.to_string())).collect(),
            body: Vec::new(),
            url: Url::parse(url).unwrap(),
            redirects: Vec::new(),
            tainting: Default::default(),
        }
    }

    fn u(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn x_frame_options_values() {
        let same = [u("https://a.test/")];
        let other = [u("https://b.test/")];
        let r = |v: &str| resp("https://a.test/f", &[("X-Frame-Options", v)]);
        assert!(blocked(&r("DENY"), &same).is_some());
        assert!(blocked(&r("sameorigin"), &same).is_none());
        assert!(blocked(&r("SAMEORIGIN"), &other).is_some());
        assert!(blocked(&r("allowall"), &other).is_none());
        assert!(blocked(&r("ALLOW-FROM https://b.test/"), &other).is_none());
        assert!(blocked(&r("deny, sameorigin"), &same).unwrap().contains("conflicting"));
        assert!(blocked(&r("deny,DENY"), &same).unwrap().contains("'deny'"));
        assert!(blocked(&r("allowall, foo"), &other).unwrap().contains("conflicting"));
        assert!(blocked(&r("foo, bar"), &other).is_none());
        // SAMEORIGIN — по всем предкам.
        assert!(blocked(&r("sameorigin"), &[u("https://a.test/"), u("https://b.test/")]).is_some());
    }

    #[test]
    fn frame_ancestors_replaces_x_frame_options() {
        let a = [u("https://a.test/")];
        let r = |csp: &str| resp("https://a.test/f", &[("x-frame-options", "deny"), ("content-security-policy", csp)]);
        assert!(blocked(&r("frame-ancestors 'self'"), &a).is_none());
        assert!(blocked(&r("frame-ancestors 'none'"), &a).unwrap().contains("\"frame-ancestors 'none'\""));
        assert!(blocked(&r("default-src 'self'"), &a).unwrap().contains("X-Frame-Options"));
        assert!(blocked(&r("frame-ancestors https://*.b.test"), &[u("https://x.b.test/")]).is_none());
        assert!(blocked(&r("frame-ancestors https://*.b.test"), &[u("https://b.test/")]).is_some());
        assert!(blocked(&r("frame-ancestors b.test:8080"), &[u("https://b.test:8080/")]).is_none());
        assert!(blocked(&r("frame-ancestors b.test"), &[u("https://b.test:8080/")]).is_some());
        assert!(blocked(&r("frame-ancestors https:"), &[u("https://c.test/")]).is_none());
        assert!(blocked(&r("frame-ancestors *"), &[u("http://c.test/")]).is_none());
        assert!(blocked(&r("frame-ancestors"), &a).is_some());
        // Вторая политика тоже действует.
        assert!(blocked(&r("frame-ancestors *, frame-ancestors 'self'"), &[u("https://c.test/")]).is_some());
    }
}
