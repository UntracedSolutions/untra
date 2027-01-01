// Перенесённая логика Chromium 157.0.8103.78 (ADR 010 п. 5), файлы
// url/url_canon_relative.cc;
// лицензия Chromium — third_party/chromium-data/LICENSE. Заголовки исходных файлов:
//
// Copyright 2013 The Chromium Authors (url_canon_relative.cc)
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.

//! Относительные ссылки: перенос `url_canon_relative.cc` (Chromium 157,
//! ветка не-WIN32).

use crate::canon::{
    CanonMode, canonical_scheme_char, canonicalize_path, canonicalize_query, canonicalize_ref, partial_path_internal,
};
use crate::parse::{
    Component, Parsed, count_slashes_or_backslashes, extract_scheme, is_slash_or_backslash,
    parse_after_non_special_scheme, parse_after_special_scheme, parse_file_url, parse_path, trim_url,
};
use crate::util::{
    Replacements, Source, canonicalize_file, canonicalize_non_special, canonicalize_standard, compare_scheme_component,
    insert_dot_segment, is_standard, standard_scheme_type,
};

fn are_schemes_equal(base: &[u8], cmp: &[u8]) -> bool {
    base.len() == cmp.len() && base.iter().zip(cmp).all(|(&b, &c)| canonical_scheme_char(c) == b)
}

fn is_valid_scheme(scheme: &[u8]) -> bool {
    scheme[0].is_ascii_alphabetic() && scheme[1..].iter().all(|&c| canonical_scheme_char(c) != 0)
}

/// `DoIsRelativeUrl`: `None` — разбор невозможен; `Some(None)` — ссылка
/// абсолютная; `Some(Some(участок))` — относительная.
pub(crate) fn is_relative_url(
    base: &[u8],
    base_parsed: &Parsed,
    input: &[u8],
    is_base_hierarchical: bool,
) -> Option<Option<Component>> {
    let (begin, end) = trim_url(input, true);
    let url = &input[begin..end];
    if url.is_empty() {
        if !is_base_hierarchical {
            return None;
        }
        return Some(Some(Component::new(begin as i32, 0)));
    }
    let whole = Component::range(begin, begin + url.len());
    let scheme = extract_scheme(url).filter(|s| s.len != 0);
    let Some(scheme) = scheme else {
        if url[0] != b'#' && !is_base_hierarchical {
            return None;
        }
        return Some(Some(whole));
    };
    let url_scheme = scheme.slice(url);
    if !is_valid_scheme(url_scheme) {
        if url[0] != b'#' && !is_base_hierarchical {
            return None;
        }
        return Some(Some(whole));
    }
    let base_scheme = base_parsed.scheme.maybe(base);
    let Some(base_scheme) = base_scheme.filter(|s| is_standard(s)) else {
        return Some(None);
    };
    if !are_schemes_equal(base_scheme, url_scheme) || !is_base_hierarchical {
        return Some(None);
    }
    if compare_scheme_component(url, scheme, b"filesystem") {
        return Some(None);
    }
    let colon = scheme.uend();
    let slashes = count_slashes_or_backslashes(url, colon + 1);
    if slashes <= 1 {
        return Some(Some(Component::range(begin + colon + 1, begin + url.len())));
    }
    Some(None)
}

fn copy_to_last_slash(spec: &[u8], begin: usize, end: usize, out: &mut Vec<u8>) {
    if end <= begin {
        return;
    }
    if let Some(last) = spec[begin..end].iter().rposition(|&c| c == b'/' || c == b'\\') {
        out.extend_from_slice(&spec[begin..=begin + last]);
    }
}

fn copy_one_component(source: &[u8], comp: Component, out: &mut Vec<u8>, out_comp: &mut Component) {
    if !comp.is_valid() {
        *out_comp = Component::INVALID;
        return;
    }
    let begin = out.len();
    out.extend_from_slice(comp.slice(source));
    *out_comp = Component::range(begin, out.len());
}

