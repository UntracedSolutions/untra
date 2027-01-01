// Перенесённая логика Chromium 157.0.8103.78 (ADR 010 п. 5), файлы
// url/url_canon_host.cc,
// url/url_canon_ip.h,
// url/url_canon_ip.cc,
// url/url_idna_icu.cc;
// лицензия Chromium — third_party/chromium-data/LICENSE. Заголовки исходных файлов:
//
// Copyright 2013 The Chromium Authors (url_canon_host.cc, url_canon_ip.h, url_canon_ip.cc, url_idna_icu.cc)
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.

//! Хост: перенос `url_canon_host.cc`, `url_canon_ip.*`, `url_idna_icu.cc`
//! (Chromium 157). Вместо ICU — крейт `idna` с теми же флагами UTS 46.

use crate::canon::{
    CHAR_DEC, CHAR_HEX, CHAR_OCT, CanonMode, append_escaped, append_invalid_narrow_string,
    append_utf8_escaped_char, decode_escaped, is_char_of_type, is_hex_char, is_ipv4_char,
};
use crate::parse::Component;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HostFamily {
    Neutral,
    Broken,
    Ipv4,
    Ipv6,
}

const ESC: u8 = 0xff;

fn host_char(c: u8) -> u8 {
    match c {
        b' ' | b'*' => ESC,
        b'!' | b'"' | b'$' | b'&' | b'\'' | b'(' | b')' | b'+' | b',' | b'-' | b'.' => c,
        b'0'..=b'9' | b':' | b';' | b'=' | b'[' | b']' | b'_' | b'`' | b'{' | b'}' | b'~' => c,
        b'a'..=b'z' => c,
        b'A'..=b'Z' => c + 32,
        _ => 0,
    }
}

fn is_forbidden_host_code_point(c: u8) -> bool {
    matches!(
        c,
        0 | b'\t' | b'\n' | b'\r' | b' ' | b'#' | b'/' | b':' | b'<' | b'>' | b'?' | b'@' | b'[' | b'\\' | b']' | b'^' | b'|'
    )
}

const MAX_HOST_BUFFER_LENGTH: usize = 253 * 5;

/// `DoSimpleHost` для байтов: не-ASCII копируется как есть.
fn simple_host(host: &[u8], out: &mut Vec<u8>, has_non_ascii: &mut bool) -> bool {
    *has_non_ascii = false;
    let mut ok = true;
    let mut i = 0;
    while i < host.len() {
        let mut source = host[i];
        if source == b'%' {
            match decode_escaped(host, &mut i) {
                Some(v) => source = v,
                None => {
                    append_escaped(b'%', out);
                    ok = false;
                    i += 1;
                    continue;
                }
            }
        }
        if source < 0x80 {
            match host_char(source) {
                0 => {
                    append_escaped(source, out);
                    ok = false;
                }
                ESC => append_escaped(source, out),
                r => out.push(r),
            }
        } else {
            out.push(source);
            *has_non_ascii = true;
        }
        i += 1;
    }
    ok
}

/// `DoSimpleHost` для «широкой» строки (UTF-16 у Chromium; здесь — `char`).
fn simple_host_wide(host: &[char], out: &mut Vec<char>, has_non_ascii: &mut bool) -> bool {
    *has_non_ascii = false;
    let mut ok = true;
    let mut i = 0;
    while i < host.len() {
        let mut source = host[i];
        if source == '%' {
            let decoded = if i + 2 < host.len() {
                let (a, b) = (host[i + 1], host[i + 2]);
                if a.is_ascii() && b.is_ascii() && is_hex_char(a as u8) && is_hex_char(b as u8) {
                    Some(char::from(
                        (crate::canon::hex_value(a as u8) << 4) + crate::canon::hex_value(b as u8),
                    ))
                } else {
                    None
                }
            } else {
                None
            };
            match decoded {
                Some(v) => {
                    source = v;
                    i += 2;
                }
                None => {
                    out.extend(['%', '2', '5']);
                    ok = false;
                    i += 1;
                    continue;
                }
            }
        }
        if (source as u32) < 0x80 {
            let b = source as u8;
            match host_char(b) {
                0 => {
                    push_escaped_wide(b, out);
                    ok = false;
                }
                ESC => push_escaped_wide(b, out),
                r => out.push(char::from(r)),
            }
        } else {
            out.push(source);
            *has_non_ascii = true;
        }
        i += 1;
    }
    ok
}

fn push_escaped_wide(b: u8, out: &mut Vec<char>) {
    let mut tmp = Vec::with_capacity(3);
    append_escaped(b, &mut tmp);
    out.extend(tmp.into_iter().map(char::from));
}

