//! Правила обхода прокси: `net::ProxyHostMatchingRules` Chromium 157 (бывший
//! `ProxyBypassRules`) поверх `SchemeHostPortMatcher` и его правил.

use std::fmt;
use std::net::{IpAddr, Ipv6Addr};

use untra_profile::types::OsFamily;
use untra_url::{Url, default_port_for_scheme};

use crate::subresource::host_ip;

/// Отменяет неявные правила (`kSubtractImplicitBypasses`).
const SUBTRACT_IMPLICIT: &str = "<-loopback>";
/// Имена без точки (`kBypassSimpleHostnames`).
const SIMPLE_HOSTNAMES: &str = "<local>";
/// Разделители при разборе (`kParseRuleListDelimiterList`).
const DELIMITERS: [char; 2] = [',', ';'];
/// Разделитель в строке правил (`kPrintRuleListDelimiter`).
const PRINT_DELIMITER: char = ';';
/// Пробелы `TrimWhitespaceASCII`.
const WHITESPACE: [char; 6] = [' ', '\t', '\n', '\u{0B}', '\u{0C}', '\r'];

/// Итог правила (`SchemeHostPortMatcherResult`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Verdict {
    NoMatch,
    Include,
    Exclude,
}

#[derive(Debug, Clone)]
enum Rule {
    /// `<local>` (`BypassSimpleHostnamesRule`).
    SimpleHostnames,
    /// `<-loopback>` (`SubtractImplicitBypassesRule`).
    SubtractImplicit,
    /// `SchemeHostPortMatcherHostnamePatternRule`: схема и шаблон в нижнем
    /// регистре, порт `-1` — любой.
    HostnamePattern { scheme: String, pattern: String, port: i32 },
    /// `SchemeHostPortMatcherIPHostRule`: хост с `[]` у IPv6, порт `0` — любой.
    IpHost { scheme: String, host: String, port: u16 },
    /// `SchemeHostPortMatcherIPBlockRule`: строка правила без схемы; схема —
    /// как написана.
    IpBlock { description: String, scheme: String, prefix: IpAddr, bits: u32 },
}

impl Rule {
    /// `ParseRule` и `SchemeHostPortMatcherRule::FromUntrimmedRawString`.
    fn parse(raw: &str) -> Option<Rule> {
        let raw = raw.trim_matches(WHITESPACE);
        if raw.eq_ignore_ascii_case(SIMPLE_HOSTNAMES) {
            return Some(Rule::SimpleHostnames);
        }
        if raw.eq_ignore_ascii_case(SUBTRACT_IMPLICIT) {
            return Some(Rule::SubtractImplicit);
        }
        let (scheme, raw) = match raw.split_once("://") {
            Some(("", _)) => return None,
            Some((s, r)) => (s, r),
            None => ("", raw),
        };
        if raw.is_empty() {
            return None;
        }
        if raw.contains('/') {
            let (prefix, bits) = parse_cidr_block(raw)?;
            return Some(Rule::IpBlock { description: raw.to_string(), scheme: scheme.to_string(), prefix, bits });
        }
        if let Some((host, port)) = parse_host_and_port(raw)
            && let Some(ip) = ip_literal(host)
        {
            return Some(Rule::IpHost {
                scheme: scheme.to_ascii_lowercase(),
                host: with_brackets(ip),
                port: port.unwrap_or(0),
            });
        }
        let (raw, port) = match raw.rsplit_once(':') {
            Some((host, port)) => (host, parse_non_negative(port).filter(|p| *p <= 0xFFFF)? as i32),
            None => (raw, -1),
        };
        let pattern = if raw.starts_with('.') { format!("*{raw}") } else { raw.to_string() };
        Some(Rule::HostnamePattern {
            scheme: scheme.to_ascii_lowercase(),
            pattern: pattern.to_ascii_lowercase(),
            port,
        })
    }

