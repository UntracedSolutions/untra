// Перенесённая логика Chromium 157.0.8103.78 (ADR 010 п. 5), файлы
// url/url_util.cc,
// url/url_canon_stdurl.cc,
// url/url_canon_fileurl.cc,
// url/url_canon_filesystemurl.cc,
// url/url_canon_non_special_url.cc,
// url/url_canon_pathurl.cc;
// лицензия Chromium — third_party/chromium-data/LICENSE. Заголовки исходных файлов:
//
// Copyright 2013 The Chromium Authors (url_util.cc, url_canon_stdurl.cc,
// url_canon_fileurl.cc, url_canon_filesystemurl.cc, url_canon_pathurl.cc)
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.
//
// Copyright 2023 The Chromium Authors (url_canon_non_special_url.cc)
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.

//! Реестр схем и канонизаторы по типу URL: перенос `url_util.cc`,
//! `url_canon_stdurl.cc`, `url_canon_fileurl.cc`, `url_canon_filesystemurl.cc`,
//! `url_canon_non_special_url.cc`, `url_canon_pathurl.cc` (Chromium 157).

use crate::canon::{
    CanonMode, append_utf8_escaped_char, canonicalize_path, canonicalize_port, canonicalize_query,
    canonicalize_ref, canonicalize_scheme, canonicalize_user_info, remove_url_whitespace,
};
use crate::host::{HostFamily, canonicalize_host};
use crate::parse::{
    Component, PORT_UNSPECIFIED, Parsed, count_slashes_or_backslashes, extract_scheme, parse_file_url,
    parse_filesystem_url, parse_non_special_url, parse_path_url, parse_standard_url, trim_url,
};
use crate::relative::{is_relative_url, resolve_relative_url};

/// Тип стандартной схемы (`url::SchemeType`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SchemeType {
    WithHostPortAndUserInformation,
    WithHostAndPort,
    WithHost,
    WithoutAuthority,
}

/// Стандартные схемы реестра `//url` (без схем встраивателя).
const STANDARD_SCHEMES: &[(&[u8], SchemeType)] = &[
    (b"https", SchemeType::WithHostPortAndUserInformation),
    (b"http", SchemeType::WithHostPortAndUserInformation),
    (b"file", SchemeType::WithHost),
    (b"ftp", SchemeType::WithHostPortAndUserInformation),
    (b"wss", SchemeType::WithHostPortAndUserInformation),
    (b"ws", SchemeType::WithHostPortAndUserInformation),
    (b"filesystem", SchemeType::WithoutAuthority),
    // Схемы встраивателя. Исходников content/ и chrome/ в справочнике нет.
    // «Замер» — вывод из WPT url-constructor/url-origin Chrome 157
    // (tmp/wpt-spike/url.chrome.json: `<схема>://x:0` теряет порт и даёт
    // origin-кортеж, значит схема стандартная и только с хостом).
    // «По памяти» — content/common/url_schemes.cc, не подтверждено (долг в SPEC.md).
    (b"chrome", SchemeType::WithHost),           // по памяти, не подтверждено
    (b"chrome-untrusted", SchemeType::WithHost), // по памяти, не подтверждено
    (b"devtools", SchemeType::WithHost),         // по памяти, не подтверждено
    (b"chrome-extension", SchemeType::WithHost), // замер
    (b"chrome-search", SchemeType::WithHost),    // замер
    (b"chrome-distiller", SchemeType::WithHost), // замер
    (b"chrome-native", SchemeType::WithHost),    // замер (href без порта; origin `null`)
    (b"isolated-app", SchemeType::WithHost),     // замер
];

const OPAQUE_NON_SPECIAL_SCHEMES: &[&[u8]] = &[b"android", b"drivefs", b"chromeos-steam", b"steam", b"materialized-view"];

