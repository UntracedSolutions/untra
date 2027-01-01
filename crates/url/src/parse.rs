// Перенесённая логика Chromium 157.0.8103.78 (ADR 010 п. 5), файлы
// url/third_party/mozilla/url_parse.cc,
// url/third_party/mozilla/url_parse.h,
// url/url_parse_file.cc,
// url/url_parse_internal.h;
// лицензия Chromium — third_party/chromium-data/LICENSE. Заголовки исходных файлов:
//
// Copyright 2013 The Chromium Authors (url_parse.h, url_parse_file.cc, url_parse_internal.h)
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.
//
// Заголовок url_parse.cc (в Chromium — отдельная лицензия,
// url/third_party/mozilla/LICENSE.txt; см. ADR 038 о MPL-1.1):
// Based on nsURLParsers.cc from Mozilla
// -------------------------------------
// The contents of this file are subject to the Mozilla Public License Version
// 1.1 (the "License"); you may not use this file except in compliance with
// the License. You may obtain a copy of the License at
// http://www.mozilla.org/MPL/
//
// Software distributed under the License is distributed on an "AS IS" basis,
// WITHOUT WARRANTY OF ANY KIND, either express or implied. See the License
// for the specific language governing rights and limitations under the
// License.
//
// The Original Code is mozilla.org code.
//
// The Initial Developer of the Original Code is
// Netscape Communications Corporation.
// Portions created by the Initial Developer are Copyright (C) 1998
// the Initial Developer. All Rights Reserved.
//
// Contributor(s):
//   Darin Fisher (original author)
//
// Alternatively, the contents of this file may be used under the terms of
// either the GNU General Public License Version 2 or later (the "GPL"), or
// the GNU Lesser General Public License Version 2.1 or later (the "LGPL"),
// in which case the provisions of the GPL or the LGPL are applicable instead
// of those above. If you wish to allow use of your version of this file only
// under the terms of either the GPL or the LGPL, and not to allow others to
// use your version of this file under the terms of the MPL, indicate your
// decision by deleting the provisions above and replace them with the notice
// and other provisions required by the GPL or the LGPL. If you do not delete
// the provisions above, a recipient may use your version of this file under
// the terms of any one of the MPL, the GPL or the LGPL.
//
// ***** END LICENSE BLOCK *****

//! Разбор URL на компоненты без канонизации: перенос
//! `url/third_party/mozilla/url_parse.cc`, `url_parse_file.cc` и
//! `url_parse_internal.h` (Chromium 157, ветка не-WIN32).

/// Участок строки: `len == -1` — компонента нет.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Component {
    pub begin: i32,
    pub len: i32,
}

impl Default for Component {
    fn default() -> Self {
        Self::INVALID
    }
}

impl Component {
    pub const INVALID: Self = Self { begin: 0, len: -1 };

    pub fn new(begin: i32, len: i32) -> Self {
        Self { begin, len }
    }

    pub fn range(begin: usize, end: usize) -> Self {
        Self { begin: begin as i32, len: (end - begin) as i32 }
    }

    pub fn end(&self) -> i32 {
        self.begin + self.len
    }

    pub fn uend(&self) -> usize {
        self.end() as usize
    }

    pub fn is_valid(&self) -> bool {
        self.len != -1
    }

    pub fn is_nonempty(&self) -> bool {
        self.len > 0
    }

    pub fn is_empty(&self) -> bool {
        self.len <= 0
    }

    pub fn reset(&mut self) {
        *self = Self::INVALID;
    }

    /// Срез строки; для отсутствующего компонента — пустой срез.
    pub fn slice<'a>(&self, spec: &'a [u8]) -> &'a [u8] {
        if self.len <= 0 {
            return &[];
        }
        &spec[self.begin as usize..self.uend()]
    }

    /// Срез строки, если компонент есть.
    pub fn maybe<'a>(&self, spec: &'a [u8]) -> Option<&'a [u8]> {
        if !self.is_valid() {
            return None;
        }
        Some(self.slice(spec))
    }
}