    fn evaluate(&self, url: &Url, os: OsFamily) -> Verdict {
        let host = url.host();
        let hit = match self {
            Rule::SimpleHostnames => !host.contains('.') && host_ip(host).is_none(),
            Rule::SubtractImplicit => {
                return if matches_implicit(url, os) { Verdict::Exclude } else { Verdict::NoMatch };
            }
            Rule::HostnamePattern { scheme, pattern, port } => {
                (*port == -1 || effective_port(url) == *port)
                    && (scheme.is_empty() || url.protocol() == scheme)
                    && match_pattern(host, pattern)
            }
            Rule::IpHost { scheme, host: ip_host, port } => {
                (*port == 0 || effective_port(url) == i32::from(*port))
                    && (scheme.is_empty() || url.protocol() == scheme)
                    && match_pattern(host, ip_host)
            }
            Rule::IpBlock { scheme, prefix, bits, .. } => match host_ip(host) {
                Some(ip) => (scheme.is_empty() || url.protocol() == scheme) && matches_prefix(ip, *prefix, *bits),
                None => false,
            },
        };
        if hit { Verdict::Include } else { Verdict::NoMatch }
    }
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let scheme = |f: &mut fmt::Formatter<'_>, s: &str| if s.is_empty() { Ok(()) } else { write!(f, "{s}://") };
        match self {
            Rule::SimpleHostnames => f.write_str(SIMPLE_HOSTNAMES),
            Rule::SubtractImplicit => f.write_str(SUBTRACT_IMPLICIT),
            Rule::HostnamePattern { scheme: s, pattern, port } => {
                scheme(f, s)?;
                f.write_str(pattern)?;
                if *port != -1 { write!(f, ":{port}") } else { Ok(()) }
            }
            Rule::IpHost { scheme: s, host, port } => {
                scheme(f, s)?;
                f.write_str(host)?;
                if *port != 0 { write!(f, ":{port}") } else { Ok(()) }
            }
            Rule::IpBlock { description, .. } => f.write_str(description),
        }
    }
}

/// Правила обхода прокси (`ProxyHostMatchingRules`): URL, к которому подходит
/// правило, идёт напрямую. Правила проверяются с последнего; без совпадения —
/// неявные правила: localhost, loopback, link-local (`MatchesImplicitRules`).
#[derive(Debug, Clone, Default)]
pub struct ProxyBypassRules {
    rules: Vec<Rule>,
}

impl ProxyBypassRules {
    /// Разбор списка через `,` или `;` (`ParseFromString`); неразобранные
    /// правила пропускаются.
    pub fn parse(raw: &str) -> ProxyBypassRules {
        let mut rules = ProxyBypassRules::default();
        for token in raw.split(DELIMITERS).filter(|t| !t.is_empty()) {
            rules.add_rule(token);
        }
        rules
    }

    /// Правило в конец (`AddRuleFromString`); `false` — не разобрано.
    pub fn add_rule(&mut self, raw: &str) -> bool {
        match Rule::parse(raw) {
            Some(rule) => {
                self.rules.push(rule);
                true
            }
            None => false,
        }
    }

    /// `<local>` в начало (`PrependRuleToBypassSimpleHostnames`).
    pub fn prepend_rule_to_bypass_simple_hostnames(&mut self) {
        self.rules.insert(0, Rule::SimpleHostnames);
    }

    /// `<-loopback>` в конец (`AddRulesToSubtractImplicit`).
    pub fn add_rules_to_subtract_implicit(&mut self) {
        self.rules.push(Rule::SubtractImplicit);
    }

    /// Строка правил, отменяющих неявные (`GetRulesToSubtractImplicit`).
    pub fn rules_to_subtract_implicit() -> String {
        let mut rules = ProxyBypassRules::default();
        rules.add_rules_to_subtract_implicit();
        rules.to_string()
    }

    /// Правила в каноническом написании (`rules()[i]->ToString()`).
    pub fn rules(&self) -> Vec<String> {
        self.rules.iter().map(Rule::to_string).collect()
    }

    /// Идёт ли `url` мимо прокси у Chrome на `os` (`Matches`): `loopback` и
    /// `loopback.` — неявные правила только на Windows. Недействительный URL —
    /// нет.
    pub fn matches(&self, url: &Url, os: OsFamily) -> bool {
        if !url.is_valid() {
            return false;
        }
        match self.rules.iter().rev().map(|r| r.evaluate(url, os)).find(|v| *v != Verdict::NoMatch) {
            Some(v) => v == Verdict::Include,
            None => matches_implicit(url, os),
        }
    }
}

