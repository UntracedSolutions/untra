//! Прокси запуска (`--proxy`, `--proxy-auth-file`, `--proxy-bypass`, `UNTRA_PROXY_PASSWORD`):
//! один разбор для `run`, `fetch`, `mcp`, `cdp`. Пароль нигде не печатается: ошибки
//! проходят через [`scrub`]. Прокси — параметр запуска, в сессию не пишется.

use std::borrow::Cow;

use untra_net::ProxyBypassRules;

/// Переменная окружения с паролем прокси (логин берётся из URL).
pub const PASSWORD_ENV: &str = "UNTRA_PROXY_PASSWORD";

/// Значения флагов как введены.
#[derive(Default, Clone)]
pub struct ProxyArgs {
    url: Option<String>,
    auth_file: Option<String>,
    bypass: Option<String>,
    /// `--identity`: пароль записи не перекрывается `UNTRA_PROXY_PASSWORD`.
    ignore_env: bool,
}

/// Итог разбора: URL с итоговыми учётными данными и правила обхода. Без `Debug`: в URL пароль.
#[derive(Default, Clone)]
pub struct Proxy {
    pub url: Option<String>,
    pub bypass: ProxyBypassRules,
}

impl ProxyArgs {
    /// Принимает значение флага прокси; `false` — ключ не из этой группы.
    pub fn set(&mut self, key: &str, value: String) -> bool {
        match key {
            "--proxy" => self.url = Some(value),
            "--proxy-auth-file" => self.auth_file = Some(value),
            "--proxy-bypass" => self.bypass = Some(value),
            _ => return false,
        }
        true
    }

    /// Прокси записи `--identity`: переменная пароля окружения не учитывается.
    pub fn set_identity(&mut self, url: String, bypass: Option<String>) {
        self.url = Some(url);
        self.bypass = bypass;
        self.auth_file = None;
        self.ignore_env = true;
    }

    /// Файл с логином и паролем (`--proxy-auth-file`).
    pub fn auth_file(&self) -> Option<std::path::PathBuf> {
        self.auth_file.as_ref().map(Into::into)
    }

    /// Задан ли хоть один флаг группы.
    pub fn any(&self) -> bool {
        self.url.is_some() || self.auth_file.is_some() || self.bypass.is_some()
    }

    /// Приоритет учётных данных: файл > `UNTRA_PROXY_PASSWORD` > URL.
    pub fn resolve(self) -> Result<Proxy, String> {
        let password = std::env::var(PASSWORD_ENV).ok().filter(|v| !v.is_empty()).filter(|_| !self.ignore_env);
        self.resolve_with(password)
    }

    fn resolve_with(self, env_password: Option<String>) -> Result<Proxy, String> {
        let Some(url) = self.url else {
            if self.auth_file.is_some() || self.bypass.is_some() {
                return Err("--proxy-auth-file and --proxy-bypass need --proxy".into());
            }
            return Ok(Proxy::default());
        };
        let bypass = self.bypass.as_deref().map(ProxyBypassRules::parse).unwrap_or_default();
        let parts = split(&url).ok_or("--proxy: a URL with http://, https://, socks5:// or socks5h:// and a host is required")?;
        let creds = if let Some(path) = &self.auth_file {
            let text = std::fs::read_to_string(path).map_err(|e| format!("--proxy-auth-file: {e}"))?;
            let line = text.lines().next().unwrap_or("");
            let (login, pass) = line.split_once(':').ok_or("--proxy-auth-file: a single login:password line is required")?;
            Some((login.to_string(), pass.to_string()))
        } else if let Some(pass) = env_password {
            let (login, _) = parts.userinfo.as_ref().ok_or_else(|| format!("{PASSWORD_ENV}: the login is taken from --proxy, there is none in the URL"))?;
            Some((decode(login), pass))
        } else {
            None
        };
        let url = match creds {
            Some((login, pass)) => format!("{}://{}:{}@{}", parts.scheme, encode(&login), encode(&pass), parts.rest),
            None => url,
        };
        Ok(Proxy { url: Some(url), bypass })
    }
}

