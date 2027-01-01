//! UNTRA (ADR 017, «wreq-proto»): голова ответа HTTP/1.x по правилам Chrome 157
//! вместо httparse. Источники — `net/http/http_stream_parser.cc`
//! (`FindAndParseResponseHeaders`, `CalculateResponseBodySize`),
//! `net/http/http_util.cc` (`LocateStartOfStatusLine`, `LocateEndOfHeaders`,
//! `AssembleRawHeaders`, `HeadersIterator`, `ValuesIterator`),
//! `net/http/http_response_headers.cc` (`TryToCreate`, `ParseStatusLine`,
//! `ParseVersion`, `ParseStatus`, `IsKeepAlive`, `IsChunkEncoded`,
//! `GetContentLength`).

use bytes::Bytes;
use http::{header::HeaderName, Version};

/// `HttpStreamParser::kMaxHeaderBufSize`: голова без конца дольше этого — ошибка.
pub(super) const MAX_HEADER_BUF_SIZE: usize = 256 * 1024;

/// Где кончается голова (`FindAndParseResponseHeaders`).
pub(super) enum Found {
    /// Голова — `buf[..end]`.
    Head(usize),
    /// Нужны ещё байты.
    Partial,
    /// Восемь и больше байт, а `http` в начале нет — по Chrome это HTTP/0.9.
    NoStatusLine,
}

/// `at_eof` — соединение закрыто: голова без пустой строки берётся целиком
/// (`ParseResponseHeaders(read_buf_->offset())`, http_stream_parser.cc:889-896).
pub(super) fn find_head(buf: &[u8], at_eof: bool) -> Found {
    match locate_start_of_status_line(buf) {
        Some(start) => match locate_end_of_headers(buf, start) {
            Some(end) => Found::Head(end),
            None if at_eof => Found::Head(buf.len()),
            None => Found::Partial,
        },
        // 8 = 4 байта мусора + "http".
        None if buf.len() >= 8 => Found::NoStatusLine,
        None => Found::Partial,
    }
}

/// Стоит ли разбирать буфер заново после чтения (замена `is_complete_fast`):
/// конец головы мог появиться только в новых байтах и трёх перед ними.
pub(super) fn worth_parsing(buf: &[u8], prev_len: usize) -> bool {
    buf.len() >= MAX_HEADER_BUF_SIZE
        || locate_start_of_status_line(buf).is_none()
        || locate_end_of_headers(buf, prev_len.saturating_sub(3)).is_some()
}

/// `HttpUtil::LocateStartOfStatusLine`: `http` без учёта регистра со сдвигом до 4.
fn locate_start_of_status_line(buf: &[u8]) -> Option<usize> {
    const SLOP: usize = 4;
    const HTTP_LEN: usize = 4;
    if buf.len() < HTTP_LEN {
        return None;
    }
    let i_max = (buf.len() - HTTP_LEN).min(SLOP);
    (0..=i_max).find(|&i| buf[i..i + HTTP_LEN].eq_ignore_ascii_case(b"http"))
}

/// `LocateEndOfHeadersHelper`: два перевода строки подряд, CR после LF не
/// разрывает пару.
fn locate_end_of_headers(buf: &[u8], start: usize) -> Option<usize> {
    let mut last = 0u8;
    let mut was_lf = false;
    for (i, &c) in buf.iter().enumerate().skip(start) {
        if c == b'\n' {
            if was_lf {
                return Some(i + 1);
            }
            was_lf = true;
        } else if c != b'\r' || last != b'\n' {
            was_lf = false;
        }
        last = c;
    }
    None
}

/// Разобранная голова.
pub(super) struct Head {
    /// Версия после приведения `ParseStatusLine`; 2.0 — как 1.1 (см. `parse`).
    pub(super) version: Version,
    /// Код ответа (`ParseStatus`, переполнение — `INT_MAX`).
    pub(super) code: u32,
    /// Текст статуса (`GetStatusText`).
    pub(super) status_text: Bytes,
    /// Заголовки в порядке провода (`HeadersIterator`); значения — как есть.
    pub(super) headers: Vec<(HeaderName, Bytes)>,
    /// Имена тех же строк в регистре провода.
    pub(super) names: Vec<Bytes>,
    /// `IsKeepAlive`.
    pub(super) keep_alive: bool,
    /// `IsChunkEncoded`.
    pub(super) chunked: bool,
    /// `GetContentLength`.
    pub(super) content_length: Option<u64>,
}

/// Версия как у Chrome: (major, minor), `(0, 0)` — не разобрана.
type HttpVersion = (u8, u8);