/// Каждое правило и `;` после него (`ToString`).
impl fmt::Display for ProxyBypassRules {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for rule in &self.rules {
            write!(f, "{rule}{PRINT_DELIMITER}")?;
        }
        Ok(())
    }
}

/// Равны, когда равны строки правил по порядку.
impl PartialEq for ProxyBypassRules {
    fn eq(&self, other: &ProxyBypassRules) -> bool {
        self.rules() == other.rules()
    }
}

impl Eq for ProxyBypassRules {}

/// `MatchesImplicitRules`.
fn matches_implicit(url: &Url, os: OsFamily) -> bool {
    let host = url.host();
    is_localhost(host)
        || is_ipv4_mapped_loopback(host)
        || is_link_local(host)
        || (os == OsFamily::Windows && (host == "loopback" || host == "loopback."))
}

/// `HostStringIsLocalhost`: loopback-адрес или `localhost`, `*.localhost`.
fn is_localhost(host: &str) -> bool {
    match host_ip(host) {
        Some(IpAddr::V4(v4)) => v4.octets()[0] == 127,
        Some(IpAddr::V6(v6)) => v6 == Ipv6Addr::LOCALHOST,
        None => {
            let h = host.strip_suffix('.').unwrap_or(host);
            h.eq_ignore_ascii_case("localhost")
                || (h.len() >= ".localhost".len()
                    && h.as_bytes()[h.len() - ".localhost".len()..].eq_ignore_ascii_case(b".localhost"))
        }
    }
}

fn is_ipv4_mapped_loopback(host: &str) -> bool {
    host.starts_with("[::ffff")
        && matches!(host_ip(host), Some(IpAddr::V6(v6)) if v6.to_ipv4_mapped().is_some_and(|v4| v4.octets()[0] == 127))
}

/// `IsLinkLocalIP`: 169.254/16 (и в виде IPv4-mapped), fe80::/10.
fn is_link_local(host: &str) -> bool {
    if !(host.starts_with("169.254.") || host.starts_with('[')) {
        return false;
    }
    match host_ip(host) {
        Some(IpAddr::V4(v4)) => v4.octets()[..2] == [169, 254],
        Some(IpAddr::V6(v6)) => match v6.to_ipv4_mapped() {
            Some(v4) => v4.octets()[..2] == [169, 254],
            None => v6.octets()[0] == 0xFE && v6.octets()[1] & 0xC0 == 0x80,
        },
        None => false,
    }
}

/// `GURL::EffectiveIntPort`: порт URL или порт схемы, `-1` — неизвестен.
fn effective_port(url: &Url) -> i32 {
    if url.has_port() { i32::from(url.port()) } else { default_port_for_scheme(url.protocol().as_bytes()) }
}

/// `IPAddress::AssignFromIPLiteral`: с `:` — IPv6 (без скобок), иначе IPv4 в
/// любой записи URL (`IPv4AddressToNumber`: восьмеричная, шестнадцатеричная,
/// меньше четырёх частей).
fn ip_literal(s: &str) -> Option<IpAddr> {
    if s.contains(':') {
        return match url::Host::parse(&format!("[{s}]")) {
            Ok(url::Host::Ipv6(v6)) => Some(IpAddr::V6(v6)),
            _ => None,
        };
    }
    // Символы вне IPv4 — не адрес и для Chrome; разбор хоста URL иначе
    // раскрыл бы `%` и IDNA.
    if !s.bytes().all(|c| c.is_ascii_hexdigit() || matches!(c, b'.' | b'x' | b'X')) {
        return None;
    }
    match url::Host::parse(s) {
        Ok(url::Host::Ipv4(v4)) => Some(IpAddr::V4(v4)),
        _ => None,
    }
}

/// Хост URL для адреса (`AddBracketsIfIPv6`, `IPAddress::ToString`).
fn with_brackets(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => url::Host::<&str>::Ipv6(v6).to_string(),
    }
}