/// Разметка URL по компонентам.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Parsed {
    pub scheme: Component,
    pub username: Component,
    pub password: Component,
    pub host: Component,
    pub port: Component,
    pub path: Component,
    pub query: Component,
    pub r#ref: Component,
    pub potentially_dangling_markup: bool,
    pub has_opaque_path: bool,
    pub inner: Option<Box<Parsed>>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum ComponentType {
    Scheme,
    Username,
    Password,
    Host,
    Port,
    Path,
    Query,
    Ref,
}

impl Parsed {
    pub fn length(&self) -> i32 {
        if self.r#ref.is_valid() {
            return self.r#ref.end();
        }
        self.count_before(ComponentType::Ref, false)
    }

    pub(crate) fn count_before(&self, ty: ComponentType, include_delimiter: bool) -> i32 {
        use ComponentType as T;
        if ty == T::Scheme {
            return self.scheme.begin;
        }
        let mut cur = 0;
        if self.scheme.is_valid() {
            cur = self.scheme.end() + 1;
        }
        if self.username.is_valid() {
            if ty <= T::Username {
                return self.username.begin;
            }
            cur = self.username.end() + 1;
        }
        if self.password.is_valid() {
            if ty <= T::Password {
                return self.password.begin;
            }
            cur = self.password.end() + 1;
        }
        if self.host.is_valid() {
            if ty <= T::Host {
                return self.host.begin;
            }
            cur = self.host.end();
        }
        if self.port.is_valid() {
            if ty < T::Port || (ty == T::Port && include_delimiter) {
                return self.port.begin - 1;
            }
            if ty == T::Port {
                return self.port.begin;
            }
            cur = self.port.end();
        }
        if self.path.is_valid() {
            if ty <= T::Path {
                return self.path.begin;
            }
            cur = self.path.end();
        }
        if self.query.is_valid() {
            if ty < T::Query || (ty == T::Query && include_delimiter) {
                return self.query.begin - 1;
            }
            if ty == T::Query {
                return self.query.begin;
            }
            cur = self.query.end();
        }
        if self.r#ref.is_valid() {
            if ty == T::Ref && !include_delimiter {
                return self.r#ref.begin;
            }
            return self.r#ref.begin - 1;
        }
        cur
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ParserMode {
    Special,
    NonSpecial,
}

pub const PORT_UNSPECIFIED: i32 = -1;
pub const PORT_INVALID: i32 = -2;

pub(crate) fn is_slash_or_backslash(c: u8) -> bool {
    c == b'/' || c == b'\\'
}

pub(crate) fn should_trim(c: u8) -> bool {
    c <= b' '
}

pub(crate) fn trim_url(spec: &[u8], trim_path_end: bool) -> (usize, usize) {
    let mut begin = 0;
    let mut end = spec.len();
    while begin < end && should_trim(spec[begin]) {
        begin += 1;
    }
    if trim_path_end {
        while begin < end && should_trim(spec[end - 1]) {
            end -= 1;
        }
    }
    (begin, end)
}

pub(crate) fn count_slashes_or_backslashes(s: &[u8], mut at: usize) -> usize {
    let mut count = 0;
    while at < s.len() && is_slash_or_backslash(s[at]) {
        at += 1;
        count += 1;
    }
    count
}

pub(crate) fn count_slashes(s: &[u8], at: usize) -> usize {
    let mut count = 0;
    while at + count < s.len() && s[at + count] == b'/' {
        count += 1;
    }
    count
}

fn is_authority_terminator(c: u8, mode: ParserMode) -> bool {
    match mode {
        ParserMode::Special => is_slash_or_backslash(c) || c == b'?' || c == b'#',
        ParserMode::NonSpecial => c == b'/' || c == b'?' || c == b'#',
    }
}

fn find_next_authority_terminator(spec: &[u8], start: usize, mode: ParserMode) -> usize {
    (start..spec.len())
        .find(|&i| is_authority_terminator(spec[i], mode))
        .unwrap_or(spec.len())
}