fn wide_to_utf8(s: &[char]) -> Vec<u8> {
    s.iter().collect::<String>().into_bytes()
}

/// `IDNToASCII`: UTS 46 нетранзитивно, BiDi и CONTEXTJ проверяются, STD3 нет;
/// ошибки дефисов, пустых меток и длины не считаются ошибкой.
fn idn_to_ascii(src: &[char]) -> Option<Vec<char>> {
    let input = wide_to_utf8(src);
    let uts46 = idna::uts46::Uts46::new();
    let out = uts46
        .to_ascii(
            &input,
            idna::uts46::AsciiDenyList::EMPTY,
            idna::uts46::Hyphens::Allow,
            idna::uts46::DnsLength::Ignore,
        )
        .ok()?;
    if out.is_empty() {
        return None;
    }
    Some(out.chars().collect())
}

fn idn_host(host: &[char], out: &mut Vec<u8>) -> bool {
    let original_len = out.len();
    let mut escaped = Vec::new();
    let mut has_non_ascii = false;
    simple_host_wide(host, &mut escaped, &mut has_non_ascii);
    if escaped.len() > MAX_HOST_BUFFER_LENGTH {
        append_invalid_narrow_string(&wide_to_utf8(host), out);
        return false;
    }
    let Some(wide_output) = idn_to_ascii(&escaped) else {
        append_invalid_narrow_string(&wide_to_utf8(host), out);
        return false;
    };
    let mut narrow = Vec::new();
    let mut wide_non_ascii = false;
    let mut tmp = Vec::new();
    let ok = simple_host_wide(&wide_output, &mut tmp, &mut wide_non_ascii);
    if wide_non_ascii {
        out.truncate(original_len);
        append_invalid_narrow_string(&wide_to_utf8(&wide_output), out);
        return false;
    }
    narrow.extend(tmp.iter().map(|&c| c as u8));
    out.extend_from_slice(&narrow);
    ok
}

fn complex_host(host: &[u8], mut has_non_ascii: bool, has_escaped: bool, out: &mut Vec<u8>) -> bool {
    let begin = out.len();
    let mut all_escaped_valid = true;
    let utf8_source: Vec<u8> = if has_escaped {
        if !simple_host(host, out, &mut has_non_ascii) {
            all_escaped_valid = false;
        }
        if !has_non_ascii {
            return all_escaped_valid;
        }
        out[begin..].to_vec()
    } else {
        host.to_vec()
    };
    let Ok(utf16) = std::str::from_utf8(&utf8_source) else {
        out.truncate(begin);
        append_invalid_narrow_string(&utf8_source, out);
        return false;
    };
    let wide: Vec<char> = utf16.chars().collect();
    out.truncate(begin);
    idn_host(&wide, out) && all_escaped_valid
}

fn host_substring(host: &[u8], out: &mut Vec<u8>) -> bool {
    let has_non_ascii = host.iter().any(|&c| c >= 0x80);
    let has_escaped = host.contains(&b'%');
    if has_non_ascii || has_escaped {
        return complex_host(host, has_non_ascii, has_escaped, out);
    }
    let mut unused = false;
    simple_host(host, out, &mut unused)
}

fn opaque_host(host: &[u8], out: &mut Vec<u8>) -> bool {
    let mut i = 0;
    while i < host.len() {
        let c = host[i];
        if c != b'[' && c != b']' && c != b':' && c <= 0x7f && is_forbidden_host_code_point(c) {
            return false;
        }
        if !(0x20..=0x7e).contains(&c) {
            append_utf8_escaped_char(host, &mut i, out);
        } else {
            out.push(c);
        }
        i += 1;
    }
    true
}

pub(crate) struct HostInfo {
    pub family: HostFamily,
    pub out_host: Component,
}

/// `DoHost`: `spec` — строка-источник, `host` — участок в ней.
pub(crate) fn canonicalize_host(spec: &[u8], host: Component, mode: CanonMode, out: &mut Vec<u8>) -> HostInfo {
    let begin = out.len();
    let mut info = HostInfo { family: HostFamily::Neutral, out_host: Component::INVALID };
    if host.is_empty() {
        if host.begin != 0 && host.len == 0 {
            info.out_host = Component::new(begin as i32, 0);
        }
        return info;
    }
    let view = host.slice(spec);
    let ok = match mode {
        CanonMode::Special | CanonMode::File => host_substring(view, out),
        CanonMode::NonSpecial => opaque_host(view, out),
    };
    if ok {
        let mut ip = Vec::new();
        match mode {
            CanonMode::NonSpecial => {
                canonicalize_ipv6(&out[begin..], &mut ip, &mut info);
            }
            _ => {
                if !canonicalize_ipv4(&out[begin..], &mut ip, &mut info) {
                    canonicalize_ipv6(&out[begin..], &mut ip, &mut info);
                }
            }
        }
        if matches!(info.family, HostFamily::Ipv4 | HostFamily::Ipv6) {
            out.truncate(begin);
            out.extend_from_slice(&ip);
        }
    } else {
        info.family = HostFamily::Broken;
    }
    info.out_host = Component::range(begin, out.len());
    info
}

