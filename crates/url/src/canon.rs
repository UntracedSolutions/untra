// Перенесённая логика Chromium 157.0.8103.78 (ADR 010 п. 5), файлы
// url/url_canon.h,
// url/url_canon_internal.h,
// url/url_canon_internal.cc,
// url/url_canon_etc.cc,
// url/url_canon_path.cc,
// url/url_canon_query.cc;
// лицензия Chromium — third_party/chromium-data/LICENSE. Заголовки исходных файлов:
//
// Copyright 2013 The Chromium Authors (url_canon.h, url_canon_internal.h,
// url_canon_internal.cc, url_canon_etc.cc, url_canon_path.cc, url_canon_query.cc)
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.

//! Канонизация компонентов: перенос `url_canon_internal.*`, `url_canon_etc.cc`,
//! `url_canon_path.cc`, `url_canon_query.cc` (Chromium 157).

use crate::parse::{Component, PORT_INVALID, PORT_UNSPECIFIED, parse_port};

pub(crate) const CHAR_QUERY: u8 = 1;
pub(crate) const CHAR_USERINFO: u8 = 2;
pub(crate) const CHAR_IPV4: u8 = 4;
pub(crate) const CHAR_HEX: u8 = 8;
pub(crate) const CHAR_DEC: u8 = 16;
pub(crate) const CHAR_OCT: u8 = 32;
pub(crate) const CHAR_COMPONENT: u8 = 64;

const fn shared_char_types() -> [u8; 256] {
    const Q: u8 = CHAR_QUERY;
    const QU: u8 = CHAR_QUERY | CHAR_USERINFO;
    const QUC: u8 = CHAR_QUERY | CHAR_USERINFO | CHAR_COMPONENT;
    let mut t = [0u8; 256];
    let mut c = 0x21;
    while c < 0x7f {
        t[c] = Q;
        c += 1;
    }
    // Символы только запроса оставлены как Q; ниже — дополнения.
    t[b'"' as usize] = 0;
    t[b'#' as usize] = 0;
    t[b'\'' as usize] = 0;
    t[b'<' as usize] = 0;
    t[b'>' as usize] = 0;
    t[b'!' as usize] = QUC;
    t[b'$' as usize] = QU;
    t[b'%' as usize] = QU;
    t[b'&' as usize] = QU;
    t[b'(' as usize] = QUC;
    t[b')' as usize] = QUC;
    t[b'*' as usize] = QUC;
    t[b'+' as usize] = QU;
    t[b',' as usize] = QU;
    t[b'-' as usize] = QUC;
    t[b'.' as usize] = QUC | CHAR_IPV4;
    t[b'_' as usize] = QUC;
    t[b'~' as usize] = QUC;
    let mut d = b'0';
    while d <= b'9' {
        t[d as usize] = QUC | CHAR_IPV4 | CHAR_HEX | CHAR_DEC | if d <= b'7' { CHAR_OCT } else { 0 };
        d += 1;
    }
    let mut l = b'a';
    while l <= b'z' {
        let hex = if l <= b'f' { CHAR_IPV4 | CHAR_HEX } else { 0 };
        t[l as usize] = QUC | hex;
        t[(l - 32) as usize] = QUC | hex;
        l += 1;
    }
    t[b'x' as usize] |= CHAR_IPV4;
    t[b'X' as usize] |= CHAR_IPV4;
    t
}

static SHARED: [u8; 256] = shared_char_types();

pub(crate) fn is_char_of_type(c: u8, ty: u8) -> bool {
    SHARED[c as usize] & ty != 0
}

pub(crate) fn is_hex_char(c: u8) -> bool {
    is_char_of_type(c, CHAR_HEX)
}

pub(crate) fn is_ipv4_char(c: u8) -> bool {
    is_char_of_type(c, CHAR_IPV4)
}

pub(crate) fn hex_value(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        _ => c - b'A' + 10,
    }
}

pub(crate) fn append_escaped(c: u8, out: &mut Vec<u8>) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    out.push(b'%');
    out.push(HEX[(c >> 4) as usize]);
    out.push(HEX[(c & 15) as usize]);
}