fn parse_user_info(spec: &[u8], user: Component, username: &mut Component, password: &mut Component) {
    let mut colon = 0;
    while colon < user.len && spec[(user.begin + colon) as usize] != b':' {
        colon += 1;
    }
    if colon < user.len {
        *username = Component::new(user.begin, colon);
        *password = Component::new(user.begin + colon + 1, user.len - colon - 1);
    } else {
        *username = user;
        *password = Component::INVALID;
    }
}

fn parse_server_info(spec: &[u8], info: Component, hostname: &mut Component, port: &mut Component) {
    if info.len == 0 {
        hostname.reset();
        port.reset();
        return;
    }
    let mut ipv6_terminator = if spec[info.begin as usize] == b'[' { info.end() } else { -1 };
    let mut colon = -1;
    for i in info.begin..info.end() {
        match spec[i as usize] {
            b']' => ipv6_terminator = i,
            b':' => colon = i,
            _ => {}
        }
    }
    if colon > ipv6_terminator {
        *hostname = Component::new(info.begin, colon - info.begin);
        if hostname.len == 0 {
            hostname.reset();
        }
        *port = Component::new(colon + 1, info.end() - colon - 1);
    } else {
        *hostname = info;
        port.reset();
    }
}

pub(crate) fn parse_authority(spec: &[u8], auth: Component, mode: ParserMode, p: &mut Parsed) {
    if auth.len == 0 {
        p.username.reset();
        p.password.reset();
        p.host = match mode {
            ParserMode::Special => Component::INVALID,
            ParserMode::NonSpecial => Component::new(auth.begin, 0),
        };
        p.port.reset();
        return;
    }
    let mut i = auth.begin + auth.len - 1;
    while i > auth.begin && spec[i as usize] != b'@' {
        i -= 1;
    }
    if spec[i as usize] == b'@' {
        parse_user_info(spec, Component::new(auth.begin, i - auth.begin), &mut p.username, &mut p.password);
        parse_server_info(spec, Component::new(i + 1, auth.end() - i - 1), &mut p.host, &mut p.port);
    } else {
        p.username.reset();
        p.password.reset();
        parse_server_info(spec, auth, &mut p.host, &mut p.port);
    }
}

/// Делит путь на собственно путь, запрос и фрагмент.
pub(crate) fn parse_path(spec: &[u8], path: Component, filepath: &mut Component, query: &mut Component, r#ref: &mut Component) {
    let path_begin = path.begin as usize;
    let path_end = path.uend();
    let ref_sep = spec[path_begin..path_end].iter().position(|&c| c == b'#').map(|p| p + path_begin);
    let before_frag = ref_sep.unwrap_or(path_end);
    let query_sep = spec[path_begin..before_frag].iter().position(|&c| c == b'?').map(|p| p + path_begin);
    let mut file_end;
    let query_end;
    if let Some(r) = ref_sep {
        file_end = r;
        query_end = r;
        *r#ref = Component::range(r + 1, path_end);
    } else {
        file_end = path_end;
        query_end = path_end;
        r#ref.reset();
    }
    if let Some(q) = query_sep {
        file_end = q;
        *query = Component::range(q + 1, query_end);
    } else {
        query.reset();
    }
    if file_end != path_begin {
        *filepath = Component::range(path_begin, file_end);
    } else {
        filepath.reset();
    }
}

fn parse_path_into(spec: &[u8], path: Component, p: &mut Parsed) {
    let (mut f, mut q, mut r) = (Component::INVALID, Component::INVALID, Component::INVALID);
    parse_path(spec, path, &mut f, &mut q, &mut r);
    p.path = f;
    p.query = q;
    p.r#ref = r;
}

/// Схема — всё до первого `:` после ведущих пробельных символов.
pub fn extract_scheme(url: &[u8]) -> Option<Component> {
    let mut begin = 0;
    while begin < url.len() && should_trim(url[begin]) {
        begin += 1;
    }
    if begin == url.len() {
        return None;
    }
    (begin..url.len()).find(|&i| url[i] == b':').map(|i| Component::range(begin, i))
}

