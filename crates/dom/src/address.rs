//! Адрес документа: происхождение, «потенциально надёжный» URL (Secure Contexts),
//! части URL для `Location`. Разбор и сериализация — крейт `untra-url` (Blink `KURL`).

use encoding_rs::{Encoding, EncoderResult, ISO_2022_JP, UTF_8};
use std::borrow::Cow;
use untra_url::{Origin, Url, url_utils};

/// URL не разобрался (`!KURL::IsValid()`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct InvalidUrl;

/// Граница с `page`: URL крейта `url` → `Url` Blink по сериализации.
pub(crate) fn from_boundary(u: &url::Url) -> Url {
    Url::parse(u.as_str())
}

/// Граница с `page`: `Url` Blink → URL крейта `url` по сериализации (`None` — не разобрался).
pub(crate) fn to_boundary(u: &Url) -> Option<url::Url> {
    url::Url::parse(u.as_str()).ok()
}

/// HTML «encoding-parsing a URL»: `input` относительно `base`, запрос — в кодировке документа
/// `encoding` (её «output encoding»: UTF-16 и `replacement` — UTF-8), как Blink
/// `KURL(base, input, TextEncoding)`. Кодировка действует только у `http(s)`, `file`, `ftp`
/// (`ws(s)` и неспециальные — UTF-8). `untra-url` разбирает запрос только в UTF-8 (долг в его
/// SPEC), поэтому запрос вырезается из ввода и ставится после разбора уже закодированным.
pub(crate) fn encoding_parse(base: Option<&Url>, input: &str, encoding: &'static Encoding) -> Result<Url, InvalidUrl> {
    let url = encoding_join(base, input, encoding);
    if url.is_valid() { Ok(url) } else { Err(InvalidUrl) }
}

/// Как [`encoding_parse`], но невалидный URL возвращается как есть (`KURL` с `IsValid() == false`).
pub(crate) fn encoding_join(base: Option<&Url>, input: &str, encoding: &'static Encoding) -> Url {
    let null = Url::null();
    let base = base.unwrap_or(&null);
    let url = Url::join(base, input);
    if !url.is_valid() {
        return url;
    }
    let enc = encoding.output_encoding();
    if enc == UTF_8 || !matches!(url.protocol(), "http" | "https" | "ftp" | "file") {
        return url;
    }
    let clean: String = input.chars().filter(|c| !matches!(c, '\t' | '\r' | '\n')).collect();
    let frag = clean.find('#').unwrap_or(clean.len());
    let Some(q) = clean[..frag].find('?') else {
        return url;
    };
    let stripped = format!("{}{}", &clean[..q], &clean[frag..]);
    let mut out = Url::join(base, &stripped);
    if !out.is_valid() {
        return url;
    }
    let encoded = encode_query(&clean[q + 1..frag], enc);
    let mut query = String::from("?");
    for &b in encoded.iter() {
        if b.is_ascii() {
            query.push(b as char);
        } else {
            query.push_str(&format!("%{b:02X}"));
        }
    }
    out.set_query(Some(&query));
    out
}

/// Encoding «encode or fail» по частям запроса: байты кодировки; незакодируемый символ (у
/// ISO-2022-JP ещё U+000E, U+000F, U+001B — как U+FFFD) — `%26%23<десятичный код>%3B`, уже
/// процентно-закодированным (WHATWG URL «percent-encode after encoding», шаг ошибки): `%` в
/// наборе кодирования запроса нет, `url` оставит эти байты как есть.
fn encode_query<'a>(s: &'a str, enc: &'static Encoding) -> Cow<'a, [u8]> {
    if s.is_ascii() && (enc != ISO_2022_JP || !s.bytes().any(|b| matches!(b, 0x0E | 0x0F | 0x1B))) {
        return Cow::Borrowed(s.as_bytes());
    }
    let mut encoder = enc.new_encoder();
    let mut out = Vec::with_capacity(s.len() * 2);
    let mut rest = s;
    loop {
        let need = encoder.max_buffer_length_from_utf8_without_replacement(rest.len()).unwrap_or(rest.len() * 8 + 8);
        out.reserve(need);
        let (result, read) = encoder.encode_from_utf8_to_vec_without_replacement(rest, &mut out, true);
        rest = &rest[read..];
        match result {
            EncoderResult::InputEmpty => return Cow::Owned(out),
            EncoderResult::OutputFull => {}
            EncoderResult::Unmappable(c) => out.extend_from_slice(format!("%26%23{}%3B", u32::from(c)).as_bytes()),
        }
    }
}