/// Схемы без доступа (`GetNoAccessSchemes`): их origin непрозрачен.
/// `about`, `javascript`, `data` — url/url_util.cc; `chrome-native` добавляет
/// встраиватель — вывод из замера WPT Chrome 157 (origin `null` у стандартной
/// схемы).
pub(crate) const NO_ACCESS_SCHEMES: &[&str] = &["about", "javascript", "data", "chrome-native"];

/// Тип стандартной схемы или `None` для нестандартной.
pub fn standard_scheme_type(scheme: &[u8]) -> Option<SchemeType> {
    if scheme.is_empty() {
        return None;
    }
    STANDARD_SCHEMES.iter().find(|(s, _)| scheme.eq_ignore_ascii_case(s)).map(|&(_, t)| t)
}

/// `url::IsStandard`.
pub fn is_standard(scheme: &[u8]) -> bool {
    standard_scheme_type(scheme).is_some()
}

fn is_opaque_non_special(spec: &[u8], scheme: Component) -> bool {
    if scheme.is_empty() {
        return false;
    }
    let view = scheme.slice(spec);
    OPAQUE_NON_SPECIAL_SCHEMES.iter().any(|s| view.eq_ignore_ascii_case(s))
}

pub(crate) fn compare_scheme_component(spec: &[u8], comp: Component, to: &[u8]) -> bool {
    if comp.is_empty() {
        return to.is_empty();
    }
    comp.slice(spec).eq_ignore_ascii_case(to)
}

/// `url::DefaultPortForScheme`.
pub fn default_port_for_scheme(scheme: &[u8]) -> i32 {
    match scheme {
        b"http" | b"ws" => 80,
        b"https" | b"wss" => 443,
        b"ftp" => 21,
        _ => PORT_UNSPECIFIED,
    }
}

/// Замена одного компонента: строка-источник и участок в ней.
pub(crate) type Replacement<'a> = Option<(&'a [u8], Component)>;

/// `url::Replacements`: `None` — компонент не меняется.
#[derive(Clone, Copy, Default)]
pub(crate) struct Replacements<'a> {
    pub scheme: Replacement<'a>,
    pub username: Replacement<'a>,
    pub password: Replacement<'a>,
    pub host: Replacement<'a>,
    pub port: Replacement<'a>,
    pub path: Replacement<'a>,
    pub query: Replacement<'a>,
    pub r#ref: Replacement<'a>,
}

/// `SetXxxStr`.
pub(crate) fn set_str(s: &[u8]) -> Replacement<'_> {
    Some((s, Component::new(0, s.len() as i32)))
}

/// `ClearXxx`.
pub(crate) const CLEAR: Replacement<'static> = Some((&[], Component::INVALID));

/// Источник канонизации: у каждого компонента своя строка (`UrlComponentSource`).
#[derive(Clone)]
pub(crate) struct Source<'a> {
    scheme: &'a [u8],
    username: &'a [u8],
    password: &'a [u8],
    host: &'a [u8],
    port: &'a [u8],
    path: &'a [u8],
    query: &'a [u8],
    r#ref: &'a [u8],
    pub parsed: Parsed,
}

impl<'a> Source<'a> {
    pub fn new(spec: &'a [u8], parsed: &Parsed) -> Self {
        Self {
            scheme: spec,
            username: spec,
            password: spec,
            host: spec,
            port: spec,
            path: spec,
            query: spec,
            r#ref: spec,
            parsed: parsed.clone(),
        }
    }

