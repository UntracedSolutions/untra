//! Разбор HTTP/1.1-запроса и ответы в форме `DevToolsHttpHandler` Chrome.

use serde_json::Value;

pub const MAX_HEAD: usize = 16 * 1024;

#[derive(Clone)]
pub struct Head {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
}

impl Head {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

/// Голова запроса из `buf`: `(голова, байтов занято)`; `None` — ещё не пришла целиком.
pub fn parse_head(buf: &[u8]) -> Result<Option<(Head, usize)>, ()> {
    let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
        return if buf.len() > MAX_HEAD { Err(()) } else { Ok(None) };
    };
    let text = std::str::from_utf8(&buf[..end]).map_err(|_| ())?;
    let mut lines = text.split("\r\n");
    let mut first = lines.next().ok_or(())?.split(' ');
    let (method, path, version) = (first.next().ok_or(())?, first.next().ok_or(())?, first.next().ok_or(())?);
    if !version.starts_with("HTTP/1.") {
        return Err(());
    }
    let headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .collect();
    Ok(Some((Head { method: method.into(), path: path.into(), headers }, end + 4)))
}

pub fn response(status: &str, content_type: &str, body: &[u8]) -> Vec<u8> {
    let mut v = format!("HTTP/1.1 {status}\r\nContent-Length:{}\r\nContent-Type:{content_type}\r\n\r\n", body.len()).into_bytes();
    v.extend_from_slice(body);
    v
}

/// `DevToolsHttpHandler::SendJson`: `Content-Security-Policy`, `Content-Length`, `Content-Type`; тело — JSON (если есть)
/// и сообщение подряд, без кавычек вокруг сообщения.
pub fn send_json(status: &str, value: Option<&Value>, message: &str) -> Vec<u8> {
    let mut body = value.map(chrome_json).unwrap_or_default();
    body.push_str(message);
    let mut v = format!(
        "HTTP/1.1 {status}\r\nContent-Security-Policy:frame-ancestors 'none'\r\nContent-Length:{}\r\nContent-Type:application/json; charset=UTF-8\r\n\r\n",
        body.len()
    )
    .into_bytes();
    v.extend_from_slice(body.as_bytes());
    v
}

/// `base::JSONWriter` с `OPTIONS_PRETTY_PRINT`: отступ 3 пробела, ключи по возрастанию (`base::DictValue` — `flat_map`),
/// список — `[ a, b ]` без отступа элементов, в конце перевод строки. Экранирование `<` — `<`.
pub fn chrome_json(v: &Value) -> String {
    fn esc(s: &str, out: &mut String) {
        out.push('"');
        for c in s.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                '<' => out.push_str("\\u003C"),
                c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04X}", c as u32)),
                c => out.push(c),
            }
        }
        out.push('"');
    }
    fn w(v: &Value, depth: usize, out: &mut String) {
        match v {
            Value::Object(m) => {
                out.push_str("{\n");
                let mut keys: Vec<&String> = m.keys().collect();
                keys.sort();
                for (i, k) in keys.iter().enumerate() {
                    if i > 0 {
                        out.push_str(",\n");
                    }
                    out.push_str(&"   ".repeat(depth + 1));
                    esc(k, out);
                    out.push_str(": ");
                    w(&m[*k], depth + 1, out);
                }
                out.push('\n');
                out.push_str(&"   ".repeat(depth));
                out.push('}');
            }
            Value::Array(a) => {
                out.push_str("[ ");
                for (i, x) in a.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    w(x, depth, out);
                }
                out.push_str(" ]");
            }
            Value::String(s) => esc(s, out),
            other => out.push_str(&other.to_string()),
        }
    }
    let mut out = String::new();
    w(v, 0, &mut out);
    out.push('\n');
    out
}

/// `net::IsLocalHostname`: `localhost` и `*.localhost`, с точкой на конце или без.
pub fn is_local_hostname(host: &str) -> bool {
    let h = host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase();
    h == "localhost" || h.ends_with(".localhost")
}

/// Хост пригоден для `Host`: IP-литерал или локальное имя (с портом или без).
pub fn host_allowed(host: &str) -> bool {
    let name = if let Some(rest) = host.strip_prefix('[') {
        match rest.split_once(']') {
            Some((ip, _)) => ip,
            None => return false,
        }
    } else {
        host.rsplit_once(':').map_or(host, |(h, _)| h)
    };
    is_local_hostname(name) || name.parse::<std::net::IpAddr>().is_ok()
}