fn resolve_relative_path(
    base: &[u8],
    base_parsed: &Parsed,
    base_is_file: bool,
    rel: &[u8],
    mode: CanonMode,
    out: &mut Vec<u8>,
    op: &mut Parsed,
) -> bool {
    let mut success = true;
    let (mut path, mut query, mut r#ref) = (Component::INVALID, Component::INVALID, Component::INVALID);
    parse_path(rel, Component::new(0, rel.len() as i32), &mut path, &mut query, &mut r#ref);
    if base_parsed.path.is_empty() {
        out.extend_from_slice(&base[..base_parsed.length() as usize]);
    } else if !base_parsed.host.is_valid() && !base_is_file && base_parsed.inner.is_none() {
        out.extend_from_slice(&base[..base_parsed.scheme.uend()]);
        out.push(b':');
    } else {
        out.extend_from_slice(&base[..base_parsed.path.begin as usize]);
    }
    if path.is_nonempty() {
        let mut true_path_begin = out.len();
        let base_path_begin = base_parsed.path.begin as usize;
        if is_slash_or_backslash(rel[path.begin as usize]) {
            success &= canonicalize_path(Some(path.slice(rel)), CanonMode::Special, out, &mut op.path);
        } else {
            let path_begin = out.len();
            if base_parsed.path.is_empty() {
                out.push(b'/');
            }
            copy_to_last_slash(base, base_path_begin, base_parsed.path.end().max(0) as usize, out);
            success &= partial_path_internal(path.slice(rel), path_begin, mode, out);
            op.path = Component::range(path_begin, out.len());
        }
        if !base_parsed.host.is_valid() && op.path.is_valid() && op.path.slice(out).starts_with(b"//") {
            insert_dot_segment(out, &mut op.path);
            true_path_begin = op.path.begin as usize;
        }
        canonicalize_query(query.maybe(rel), out, &mut op.query);
        canonicalize_ref(r#ref.maybe(rel), out, &mut op.r#ref);
        op.path = Component::range(true_path_begin, op.path.uend());
        return success;
    }
    copy_one_component(base, base_parsed.path, out, &mut op.path);
    if query.is_valid() {
        canonicalize_query(query.maybe(rel), out, &mut op.query);
        canonicalize_ref(r#ref.maybe(rel), out, &mut op.r#ref);
        return success;
    }
    if base_parsed.query.is_valid() {
        out.push(b'?');
    }
    copy_one_component(base, base_parsed.query, out, &mut op.query);
    if r#ref.is_valid() {
        canonicalize_ref(r#ref.maybe(rel), out, &mut op.r#ref);
    }
    success
}

fn resolve_relative_host(base: &[u8], base_parsed: &Parsed, rel: &[u8], out: &mut Vec<u8>, op: &mut Parsed) -> bool {
    let ty = base_parsed.scheme.maybe(base).and_then(standard_scheme_type);
    let mut rp = Parsed::default();
    if ty.is_none() {
        parse_after_non_special_scheme(rel, 0, &mut rp);
    } else {
        parse_after_special_scheme(rel, 0, &mut rp);
    }
    let repl = Replacements {
        scheme: None,
        username: Some((rel, rp.username)),
        password: Some((rel, rp.password)),
        host: Some((rel, rp.host)),
        port: Some((rel, rp.port)),
        path: Some((rel, rp.path)),
        query: Some((rel, rp.query)),
        r#ref: Some((rel, rp.r#ref)),
    };
    let mut src = Source::new(base, base_parsed);
    src.apply(&repl);
    match ty {
        None => canonicalize_non_special(&src, out, op),
        Some(ty) => canonicalize_standard(&src, ty, out, op),
    }
}

/// `DoResolveRelativeUrl`.
pub(crate) fn resolve_relative_url(
    base: &[u8],
    base_parsed: &Parsed,
    base_is_file: bool,
    relative: &[u8],
    component: Component,
    out: &mut Vec<u8>,
    op: &mut Parsed,
) -> bool {
    let dangling = op.potentially_dangling_markup;
    *op = base_parsed.clone();
    if dangling {
        op.potentially_dangling_markup = true;
    }
    if base_parsed.scheme.is_empty() {
        out.extend_from_slice(&base[..base_parsed.length() as usize]);
        return false;
    }
    if component.is_empty() {
        let len = base_parsed.length() - (base_parsed.r#ref.len + 1);
        op.r#ref.reset();
        out.extend_from_slice(&base[..len as usize]);
        return true;
    }
    let rel = component.slice(relative);
    let slashes = count_slashes_or_backslashes(rel, 0);
    if base_is_file && slashes >= 2 {
        let parsed = parse_file_url(rel);
        return canonicalize_file(&Source::new(rel, &parsed), out, op);
    }
    if slashes >= 2 {
        return resolve_relative_host(base, base_parsed, rel, out, op);
    }
    // Chrome канонизирует путь в особом режиме и для неособых схем.
    resolve_relative_path(base, base_parsed, base_is_file, rel, CanonMode::Special, out, op)
}