pub(crate) fn parse_after_special_scheme(spec: &[u8], after_scheme: usize, p: &mut Parsed) {
    let num_slashes = count_slashes_or_backslashes(spec, after_scheme);
    let mut after_slashes = after_scheme + num_slashes;
    let end_auth = find_next_authority_terminator(spec, after_slashes, ParserMode::Special);
    after_slashes = after_slashes.min(end_auth);
    let authority = Component::range(after_slashes, end_auth);
    parse_authority(spec, authority, ParserMode::Special, p);
    parse_path_into(spec, Component::range(end_auth, spec.len()), p);
}

pub fn parse_standard_url(url: &[u8]) -> Parsed {
    let (begin, len) = trim_url(url, true);
    let url = &url[..len];
    let mut p = Parsed::default();
    let after_scheme = if let Some(s) = extract_scheme(url) {
        p.scheme = s;
        s.uend() + 1
    } else {
        begin
    };
    parse_after_special_scheme(url, after_scheme, &mut p);
    p
}

pub(crate) fn parse_after_non_special_scheme(spec: &[u8], after_scheme: usize, p: &mut Parsed) {
    let num_slashes = count_slashes(spec, after_scheme);
    if num_slashes >= 2 {
        p.has_opaque_path = false;
        let after_slashes = after_scheme + 2;
        let end_auth = find_next_authority_terminator(spec, after_slashes, ParserMode::NonSpecial);
        parse_authority(spec, Component::range(after_slashes, end_auth), ParserMode::NonSpecial, p);
        parse_path_into(spec, Component::range(end_auth, spec.len()), p);
        return;
    }
    p.has_opaque_path = num_slashes != 1;
    p.username.reset();
    p.password.reset();
    p.host.reset();
    p.port.reset();
    parse_path_into(spec, Component::range(after_scheme, spec.len()), p);
}

pub(crate) fn parse_non_special_url(url: &[u8], trim_path_end: bool) -> Parsed {
    let (_, len) = trim_url(url, trim_path_end);
    let url = &url[..len];
    let mut p = Parsed::default();
    let after_scheme = if let Some(s) = extract_scheme(url) {
        p.scheme = s;
        s.uend() + 1
    } else {
        0
    };
    parse_after_non_special_scheme(url, after_scheme, &mut p);
    p
}

fn offset(c: &mut Component, by: usize) {
    c.begin += by as i32;
}

pub(crate) fn parse_filesystem_url(url: &[u8]) -> Parsed {
    let (begin, url_len) = trim_url(url, true);
    if begin == url_len {
        return Parsed::default();
    }
    let mut parsed = Parsed::default();
    let Some(mut scheme) = extract_scheme(&url[begin..url_len]) else {
        return Parsed::default();
    };
    offset(&mut scheme, begin);
    parsed.scheme = scheme;
    if scheme.uend() == url_len - 1 {
        return parsed;
    }
    let inner_start = scheme.uend() + 1;
    let inner_url = &url[inner_start..url_len];
    let Some(mut inner_scheme) = extract_scheme(inner_url) else {
        return parsed;
    };
    offset(&mut inner_scheme, inner_start);
    if inner_scheme.uend() == url_len - 1 {
        return parsed;
    }
    let inner_scheme_str = inner_scheme.slice(url);
    let mut inner = if inner_scheme_str.eq_ignore_ascii_case(b"file") {
        parse_file_url(inner_url)
    } else if inner_scheme_str.eq_ignore_ascii_case(b"filesystem") {
        return parsed;
    } else if crate::util::is_standard(inner_scheme_str) {
        parse_standard_url(inner_url)
    } else {
        return parsed;
    };
    for c in [
        &mut inner.scheme,
        &mut inner.username,
        &mut inner.password,
        &mut inner.host,
        &mut inner.port,
        &mut inner.query,
        &mut inner.r#ref,
        &mut inner.path,
    ] {
        offset(c, inner_start);
    }
    parsed.query = inner.query;
    inner.query.reset();
    parsed.r#ref = inner.r#ref;
    inner.r#ref.reset();
    let inner_ok = inner.scheme.is_valid() && inner.path.is_valid() && inner.inner.is_none();
    let inner_path = inner.path;
    parsed.inner = Some(Box::new(inner));
    let starts_with_slash = url.get(inner_path.begin as usize).is_some_and(|&c| is_slash_or_backslash(c));
    if !inner_ok || !starts_with_slash {
        return parsed;
    }
    let mut inner_path_end = inner_path.begin as usize + 1;
    while inner_path_end < url_len && !is_slash_or_backslash(url[inner_path_end]) {
        inner_path_end += 1;
    }
    let new_inner_len = inner_path_end as i32 - inner_path.begin;
    parsed.path = Component::new(inner_path_end as i32, inner_path.len - new_inner_len);
    if let Some(inner) = parsed.inner.as_mut() {
        inner.path.len = new_inner_len;
    }
    parsed
}