pub(crate) struct Parts<'a> {
    pub(crate) scheme: &'a str,
    /// Логин и пароль (в записи URL) из userinfo.
    pub(crate) userinfo: Option<(&'a str, &'a str)>,
    /// Хост, порт и остаток после `userinfo@`.
    pub(crate) rest: &'a str,
}

/// Схемы флагов CLI.
const CLI_SCHEMES: [&str; 4] = ["http", "https", "socks5", "socks5h"];
/// Схемы `proxyServer` CDP: сеть поддерживает и SOCKS4 (`net/SPEC.md`).
const CDP_SCHEMES: [&str; 6] = ["http", "https", "socks4", "socks4a", "socks5", "socks5h"];

fn split(url: &str) -> Option<Parts<'_>> {
    split_schemes(url, &CLI_SCHEMES)
}

fn split_schemes<'a>(url: &'a str, schemes: &[&str]) -> Option<Parts<'a>> {
    // `\` разбор сети читает как `/` (другой хост), управляющие символы — не часть адреса.
    if url.chars().any(|c| c == '\\' || c.is_control()) {
        return None;
    }
    let (scheme, after) = url.split_once("://")?;
    if !schemes.iter().any(|s| s.eq_ignore_ascii_case(scheme)) {
        return None;
    }
    let end = after.find(['/', '?', '#']).unwrap_or(after.len());
    let (userinfo, rest) = match after[..end].rfind('@') {
        Some(at) => {
            let ui = &after[..at];
            (Some(ui.split_once(':').unwrap_or((ui, ""))), &after[at + 1..])
        }
        None => (None, after),
    };
    // Дальше хоста и порта — не больше завершающей `/`: путь, запрос и фрагмент прокси не нужны, а
    // пароль, попавший не туда (`h:3128:bob:secret`, `h:1/bob:secret`), так не пройдёт.
    let host_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    (valid_host_port(&rest[..host_end]) && matches!(&rest[host_end..], "" | "/")).then_some(Parts { scheme, userinfo, rest })
}

/// `host[:port]`: имя, IPv4 или IPv6 в скобках; порт — число 1..=65535.
fn valid_host_port(s: &str) -> bool {
    let (host, port) = if let Some(r) = s.strip_prefix('[') {
        let Some((ip, tail)) = r.split_once(']') else { return false };
        if ip.parse::<std::net::Ipv6Addr>().is_err() {
            return false;
        }
        match tail {
            "" => return true,
            t => match t.strip_prefix(':') {
                Some(p) => (ip, Some(p)),
                None => return false,
            },
        }
    } else {
        match s.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (s, None),
        }
    };
    let host_ok = s.starts_with('[') || (!host.is_empty() && host.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '.' | '_')));
    host_ok && port.is_none_or(|p| !p.is_empty() && p.len() <= 5 && p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u16>().is_ok_and(|n| n != 0))
}

/// Разбор адреса прокси флагов CLI тем же строгим `split`: для записей личностей.
pub(crate) fn parts(url: &str) -> Option<Parts<'_>> {
    split(url)
}

/// Адрес для показа: без логина и пароля, без пути; неразобранный не показывается вовсе.
pub(crate) fn redact(url: &str) -> String {
    match split(url) {
        Some(p) => format!("{}://{}{}", p.scheme, if p.userinfo.is_some() { "***@" } else { "" }, p.rest.trim_end_matches('/')),
        None => "<invalid proxy URL>".into(),
    }
}

/// Проверка адреса прокси, пришедшего не из флагов (CDP `proxyServer`); адрес в ошибке не печатается.
pub(crate) fn check_url(url: &str) -> Result<(), String> {
    split_schemes(url, &CDP_SCHEMES).map(|_| ()).ok_or_else(|| "proxy: a URL with http://, https://, socks4://, socks4a://, socks5:// or socks5h:// and a host with a numeric port is required".to_string())
}