/// Читает символ UTF-8 с позиции `*i`; после вызова `*i` указывает на его
/// последний байт (как `base::ReadUnicodeCharacter`). Неверная
/// последовательность — U+FFFD и `false` (поглощается наибольшая правильная
/// часть, как в ICU `U8_NEXT`).
pub(crate) fn read_utf_char_lossy(s: &[u8], i: &mut usize) -> (u32, bool) {
    let b0 = s[*i];
    if b0 < 0x80 {
        return (u32::from(b0), true);
    }
    let (need, lo, hi, init) = match b0 {
        0xC2..=0xDF => (1, 0x80, 0xBF, u32::from(b0 & 0x1F)),
        0xE0 => (2, 0xA0, 0xBF, 0),
        0xE1..=0xEC | 0xEE..=0xEF => (2, 0x80, 0xBF, u32::from(b0 & 0x0F)),
        0xED => (2, 0x80, 0x9F, 0xD),
        0xF0 => (3, 0x90, 0xBF, 0),
        0xF1..=0xF3 => (3, 0x80, 0xBF, u32::from(b0 & 0x07)),
        0xF4 => (3, 0x80, 0x8F, 4),
        _ => return (0xFFFD, false),
    };
    let mut cp = init;
    for k in 0..need {
        let j = *i + 1;
        let (l, h) = if k == 0 { (lo, hi) } else { (0x80, 0xBF) };
        if j >= s.len() || s[j] < l || s[j] > h {
            return (0xFFFD, false);
        }
        cp = (cp << 6) | u32::from(s[j] & 0x3F);
        *i = j;
    }
    (cp, true)
}

pub(crate) fn append_utf8_escaped_value(cp: u32, out: &mut Vec<u8>) {
    let ch = char::from_u32(cp).unwrap_or('\u{FFFD}');
    let mut buf = [0u8; 4];
    for &b in ch.encode_utf8(&mut buf).as_bytes() {
        append_escaped(b, out);
    }
}

pub(crate) fn append_utf8_escaped_char(s: &[u8], i: &mut usize, out: &mut Vec<u8>) -> bool {
    let (cp, ok) = read_utf_char_lossy(s, i);
    append_utf8_escaped_value(cp, out);
    ok
}

pub(crate) fn append_string_of_type(s: &[u8], ty: u8, out: &mut Vec<u8>) {
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        if c >= 0x80 {
            let (cp, _) = read_utf_char_lossy(s, &mut i);
            append_utf8_escaped_value(cp, out);
        } else if !is_char_of_type(c, ty) {
            append_escaped(c, out);
        } else {
            out.push(c);
        }
        i += 1;
    }
}

pub(crate) fn append_invalid_narrow_string(s: &[u8], out: &mut Vec<u8>) {
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        if c >= 0x80 {
            append_utf8_escaped_char(s, &mut i, out);
        } else if c <= b' ' || c == 0x7f {
            append_escaped(c, out);
        } else {
            out.push(c);
        }
        i += 1;
    }
}

/// `%XX` с позиции `*i`: при успехе `*i` сдвигается на последнюю цифру.
pub(crate) fn decode_escaped(s: &[u8], i: &mut usize) -> Option<u8> {
    if *i + 3 > s.len() {
        return None;
    }
    let (a, b) = (s[*i + 1], s[*i + 2]);
    if !is_hex_char(a) || !is_hex_char(b) {
        return None;
    }
    *i += 2;
    Some((hex_value(a) << 4) + hex_value(b))
}

pub(crate) fn is_dot(s: &[u8]) -> usize {
    if s[0] == b'.' {
        return 1;
    }
    if s.len() >= 3 && s[0] == b'%' && s[1] == b'2' && (s[2] == b'e' || s[2] == b'E') {
        return 3;
    }
    0
}

fn is_removable_whitespace(c: u8) -> bool {
    c == b'\r' || c == b'\n' || c == b'\t'
}

/// Удаляет `\t\r\n`; для `data:` не трогает середину (поведение Chrome).
pub(crate) fn remove_url_whitespace<'a>(
    input: &'a [u8],
    buffer: &'a mut Vec<u8>,
    dangling: &mut bool,
) -> &'a [u8] {
    if !input.iter().any(|&c| is_removable_whitespace(c)) {
        return input;
    }
    let start = input.iter().take_while(|&&c| is_removable_whitespace(c)).count();
    let trimmed = &input[start..];
    if trimmed.len() > 5 && trimmed[..4].eq_ignore_ascii_case(b"data") && trimmed[4] == b':' {
        return trimmed;
    }
    buffer.clear();
    for &c in input {
        if !is_removable_whitespace(c) {
            if c == b'<' {
                *dangling = true;
            }
            buffer.push(c);
        }
    }
    buffer
}