/// `GURL::is_valid` в объёме, нужном `/json/new`: схема и, для сетевых схем, непустой хост.
pub fn valid_url(u: &str) -> bool {
    let Some((scheme, rest)) = u.split_once(':') else { return false };
    let mut cs = scheme.chars();
    if !cs.next().is_some_and(|c| c.is_ascii_alphabetic()) || !cs.all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)) {
        return false;
    }
    if matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https" | "ws" | "wss" | "ftp") {
        let after = rest.trim_start_matches('/');
        let host = after.split(['/', '?', '#']).next().unwrap_or("");
        return !host.is_empty() && !host.contains(' ');
    }
    true
}

/// `Origin` того же происхождения, что `http://<IPEndPoint сервера>` (`devtools_http_handler.cc` `OnWebSocketRequest`:
/// `IPEndPoint::ToString` — с портом). Порт 80 в строке Origin необязателен (нормализация URL).
pub fn same_origin_as_server(origin: &str, server: std::net::SocketAddr) -> bool {
    let host = if server.is_ipv6() { format!("[{}]", server.ip()) } else { server.ip().to_string() };
    let o = origin.to_ascii_lowercase();
    if o == format!("http://{host}:{}", server.port()) {
        return true;
    }
    server.port() == 80 && o == format!("http://{host}")
}

/// Доступ к серверу: токен (`Authorization: Bearer` или `?token=`) и список разрешённых Origin (`--remote-allow-origins`).
#[derive(Default)]
pub struct Access {
    token: Option<Vec<u8>>,
    origins: Vec<String>,
    any_origin: bool,
}

impl Access {
    pub fn with_token(mut self, token: Vec<u8>) -> Access {
        self.token = Some(token);
        self
    }

    /// Совпадение со строкой Origin без учёта регистра (как у Chrome: и флаг, и заголовок — `ToLowerASCII`); `*` — любой.
    pub fn with_origins(mut self, list: &[String]) -> Access {
        self.any_origin = list.iter().any(|o| o == "*");
        self.origins = list.iter().filter(|o| *o != "*").map(|o| o.to_ascii_lowercase()).collect();
        self
    }

    /// Без токена в настройках — всегда верно; иначе токен запроса сравнивается за постоянное время.
    pub fn authorized(&self, head: &Head) -> bool {
        let Some(want) = &self.token else { return true };
        let bearer = head.header("authorization").and_then(|v| {
            let (scheme, rest) = v.split_once(' ')?;
            scheme.eq_ignore_ascii_case("bearer").then(|| rest.trim().to_string())
        });
        let query = head.path.split_once('?').map(|(_, q)| q.split('#').next().unwrap_or(q));
        // Верный токен принимается, сколько бы `token=` ни стояло и где бы ни стоял; сравнения — без раннего выхода.
        let mut ok = bearer.is_some_and(|t| ct_eq(t.as_bytes(), want));
        for kv in query.into_iter().flat_map(|q| q.split('&')) {
            if let Some(t) = kv.strip_prefix("token=") {
                ok |= ct_eq(percent_decode(t).as_bytes(), want);
            }
        }
        ok
    }

    pub fn origin_allowed(&self, origin: &str, server: std::net::SocketAddr) -> bool {
        self.any_origin || self.origins.iter().any(|o| *o == origin.to_ascii_lowercase()) || same_origin_as_server(origin, server)
    }
}

/// Сравнение за время, зависящее только от длины более длинного значения.
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = a.len() ^ b.len();
    for i in 0..a.len().max(b.len()) {
        diff |= usize::from(a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0));
    }
    diff == 0
}

/// Значение `token` в списке через запятую (`HasHeaderValue` Chrome), без учёта регистра.
pub fn has_token(value: Option<&str>, token: &str) -> bool {
    value.is_some_and(|v| v.split(',').any(|t| t.trim().eq_ignore_ascii_case(token)))
}