/// `ParseHostAndPort` (`url::ParseAuthority` особого URL): хост без `[]` и
/// порт, если есть.
fn parse_host_and_port(input: &str) -> Option<(&str, Option<u16>)> {
    if input.is_empty() || input.contains('@') {
        return None;
    }
    let b = input.as_bytes();
    let ipv6_end = b.iter().rposition(|c| *c == b']').map_or(if b[0] == b'[' { b.len() as isize } else { -1 }, |i| i as isize);
    let (host, port) = match b.iter().rposition(|c| *c == b':') {
        Some(colon) if colon as isize > ipv6_end => {
            let port = &input[colon + 1..];
            if port.is_empty() {
                return None;
            }
            (&input[..colon], Some(parse_port(port)?))
        }
        _ => (input, None),
    };
    if host.is_empty() {
        return None;
    }
    let host = match host.strip_prefix('[') {
        Some(inner) => match inner.strip_suffix(']') {
            Some(v6) if matches!(url::Host::parse(host), Ok(url::Host::Ipv6(_))) => v6,
            _ => return None,
        },
        None => host,
    };
    Some((host, port))
}

/// `url::ParsePort`: цифры, ведущие нули, не больше 65535.
fn parse_port(s: &str) -> Option<u16> {
    let digits = s.trim_start_matches('0');
    if digits.is_empty() {
        return Some(0);
    }
    if digits.len() > 5 || !digits.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    digits.parse::<u32>().ok().and_then(|p| u16::try_from(p).ok())
}

/// `ParseInt32`/`ParseUint32` с `NON_NEGATIVE`: только цифры, без знака.
fn parse_non_negative(s: &str) -> Option<u32> {
    if s.is_empty() || !s.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    s.parse::<u32>().ok().filter(|v| i32::try_from(*v).is_ok())
}

/// `ParseCIDRBlock`: `адрес/длина`, части без пробелов по краям.
fn parse_cidr_block(s: &str) -> Option<(IpAddr, u32)> {
    let mut parts = s.split('/');
    let (Some(ip), Some(bits), None) = (parts.next(), parts.next(), parts.next()) else {
        return None;
    };
    let ip = ip_literal(ip.trim_matches(WHITESPACE))?;
    let bits = parse_non_negative(bits.trim_matches(WHITESPACE))?;
    let width = if ip.is_ipv4() { 32 } else { 128 };
    (bits <= width).then_some((ip, bits))
}

/// `IPAddressMatchesPrefix`: IPv4 с IPv6 — через IPv4-mapped.
fn matches_prefix(ip: IpAddr, prefix: IpAddr, bits: u32) -> bool {
    let (ip, prefix, bits) = match (ip, prefix) {
        (IpAddr::V4(a), IpAddr::V4(p)) => return prefix_check(&a.octets(), &p.octets(), bits),
        (IpAddr::V6(a), IpAddr::V6(p)) => (a, p, bits),
        (IpAddr::V4(a), IpAddr::V6(p)) => (a.to_ipv6_mapped(), p, bits),
        (IpAddr::V6(a), IpAddr::V4(p)) => (a, p.to_ipv6_mapped(), bits + 96),
    };
    prefix_check(&ip.octets(), &prefix.octets(), bits)
}

fn prefix_check(ip: &[u8], prefix: &[u8], bits: u32) -> bool {
    let full = (bits / 8) as usize;
    if ip[..full] != prefix[..full] {
        return false;
    }
    let rest = bits % 8;
    rest == 0 || {
        let mask = 0xFFu8 << (8 - rest);
        ip[full] & mask == prefix[full] & mask
    }
}

/// Предел вложенности `MatchPatternT` (`kMaxDepth`).
const MAX_PATTERN_DEPTH: u32 = 16;

/// `base::MatchPattern`: `*` — любые символы, `?` — ноль или один, `\` —
/// экранирует следующий символ; с учётом регистра.
fn match_pattern(eval: &str, pattern: &str) -> bool {
    let eval: Vec<char> = eval.chars().collect();
    let pattern: Vec<char> = pattern.chars().collect();
    match_at(&eval, &pattern, 0)
}

fn is_wildcard(c: char) -> bool {
    c == '*' || c == '?'
}

fn eat_wildcards(pattern: &mut &[char]) {
    while let [c, rest @ ..] = *pattern
        && is_wildcard(*c)
    {
        *pattern = rest;
    }
}