pub(crate) fn parse_path_url(url: &[u8], trim_path_end: bool) -> Parsed {
    let (scheme_begin, url_len) = trim_url(url, trim_path_end);
    if scheme_begin == url_len {
        return Parsed::default();
    }
    let mut parsed = Parsed::default();
    let path_begin = if let Some(mut s) = extract_scheme(&url[scheme_begin..url_len]) {
        offset(&mut s, scheme_begin);
        parsed.scheme = s;
        s.uend() + 1
    } else {
        scheme_begin
    };
    if path_begin == url_len {
        return parsed;
    }
    parse_path_into(&url[..url_len], Component::range(path_begin, url_len), &mut parsed);
    parsed
}

/// Номер порта: `PORT_UNSPECIFIED`, `PORT_INVALID` или 0..=65535.
pub fn parse_port(spec: &[u8], c: Component) -> i32 {
    if c.is_empty() {
        return PORT_UNSPECIFIED;
    }
    let digits = c.slice(spec);
    let Some(first) = digits.iter().position(|&d| d != b'0') else {
        return 0;
    };
    let digits = &digits[first..];
    if digits.len() > 5 {
        return PORT_INVALID;
    }
    let mut port = 0i32;
    for &d in digits {
        if !d.is_ascii_digit() {
            return PORT_INVALID;
        }
        port = port * 10 + i32::from(d - b'0');
    }
    if port > 65535 {
        return PORT_INVALID;
    }
    port
}

fn find_next_slash(spec: &[u8], from: usize) -> usize {
    let mut i = from;
    while i < spec.len() && !is_slash_or_backslash(spec[i]) {
        i += 1;
    }
    i
}

pub(crate) fn parse_file_url(url: &[u8]) -> Parsed {
    let (begin, end) = trim_url(url, true);
    let url = &url[..end];
    let mut parsed = Parsed::default();
    let num_slashes = count_slashes_or_backslashes(url, begin);
    let mut after_scheme = begin;
    if num_slashes == 0
        && let Some(mut s) = extract_scheme(&url[begin..])
    {
        offset(&mut s, begin);
        parsed.scheme = s;
        after_scheme = s.uend() + 1;
    }
    if after_scheme == url.len() {
        return parsed;
    }
    let num_slashes = count_slashes_or_backslashes(url, after_scheme);
    let after_slashes = after_scheme + num_slashes;
    if num_slashes == 2 {
        let next_slash = find_next_slash(url, after_slashes);
        if after_slashes < next_slash {
            parsed.host = Component::range(after_slashes, next_slash);
        } else {
            parsed.host.reset();
        }
        if next_slash < url.len() {
            parse_path_into(url, Component::range(next_slash, url.len()), &mut parsed);
        } else {
            parsed.path.reset();
        }
        return parsed;
    }
    parsed.host.reset();
    let path_begin = if num_slashes > 0 { after_scheme + num_slashes - 1 } else { after_scheme };
    parse_path_into(url, Component::range(path_begin, url.len()), &mut parsed);
    parsed
}