pub(crate) fn canonical_scheme_char(c: u8) -> u8 {
    match c {
        b'a'..=b'z' | b'0'..=b'9' | b'+' | b'-' | b'.' => c,
        b'A'..=b'Z' => c + 32,
        _ => 0,
    }
}

pub(crate) fn canonicalize_scheme(input: Option<&[u8]>, out: &mut Vec<u8>, comp: &mut Component) -> bool {
    let Some(input) = input.filter(|s| !s.is_empty()) else {
        *comp = Component::new(out.len() as i32, 0);
        out.push(b':');
        return false;
    };
    let begin = out.len();
    let mut ok = true;
    let mut i = 0;
    while i < input.len() {
        let c = input[i];
        let mut rep = 0;
        if c < 0x80 && (i != 0 || c.is_ascii_alphabetic()) {
            rep = canonical_scheme_char(c);
        }
        if rep != 0 {
            out.push(rep);
        } else if c == b'%' {
            ok = false;
            out.push(b'%');
        } else {
            ok = false;
            append_utf8_escaped_char(input, &mut i, out);
        }
        i += 1;
    }
    *comp = Component::range(begin, out.len());
    out.push(b':');
    ok
}

pub(crate) fn canonicalize_user_info(
    username: Option<&[u8]>,
    password: Option<&[u8]>,
    out: &mut Vec<u8>,
    out_user: &mut Component,
    out_pass: &mut Component,
) -> bool {
    let user = username.filter(|s| !s.is_empty());
    let pass = password.filter(|s| !s.is_empty());
    if user.is_none() && pass.is_none() {
        *out_user = Component::INVALID;
        *out_pass = Component::INVALID;
        return true;
    }
    let begin = out.len();
    if let Some(u) = user {
        append_string_of_type(u, CHAR_USERINFO, out);
    }
    *out_user = Component::range(begin, out.len());
    if let Some(p) = pass {
        out.push(b':');
        let pb = out.len();
        append_string_of_type(p, CHAR_USERINFO, out);
        *out_pass = Component::range(pb, out.len());
    } else {
        *out_pass = Component::INVALID;
    }
    out.push(b'@');
    true
}

pub(crate) fn canonicalize_port(port: Option<&[u8]>, default_port: i32, out: &mut Vec<u8>, comp: &mut Component) -> bool {
    let Some(port) = port else {
        *comp = Component::INVALID;
        return true;
    };
    let num = parse_port(port, Component::new(0, port.len() as i32));
    if num == PORT_UNSPECIFIED || num == default_port {
        *comp = Component::INVALID;
        return true;
    }
    out.push(b':');
    let begin = out.len();
    if num == PORT_INVALID {
        append_invalid_narrow_string(port, out);
        *comp = Component::range(begin, out.len());
        return false;
    }
    out.extend_from_slice(num.to_string().as_bytes());
    *comp = Component::range(begin, out.len());
    true
}

fn should_escape_in_fragment(c: u8) -> bool {
    c < 0x20 || matches!(c, b' ' | b'"' | b'<' | b'>' | b'`' | 0x7f)
}

pub(crate) fn canonicalize_ref(input: Option<&[u8]>, out: &mut Vec<u8>, comp: &mut Component) {
    let Some(input) = input else {
        *comp = Component::INVALID;
        return;
    };
    out.push(b'#');
    let begin = out.len();
    let mut i = 0;
    while i < input.len() {
        let c = input[i];
        if c < 0x80 {
            if should_escape_in_fragment(c) {
                append_escaped(c, out);
            } else {
                out.push(c);
            }
        } else {
            append_utf8_escaped_char(input, &mut i, out);
        }
        i += 1;
    }
    *comp = Component::range(begin, out.len());
}