pub(crate) fn encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())).flatten();
        match hex {
            Some(v) => {
                out.push(v);
                i += 3;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Убирает пароли из `msg` только там, где они бывают: в userinfo любого URL (`://логин:пароль@`),
/// в виде `:пароль@` для паролей известных прокси и в значении `Basic …` (Proxy-Authorization).
/// Посторонние символы вывода не трогаются, даже если пароль короткий.
pub fn scrub(msg: String, urls: &[&str]) -> String {
    let mut msg = scrub_userinfo(&msg);
    for url in urls {
        let Some((_, raw)) = split(url).and_then(|p| p.userinfo) else { continue };
        for secret in [raw.to_string(), decode(raw)] {
            if !secret.is_empty() {
                msg = msg.replace(&format!(":{secret}@"), ":***@");
            }
        }
    }
    scrub_basic(&msg)
}

/// Userinfo адресов, данных этому запуску (аргументы, строки `--file`), сырое и декодированное;
/// длинные впереди.
static KNOWN: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Запоминает userinfo входной строки: её вычищают по точному значению, и с пробелом в пароле тоже.
pub(crate) fn remember(input: &str) {
    let Some(userinfo) = input_userinfo(input) else { return };
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    for s in [userinfo.to_string(), decode(userinfo)] {
        if !s.is_empty() && !known.contains(&s) {
            known.push(s);
        }
    }
    known.sort_by_key(|s| std::cmp::Reverse(s.len()));
}

/// Userinfo строки, которая вся — адрес (или ключ с адресом).
fn input_userinfo(input: &str) -> Option<&str> {
    if let Some(i) = input.find("://") {
        let rest = &input[i + 3..];
        let auth = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
        let at = auth.rfind('@').or_else(|| (auth.contains(':') && !host_port(auth)).then(|| userinfo_end(rest)).flatten())?;
        return Some(&rest[..at]);
    }
    let (colon, at) = (input.find(':')?, userinfo_end(input)?);
    bare_credentials(input, colon, at).then(|| &input[..at])
}

/// Userinfo в адресах произвольного текста, со схемой и без неё (`логин:пароль@хост`); через неё
/// проходит каждый вывод ошибки cli. Почта и пути с `@` не меняются.
pub(crate) fn scrub_userinfo(msg: &str) -> String {
    let mut msg = msg.to_string();
    for userinfo in KNOWN.lock().unwrap_or_else(|e| e.into_inner()).iter() {
        msg = scrub_exact(&msg, userinfo);
    }
    msg.split_inclusive(char::is_whitespace).map(scrub_word).collect()
}

/// Заголовки, чьё значение — адрес или содержит его.
const ADDRESSED: [&str; 5] = ["location", "content-location", "refresh", "link", "referer"];

/// Значение заголовка для сбора (`--net-log`, `--har`, MCP): адреса — без имени и пароля ([`scrub_userinfo`]), прочее — как на
/// проводе. Странице, переходу и CDP заголовок достаётся не отсюда.
pub(crate) fn scrub_header<'a>(name: &str, value: &'a str) -> Cow<'a, str> {
    if ADDRESSED.iter().any(|n| n.eq_ignore_ascii_case(name)) { Cow::Owned(scrub_userinfo(&scrub_spaced(value))) } else { Cow::Borrowed(value) }
}