/// `true`, если семейство решено (IPv4 или сломанный IPv4).
fn canonicalize_ipv4(host: &[u8], out: &mut Vec<u8>, info: &mut HostInfo) -> bool {
    let mut addr = [0u8; 4];
    let mut n = 0;
    info.family = ipv4_address_to_number(host, &mut addr, &mut n);
    match info.family {
        HostFamily::Ipv4 => {
            append_ipv4(&addr, out);
            true
        }
        HostFamily::Broken => true,
        _ => false,
    }
}

fn canonicalize_ipv6(host: &[u8], out: &mut Vec<u8>, info: &mut HostInfo) -> bool {
    let mut addr = [0u8; 16];
    if !ipv6_address_to_number(host, &mut addr) {
        if host.iter().any(|&c| matches!(c, b'[' | b']' | b':')) {
            info.family = HostFamily::Broken;
            return true;
        }
        info.family = HostFamily::Neutral;
        return false;
    }
    out.push(b'[');
    append_ipv6(&addr, out);
    out.push(b']');
    info.family = HostFamily::Ipv6;
    true
}

pub(crate) fn append_ipv4(addr: &[u8], out: &mut Vec<u8>) {
    let parts: Vec<String> = addr[..4].iter().map(|b| b.to_string()).collect();
    out.extend_from_slice(parts.join(".").as_bytes());
}

pub(crate) fn append_ipv6(addr: &[u8; 16], out: &mut Vec<u8>) {
    // Самая длинная серия нулевых групп длиннее одной группы (первая при равенстве).
    let mut max = Component::INVALID;
    let mut cur = Component::INVALID;
    for i in (0..16).step_by(2) {
        let zero = addr[i] == 0 && addr[i + 1] == 0;
        if zero {
            if !cur.is_valid() {
                cur = Component::new(i as i32, 0);
            }
            cur.len += 2;
        }
        if !zero || i == 14 {
            if cur.len > 2 && cur.len > max.len {
                max = cur;
            }
            cur.reset();
        }
    }
    let mut i = 0i32;
    while i <= 14 {
        if i == max.begin && max.len > 0 {
            if i == 0 {
                out.push(b':');
            }
            out.push(b':');
            i = max.end();
        } else {
            let x = (u16::from(addr[i as usize]) << 8) | u16::from(addr[i as usize + 1]);
            i += 2;
            out.extend_from_slice(format!("{x:x}").as_bytes());
            if i < 16 {
                out.push(b':');
            }
        }
    }
}

fn string_to_u64(s: &[u8], base: u32) -> u64 {
    let mut r: u64 = 0;
    for &d in s {
        let Some(v) = char::from(d).to_digit(36) else { break };
        if v >= base {
            break;
        }
        r = r.wrapping_mul(u64::from(base)).wrapping_add(u64::from(v));
    }
    r
}

fn ipv4_component_to_number(c: &[u8], number: &mut u32) -> HostFamily {
    if c.is_empty() {
        return HostFamily::Neutral;
    }
    let (base, mut prefix) = if c[0] == b'0' {
        if c.len() == 1 {
            (CHAR_DEC, 0)
        } else if c[1] == b'X' || c[1] == b'x' {
            (CHAR_HEX, 2)
        } else {
            (CHAR_OCT, 1)
        }
    } else {
        (CHAR_DEC, 0)
    };
    while prefix < c.len() && c[prefix] == b'0' {
        prefix += 1;
    }
    let mut buf = [0u8; 16];
    let mut buf_len = 0;
    let mut broken_octal = false;
    for &ch in &c[prefix..] {
        if !is_char_of_type(ch, base) {
            if is_char_of_type(ch, CHAR_DEC) {
                broken_octal = true;
            } else {
                return HostFamily::Neutral;
            }
        }
        if buf_len < 16 {
            buf[buf_len] = ch;
            buf_len += 1;
        }
    }
    if broken_octal {
        return HostFamily::Broken;
    }
    let radix = match base {
        CHAR_HEX => 16,
        CHAR_OCT => 8,
        _ => 10,
    };
    let num = string_to_u64(&buf[..buf_len], radix);
    if num > u64::from(u32::MAX) {
        return HostFamily::Broken;
    }
    *number = num as u32;
    HostFamily::Ipv4
}