/// Secure Contexts §3.2 «Is url potentially trustworthy?» (HTML «secure context»
/// для документа верхнего уровня — по его URL создания): `about:blank`,
/// `about:srcdoc`, `data:` — да; иначе по происхождению (§3.1): `https`, `wss`,
/// `file`, `localhost` и `*.localhost` (как `net::IsLocalHostname` Chromium, без учёта
/// регистра и точки в конце), `127.0.0.0/8`, `::1`; непрозрачное — нет. Решает
/// происхождение, а не схема и хост самого URL: `blob:https://a.test/x` — да.
pub fn is_potentially_trustworthy(url: &url::Url) -> bool {
    trustworthy(&from_boundary(url))
}

pub(crate) fn trustworthy(url: &Url) -> bool {
    match url.protocol() {
        "about" => return matches!(url.path(), "blank" | "srcdoc"),
        "data" => return true,
        // Blink: происхождение `file:` — кортеж со схемой `file` (§3.1 шаг «file»).
        "file" => return true,
        _ => {}
    }
    // §3.1 по происхождению URL: у `blob:` — происхождение URL в его пути.
    let Origin::Tuple { scheme, host, .. } = Origin::from_url(url) else {
        return false;
    };
    if matches!(scheme.as_str(), "https" | "wss" | "file") {
        return true;
    }
    if let Ok(a) = host.parse::<std::net::Ipv4Addr>() {
        return a.octets()[0] == 127;
    }
    if let Some(v6) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        return v6.parse::<std::net::Ipv6Addr>().is_ok_and(|a| a.is_loopback());
    }
    let d = host.strip_suffix('.').unwrap_or(&host).to_ascii_lowercase();
    d == "localhost" || d.ends_with(".localhost")
}

/// Происхождение URL строкой, как `SecurityOrigin::Create(url)->ToString()` Blink
/// (`Location.origin`, `URL.origin`): кортеж — `схема://хост[:порт]`; `file:` —
/// `file://`; непрозрачное (`about:`, `data:`) — `null`.
pub(crate) fn url_origin(url: &Url) -> String {
    Origin::from_url(url).serialize()
}

/// Происхождение документа строкой (`window.origin`): как [`url_origin`], но
/// документ `file:` — `null`: Chrome по умолчанию не даёт локальным документам
/// доступа друг к другу (`BlockLocalAccessFromLocalOrigin`, `SerializesAsNull`).
/// Документ `about:blank` верхнего уровня без создателя — новое непрозрачное.
pub(crate) fn document_origin(url: &Url) -> String {
    if url.protocol() == "file" {
        return "null".into();
    }
    url_origin(url)
}

/// `Location.host`: хост и порт, если он не по умолчанию.
pub(crate) fn host(url: &Url) -> String {
    url_utils::host(url)
}

/// URL равны без фрагментов (`KURL::EqualIgnoringFragmentIdentifier`).
pub(crate) fn equal_except_fragment(a: &Url, b: &Url) -> bool {
    let cut = |u: &Url| u.as_str().split('#').next().unwrap_or_default().to_owned();
    cut(a) == cut(b)
}

#[cfg(test)]
mod tests {
    use super::encoding_parse;
    use encoding_rs::{EUC_KR, ISO_2022_JP, SHIFT_JIS, UTF_16LE, UTF_8};
    use untra_url::Url;

    #[test]
    fn query_in_document_encoding() {
        let base = Url::parse("https://example.com/a/");
        let p = |input: &str, enc| encoding_parse(Some(&base), input, enc).unwrap().as_str().to_string();
        // U+00A5 в Shift_JIS — 0x5C (`\` вне набора кодирования запроса); в пути — всегда UTF-8.
        assert_eq!(p("/\u{A5}?\u{A5}", SHIFT_JIS), "https://example.com/%C2%A5?\\");
        assert_eq!(p("?\u{A5}", UTF_8), "https://example.com/a/?%C2%A5");
        assert_eq!(p("?\u{A5}", UTF_16LE), "https://example.com/a/?%C2%A5");
        // Незакодируемое — числовая ссылка, процентно-закодированная.
        assert_eq!(p("?\u{AC00}", SHIFT_JIS), "https://example.com/a/?%26%2344032%3B");
        assert_eq!(p("?\u{AC00}", EUC_KR), "https://example.com/a/?%B0%A1");
        // ISO-2022-JP: возврат в ASCII перед ошибкой и в конце; ESC — ошибка U+FFFD (C0 по краям ввода URL отбрасывает).
        assert_eq!(p("?\u{3042}\u{AC00}", ISO_2022_JP), "https://example.com/a/?%1B$B$%22%1B(B%26%2344032%3B");
        assert_eq!(p("?a\u{1B}b", ISO_2022_JP), "https://example.com/a/?a%26%2365533%3Bb");
        // `ws(s)` и неспециальные схемы — UTF-8.
        assert_eq!(p("wss://h/?\u{A5}", SHIFT_JIS), "wss://h/?%C2%A5");
        assert_eq!(p("x:y?\u{A5}", SHIFT_JIS), "x:y?%C2%A5");
    }
}