/// `EatSameChars`: общий префикс до неэкранированной звёздочки или `?`.
fn eat_same_chars(pattern: &mut &[char], eval: &mut &[char]) {
    let mut escape: Option<&[char]> = None;
    while let ([p, p_rest @ ..], [e, e_rest @ ..]) = (*pattern, *eval) {
        if escape.is_none() && is_wildcard(*p) {
            return;
        }
        if escape.is_none() && *p == '\\' {
            escape = Some(*pattern);
            *pattern = p_rest;
            continue;
        }
        if p == e {
            *pattern = p_rest;
            *eval = e_rest;
            escape = None;
        } else {
            if let Some(at) = escape {
                *pattern = at;
            }
            return;
        }
    }
}

fn match_at(mut eval: &[char], mut pattern: &[char], depth: u32) -> bool {
    if depth > MAX_PATTERN_DEPTH {
        return false;
    }
    eat_same_chars(&mut pattern, &mut eval);
    if eval.is_empty() {
        eat_wildcards(&mut pattern);
        return pattern.is_empty();
    }
    let Some((first, mut next_pattern)) = pattern.split_first() else {
        return false;
    };
    if *first == '?'
        && (match_at(eval, next_pattern, depth + 1) || match_at(&eval[1..], next_pattern, depth + 1))
    {
        return true;
    }
    if *first == '*' {
        eat_wildcards(&mut next_pattern);
        while !eval.is_empty() {
            if match_at(eval, next_pattern, depth + 1) {
                return true;
            }
            eval = &eval[1..];
        }
        eat_wildcards(&mut pattern);
        return pattern.is_empty();
    }
    false
}

#[cfg(test)]
mod tests {
    //! `proxy_host_matching_rules_unittest.cc` Chromium 157.
    use super::*;

    /// Не Windows (`BUILDFLAG(IS_WIN)` в Chromium ложен): имена `loopback` — обычные.
    const OS: OsFamily = OsFamily::Linux;

    fn m(rules: &ProxyBypassRules, url: &str) -> bool {
        rules.matches(&Url::parse(url), OS)
    }

    fn one(raw: &str, canonical: &str) -> ProxyBypassRules {
        let rules = ProxyBypassRules::parse(raw);
        assert_eq!(rules.rules(), [canonical]);
        rules
    }

    fn expect_hosts(rules: &ProxyBypassRules, os: OsFamily, hosts: &[&str], matches: bool, inverted: &[&str]) {
        for scheme in ["http://", "https://", "ftp://"] {
            for host in hosts {
                let url = format!("{scheme}{host}");
                assert_eq!(rules.matches(&Url::parse(&url), os), matches != inverted.contains(host), "{url}");
            }
        }
    }

    const LOCALHOST: &[&str] = &[
        "localhost",
        "localhost.",
        "foo.localhost",
        "127.0.0.1",
        "127.100.0.2",
        "[::1]",
        "[::0:FFFF:127.0.0.1]",
        "[::fFfF:127.100.0.0]",
        "[0::ffff:7f00:1]",
    ];
    const LINK_LOCAL: &[&str] = &["169.254.3.2", "169.254.100.1", "[FE80::8]", "[fe91::1]", "[::ffff:169.254.3.2]"];
    const MISC: &[&str] = &[
        "192.168.0.1",
        "170.254.0.0",
        "128.0.0.1",
        "[::2]",
        "[FD80::1]",
        "foo",
        "www.example3.com",
        "[::ffff:128.0.0.1]",
        "[::ffff:126.100.0.0]",
        "[::ffff::ffff:127.0.0.1]",
        "[::ffff:0:127.0.0.1]",
        "[::127.0.0.1]",
    ];
    const LOOPBACK_NAMES: &[&str] = &["loopback", "loopback."];

    fn localhost(rules: &ProxyBypassRules, matches: bool, inverted: &[&str]) {
        expect_hosts(rules, OS, LOCALHOST, matches, inverted);
        expect_hosts(rules, OsFamily::Windows, LOCALHOST, matches, inverted);
        expect_hosts(rules, OsFamily::Windows, LOOPBACK_NAMES, matches, inverted);
    }