/// `HttpResponseHeaders::TryToCreate` над `head` (вместе с мусором до `http`).
/// `None` — NUL в голове (`ERR_INVALID_HTTP_RESPONSE`).
pub(super) fn parse(head: &[u8]) -> Option<Head> {
    if head.contains(&0) {
        return None;
    }
    let (status_line, lines) = assemble_raw_headers(head);
    let has_headers = !lines.is_empty();
    let (version, code, status_text) = parse_status_line(status_line, has_headers);

    let (mut headers, mut names) = (Vec::new(), Vec::new());
    for line in &lines {
        if let Some((wire, value)) = header_line(line) {
            if let Ok(name) = HeaderName::from_bytes(wire) {
                headers.push((name, Bytes::copy_from_slice(value)));
                names.push(Bytes::copy_from_slice(wire));
            }
        }
    }

    let keep_alive = is_keep_alive(version, &headers);
    let chunked = version >= (1, 1) && values(&headers, "transfer-encoding").any(|v| v.eq_ignore_ascii_case(b"chunked"));
    let content_length = values(&headers, "content-length").next().and_then(int64_header_value);
    // `http::Version` не знает 2.0 в HTTP/1: Chrome для такой головы ведёт себя
    // как для 1.1 (все проверки — «не ниже 1.1»), отличается лишь записанная версия.
    let version = match version {
        (0, 9) => Version::HTTP_09,
        (1, 0) => Version::HTTP_10,
        _ => Version::HTTP_11,
    };
    Some(Head { version, code, status_text: Bytes::copy_from_slice(status_text), headers, names, keep_alive, chunked, content_length })
}

fn is_lws(b: u8) -> bool {
    b == b' ' || b == b'\t'
}

fn trim_lws(mut s: &[u8]) -> &[u8] {
    while let [first, rest @ ..] = s {
        if !is_lws(*first) {
            break;
        }
        s = rest;
    }
    while let [rest @ .., last] = s {
        if !is_lws(*last) {
            break;
        }
        s = rest;
    }
    s
}

/// `HttpUtil::AssembleRawHeaders`: строка статуса до первого CR или LF, затем
/// строки по `[\r\n]+`; строка с LWS в начале продолжает предыдущую, если та
/// с непустым именем и двоеточием (LWS сводится к одному пробелу).
fn assemble_raw_headers(input: &[u8]) -> (&[u8], Vec<Vec<u8>>) {
    let input = match locate_start_of_status_line(input) {
        Some(start) => &input[start..],
        None => input,
    };
    let status_end = input.iter().position(|&b| b == b'\r' || b == b'\n').unwrap_or(input.len());
    let (status_line, rest) = input.split_at(status_end);

    let mut lines: Vec<Vec<u8>> = Vec::new();
    let mut prev_line_continuable = false;
    for line in rest.split(|&b| b == b'\r' || b == b'\n').filter(|l| !l.is_empty()) {
        match lines.last_mut() {
            Some(prev) if prev_line_continuable && is_lws(line[0]) => {
                prev.push(b' ');
                let start = line.iter().position(|&b| !is_lws(b)).unwrap_or(line.len());
                prev.extend_from_slice(&line[start..]);
            }
            _ => {
                lines.push(line.to_vec());
                prev_line_continuable = is_line_segment_continuable(line);
            }
        }
    }
    (status_line, lines)
}

/// `IsLineSegmentContinuable`.
fn is_line_segment_continuable(line: &[u8]) -> bool {
    match line.iter().position(|&b| b == b':') {
        Some(colon) => colon > 0 && !is_lws(line[0]),
        None => false,
    }
}

/// `HttpUtil::IsTokenChar`.
fn is_token_char(c: u8) -> bool {
    !(c >= 0x7f || c <= 0x20 || b"()<>@,;:\\\"/[]?={}".contains(&c))
}

/// `HttpUtil::HeadersIterator::GetNext` для одной строки: без двоеточия, с
/// пустым именем, LWS в начале или именем не-токеном — пропуск.
fn header_line(line: &[u8]) -> Option<(&[u8], &[u8])> {
    let colon = line.iter().position(|&b| b == b':')?;
    if colon == 0 || is_lws(line[0]) {
        return None;
    }
    let name = trim_lws(&line[..colon]);
    if !name.iter().all(|&c| is_token_char(c)) {
        return None;
    }
    Some((name, trim_lws(&line[colon + 1..])))
}

/// `HttpResponseHeaders::ParseVersion`.
fn parse_version(line: &[u8]) -> HttpVersion {
    if line.len() < 4 || !line[..4].eq_ignore_ascii_case(b"http") {
        return (0, 0);
    }
    let p = 4;
    if p >= line.len() || line[p] != b'/' {
        return (0, 0);
    }
    let dot = match line[p..].iter().position(|&b| b == b'.') {
        Some(d) if p + d + 1 != line.len() => p + d,
        _ => return (0, 0),
    };
    let (major, minor) = (line[p + 1], line[dot + 1]);
    if !(major.is_ascii_digit() && minor.is_ascii_digit()) {
        return (0, 0);
    }
    (major - b'0', minor - b'0')
}