pub(crate) fn canonicalize_query(input: Option<&[u8]>, out: &mut Vec<u8>, comp: &mut Component) {
    let Some(input) = input else {
        *comp = Component::INVALID;
        return;
    };
    out.push(b'?');
    let begin = out.len();
    append_string_of_type(input, CHAR_QUERY, out);
    *comp = Component::range(begin, out.len());
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CanonMode {
    Special,
    File,
    NonSpecial,
}

impl CanonMode {
    fn special_like(self) -> bool {
        self != CanonMode::NonSpecial
    }
}

const PATH_PASS: u8 = 0;
const PATH_SPECIAL: u8 = 1;
const PATH_ESCAPE: u8 = 3;

fn path_flags(c: u8) -> u8 {
    match c {
        0..=0x20 | 0x7f.. => PATH_ESCAPE,
        b'"' | b'#' | b'%' | b'<' | b'>' | b'?' | b'\\' | b'^' | b'`' | b'{' | b'|' | b'}' => PATH_ESCAPE,
        b'.' => PATH_SPECIAL,
        _ => PATH_PASS,
    }
}

enum DotDisposition {
    NotADirectory,
    Cur,
    Up,
}

fn classify_after_dot(s: &[u8]) -> (DotDisposition, usize) {
    if s.is_empty() {
        return (DotDisposition::Cur, 0);
    }
    if crate::parse::is_slash_or_backslash(s[0]) {
        return (DotDisposition::Cur, 1);
    }
    let second = is_dot(s);
    if second > 0 {
        let after = &s[second..];
        if after.is_empty() {
            return (DotDisposition::Up, second);
        }
        if crate::parse::is_slash_or_backslash(after[0]) {
            return (DotDisposition::Up, second + 1);
        }
    }
    (DotDisposition::NotADirectory, 0)
}

fn back_up_to_previous_slash(path_begin: usize, out: &mut Vec<u8>) {
    let mut i = out.len() - 1;
    if i == path_begin {
        return;
    }
    loop {
        i -= 1;
        if out[i] == b'/' || i <= path_begin {
            break;
        }
    }
    out.truncate(i + 1);
}

fn push_dot(path: &[u8], i: usize, dotlen: usize, out: &mut Vec<u8>) {
    // PreservePercentEncodedDotInPath включена в Chrome 157.
    if dotlen == 3 {
        out.extend_from_slice(&[b'%', b'2', path[i + 2]]);
    } else {
        out.push(b'.');
    }
}

pub(crate) fn partial_path_internal(path: &[u8], path_begin: usize, mode: CanonMode, out: &mut Vec<u8>) -> bool {
    let mut i = 0;
    while i < path.len() {
        let c = path[i];
        let flags = path_flags(c);
        if flags & PATH_SPECIAL == 0 {
            out.push(c);
            i += 1;
            continue;
        }
        let dotlen = is_dot(&path[i..]);
        if dotlen > 0 {
            if out.len() > path_begin && out.last() == Some(&b'/') {
                let (disp, consumed) = classify_after_dot(&path[i + dotlen..]);
                match disp {
                    DotDisposition::NotADirectory => {
                        push_dot(path, i, dotlen, out);
                        i += dotlen - 1;
                    }
                    DotDisposition::Cur => i += dotlen + consumed - 1,
                    DotDisposition::Up => {
                        back_up_to_previous_slash(path_begin, out);
                        i += dotlen + consumed - 1;
                    }
                }
            } else {
                push_dot(path, i, dotlen, out);
                i += dotlen - 1;
            }
        } else if c == b'\\' {
            out.push(if mode.special_like() { b'/' } else { c });
        } else if c == b'%' {
            if decode_escaped(path, &mut i).is_some() {
                out.extend_from_slice(&[b'%', path[i - 1], path[i]]);
            } else {
                out.push(b'%');
            }
        } else {
            // Байты UTF-8 таблица Chromium экранирует по одному.
            append_escaped(c, out);
        }
        i += 1;
    }
    true
}

pub(crate) fn canonicalize_path(path: Option<&[u8]>, mode: CanonMode, out: &mut Vec<u8>, comp: &mut Component) -> bool {
    let begin = out.len();
    let mut ok = true;
    match path.filter(|p| !p.is_empty()) {
        Some(p) => {
            let leading = p[0] == b'/' || (mode.special_like() && p[0] == b'\\');
            if !leading {
                out.push(b'/');
            }
            ok = partial_path_internal(p, begin, mode, out);
        }
        None => {
            if mode.special_like() {
                out.push(b'/');
            }
        }
    }
    *comp = Component::range(begin, out.len());
    ok
}