/// Процентное декодирование (`%XX`), как `UnescapeBinaryURLComponent`; неверные последовательности остаются.
pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let (Some(h), Some(l)) = ((b[i + 1] as char).to_digit(16), (b[i + 2] as char).to_digit(16))
        {
            let v = (h * 16 + l) as u8;
            out.push(v);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn head_parse() {
        let (h, n) = parse_head(b"GET /json/version HTTP/1.1\r\nHost: 127.0.0.1:9222\r\n\r\nrest").unwrap().unwrap();
        assert_eq!((h.method.as_str(), h.path.as_str(), h.header("host"), n), ("GET", "/json/version", Some("127.0.0.1:9222"), 52));
        assert!(parse_head(b"GET / HTTP/1.1\r\nHo").unwrap().is_none());
    }

    #[test]
    fn hosts() {
        assert!(host_allowed("localhost:9222") && host_allowed("127.0.0.1") && host_allowed("[::1]:9222"));
        assert!(host_allowed("a.localhost:1") && host_allowed("localhost.") && host_allowed("X.LOCALHOST."));
        assert!(!host_allowed("example.com") && !host_allowed("evil.localhost.com:1"));
    }

    #[test]
    fn url_and_origin() {
        assert!(valid_url("http://a.test/x") && valid_url("about:blank") && valid_url("data:text/html,x"));
        assert!(!valid_url("not a url") && !valid_url("http://") && !valid_url("") && !valid_url("1x:y"));
        let srv: std::net::SocketAddr = "127.0.0.1:9222".parse().unwrap();
        assert!(same_origin_as_server("http://127.0.0.1:9222", srv) && same_origin_as_server("HTTP://127.0.0.1:9222", srv));
        assert!(!same_origin_as_server("http://127.0.0.1", srv) && !same_origin_as_server("http://127.0.0.1:9223", srv));
        assert!(!same_origin_as_server("https://127.0.0.1:9222", srv));
        let p80: std::net::SocketAddr = "127.0.0.1:80".parse().unwrap();
        assert!(same_origin_as_server("http://127.0.0.1", p80) && same_origin_as_server("http://127.0.0.1:80", p80));
    }

    #[test]
    fn access_rules() {
        let head = |path: &str, auth: Option<&str>| Head {
            method: "GET".into(),
            path: path.into(),
            headers: auth.map(|a| ("Authorization".to_string(), a.to_string())).into_iter().collect(),
        };
        let a = Access::default().with_token(b"s3".to_vec());
        assert!(a.authorized(&head("/json", Some("Bearer s3"))) && a.authorized(&head("/json?token=s3", None)));
        assert!(!a.authorized(&head("/json", None)) && !a.authorized(&head("/json?token=s", None)) && !a.authorized(&head("/json", Some("Bearer s33"))));
        assert!(Access::default().authorized(&head("/json", None)));
        assert!(a.authorized(&head("/json?token=bad&token=s3", None)) && a.authorized(&head("/json?token=s3&token=bad", None)));
        assert!(!a.authorized(&head("/json?token=bad&token=worse", None)));
        let srv: std::net::SocketAddr = "127.0.0.1:9222".parse().unwrap();
        let o = Access::default().with_origins(&["http://a.test".to_string()]);
        assert!(o.origin_allowed("http://a.test", srv) && !o.origin_allowed("http://b.test", srv) && o.origin_allowed("http://127.0.0.1:9222", srv));
        assert!(Access::default().with_origins(&["*".to_string()]).origin_allowed("http://b.test", srv));
    }

    #[test]
    fn decode_and_tokens() {
        assert_eq!(percent_decode("http%3A%2F%2Fa.test%2f%zz%4"), "http://a.test/%zz%4");
        assert!(has_token(Some("keep-alive, Upgrade"), "upgrade") && !has_token(None, "upgrade"));
    }

    #[test]
    fn chrome_json_shape() {
        let r = String::from_utf8(send_json("200 OK", Some(&serde_json::json!([{"b": 1, "a": "x<"}])), "")).unwrap();
        assert!(r.starts_with("HTTP/1.1 200 OK\r\nContent-Security-Policy:frame-ancestors 'none'\r\nContent-Length:"));
        assert!(r.ends_with("Content-Type:application/json; charset=UTF-8\r\n\r\n[ {\n   \"a\": \"x\\u003C\",\n   \"b\": 1\n} ]\n"), "{r}");
        assert_eq!(chrome_json(&serde_json::json!([])), "[  ]\n");
        assert!(String::from_utf8(send_json("404 Not Found", None, "No such target id: z")).unwrap().ends_with("\r\n\r\nNo such target id: z"));
    }
}
