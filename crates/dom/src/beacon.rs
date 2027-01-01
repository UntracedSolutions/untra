//! Beacon «sendBeacon» (Blink `NavigatorBeacon::SendBeaconImpl`, `PingLoader::SendBeacon`,
//! `beacon_data.cc`): keepalive-запрос `POST` через ядро `fetch` untra-web.

use crate::Dom;
use untra_bindings::{
    ArrayBufferOrArrayBufferViewOrBlobOrFormDataOrReadableStreamOrStringOrURLSearchParams as Data,
    RequestCredentials, RequestMode, RequestRedirect,
};
use untra_js::{Error, Fallible, Scope};
use untra_web::{BodyInit, NetRequest, Referrer, RequestSource};

/// `navigator.sendBeacon(url, data)`: URL — `CompleteURL` текущего окна (ошибка или схема
/// не HTTP(S) — `TypeError`), тело — по виду `data`; `false` — тело не поместилось в квоту
/// keepalive документа.
pub(crate) fn send_beacon<'s>(cx: &mut Scope<'s, '_>, url: &str, data: Option<Data<'s, Dom>>) -> Fallible<bool> {
    let window = untra_js::current_global(cx).and_then(|g| g.downcast::<crate::Window>());
    let Some(window) = window else { return Ok(false) };
    let url = crate::Window::encoding_parse(window, cx, url)
        .map_err(|_| Error::Type("The URL argument is ill-formed or unsupported.".into()))?;
    if !url.protocol_is_in_http_family() {
        return Err(Error::Type("Beacons are only supported over HTTP(S).".into()));
    }
    let init = match data {
        None => None,
        Some(Data::ReadableStream(_)) => {
            return Err(Error::Type("sendBeacon cannot have a ReadableStream body.".into()));
        }
        Some(Data::ArrayBuffer(b) | Data::ArrayBufferView(b)) => Some(BodyInit::Bytes(b.to_vec(cx))),
        Some(Data::Blob(b)) => Some(BodyInit::Blob(b)),
        Some(Data::FormData(f)) => Some(BodyInit::FormData(f)),
        Some(Data::String(s)) => Some(BodyInit::Text(s)),
        Some(Data::URLSearchParams(p)) => Some(BodyInit::SearchParams(p)),
    };
    let blob = matches!(init, Some(BodyInit::Blob(_)));
    let (body, content_type, size) = match init {
        // `BeaconString` с нулевой строкой: пустое тело без `Content-Type`.
        None => (Vec::new(), None, 0),
        Some(init) => {
            let (e, size) = init.extract_sized(cx, encoding_rs::UTF_8);
            // Файл не прочитался: загрузка, если прошла квоту, начата и срывается в сети.
            let Ok(e) = e else { return Ok(untra_web::keepalive_fits(size)) };
            // `BeaconBlob`: тип `Blob` — только разобранный `ParsedContentType`.
            let ct = e.content_type.filter(|t| !blob || parsed_content_type_valid(t));
            (e.bytes, ct, size)
        }
    };
    // `PingLoader`: режим `no-cors`; `BeaconBlob` с типом вне CORS-safelist — `cors`.
    let mode = match &content_type {
        Some(t) if blob && !cors_safelisted_content_type(t) => RequestMode::Cors,
        _ => RequestMode::NoCors,
    };
    // Строку `untra_url` не принял `url` (хост `a%20b`): сеть такой URL не запросит — ошибка
    // сети после начала загрузки, как у Blink, исход `true` (долг ADR 038, как у `fetch`).
    let Some(url) = crate::address::to_boundary(&url) else { return Ok(untra_web::keepalive_fits(size)) };
    let request = NetRequest {
        url,
        method: "POST".into(),
        headers: content_type.map(|t| ("content-type".to_string(), t)).into_iter().collect(),
        body: Some(body),
        mode,
        credentials: RequestCredentials::Include,
        redirect: RequestRedirect::Follow,
        referrer: Referrer::Client,
        referrer_policy: untra_bindings::ReferrerPolicy::Empty,
        source: RequestSource::Beacon,
        use_cors_preflight: false,
        cache: untra_bindings::RequestCache::Default,
        exempt_headers: Vec::new(),
    };
    Ok(untra_web::start_keepalive(cx, request, size))
}