    /// `SetupOverrideComponents`.
    pub fn apply(&mut self, r: &Replacements<'a>) {
        let p = &mut self.parsed;
        for (repl, src, comp) in [
            (r.scheme, &mut self.scheme, &mut p.scheme),
            (r.username, &mut self.username, &mut p.username),
            (r.password, &mut self.password, &mut p.password),
            (r.host, &mut self.host, &mut p.host),
            (r.port, &mut self.port, &mut p.port),
            (r.path, &mut self.path, &mut p.path),
            (r.query, &mut self.query, &mut p.query),
            (r.r#ref, &mut self.r#ref, &mut p.r#ref),
        ] {
            if let Some((s, c)) = repl {
                *src = s;
                *comp = c;
            }
        }
    }

    fn scheme(&self) -> Option<&'a [u8]> {
        self.parsed.scheme.maybe(self.scheme)
    }
    fn username(&self) -> Option<&'a [u8]> {
        self.parsed.username.maybe(self.username)
    }
    fn password(&self) -> Option<&'a [u8]> {
        self.parsed.password.maybe(self.password)
    }
    pub fn host(&self) -> Option<&'a [u8]> {
        self.parsed.host.maybe(self.host)
    }
    fn port(&self) -> Option<&'a [u8]> {
        self.parsed.port.maybe(self.port)
    }
    pub fn path(&self) -> Option<&'a [u8]> {
        self.parsed.path.maybe(self.path)
    }
    fn query(&self) -> Option<&'a [u8]> {
        self.parsed.query.maybe(self.query)
    }
    fn r#ref(&self) -> Option<&'a [u8]> {
        self.parsed.r#ref.maybe(self.r#ref)
    }
    fn spec_until_host_or_empty(&self) -> &'a [u8] {
        let end = if self.parsed.host.is_valid() { self.parsed.host.uend() } else { 0 };
        &self.host[..end.min(self.host.len())]
    }
}

fn canonical_host(src: &Source, host: Component, mode: CanonMode, out: &mut Vec<u8>, out_host: &mut Component) -> bool {
    let info = canonicalize_host(src.spec_until_host_or_empty(), host, mode, out);
    *out_host = info.out_host;
    info.family != HostFamily::Broken
}

/// `DoCanonicalizeStandardUrl`.
pub(crate) fn canonicalize_standard(src: &Source, ty: SchemeType, out: &mut Vec<u8>, np: &mut Parsed) -> bool {
    let parsed = &src.parsed;
    let mut success = canonicalize_scheme(src.scheme(), out, &mut np.scheme);
    let user_info = ty == SchemeType::WithHostPortAndUserInformation;
    let ports = user_info || ty == SchemeType::WithHostAndPort;
    let have_authority;
    if (user_info && (parsed.username.is_valid() || parsed.password.is_valid()))
        || parsed.host.is_nonempty()
        || (ports && parsed.port.is_valid())
    {
        have_authority = true;
        if parsed.scheme.is_valid() {
            out.extend_from_slice(b"//");
        }
        if user_info {
            success &= canonicalize_user_info(src.username(), src.password(), out, &mut np.username, &mut np.password);
        } else {
            np.username.reset();
            np.password.reset();
        }
        success &= canonical_host(src, parsed.host, CanonMode::Special, out, &mut np.host);
        if parsed.host.is_empty() {
            success = false;
        }
        if ports {
            let default_port = default_port_for_scheme(np.scheme.slice(out));
            success &= canonicalize_port(src.port(), default_port, out, &mut np.port);
        } else {
            np.port.reset();
        }
    } else {
        have_authority = false;
        np.host.reset();
        np.username.reset();
        np.password.reset();
        np.port.reset();
        success = false;
    }
    if parsed.path.is_valid() {
        success &= canonicalize_path(src.path(), CanonMode::Special, out, &mut np.path);
    } else if have_authority || parsed.query.is_valid() || parsed.r#ref.is_valid() {
        np.path = Component::new(out.len() as i32, 1);
        out.push(b'/');
    } else {
        np.path.reset();
    }
    canonicalize_query(src.query(), out, &mut np.query);
    canonicalize_ref(src.r#ref(), out, &mut np.r#ref);
    if parsed.potentially_dangling_markup {
        np.potentially_dangling_markup = true;
    }
    success
}

fn contains_windows_drive_spec_until(spec: &[u8], start: usize, max: usize) -> Option<usize> {
    if spec.len() < 2 || start > spec.len() - 2 {
        return None;
    }
    let max = max.min(spec.len() - 2);
    (start..=max).find(|&o| spec[o].is_ascii_alphabetic() && matches!(spec[o + 1], b':' | b'|'))
}