/// Имя и пароль с сырым пробелом: [`scrub_userinfo`] делит текст по пробелам, а в заголовке адрес длится и за ними. Начало — две
/// косые (у http годятся и обратные) в начале значения или после `:`, `=`, `<`, кавычки, пробела; в пути их не ищем.
fn scrub_spaced(value: &str) -> String {
    let (mut out, mut rest) = (String::with_capacity(value.len()), value);
    while let Some(i) = ["//", "/\\", "\\/", "\\\\"].iter().filter_map(|s| rest.find(s)).min() {
        let opens = rest[..i].chars().next_back().is_none_or(|c| c.is_whitespace() || matches!(c, ':' | '=' | '<' | '"' | '\''));
        let (head, tail) = rest.split_at(rest.len() - rest[i..].trim_start_matches(['/', '\\']).len());
        out.push_str(head);
        rest = tail;
        let part = &tail[..[tail.find('>'), tail.find("//")].into_iter().flatten().min().unwrap_or(tail.len())];
        let auth = &part[..part.find(['/', '\\', '?', '#']).unwrap_or(part.len())];
        // Без `@` в authority — как в [`scrub_word`].
        let at = auth.rfind('@').or_else(|| (auth.contains(':') && !host_port(auth)).then(|| userinfo_end(part)).flatten());
        if let Some(at) = at.filter(|at| opens && *at > 0) {
            out.push_str("***");
            rest = &tail[at..];
        }
    }
    out.push_str(rest);
    out
}

/// `userinfo@` по точному значению; не внутри другого слова.
fn scrub_exact(msg: &str, userinfo: &str) -> String {
    let mut out = String::with_capacity(msg.len());
    let mut done = 0;
    for (i, _) in msg.match_indices(userinfo) {
        let end = i + userinfo.len();
        let inside = msg[..i].chars().next_back().is_some_and(char::is_alphanumeric);
        if i >= done && !inside && (msg[end..].starts_with('@') || msg[end..].starts_with("%40")) {
            out.push_str(&msg[done..i]);
            out.push_str("***");
            done = end;
        }
    }
    out.push_str(&msg[done..]);
    out
}

/// Где кончается userinfo: последняя `@` или её запись `%40` (адрес, набранный с ошибкой).
fn userinfo_end(s: &str) -> Option<usize> {
    s.rfind('@').or_else(|| s.rfind("%40"))
}

/// `хост:порт` (с путём или без): хост с точкой, `localhost` или `[IPv6]`. Имя без точки перед
/// числом (`bob:12`) читается как логин с паролем.
fn host_port(s: &str) -> bool {
    let auth = &s[..s.find(['/', '?', '#']).unwrap_or(s.len())];
    let auth = auth.trim_end_matches(|c: char| !c.is_ascii_alphanumeric() && c != ']');
    auth.starts_with('[') || auth.split_once(':').is_some_and(|(host, port)| (host.contains('.') || host.eq_ignore_ascii_case("localhost")) && port.bytes().all(|b| b.is_ascii_digit()))
}

const OPENING: [char; 4] = ['"', '\'', '(', '<'];

/// `логин:пароль@` без схемы: до двоеточия не путь и не `mailto`, и это не `хост:порт/путь`.
fn bare_credentials(word: &str, colon: usize, at: usize) -> bool {
    let body = word.trim_start_matches(OPENING).trim_start_matches('=');
    let Some(login) = word.get(word.len() - body.len()..colon).filter(|l| !l.is_empty()) else { return false };
    let drive = login.len() == 1 && word[colon + 1..].starts_with(['/', '\\']);
    let path = body.find(['/', '?', '#']).is_some_and(|i| i < at - (word.len() - body.len()) && host_port(body));
    colon + 1 < at && !drive && !path && !login.contains(['/', '\\']) && !login.contains(char::is_whitespace) && !login.eq_ignore_ascii_case("mailto")
}