    fn link_local(rules: &ProxyBypassRules, matches: bool) {
        expect_hosts(rules, OS, LINK_LOCAL, matches, &[]);
    }

    fn misc(rules: &ProxyBypassRules, matches: bool, inverted: &[&str]) {
        expect_hosts(rules, OS, MISC, matches, inverted);
        expect_hosts(rules, OS, LOOPBACK_NAMES, matches, inverted);
        expect_hosts(rules, OsFamily::Windows, MISC, matches, inverted);
    }

    #[test]
    fn basic_host() {
        let r = one("wWw.gOogle.com", "www.google.com");
        assert!(m(&r, "http://www.google.com"));
        assert!(m(&r, "ftp://www.google.com:99"));
        assert!(m(&r, "https://www.google.com:81"));
        assert!(!m(&r, "http://foo.www.google.com"));
        assert!(!m(&r, "http://xxx.google.com"));
        assert!(!m(&r, "http://google.com"));
        assert!(!m(&r, "http://www.google.com.baz.org"));
    }

    #[test]
    fn basic_domain() {
        let r = one(".gOOgle.com", "*.google.com");
        assert!(m(&r, "http://www.google.com"));
        assert!(m(&r, "ftp://www.google.com:99"));
        assert!(m(&r, "https://a.google.com:81"));
        assert!(m(&r, "http://foo.google.com/x/y?q"));
        assert!(m(&r, "http://foo:bar@baz.google.com#x"));
        assert!(!m(&r, "http://google.com"));
        assert!(!m(&r, "http://foo.google.com.baz.org"));
    }

    #[test]
    fn basic_domain_with_port() {
        let r = one("*.GOOGLE.com:80", "*.google.com:80");
        assert!(m(&r, "http://www.google.com"));
        assert!(m(&r, "ftp://www.google.com:80"));
        assert!(m(&r, "https://a.google.com:80?x"));
        assert!(!m(&r, "http://google.com"));
        assert!(!m(&r, "http://foo.google.com.baz.org"));
        assert!(!m(&r, "http://www.google.com:90"));
        assert!(!m(&r, "https://www.google.com"));
    }

    #[test]
    fn match_all() {
        let r = one("*", "*");
        assert!(m(&r, "http://www.google.com"));
        assert!(m(&r, "ftp://www.foobar.com:99"));
        assert!(m(&r, "https://a.google.com:80?x"));
    }

    #[test]
    fn wildcard_at_start() {
        let r = one("*.org:443", "*.org:443");
        assert!(m(&r, "http://www.google.org:443"));
        assert!(m(&r, "https://www.google.org"));
        assert!(!m(&r, "http://www.google.org"));
        assert!(!m(&r, "https://www.google.com"));
        assert!(!m(&r, "https://www.google.org.com"));
    }

    #[test]
    fn invalid_port() {
        let mut r = ProxyBypassRules::default();
        assert!(r.add_rule("*.org:443"));
        assert!(!r.add_rule("*.com:+443"));
        assert!(!r.add_rule("*.com:-443"));
    }

    #[test]
    fn ipv4_address() {
        let r = one("192.168.1.1", "192.168.1.1");
        assert!(m(&r, "http://192.168.1.1"));
        assert!(m(&r, "https://192.168.1.1:90"));
        assert!(!m(&r, "http://www.google.com"));
        assert!(!m(&r, "http://sup.192.168.1.1"));
        let r = one("192.168.1.1:33", "192.168.1.1:33");
        assert!(m(&r, "http://192.168.1.1:33"));
        assert!(!m(&r, "http://www.google.com"));
        assert!(!m(&r, "http://192.168.1.1"));
        assert!(!m(&r, "http://sup.192.168.1.1:33"));
    }

    #[test]
    fn ipv6_address() {
        let r = one("[3ffe:2a00:100:7031:0:0::1]", "[3ffe:2a00:100:7031::1]");
        assert!(m(&r, "http://[3ffe:2a00:100:7031::1]"));
        assert!(m(&r, "http://[3ffe:2a00:100:7031::1]:33"));
        assert!(!m(&r, "http://www.google.com"));
        assert!(!m(&r, "http://sup.192.168.1.1:33"));
        let r = one("[3ffe:2a00:100:7031::1]:33", "[3ffe:2a00:100:7031::1]:33");
        assert!(m(&r, "http://[3ffe:2a00:100:7031::1]:33"));
        assert!(!m(&r, "http://[3ffe:2a00:100:7031::1]"));
        assert!(!m(&r, "http://www.google.com"));
    }