/// `FindWindowsDriveLetter`.
fn find_windows_drive_letter(path: Option<&[u8]>) -> Option<usize> {
    let path = path?;
    let pos = contains_windows_drive_spec_until(path, 0, path.len())?;
    let mut tmp = Vec::new();
    let mut comp = Component::INVALID;
    let ok = canonicalize_path(Some(&path[..pos]), CanonMode::Special, &mut tmp, &mut comp);
    (ok && comp.len == 1 && tmp[comp.begin as usize] == b'/').then_some(pos)
}

/// `DoCanonicalizeFileUrl` (ветка не-WIN32).
pub(crate) fn canonicalize_file(src: &Source, out: &mut Vec<u8>, np: &mut Parsed) -> bool {
    np.username = Component::INVALID;
    np.password = Component::INVALID;
    np.port = Component::INVALID;
    np.scheme = Component::new(out.len() as i32, 4);
    out.extend_from_slice(b"file://");
    let mut host_range = src.parsed.host;
    if src.host() == Some(b"localhost") && find_windows_drive_letter(src.path()).is_some() {
        host_range.reset();
    }
    let mut success = canonical_host(src, host_range, CanonMode::File, out, &mut np.host);
    let begin = out.len();
    match src.path() {
        Some(p) if !p.is_empty() => {
            let mut fake = Component::INVALID;
            success &= canonicalize_path(Some(p), CanonMode::Special, out, &mut fake);
        }
        _ => out.push(b'/'),
    }
    np.path = Component::range(begin, out.len());
    canonicalize_query(src.query(), out, &mut np.query);
    canonicalize_ref(src.r#ref(), out, &mut np.r#ref);
    success
}

/// `DoCanonicalizeFileSystemUrl`: `spec` — строка, на которую указывает `inner`.
pub(crate) fn canonicalize_filesystem(spec: &[u8], src: &Source, out: &mut Vec<u8>, np: &mut Parsed) -> bool {
    np.username.reset();
    np.password.reset();
    np.host.reset();
    np.port.reset();
    let inner = src.parsed.inner.as_deref();
    let mut new_inner = Parsed::default();
    np.scheme = Component::new(out.len() as i32, 10);
    out.extend_from_slice(b"filesystem:");
    let Some(inner) = inner.filter(|i| i.scheme.is_valid()) else {
        return false;
    };
    let mut success = true;
    if compare_scheme_component(spec, inner.scheme, b"file") {
        new_inner.scheme = Component::new(out.len() as i32, 4);
        out.extend_from_slice(b"file://");
        success &= canonicalize_path(inner.path.maybe(spec), CanonMode::Special, out, &mut new_inner.path);
    } else if let Some(mut ty) = standard_scheme_type(inner.scheme.slice(spec)) {
        if ty == SchemeType::WithHostPortAndUserInformation {
            ty = SchemeType::WithHostAndPort;
        }
        success = canonicalize_standard(&Source::new(spec, inner), ty, out, &mut new_inner);
    } else {
        return false;
    }
    success &= new_inner.path.len > 1;
    success &= canonicalize_path(src.path(), CanonMode::Special, out, &mut np.path);
    canonicalize_query(src.query(), out, &mut np.query);
    canonicalize_ref(src.r#ref(), out, &mut np.r#ref);
    if success {
        np.inner = Some(Box::new(new_inner));
    }
    success
}

/// `DoCanonicalizePathUrl`.
pub(crate) fn canonicalize_path_url(src: &Source, out: &mut Vec<u8>, np: &mut Parsed) -> bool {
    let success = canonicalize_scheme(src.scheme(), out, &mut np.scheme);
    np.username.reset();
    np.password.reset();
    np.host.reset();
    np.port.reset();
    match src.path() {
        Some(p) => {
            let begin = out.len();
            let mut i = 0;
            while i < p.len() {
                let c = p[i];
                if !(0x20..=0x7e).contains(&c) {
                    append_utf8_escaped_char(p, &mut i, out);
                } else {
                    out.push(c);
                }
                i += 1;
            }
            np.path = Component::range(begin, out.len());
        }
        None => np.path.reset(),
    }
    canonicalize_query(src.query(), out, &mut np.query);
    canonicalize_ref(src.r#ref(), out, &mut np.r#ref);
    success
}

/// `DoCanonicalizeNonSpecialUrl` вместе с развилкой на непрозрачный путь.
pub(crate) fn canonicalize_non_special(src: &Source, out: &mut Vec<u8>, np: &mut Parsed) -> bool {
    np.has_opaque_path = src.parsed.has_opaque_path;
    if src.parsed.has_opaque_path {
        return canonicalize_path_url(src, out, np);
    }
    let parsed = &src.parsed;
    let mut success = canonicalize_scheme(src.scheme(), out, &mut np.scheme);
    let have_authority =
        parsed.username.is_valid() || parsed.password.is_valid() || parsed.host.is_valid() || parsed.port.is_valid();
    if have_authority {
        if parsed.scheme.is_valid() {
            out.extend_from_slice(b"//");
        }
        if parsed.host.is_nonempty() {
            success &= canonicalize_user_info(src.username(), src.password(), out, &mut np.username, &mut np.password);
        } else {
            np.username.reset();
            np.password.reset();
        }
        if parsed.host.is_valid() {
            success &= canonical_host(src, parsed.host, CanonMode::NonSpecial, out, &mut np.host);
        } else {
            np.host.reset();
            success = false;
        }
        if parsed.host.is_nonempty() {
            success &= canonicalize_port(src.port(), PORT_UNSPECIFIED, out, &mut np.port);
        } else {
            np.port.reset();
        }
    } else {
        np.host.reset();
        np.username.reset();
        np.password.reset();
        np.port.reset();
    }
    if parsed.path.is_valid() {
        if !parsed.host.is_valid() && parsed.path.is_empty() {
            np.path = Component::new(out.len() as i32, 1);
            out.push(b'/');
        } else {
            success &= canonicalize_path(src.path(), CanonMode::NonSpecial, out, &mut np.path);
            if !parsed.host.is_valid() && np.path.is_valid() && np.path.slice(out).starts_with(b"//") {
                insert_dot_segment(out, &mut np.path);
            }
        }
    } else {
        np.path.reset();
    }
    canonicalize_query(src.query(), out, &mut np.query);
    canonicalize_ref(src.r#ref(), out, &mut np.r#ref);
    if parsed.potentially_dangling_markup {
        np.potentially_dangling_markup = true;
    }
    success
}

/// Вставка `/.` перед путём, начинающимся с `//`, у URL без хоста.
pub(crate) fn insert_dot_segment(out: &mut Vec<u8>, path: &mut Component) {
    let at = path.begin as usize;
    out.splice(at..at, *b"/.");
    path.begin += 2;
}

/// `DoCanonicalize`.
pub(crate) fn canonicalize(spec: &[u8], trim_path_end: bool, remove_ws: bool, out: &mut Vec<u8>, np: &mut Parsed) -> bool {
    let (begin, end) = trim_url(spec, trim_path_end);
    let mut spec = &spec[begin..end];
    let mut buffer = Vec::new();
    if remove_ws {
        spec = remove_url_whitespace(spec, &mut buffer, &mut np.potentially_dangling_markup);
    }
    let Some(scheme) = extract_scheme(spec) else {
        return false;
    };
    if compare_scheme_component(spec, scheme, b"file") {
        canonicalize_file(&Source::new(spec, &parse_file_url(spec)), out, np)
    } else if compare_scheme_component(spec, scheme, b"filesystem") {
        canonicalize_filesystem(spec, &Source::new(spec, &parse_filesystem_url(spec)), out, np)
    } else if let Some(ty) = standard_scheme_type(scheme.slice(spec)) {
        canonicalize_standard(&Source::new(spec, &parse_standard_url(spec)), ty, out, np)
    } else if !is_opaque_non_special(spec, scheme) {
        canonicalize_non_special(&Source::new(spec, &parse_non_special_url(spec, trim_path_end)), out, np)
    } else {
        canonicalize_path_url(&Source::new(spec, &parse_path_url(spec, trim_path_end)), out, np)
    }
}

/// `DoResolveRelative`: `base` — `None` для пустого (null) базового URL.
pub(crate) fn resolve_relative(
    base: Option<&[u8]>,
    base_parsed: &Parsed,
    relative: &[u8],
    out: &mut Vec<u8>,
    np: &mut Parsed,
) -> bool {
    let mut buffer = Vec::new();
    let relative = remove_url_whitespace(relative, &mut buffer, &mut np.potentially_dangling_markup);
    let base_spec = base.unwrap_or(&[]);
    let mut base_is_authority_based = false;
    let mut base_is_hierarchical = false;
    if base.is_some() && base_parsed.scheme.is_nonempty() {
        let after_scheme = base_parsed.scheme.uend() + 1;
        let slashes = count_slashes_or_backslashes(base_spec, after_scheme);
        base_is_authority_based = slashes > 1;
        base_is_hierarchical = slashes > 0;
    }
    let is_hierarchical_base = base_parsed.scheme.is_nonempty() && !base_parsed.has_opaque_path;
    let Some(rel) =
        is_relative_url(base_spec, base_parsed, relative, base_is_hierarchical || is_hierarchical_base)
    else {
        return false;
    };
    match rel {
        Some(component) if base_is_authority_based && !is_hierarchical_base => {
            let authority = parse_standard_url(base_spec);
            if authority.host.is_nonempty() {
                let mut tmp = Vec::new();
                let ok = resolve_relative_url(base_spec, &authority, false, relative, component, &mut tmp, np);
                canonicalize(&tmp, true, true, out, np);
                return ok;
            }
        }
        Some(component) => {
            let file = base_parsed.scheme.is_nonempty() && compare_scheme_component(base_spec, base_parsed.scheme, b"file");
            return resolve_relative_url(base_spec, base_parsed, file, relative, component, out, np);
        }
        None => {}
    }
    canonicalize(relative, true, false, out, np)
}

/// `DoReplaceComponents`.
pub(crate) fn replace_components(
    spec: &[u8],
    parsed: &Parsed,
    repl: &Replacements,
    out: &mut Vec<u8>,
    np: &mut Parsed,
) -> bool {
    if let Some((s, c)) = repl.scheme {
        let mut replaced = Vec::new();
        let mut replaced_comp = Component::INVALID;
        canonicalize_scheme(c.maybe(s), &mut replaced, &mut replaced_comp);
        let after_colon = if parsed.scheme.is_valid() { parsed.scheme.uend() + 1 } else { 1 };
        if spec.len() > after_colon {
            replaced.extend_from_slice(&spec[after_colon..]);
        }
        let mut recanon = Vec::new();
        let mut recanon_parsed = Parsed::default();
        canonicalize(&replaced, true, true, &mut recanon, &mut recanon_parsed);
        let mut no_scheme = *repl;
        no_scheme.scheme = None;
        if parsed.potentially_dangling_markup {
            np.potentially_dangling_markup = true;
        }
        return replace_components(&recanon, &recanon_parsed, &no_scheme, out, np);
    }
    let mut src = Source::new(spec, parsed);
    src.apply(repl);
    if compare_scheme_component(spec, parsed.scheme, b"file") {
        return canonicalize_file(&src, out, np);
    }
    if compare_scheme_component(spec, parsed.scheme, b"filesystem") {
        return canonicalize_filesystem(spec, &src, out, np);
    }
    if let Some(ty) = parsed.scheme.maybe(spec).and_then(standard_scheme_type) {
        return canonicalize_standard(&src, ty, out, np);
    }
    if !is_opaque_non_special(spec, parsed.scheme) {
        return canonicalize_non_special(&src, out, np);
    }
    canonicalize_path_url(&src, out, np)
}