fn scrub_word(word: &str) -> String {
    let relative = word.trim_start_matches(OPENING);
    let relative = relative.starts_with("//").then(|| word.len() - relative.len() + 2);
    // `Refresh: 0;url=//логин:пароль@хост/`; берётся первый адрес слова: дальше бывает другой, в запросе.
    let value = ["=//", "='//", "=\"//"].iter().filter_map(|s| word.find(s).map(|i| i + s.len()));
    let start = word.find("://").map(|i| i + 3).into_iter().chain(relative).chain(value).min();
    let Some(start) = start else { return scrub_bare(word) };
    let mut out = word[..start].to_string();
    let mut rest = &word[start..];
    loop {
        let next = rest.find("://").map_or(rest.len(), |i| i + 3);
        let part = &rest[..next];
        let auth = &part[..part.find(['/', '?', '#']).unwrap_or(part.len())];
        // Без `@` в authority и не `хост:порт`: пароль с `/`, `?` или `#`.
        let at = auth.rfind('@').or_else(|| (auth.contains(':') && !host_port(auth)).then(|| userinfo_end(part)).flatten());
        match at {
            Some(at) if at > 0 => {
                out.push_str("***");
                out.push_str(&part[at..]);
            }
            _ => out.push_str(part),
        }
        rest = &rest[next..];
        if rest.is_empty() {
            return out;
        }
    }
}

fn scrub_bare(word: &str) -> String {
    match (word.find(':'), userinfo_end(word)) {
        (Some(colon), Some(at)) if bare_credentials(word, colon, at) => {
            let lead = word.len() - word.trim_start_matches(OPENING).len();
            format!("{}***{}", &word[..lead], &word[at..])
        }
        _ => word.to_string(),
    }
}

/// Позиция `Basic ` без учёта регистра (схема авторизации нечувствительна к регистру).
fn find_basic(s: &str) -> Option<usize> {
    s.as_bytes().windows(6).position(|w| w.eq_ignore_ascii_case(b"basic "))
}

fn scrub_basic(msg: &str) -> String {
    let mut out = String::with_capacity(msg.len());
    let mut rest = msg;
    while let Some(i) = find_basic(rest) {
        let (head, tail) = rest.split_at(i + 6);
        out.push_str(head);
        let end = tail.find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '='))).unwrap_or(tail.len());
        if end > 0 {
            out.push_str("***");
        }
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

