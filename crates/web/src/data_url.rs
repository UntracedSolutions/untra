//! Обработка `data:` URL при `fetch()` (Chromium `net/base/data_url.cc`, функции
//! `DataURL::Parse`/`BuildResponse`; флаги `DataUrlMimeTypeParameterPreservation` и
//! `FurtherOptimizeParsingDataUrls` в Chrome 157 включены).

/// Ответ `data:` URL: значение `Content-Type` и тело. `None` — ошибка сети.
pub(crate) fn process(url: &str) -> Option<(String, Vec<u8>)> {
    let content = url.split_once(':')?.1;
    let content = content.split_once('#').map_or(content, |(c, _)| c);
    let (media, body) = content.split_once(',')?;
    let meta: Vec<&str> = media.split(';').map(trim_ws).collect();
    let mut mime = meta
        .first()
        .map(|m| m.to_ascii_lowercase())
        .unwrap_or_default();
    let mut charset = String::new();
    let mut base64 = false;
    let mime_empty = mime.is_empty();

    if meta.len() > 1 && meta[meta.len() - 1].eq_ignore_ascii_case("base64") {
        base64 = true;
    }
    let end = if base64 { meta.len() - 1 } else { meta.len() };
    let mut params: Vec<(&str, bool)> = Vec::new();
    let mut quoted_charset = "";
    for p in meta.iter().take(end).skip(1) {
        let Some(eq) = p.find('=') else { continue };
        if p.len() >= 8 && p[..8].eq_ignore_ascii_case("charset=") {
            let cand = &p[8..];
            if cand.is_empty() {
                continue;
            }
            let quoted = cand.len() >= 2 && cand.starts_with('"') && cand.ends_with('"');
            let inner = if quoted {
                &cand[1..cand.len() - 1]
            } else {
                cand
            };
            if inner.starts_with(' ') {
                quoted_charset = inner;
                continue;
            }
            if !is_token(inner) {
                return None;
            }
            if charset.is_empty() {
                charset = inner.to_owned();
            }
        } else {
            let name = &p[..eq];
            if name.is_empty() || name.ends_with(' ') {
                continue;
            }
            let value = &p[eq + 1..];
            let open = value.starts_with('"') && !(value.len() >= 2 && value.ends_with('"'));
            params.push((p, open));
        }
    }
    if mime_empty {
        mime = "text/plain".into();
        if charset.is_empty()
            && params.is_empty()
            && (meta.len() <= 1 || (meta.len() == 2 && base64))
        {
            charset = "US-ASCII".into();
        }
    } else if !valid_mime(&mime) {
        mime = "text/plain".into();
        charset = "US-ASCII".into();
        params.clear();
    }
    for (p, open) in &params {
        mime.push(';');
        mime.push_str(p);
        if *open {
            mime.push('"');
        }
    }
    if !quoted_charset.is_empty() {
        mime.push_str(";charset=\"");
        mime.push_str(quoted_charset);
        mime.push('"');
    }

    let data = if base64 {
        decode_base64(body.as_bytes()).or_else(|| decode_base64(&unescape(body.as_bytes())))?
    } else {
        unescape(body.as_bytes())
    };
    let mut content_type = mime;
    if !charset.is_empty() {
        content_type.push_str(";charset=");
        content_type.push_str(&charset);
    }
    Some((content_type, data))
}

fn trim_ws(s: &str) -> &str {
    s.trim_matches(|c: char| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0c'))
}

fn is_token(s: &str) -> bool {
    !s.is_empty()
        && s.bytes().all(|c| {
            !(c >= 0x7f
                || c <= 0x20
                || matches!(
                    c,
                    b'(' | b')'
                        | b'<'
                        | b'>'
                        | b'@'
                        | b','
                        | b';'
                        | b':'
                        | b'\\'
                        | b'"'
                        | b'/'
                        | b'['
                        | b']'
                        | b'?'
                        | b'='
                        | b'{'
                        | b'}'
                ))
        })
}

/// `ParseMimeTypeWithoutParameter`: ровно один `/`, обе части — токены.
fn valid_mime(m: &str) -> bool {
    let parts: Vec<&str> = m.split('/').collect();
    parts.len() == 2
        && is_token(parts[0].trim_start_matches(is_ws))
        && is_token(parts[1].trim_end_matches(is_ws))
}

fn is_ws(c: char) -> bool {
    c.is_ascii_whitespace() || c == '\x0b'
}

/// `UnescapeBinaryURLComponent`: `%XX` — байт, прочее — как есть.
fn unescape(s: &[u8]) -> Vec<u8> {
    let hex = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        if s[i] == b'%'
            && i + 2 < s.len()
            && let (Some(h), Some(l)) = (hex(s[i + 1]), hex(s[i + 2]))
        {
            out.push(h << 4 | l);
            i += 3;
            continue;
        }
        out.push(s[i]);
        i += 1;
    }
    out
}

/// Forgiving-base64 (Infra): без ASCII-пробелов, `=` в конце — до двух при длине кратной 4.
fn decode_base64(s: &[u8]) -> Option<Vec<u8>> {
    let mut v: Vec<u8> = s
        .iter()
        .copied()
        .filter(|c| !matches!(c, b' ' | b'\t' | b'\n' | b'\r' | 0x0c))
        .collect();
    if v.len().is_multiple_of(4) {
        for _ in 0..2 {
            if v.last() == Some(&b'=') {
                v.pop();
            }
        }
    }
    if v.len() % 4 == 1 {
        return None;
    }
    let val = |c: u8| match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    };
    let mut out = Vec::with_capacity(v.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in v {
        acc = acc << 6 | val(c)? as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::process;

    fn p(u: &str) -> Option<(String, Vec<u8>)> {
        process(u)
    }

    #[test]
    fn plain() {
        assert_eq!(
            p("data:,X#X"),
            Some(("text/plain;charset=US-ASCII".into(), b"X".to_vec()))
        );
        assert_eq!(
            p("data:text/plain,%FF"),
            Some(("text/plain".into(), vec![255]))
        );
        assert_eq!(p("data:"), None);
        assert_eq!(p("data:text/html"), None);
    }

    #[test]
    fn base64() {
        assert_eq!(
            p("data:;base64,WA"),
            Some(("text/plain;charset=US-ASCII".into(), b"X".to_vec()))
        );
        assert_eq!(p("data:;base64,W"), None);
        assert_eq!(
            p("data:text/plain;base64,%57%41==").map(|r| r.1),
            Some(b"X".to_vec())
        );
        assert_eq!(p("data:text/plain;charset=x y,X"), None);
    }
}