/// Знак токена `HeaderFieldTokenizer` (`Mode::kNormal`).
fn token_char(c: char) -> bool {
    (' '..'\u{80}').contains(&c) && !" ;\"()<>@,:\\/[]?=".contains(c)
}

/// Blink `ParsedContentType(t).IsValid()`: `type/subtype` и параметры `; имя=значение`
/// (значение — токен или строка в кавычках), необязательные пробелы и табы между частями.
pub(crate) fn parsed_content_type_valid(t: &str) -> bool {
    let s: Vec<char> = t.chars().collect();
    let mut i = 0;
    let skip_ws = |i: &mut usize| {
        while *i < s.len() && matches!(s[*i], ' ' | '\t') {
            *i += 1;
        }
    };
    let token = |i: &mut usize| {
        let start = *i;
        while *i < s.len() && token_char(s[*i]) {
            *i += 1;
        }
        let ok = *i > start;
        skip_ws(i);
        ok
    };
    let consume = |i: &mut usize, c: char| {
        if *i < s.len() && s[*i] == c {
            *i += 1;
            skip_ws(i);
            true
        } else {
            false
        }
    };
    skip_ws(&mut i);
    if !(token(&mut i) && consume(&mut i, '/') && token(&mut i)) {
        return false;
    }
    while i < s.len() {
        if !(consume(&mut i, ';') && token(&mut i) && consume(&mut i, '=')) {
            return false;
        }
        if i >= s.len() {
            return false;
        }
        if s[i] == '"' {
            i += 1;
            loop {
                match s.get(i) {
                    None => return false,
                    Some('"') => {
                        i += 1;
                        skip_ws(&mut i);
                        break;
                    }
                    Some('\\') => {
                        if i + 1 >= s.len() {
                            return false;
                        }
                        i += 2;
                    }
                    Some(_) => i += 1,
                }
            }
        } else if !token(&mut i) {
            return false;
        }
    }
    true
}

/// `network::cors::IsCorsSafelistedContentType`: без CORS-небезопасных байт, тип
/// (`net::ExtractMimeTypeFromMediaType`) — `application/x-www-form-urlencoded`,
/// `multipart/form-data` или `text/plain`.
fn cors_safelisted_content_type(t: &str) -> bool {
    let lower = t.to_ascii_lowercase();
    if lower.bytes().any(|b| (b < 0x20 && b != b'\t') || b"\"():<>?@[\\]{}".contains(&b) || b == 0x7f) {
        return false;
    }
    let mime = lower.split(';').next().unwrap_or("").trim_matches(|c| matches!(c, ' ' | '\t'));
    ["application/x-www-form-urlencoded", "multipart/form-data", "text/plain"].contains(&mime)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_type_parsing() {
        assert!(parsed_content_type_valid("text/plain"));
        assert!(parsed_content_type_valid("  application/x-foo ; a=b; c=\"d;e\\\"\" "));
        assert!(!parsed_content_type_valid("text"));
        assert!(!parsed_content_type_valid("text/"));
        assert!(!parsed_content_type_valid("text/plain;"));
        assert!(!parsed_content_type_valid("text/plain; a"));
        assert!(!parsed_content_type_valid("text/plain; a=\"b"));
        assert!(!parsed_content_type_valid("a/b c"));
    }

    #[test]
    fn safelisted_content_type() {
        assert!(cors_safelisted_content_type("text/plain;charset=UTF-8"));
        assert!(cors_safelisted_content_type("Multipart/Form-Data; boundary=x"));
        assert!(!cors_safelisted_content_type("application/json"));
        assert!(!cors_safelisted_content_type("text/plain; a=\"b\""));
    }
}