impl Proxy {
    /// Сообщение без пароля этого прокси.
    pub fn scrub(&self, msg: String) -> String {
        match &self.url {
            Some(u) => scrub(msg, &[u]),
            None => msg,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(url: &str) -> ProxyArgs {
        ProxyArgs { url: Some(url.into()), ..Default::default() }
    }

    #[test]
    fn scrub_covers_case_and_raw_special_characters() {
        for scheme in ["Basic", "basic", "BASIC"] {
            let m = scrub(format!("Proxy-Authorization: {scheme} dXNlcjpwYXNz end"), &[]);
            assert!(!m.contains("dXNlcjpwYXNz") && m.ends_with("*** end"), "{m}");
        }
        for pw in ["a)b", "a>b", "a\"b", "a'b", "a)>\"'b"] {
            let m = scrub(format!("connect (http://u:{pw}@127.0.0.1:1/) failed"), &[]);
            assert_eq!(m, "connect (http://***@127.0.0.1:1/) failed", "{pw}");
        }
        assert_eq!(scrub("see \"http://h:1\" and a@b".into(), &[]), "see \"http://h:1\" and a@b");
    }

    #[test]
    fn userinfo_is_scrubbed_with_and_without_a_scheme() {
        for (text, clean) in [
            ("http://bob:PW@h/: refused", "http://***@h/: refused"),
            ("http://TOKEN@h/ and //TOKEN@h/x", "http://***@h/ and //***@h/x"),
            ("\"bob:PW@h\" does not exist", "\"***@h\" does not exist"),
            ("bob:PW%40h:3128", "***%40h:3128"),
            ("http://bob:PW%40h/x", "http://***%40h/x"),
            ("a bob:P@:PW@h b http://al:P%3AW@h:1/", "a ***@h b http://***@h:1/"),
            ("http://bob:P/W@h,http://al:PW@h", "http://***@h,http://***@h"),
            ("http://bob:12/x@h bob:12/x@h", "http://***@h ***@h"),
            ("a@b.com:PW@h -xbob:PW@h bob.s:12@h", "***@h ***@h ***@h"),
            ("//bob:PW@h/?next=http://h.test/", "//***@h/?next=http://h.test/"),
            ("0;url=//bob:PW@h/ 0;url='//bob:PW@h/' 0;url=\"//bob:PW@h/\"", "0;url=//***@h/ 0;url='//***@h/' 0;url=\"//***@h/\""),
        ] {
            assert_eq!(scrub_userinfo(text), clean, "{text}");
        }
        for same in [
            "mail bob@example.com, mailto:bob@example.com",
            "/tmp/a:b@c ./x:y@z C:\\u\\a@b dir/a:b@c",
            "localhost:3000/a@b h.test:80/a@b [::1]:80/a@b //cdn.test/a@b",
            "http://h.test:1/a@b http://localhost:3000/a@b \"http://h:1\" http://[::1]:8/a@b http://h/a@b",
            "0;url=//h.test/a@b //h.test/?next=//h.test/a@b",
        ] {
            assert_eq!(scrub_userinfo(same), same);
        }
    }

    #[test]
    fn only_headers_with_addresses_are_scrubbed() {
        let value = "http://bob:PW@h/";
        for name in ["Location", "location", "Content-Location", "Refresh", "Link", "Referer"] {
            assert_eq!(scrub_header(name, value), "http://***@h/", "{name}");
        }
        for name in ["Cookie", "Set-Cookie", "X-Location", "ETag"] {
            assert_eq!(scrub_header(name, value), value, "{name}");
        }
        // Сырые пробел и табуляция в пароле: адрес — до `/`, `?`, `#`, а не до пробела; косые — любые и сколько угодно.
        for (text, clean) in [
            ("http://bob:Pa ss@h/x y", "http://***@h/x y"),
            ("//bob:P\ta ss@h", "//***@h"),
            ("http:///bob:Pa ss@h/", "http:///***@h/"),
            ("\\\\bob:Pa ss@h\\x", "\\\\***@h\\x"),
            ("http://bob:Pa s/s@h/", "http://***@h/"),
            ("0; url=http://bob:Pa ss@h/", "0; url=http://***@h/"),
            ("<http://bob:Pa ss@h/a>; rel=x, <//al:P W@h>; title=\"a b@c\"", "<http://***@h/a>; rel=x, <//***@h>; title=\"a b@c\""),
        ] {
            assert_eq!(scrub_header("Location", text), clean, "{text}");
        }
        for same in ["http://h.test/a b@c", "/x//a b@c", "http://h.test?q=a b@c", "http://h.test:80/a b@c", "<http://h.test:80>; title=\"a b@c\""] {
            assert_eq!(scrub_header("Link", same), same);
        }
    }

    #[test]
    fn an_address_of_the_run_is_scrubbed_by_its_exact_userinfo() {
        remember("http://Kn0wn:Pa ss%40w@host.test/");
        for (text, clean) in [
            ("http://Kn0wn:Pa ss%40w@host.test/: refused", "http://***@host.test/: refused"),
            ("no file 'Kn0wn:Pa ss@w@host.test'", "no file '***@host.test'"),
        ] {
            assert_eq!(scrub_userinfo(text), clean, "{text}");
        }
    }

    #[test]
    fn url_forms() {
        for ok in ["http://h:1", "HTTPS://u:p@h", "socks5://h:1080", "socks5h://u@h:1/", "http://[::1]:8080", "http://u:p@[2001:db8::1]/", "http://proxy.example.com"] {
            assert!(args(ok).resolve_with(None).is_ok(), "{ok}");
        }
        for bad in [
            "h:1",
            "ftp://h",
            "http://",
            "http://u:p@",
            "socks4://h:1",
            "http://:80",
            "http://h:3128:bob:secret",
            "http://bob:secret%40h:3128",
            "http://h:1/bob:secret",
            "socks5://h:3128:bob:secret",
            "socks5://bob:secret%40h:3128",
            "socks5://h:1/bob:secret",
            "http://h:1?x",
            "http://h:1#x",
            "http://h:0",
            "http://h:70000",
            "http://[::1:80",
            "http://[zz]:80",
            "http://u:p@h:1/x",
            "http://bob:12\\ret@h:1",
            "http://h:1\\x",
            "http://u:p\n@h:1",
        ] {
            let e = args(bad).resolve_with(None).err().unwrap_or_default();
            assert!(!e.is_empty(), "{bad}");
        }
    }

    #[test]
    fn redact_hides_userinfo_and_unparsed_addresses() {
        assert_eq!(redact("http://u:${PW}@h:1"), "http://***@h:1");
        assert_eq!(redact("http://h:1/"), "http://h:1");
        for bad in ["http://h:3128:bob:Zq7", "http://bob:Zq7%40h:3128", "http://h:1/bob:Zq7", "bob:Zq7", "http://bob:Zq/7@h:1"] {
            assert_eq!(redact(bad), "<invalid proxy URL>", "{bad}");
        }
    }

    #[test]
    fn cdp_accepts_socks4_cli_does_not() {
        for ok in ["socks4://h:1", "socks4a://h:1", "socks4a://u@[::1]:9/", "http://h:1"] {
            assert!(check_url(ok).is_ok(), "{ok}");
        }
        for bad in ["socks4://h:1:bob:x", "socks4a://h:1/p", "ftp://h:1", "socks4://bob:12\\ret@h:1"] {
            assert!(check_url(bad).is_err(), "{bad}");
        }
        assert!(args("socks4://h:1").resolve_with(None).is_err());
        assert!(args("socks4a://h:1").resolve_with(None).is_err());
    }

    #[test]
    fn password_priority_file_env_url() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("auth");
        std::fs::write(&f, "fileuser:fi:le@pw\nlast\n").unwrap();
        let mut a = args("http://urluser:urlpw@h:1");
        let url = |a: ProxyArgs, env: Option<&str>| a.resolve_with(env.map(String::from)).unwrap().url.unwrap();
        assert_eq!(url(a.clone(), None), "http://urluser:urlpw@h:1");
        assert_eq!(url(a.clone(), Some("envpw")), "http://urluser:envpw@h:1");
        a.auth_file = Some(f.display().to_string());
        assert_eq!(url(a, Some("envpw")), "http://fileuser:fi%3Ale%40pw@h:1");
    }

    #[test]
    fn env_needs_login_and_flags_need_proxy() {
        assert!(args("http://h:1").resolve_with(Some("x".into())).is_err());
        let a = ProxyArgs { bypass: Some("a.test".into()), ..Default::default() };
        assert!(a.resolve_with(None).is_err());
        assert!(ProxyArgs::default().resolve_with(None).unwrap().url.is_none());
    }

    #[test]
    fn bad_auth_file_is_reported_without_content() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("auth");
        std::fs::write(&f, "secretwithoutcolon").unwrap();
        let mut a = args("http://h:1");
        a.auth_file = Some(f.display().to_string());
        let e = a.resolve_with(None).err().unwrap();
        assert!(!e.contains("secretwithoutcolon"), "{e}");
    }

    #[test]
    fn scrub_removes_both_forms() {
        let m = scrub("fail http://u:p%40ss@h and u:p@ss@h".into(), &["http://u:p%40ss@h:1"]);
        assert!(!m.contains("p%40ss") && !m.contains("p@ss"), "{m}");
        assert!(m.contains("***@h") && !m.contains("u:"), "{m}");
    }

    #[test]
    fn short_password_does_not_eat_other_text() {
        let m = scrub("a bad: http://u:a@h:1 failed; data a".into(), &["http://u:a@h:1"]);
        assert_eq!(m, "a bad: http://***@h:1 failed; data a");
        let m = scrub("hdr Basic dTph x a".into(), &["http://u:a@h:1"]);
        assert_eq!(m, "hdr Basic *** x a");
    }
}
