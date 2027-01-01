//! Классификатор препятствия: по общим признакам ответа сообщает, что страницы нет и почему.
//! Ничего не обходит и не повторяет. Только код, `Retry-After`, `<meta http-equiv=refresh>` на
//! себя, петля редиректов и малый текст с общими словами о проверке человека (PLAN §8).

use std::time::{SystemTime, UNIX_EPOCH};

/// Сколько байт тела смотрим.
pub const BODY_PREFIX: usize = 64 * 1024;
/// Текст короче этого — «пустая» страница для правила `meta refresh`.
const EMPTY_TEXT: usize = 200;
/// Текст короче этого — «мало текста» для слов о проверке.
const SMALL_TEXT: usize = 500;

/// Общие слова о проверке человека (в нижнем регистре).
const WORDS: &[&str] = &[
    "captcha",
    "verify you are human",
    "verify you're human",
    "are you a human",
    "подтвердите, что вы человек",
    "подтвердите, что вы не робот",
    "я не робот",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    HttpError,
    RateLimited,
    Challenge,
    CaptchaSuspected,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::HttpError => "http_error",
            Kind::RateLimited => "rate_limited",
            Kind::Challenge => "challenge",
            Kind::CaptchaSuspected => "captcha_suspected",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Obstacle {
    pub kind: Kind,
    pub status: u16,
    /// Секунды до повтора по `Retry-After`; `None` — нет заголовка или не разобран.
    pub retry_after_s: Option<u64>,
    pub url: String,
    /// Короткий общий признак.
    pub reason: String,
    /// `true` для `Challenge` и `CaptchaSuspected`.
    pub needs_human: bool,
}

/// Классификация без цепочки редиректов.
pub fn classify(
    status: u16,
    headers: &[(String, String)],
    body_prefix: &[u8],
    url: &str,
) -> Option<Obstacle> {
    classify_chain(status, headers, body_prefix, url, &[])
}

/// `redirect_urls` — URL запросов, давших редирект (как `Redirect::url`), по порядку.
pub fn classify_chain(
    status: u16,
    headers: &[(String, String)],
    body_prefix: &[u8],
    url: &str,
    redirect_urls: &[&str],
) -> Option<Obstacle> {
    let retry_after_s = header(headers, "retry-after").and_then(|v| {
        let now = header(headers, "date")
            .and_then(parse_http_date)
            .unwrap_or_else(now_unix);
        parse_retry_after(v, now)
    });
    let make = |kind: Kind, reason: &str| Obstacle {
        kind,
        status,
        retry_after_s,
        url: url.to_string(),
        reason: reason.to_string(),
        needs_human: matches!(kind, Kind::Challenge | Kind::CaptchaSuspected),
    };
    if (300..400).contains(&status) || status < 200 {
        return None;
    }
    let body = &body_prefix[..body_prefix.len().min(BODY_PREFIX)];
    let html = String::from_utf8_lossy(body);
    let doc = scan(&html);
    let words = has_words(&doc.lower);
    let small = doc.text.chars().count() < SMALL_TEXT;
    if matches!(status, 403 | 429 | 503) && small && words {
        return Some(make(
            Kind::Challenge,
            "little text with generic human-verification wording",
        ));
    }
    if (200..300).contains(&status) {
        let own = strip_fragment(url);
        if redirect_urls.iter().any(|u| strip_fragment(u) == own) {
            return Some(make(Kind::Challenge, "redirect loop to the same URL"));
        }
        if doc.text.chars().count() < EMPTY_TEXT && doc.meta_refresh_self(url) {
            return Some(make(Kind::Challenge, "meta refresh to itself"));
        }
        if small && words && doc.form_or_iframe {
            return Some(make(
                Kind::CaptchaSuspected,
                "little text, a form or iframe, and generic human-verification wording",
            ));
        }
        return None;
    }
    if status == 429 {
        return Some(make(Kind::RateLimited, "status 429"));
    }
    if status == 503 && retry_after_s.is_some() {
        return Some(make(Kind::RateLimited, "status 503 with Retry-After"));
    }
    if status >= 400 {
        return Some(make(Kind::HttpError, &format!("status {status}")));
    }
    None
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.trim())
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

fn strip_fragment(u: &str) -> &str {
    u.split('#').next().unwrap_or(u)
}

fn has_words(lower: &str) -> bool {
    WORDS.iter().any(|w| lower.contains(w))
}

/// `Retry-After` по RFC 9110 §10.2.3: секунды или HTTP-дата (разность с `now_unix`, не меньше 0).
pub fn parse_retry_after(value: &str, now_unix: i64) -> Option<u64> {
    let v = value.trim();
    if v.is_empty() {
        return None;
    }
    if v.bytes().all(|b| b.is_ascii_digit()) {
        return v.parse().ok();
    }
    let at = parse_http_date(v)?;
    Some((at - now_unix).max(0) as u64)
}

/// HTTP-дата (IMF-fixdate, RFC 850, asctime) в секундах Unix: тем же разбором, что даты кэша
/// (`HttpUtil::ParseRetryAfterHeader`, http_util.cc:370 — `Time::FromUTCString`).
pub fn parse_http_date(s: &str) -> Option<i64> {
    crate::cache::parse_date(s).map(|t| t.div_euclid(1_000_000))
}

/// Результат разбора: видимый текст, он же в нижнем регистре вместе со значениями атрибутов.
struct Scan {
    text: String,
    lower: String,
    form_or_iframe: bool,
    refresh: Vec<String>,
}

impl Scan {
    fn meta_refresh_self(&self, url: &str) -> bool {
        let base = untra_url::Url::parse(url);
        if !base.is_valid() {
            return false;
        }
        self.refresh.iter().any(|content| {
            let target = match content.to_ascii_lowercase().find("url") {
                None => return true,
                Some(i) => {
                    let rest = content[i + 3..].trim_start();
                    let Some(rest) = rest.strip_prefix('=') else {
                        return false;
                    };
                    rest.trim().trim_matches(['"', '\'']).to_string()
                }
            };
            if target.is_empty() {
                return true;
            }
            let t = untra_url::Url::join(&base, &target);
            t.is_valid() && strip_fragment(t.as_str()) == strip_fragment(base.as_str())
        })
    }
}

fn scan(html: &str) -> Scan {
    let mut out = Scan {
        text: String::new(),
        lower: String::new(),
        form_or_iframe: false,
        refresh: Vec::new(),
    };
    let mut rest = html;
    let mut skip: Option<&str> = None;
    while let Some(i) = rest.find('<') {
        if skip.is_none() {
            out.text.push_str(&rest[..i]);
            out.lower.push_str(&rest[..i].to_lowercase());
        }
        rest = &rest[i..];
        if let Some(r) = rest.strip_prefix("<!--") {
            rest = r.find("-->").map_or("", |e| &r[e + 3..]);
            continue;
        }
        let end = tag_end(rest);
        let tag = &rest[1..end.min(rest.len()).max(1)];
        rest = rest.get(end + 1..).unwrap_or("");
        let name_len = tag
            .find(|c: char| c.is_whitespace() || c == '/' || c == '>')
            .unwrap_or(tag.len());
        let name = tag[..name_len].to_ascii_lowercase();
        if let Some(s) = skip {
            if name.strip_prefix('/') == Some(s) {
                skip = None;
            }
            continue;
        }
        let attrs = attributes(&tag[name_len..]);
        for (_, v) in &attrs {
            out.lower.push(' ');
            out.lower.push_str(&v.to_lowercase());
        }
        match name.as_str() {
            "script" => skip = Some("script"),
            "style" => skip = Some("style"),
            "form" | "iframe" => out.form_or_iframe = true,
            "meta" => {
                let get = |k: &str| attrs.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
                if get("http-equiv").is_some_and(|v| v.trim().eq_ignore_ascii_case("refresh")) {
                    out.refresh.push(get("content").unwrap_or("").to_string());
                }
            }
            _ => {}
        }
        out.text.push(' ');
    }
    if skip.is_none() {
        out.text.push_str(rest);
        out.lower.push_str(&rest.to_lowercase());
    }
    out.text = out.text.split_whitespace().collect::<Vec<_>>().join(" ");
    out.lower = out.lower.split_whitespace().collect::<Vec<_>>().join(" ");
    out
}

/// Позиция закрывающей `>` с учётом кавычек (от начала `<`).
fn tag_end(s: &str) -> usize {
    let mut q: Option<char> = None;
    for (i, c) in s.char_indices().skip(1) {
        match (q, c) {
            (None, '"' | '\'') => q = Some(c),
            (Some(x), c) if c == x => q = None,
            (None, '>') => return i,
            _ => {}
        }
    }
    s.len()
}

fn attributes(s: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let b: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < b.len() {
        while i < b.len() && (b[i].is_whitespace() || b[i] == '/') {
            i += 1;
        }
        let st = i;
        while i < b.len() && !b[i].is_whitespace() && b[i] != '=' && b[i] != '/' {
            i += 1;
        }
        let name: String = b[st..i].iter().collect::<String>().to_ascii_lowercase();
        while i < b.len() && b[i].is_whitespace() {
            i += 1;
        }
        let mut val = String::new();
        if i < b.len() && b[i] == '=' {
            i += 1;
            while i < b.len() && b[i].is_whitespace() {
                i += 1;
            }
            if i < b.len() && (b[i] == '"' || b[i] == '\'') {
                let q = b[i];
                i += 1;
                while i < b.len() && b[i] != q {
                    val.push(b[i]);
                    i += 1;
                }
                i += 1;
            } else {
                while i < b.len() && !b[i].is_whitespace() {
                    val.push(b[i]);
                    i += 1;
                }
            }
        }
        if !name.is_empty() {
            out.push((name, val));
        }
    }
    out
}