    #[test]
    fn http_only() {
        let r = one("http://www.google.com", "http://www.google.com");
        assert!(m(&r, "http://www.google.com/foo"));
        assert!(m(&r, "http://www.google.com:99"));
        assert!(!m(&r, "https://www.google.com"));
        assert!(!m(&r, "ftp://www.google.com"));
        assert!(!m(&r, "http://foo.www.google.com"));
        assert!(!m(&r, "http://www.google.com.org"));
        let r = one("http://*www.google.com", "http://*www.google.com");
        assert!(m(&r, "http://www.google.com/foo"));
        assert!(m(&r, "http://www.google.com:99"));
        assert!(m(&r, "http://foo.www.google.com"));
        assert!(!m(&r, "https://www.google.com"));
        assert!(!m(&r, "ftp://www.google.com"));
        assert!(!m(&r, "http://www.google.com.org"));
    }

    #[test]
    fn does_not_use_suffix_matching() {
        let r = ProxyBypassRules::parse("foo1.com, .foo2.com, 192.168.1.1, *foobar.com:80, *.foo, http://baz, <local>");
        assert_eq!(
            r.rules(),
            ["foo1.com", "*.foo2.com", "192.168.1.1", "*foobar.com:80", "*.foo", "http://baz", "<local>"]
        );
        assert!(m(&r, "http://foo1.com"));
        assert!(!m(&r, "http://aaafoo1.com"));
        assert!(!m(&r, "http://aaafoo1.com.net"));
    }

    #[test]
    fn multiple_rules() {
        let r = ProxyBypassRules::parse(".google.com , .foobar.com:30");
        assert_eq!(r.rules().len(), 2);
        assert!(m(&r, "http://baz.google.com:40"));
        assert!(!m(&r, "http://google.com:40"));
        assert!(m(&r, "http://bar.foobar.com:30"));
        assert!(!m(&r, "http://bar.foobar.com"));
        assert!(!m(&r, "http://bar.foobar.com:33"));
    }

    #[test]
    fn bad_inputs() {
        let mut r = ProxyBypassRules::default();
        for bad in ["://", "  ", "http://", "*.foo.com:-34"] {
            assert!(!r.add_rule(bad), "{bad}");
        }
        assert!(r.rules().is_empty());
    }

    #[test]
    fn equals() {
        assert_eq!(ProxyBypassRules::parse("foo1.com, .foo2.com"), ProxyBypassRules::parse("foo1.com,.FOo2.com"));
        assert_ne!(ProxyBypassRules::parse(".foo2.com"), ProxyBypassRules::parse("foo1.com,.FOo2.com"));
    }

    #[test]
    fn match_simple_hostnames() {
        let r = ProxyBypassRules::parse("<-loopback>; <local>");
        assert_eq!(r.rules(), ["<-loopback>", "<local>"]);
        assert!(m(&r, "http://example/"));
        assert!(!m(&r, "http://example./"));
        assert!(!m(&r, "http://example.com/"));
        assert!(!m(&r, "http://[dead::beef]/"));
        assert!(!m(&r, "http://192.168.1.1/"));
        expect_hosts(&r, OS, LOCALHOST, false, &["localhost"]);
        // Без точки: `<local>` (последнее правило) раньше `<-loopback>`.
        expect_hosts(&r, OsFamily::Windows, LOOPBACK_NAMES, false, &["loopback"]);
        link_local(&r, false);
        misc(&r, false, &["foo", "loopback"]);
    }