pub(crate) fn ipv4_address_to_number(host: &[u8], address: &mut [u8], num_components: &mut i32) -> HostFamily {
    let mut host = host;
    if host.last() == Some(&b'.') {
        host = &host[..host.len() - 1];
    }
    if host.is_empty() {
        return HostFamily::Neutral;
    }
    let mut values = [0u32; 4];
    let mut existing = 0usize;
    let mut comp_end = host.len();
    let mut pos = comp_end;
    loop {
        if pos != 0 && host[pos - 1] != b'.' {
            pos -= 1;
            continue;
        }
        let family = ipv4_component_to_number(&host[pos..comp_end], &mut values[existing]);
        if family == HostFamily::Neutral && existing == 0 {
            return HostFamily::Neutral;
        }
        if family != HostFamily::Ipv4 {
            return HostFamily::Broken;
        }
        existing += 1;
        if pos == 0 {
            break;
        }
        if existing == 4 {
            return HostFamily::Broken;
        }
        comp_end = pos - 1;
        pos -= 1;
    }
    for i in (1..existing).rev() {
        if values[i] > 255 {
            return HostFamily::Broken;
        }
        address[existing - i - 1] = values[i] as u8;
    }
    let mut last = values[0];
    let mut i = 4;
    while i >= existing {
        address[i - 1] = last as u8;
        last >>= 8;
        i -= 1;
    }
    if last != 0 {
        return HostFamily::Broken;
    }
    *num_components = existing as i32;
    HostFamily::Ipv4
}

struct Ipv6Parsed {
    hex: Vec<Component>,
    contraction: i32,
    ipv4: Component,
}

fn parse_ipv6(host: &[u8]) -> Option<Ipv6Parsed> {
    let mut p = Ipv6Parsed { hex: Vec::new(), contraction: -1, ipv4: Component::INVALID };
    if host.is_empty() {
        return None;
    }
    let end = host.len();
    let mut cur_begin = 0;
    let mut i = 0;
    loop {
        let is_colon = i < end && host[i] == b':';
        let is_contraction = is_colon && i + 1 < end && host[i + 1] == b':';
        if is_colon || i == end {
            let len = i - cur_begin;
            if len > 4 {
                return None;
            }
            if len == 0 && !((is_contraction && i == 0) || (i == end && p.contraction == p.hex.len() as i32)) {
                return None;
            }
            if len > 0 {
                if p.hex.len() >= 8 {
                    return None;
                }
                p.hex.push(Component::range(cur_begin, i));
            }
        }
        if i == end {
            break;
        }
        if is_contraction {
            if p.contraction != -1 {
                return None;
            }
            p.contraction = p.hex.len() as i32;
            i += 1;
        }
        if is_colon {
            cur_begin = i + 1;
        } else {
            let ch = host[i];
            if ch >= 0x80 {
                return None;
            }
            if !is_hex_char(ch) {
                if is_ipv4_char(ch) {
                    p.ipv4 = Component::range(cur_begin, end);
                    break;
                }
                return None;
            }
        }
        i += 1;
    }
    Some(p)
}

pub(crate) fn ipv6_address_to_number(host: &[u8], address: &mut [u8; 16]) -> bool {
    if host.len() < 2 || host[0] != b'[' || host[host.len() - 1] != b']' {
        return false;
    }
    let trimmed = &host[1..host.len() - 1];
    let Some(p) = parse_ipv6(trimmed) else { return false };
    let mut without = p.hex.len() as i32 * 2;
    if p.ipv4.is_valid() {
        without += 4;
    }
    let mut contraction_bytes = 0;
    if p.contraction != -1 {
        contraction_bytes = (16 - without).max(2);
    }
    if without + contraction_bytes != 16 {
        return false;
    }
    let mut idx = 0usize;
    for i in 0..=p.hex.len() {
        if i as i32 == p.contraction {
            for _ in 0..contraction_bytes {
                address[idx] = 0;
                idx += 1;
            }
        }
        if i != p.hex.len() {
            let n = string_to_u64(p.hex[i].slice(trimmed), 16) as u16;
            address[idx] = (n >> 8) as u8;
            address[idx + 1] = n as u8;
            idx += 2;
        }
    }
    if p.ipv4.is_valid() {
        let v4 = p.ipv4.slice(trimmed);
        let trailing_dot = v4.last() == Some(&b'.');
        let mut n = 0;
        if ipv4_address_to_number(v4, &mut address[idx..], &mut n) != HostFamily::Ipv4 {
            return false;
        }
        if n != 4 || trailing_dot {
            return false;
        }
    }
    true
}