/// `HttpResponseHeaders::ParseStatusLine` → (версия, код, текст статуса).
fn parse_status_line(line: &[u8], has_headers: bool) -> (HttpVersion, u32, &[u8]) {
    let parsed = parse_version(line);
    let version = if parsed == (0, 9) && !has_headers {
        (0, 9)
    } else if parsed == (2, 0) {
        (2, 0)
    } else if parsed >= (1, 1) {
        (1, 1)
    } else {
        (1, 0)
    };
    match line.iter().position(|&b| b == b' ') {
        None => (version, 200, b"OK"),
        Some(space) => {
            let (code, text) = parse_status(&line[space + 1..]);
            (version, code, text)
        }
    }
}

fn remove_leading_spaces(s: &[u8]) -> &[u8] {
    let start = s.iter().position(|&b| b != b' ').unwrap_or(s.len());
    &s[start..]
}

/// `ParseStatus`: пробелы (не табуляции) по краям, код — ведущие цифры (нет
/// цифр — 200 без текста), большой код — `INT_MAX`.
fn parse_status(status: &[u8]) -> (u32, &[u8]) {
    let status = remove_leading_spaces(status);
    let digits = status.iter().position(|b| !b.is_ascii_digit()).unwrap_or(status.len());
    if digits == 0 {
        return (200, b"");
    }
    let code = status[..digits]
        .iter()
        .try_fold(0u32, |acc, &d| acc.checked_mul(10)?.checked_add(u32::from(d - b'0')))
        .map_or(i32::MAX as u32, |c| c.min(i32::MAX as u32));
    let text = remove_leading_spaces(&status[digits..]);
    let end = text.iter().rposition(|&b| b != b' ').map_or(0, |i| i + 1);
    (code, &text[..end])
}

/// Значения заголовка `name` по `EnumerateHeader` для объединяемых заголовков:
/// значения строк по запятым вне кавычек (`ValuesIterator`, пустые сохраняются),
/// без LWS по краям.
fn values<'a>(headers: &'a [(HeaderName, Bytes)], name: &'a str) -> impl Iterator<Item = &'a [u8]> {
    headers.iter().filter(move |(n, _)| n == name).flat_map(|(_, v)| split_values(v))
}

fn split_values(v: &[u8]) -> Vec<&[u8]> {
    if v.is_empty() {
        return vec![v];
    }
    let mut out = Vec::new();
    let (mut start, mut in_quote, mut escaped) = (0, false, false);
    for (i, &c) in v.iter().enumerate() {
        if in_quote {
            if escaped {
                escaped = false;
            } else if c == b'\\' {
                escaped = true;
            } else if c == b'"' {
                in_quote = false;
            }
        } else if c == b'"' {
            in_quote = true;
        } else if c == b',' {
            out.push(trim_lws(&v[start..i]));
            start = i + 1;
        }
    }
    out.push(trim_lws(&v[start..]));
    out
}

/// `IsKeepAlive`: первый `keep-alive`/`close` в `Connection`, затем в
/// `Proxy-Connection`; иначе — версия не 1.0 (0.9 — никогда).
fn is_keep_alive(version: HttpVersion, headers: &[(HeaderName, Bytes)]) -> bool {
    if version < (1, 0) {
        return false;
    }
    for name in ["connection", "proxy-connection"] {
        for v in values(headers, name) {
            if v.eq_ignore_ascii_case(b"keep-alive") {
                return true;
            }
            if v.eq_ignore_ascii_case(b"close") {
                return false;
            }
        }
    }
    version != (1, 0)
}

/// `GetInt64HeaderValue`: без `+`, `base::StringToInt64` (необязательный `-` и
/// только цифры, без переполнения), отрицательное — нет значения.
fn int64_header_value(v: &[u8]) -> Option<u64> {
    let (negative, digits) = match v {
        [] | [b'+', ..] => return None,
        [b'-', rest @ ..] => (true, rest),
        _ => (false, v),
    };
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let n = digits.iter().try_fold(0i64, |acc, &d| acc.checked_mul(10)?.checked_add(i64::from(d - b'0')))?;
    match (negative, n) {
        (true, 0) | (false, _) => u64::try_from(n).ok(),
        (true, _) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // UNTRA-CHANGES: Chrome (`ParseStatusLine`) даёт 0.9 только для строки
    // `HTTP/0.9` без заголовков; порт по умолчанию проверяется лишь для ответа
    // без строки статуса (`Found::NoStatusLine`, настройка `h09_responses`).
    #[test]
    fn http09_status_line_only_without_headers() {
        assert_eq!(parse(b"HTTP/0.9 200 OK\n\n").unwrap().version, Version::HTTP_09);
        assert_eq!(parse(b"HTTP/0.9 200 OK\nA: b\n\n").unwrap().version, Version::HTTP_10);
    }

    #[test]
    fn truncated_head_taken_whole_at_eof() {
        let b = b"HTTP/1.1 200 OK\nA: b";
        assert!(matches!(find_head(b, false), Found::Partial));
        assert!(matches!(find_head(b, true), Found::Head(n) if n == b.len()));
    }

    #[test]
    fn no_status_line_is_separate_path() {
        assert!(matches!(find_head(b"<html>junk", false), Found::NoStatusLine));
    }
}