    #[test]
    fn cidr_ipv4() {
        let r = one("192.168.1.1/16", "192.168.1.1/16");
        assert!(m(&r, "http://192.168.1.1"));
        assert!(m(&r, "ftp://192.168.4.4"));
        assert!(m(&r, "https://192.168.0.0:81"));
        assert!(m(&r, "http://[::ffff:192.168.11.11]"));
        assert!(!m(&r, "http://foobar.com"));
        assert!(!m(&r, "http://192.169.1.1"));
        assert!(!m(&r, "http://xxx.192.168.1.1"));
        assert!(!m(&r, "http://192.168.1.1.xx"));
    }

    #[test]
    fn cidr_ipv6() {
        let r = one("a:b:c:d::/48", "a:b:c:d::/48");
        assert!(m(&r, "http://[A:b:C:9::]"));
        assert!(!m(&r, "http://foobar.com"));
        assert!(!m(&r, "http://192.169.1.1"));
        let r = ProxyBypassRules::parse("::ffff:192.168.1.1/112");
        assert!(m(&r, "http://[::ffff:192.168.1.3]"));
        assert!(m(&r, "http://192.168.11.11"));
        assert!(!m(&r, "http://10.10.1.1"));
        let r = ProxyBypassRules::parse("::fffe:192.168.1.1/112");
        assert!(m(&r, "http://[::fffe:192.168.1.3]"));
        assert!(!m(&r, "http://[::ffff:192.168.1.3]"));
        assert!(!m(&r, "http://192.168.11.11"));
        assert!(!m(&r, "http://10.10.1.1"));
    }

    #[test]
    fn bracketed_ipv6_range() {
        assert!(ProxyBypassRules::parse("[a:b:c:d::]/48").rules().is_empty());
    }

    #[test]
    fn default_implicit_rules() {
        let r = ProxyBypassRules::default();
        assert_eq!(r.to_string(), "");
        localhost(&r, true, &[]);
        link_local(&r, true);
        misc(&r, false, &[]);
    }

    #[test]
    fn negative_win_loopback() {
        let r = ProxyBypassRules::parse("www.example.com;<-loopback>");
        assert_eq!(r.rules(), ["www.example.com", "<-loopback>"]);
        localhost(&r, false, &[]);
        link_local(&r, false);
        misc(&r, false, &[]);
        assert!(m(&r, "http://www.example.com/"));
    }

    #[test]
    fn remove_implicit_and_add_localhost() {
        let r = ProxyBypassRules::parse("<-loopback>; localhost");
        assert_eq!(r.rules(), ["<-loopback>", "localhost"]);
        localhost(&r, false, &["localhost"]);
        link_local(&r, false);
        misc(&r, false, &[]);
    }

    #[test]
    fn add_localhost_then_remove_implicit() {
        let r = ProxyBypassRules::parse("localhost; <-loopback>");
        assert_eq!(r.rules(), ["localhost", "<-loopback>"]);
        localhost(&r, false, &[]);
        link_local(&r, false);
        misc(&r, false, &[]);
    }

    #[test]
    fn subtract_implicit() {
        let mut r = ProxyBypassRules::parse("foo");
        r.add_rules_to_subtract_implicit();
        assert_eq!(r.rules(), ["foo", "<-loopback>"]);
        assert_eq!(ProxyBypassRules::rules_to_subtract_implicit(), "<-loopback>;");
    }

    #[test]
    fn loopback_and_local_case_insensitive() {
        let r = ProxyBypassRules::parse("<Local>; <-LoopBacK>; <LoCaL>; <-LoOpBack>");
        assert_eq!(r.rules(), ["<local>", "<-loopback>", "<local>", "<-loopback>"]);
    }

    #[test]
    fn prepend_simple_hostnames() {
        let mut r = ProxyBypassRules::parse("<-loopback>");
        r.prepend_rule_to_bypass_simple_hostnames();
        assert_eq!(r.to_string(), "<local>;<-loopback>;");
    }

    #[test]
    fn pattern_semantics() {
        // `?` — ноль или один символ, `\` экранирует.
        for (eval, pattern, hit) in [
            ("ab", "a?b", true),
            ("axb", "a?b", true),
            ("axxb", "a?b", false),
            ("a*b", "a\\*b", true),
            ("axb", "a\\*b", false),
            ("abc", "*c", true),
            ("", "**", true),
        ] {
            assert_eq!(match_pattern(eval, pattern), hit, "{eval} {pattern}");
        }
    }
}
