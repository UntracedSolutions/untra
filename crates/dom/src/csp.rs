// Copyright 2014 The Chromium Authors
// Copyright 2019 The Chromium Authors
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions are
// met:
//
//    * Redistributions of source code must retain the above copyright
// notice, this list of conditions and the following disclaimer.
//    * Redistributions in binary form must reproduce the above
// copyright notice, this list of conditions and the following disclaimer
// in the documentation and/or other materials provided with the
// distribution.
//    * Neither the name of Google LLC nor the names of its
// contributors may be used to endorse or promote products derived from
// this software without specific prior written permission.
//
// THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
// "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
// LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
// A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
// OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
// SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
// LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
// DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
// THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
// (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
// OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
//
// Перенесено из Chromium 157.0.8103.78: services/network/public/cpp/content_security_policy/
//   content_security_policy.cc (разбор политик, fallback-директивы, self-источник),
//   third_party/blink/renderer/core/frame/csp/csp_source.cc, source_list_directive.cc,
//   csp_directive_list.cc, content_security_policy.cc (сопоставление источников, проверка по
//   директиве, тексты консоли), core/html/html_meta_element.cc и core/loader/http_equiv.cc
//   (`<meta http-equiv>`).

//! Content-Security-Policy документа (ADR 106): разбор заголовков ответа и `<meta http-equiv>`,
//! политики окна, проверка URL по директиве с fallback-цепочкой (Blink `AllowFromSource`) и
//! сообщения консоли о нарушениях. Единая точка проверки запросов страницы — `untra-page`
//! (`csp.rs`): назначение запроса → директива → [`CspList::allow`].

use crate::ConsoleSource;
use crate::node::{self, Node};
use crate::window::Window;
use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use untra_js::{Gc, Scope};
use url::Url;

/// `kInfraAsciiWhitespace`: TAB, LF, FF, CR, SPACE (без VT).
fn is_ws(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\x0c' | '\r' | ' ')
}

fn trim(s: &str) -> &str {
    s.trim_matches(is_ws)
}

/// Директива CSP (`network::mojom::CSPDirectiveName`; `script-src-v2` выключена в 157).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Directive {
    BaseUri,
    BlockAllMixedContent,
    ChildSrc,
    ConnectSrc,
    DefaultSrc,
    FencedFrameSrc,
    FontSrc,
    FormAction,
    FrameAncestors,
    FrameSrc,
    ImgSrc,
    ManifestSrc,
    MediaSrc,
    ObjectSrc,
    ReportTo,
    ReportUri,
    RequireTrustedTypesFor,
    Sandbox,
    ScriptSrc,
    ScriptSrcAttr,
    ScriptSrcElem,
    StyleSrc,
    StyleSrcAttr,
    StyleSrcElem,
    TreatAsPublicAddress,
    TrustedTypes,
    UpgradeInsecureRequests,
    WorkerSrc,
}

/// Имена директив в порядке `ToCSPDirectiveName`.
const NAMES: [(Directive, &str); 28] = [
    (Directive::BaseUri, "base-uri"),
    (Directive::BlockAllMixedContent, "block-all-mixed-content"),
    (Directive::ChildSrc, "child-src"),
    (Directive::ConnectSrc, "connect-src"),
    (Directive::DefaultSrc, "default-src"),
    (Directive::FencedFrameSrc, "fenced-frame-src"),
    (Directive::FrameAncestors, "frame-ancestors"),
    (Directive::FrameSrc, "frame-src"),
    (Directive::FontSrc, "font-src"),
    (Directive::FormAction, "form-action"),
    (Directive::ImgSrc, "img-src"),
    (Directive::ManifestSrc, "manifest-src"),
    (Directive::MediaSrc, "media-src"),
    (Directive::ObjectSrc, "object-src"),
    (Directive::ReportUri, "report-uri"),
    (Directive::RequireTrustedTypesFor, "require-trusted-types-for"),
    (Directive::Sandbox, "sandbox"),
    (Directive::ScriptSrc, "script-src"),
    (Directive::ScriptSrcAttr, "script-src-attr"),
    (Directive::ScriptSrcElem, "script-src-elem"),
    (Directive::StyleSrc, "style-src"),
    (Directive::StyleSrcAttr, "style-src-attr"),
    (Directive::StyleSrcElem, "style-src-elem"),
    (Directive::TreatAsPublicAddress, "treat-as-public-address"),
    (Directive::TrustedTypes, "trusted-types"),
    (Directive::UpgradeInsecureRequests, "upgrade-insecure-requests"),
    (Directive::WorkerSrc, "worker-src"),
    (Directive::ReportTo, "report-to"),
];

impl Directive {
    /// Имя директивы (`ToString(CSPDirectiveName)`).
    pub fn name(self) -> &'static str {
        NAMES.iter().find(|(d, _)| *d == self).map_or("", |(_, n)| n)
    }

    fn from_name(s: &str) -> Option<Self> {
        NAMES.iter().find(|(_, n)| n.eq_ignore_ascii_case(s)).map(|(d, _)| *d)
    }

    /// `CSPFallbackDirective`.
    fn fallback(self, original: Self) -> Option<Self> {
        use Directive::*;
        match self {
            ConnectSrc | FontSrc | ImgSrc | ManifestSrc | MediaSrc | ObjectSrc | ScriptSrc | StyleSrc => Some(DefaultSrc),
            ScriptSrcAttr | ScriptSrcElem => Some(ScriptSrc),
            StyleSrcAttr | StyleSrcElem => Some(StyleSrc),
            FencedFrameSrc => Some(FrameSrc),
            FrameSrc | WorkerSrc => Some(ChildSrc),
            ChildSrc if original == WorkerSrc => Some(ScriptSrc),
            ChildSrc => Some(DefaultSrc),
            _ => None,
        }
    }

    fn has_source_list(self) -> bool {
        use Directive::*;
        matches!(
            self,
            BaseUri
                | ChildSrc
                | ConnectSrc
                | DefaultSrc
                | FencedFrameSrc
                | FontSrc
                | FormAction
                | FrameAncestors
                | FrameSrc
                | ImgSrc
                | ManifestSrc
                | MediaSrc
                | ObjectSrc
                | ScriptSrc
                | ScriptSrcAttr
                | ScriptSrcElem
                | StyleSrc
                | StyleSrcAttr
                | StyleSrcElem
                | WorkerSrc
        )
    }

    /// `SupportedInReportOnly`.
    fn supported_in_report_only(self) -> bool {
        !matches!(self, Directive::Sandbox | Directive::UpgradeInsecureRequests | Directive::TreatAsPublicAddress)
    }

    /// `SupportedInMeta`.
    fn supported_in_meta(self) -> bool {
        !matches!(self, Directive::FrameAncestors | Directive::ReportUri | Directive::Sandbox | Directive::TreatAsPublicAddress)
    }

    /// Директивы скриптов, к которым относится `'strict-dynamic'` (`CheckDynamic`).
    fn dynamic_applies(self) -> bool {
        matches!(self, Directive::ScriptSrc | Directive::ScriptSrcAttr | Directive::ScriptSrcElem | Directive::WorkerSrc)
    }
}

/// `url::PORT_UNSPECIFIED`.
const NO_PORT: i32 = -1;

/// Источник списка (`network::mojom::CSPSource`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Source {
    scheme: String,
    host: String,
    port: i32,
    path: String,
    host_wildcard: bool,
    port_wildcard: bool,
}

/// Алгоритм хеша источника (`IntegrityAlgorithm`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HashAlgorithm {
    Sha256,
    Sha384,
    Sha512,
    Ed25519,
}

/// Хеш источника (`IntegrityMetadata`): алгоритм и байты значения.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Hash {
    algorithm: HashAlgorithm,
    value: Vec<u8>,
}

/// Список источников директивы (`network::mojom::CSPSourceList`).
#[derive(Clone, Debug, Default)]
struct SourceList {
    sources: Vec<Source>,
    nonces: Vec<String>,
    hashes: Vec<Hash>,
    url_hashes: Vec<Hash>,
    allow_self: bool,
    allow_star: bool,
    allow_dynamic: bool,
    /// `'unsafe-inline'` ([`InlineStyle`]).
    allow_inline: bool,
}

/// Политика (`network::mojom::ContentSecurityPolicy`): одна из списка через запятую.
#[derive(Clone, Debug)]
pub struct Policy {
    /// Текст политики (`header->header_value`).
    header: String,
    report_only: bool,
    self_origin: Source,
    /// Значения директив как в тексте (`raw_directives`), по первому вхождению.
    raw: Vec<(Directive, String)>,
    lists: Vec<(Directive, SourceList)>,
    report_endpoints: Vec<String>,
    use_reporting_api: bool,
}

/// `ComputeSelfOrigin`: схема, хост и порт (умолчание схемы, если не указан) URL документа.
fn self_origin(url: &Url) -> Source {
    if url.scheme() == "file" {
        return Source { scheme: "file".into(), port: NO_PORT, ..Default::default() };
    }
    Source {
        scheme: url.scheme().to_string(),
        host: url.host_str().unwrap_or("").to_string(),
        port: url.port_or_known_default().map_or(NO_PORT, i32::from),
        ..Default::default()
    }
}

/// `ParseContentSecurityPolicies`: политики заголовка (через запятую) с ошибками разбора.
pub(crate) fn parse_policies(value: &str, report_only: bool, meta: bool, base: &Url) -> (Vec<Policy>, Vec<String>) {
    let mut errors = Vec::new();
    let policies =
        value.split(',').map(trim).filter(|s| !s.is_empty()).map(|h| parse_policy(h, report_only, meta, base, &mut errors)).collect();
    (policies, errors)
}

/// `AddContentSecurityPolicyFromHeader`.
fn parse_policy(header: &str, report_only: bool, meta: bool, base: &Url, errors: &mut Vec<String>) -> Policy {
    let mut p = Policy {
        header: header.to_string(),
        report_only,
        self_origin: self_origin(base),
        raw: Vec::new(),
        lists: Vec::new(),
        report_endpoints: Vec::new(),
        use_reporting_api: false,
    };
    for directive in header.split(';').map(trim).filter(|s| !s.is_empty()) {
        // `ParseHeaderValue`: имя — до первого пробела, значение — остаток без пробелов по краям.
        let (name, value) = match directive.find(is_ws) {
            Some(i) => (&directive[..i], trim(&directive[i + 1..])),
            None => (directive, ""),
        };
        if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            errors.push(format!(
                "The Content-Security-Policy directive name '{name}' contains one or more invalid characters. Only ASCII \
                 alphanumeric characters or dashes '-' are allowed in directive names."
            ));
            continue;
        }
        let Some(d) = Directive::from_name(name) else {
            errors.push(unrecognized_directive(name));
            continue;
        };
        if p.raw.iter().any(|(r, _)| *r == d) {
            errors.push(format!("Ignoring duplicate Content-Security-Policy directive '{name}'."));
            continue;
        }
        p.raw.push((d, value.to_string()));
        if !value.chars().all(|c| is_ws(c) || (c.is_ascii_graphic() && c != ',' && c != ';')) {
            errors.push(format!(
                "The value for the Content-Security-Policy directive '{name}' contains one or more invalid characters. In a \
                 source expression, non-whitespace characters outside ASCII 0x21-0x7E must be Punycode-encoded, as described \
                 in RFC 3492 (https://tools.ietf.org/html/rfc3492), if part of the hostname and percent-encoded, as described \
                 in RFC 3986, section 2.1 (http://tools.ietf.org/html/rfc3986#section-2.1), if part of the path."
            ));
            continue;
        }
        if report_only && !d.supported_in_report_only() {
            errors.push(format!(
                "The Content Security Policy directive '{name}' is ignored when delivered in a report-only policy."
            ));
            continue;
        }
        if meta && !d.supported_in_meta() {
            errors.push(format!(
                "The Content Security Policy directive '{name}' is ignored when delivered via a <meta> element."
            ));
            continue;
        }
        match d {
            _ if d.has_source_list() => {
                let list = parse_source_list(d, value, errors);
                p.lists.push((d, list));
            }
            // `upgrade-insecure-requests` (апгрейд запросов) — долг SPEC.
            Directive::UpgradeInsecureRequests | Directive::TreatAsPublicAddress | Directive::BlockAllMixedContent => {
                warn_if_not_empty(name, value, errors)
            }
            Directive::ReportTo => {
                p.use_reporting_api = true;
                p.report_endpoints.clear();
                parse_report_directive(base, value, true, &mut p.report_endpoints, errors);
            }
            Directive::ReportUri if !p.use_reporting_api => {
                parse_report_directive(base, value, false, &mut p.report_endpoints, errors);
            }
            // `sandbox`, `trusted-types`, `require-trusted-types-for` — значение хранится
            // (`raw`), их применение — долг (SPEC).
            _ => {}
        }
    }
    p
}

/// `UnrecognizedDirectiveErrorMessage`.
fn unrecognized_directive(name: &str) -> String {
    if name.eq_ignore_ascii_case("allow") {
        return "The 'allow' directive has been replaced with 'default-src'. Please use that directive instead, as 'allow' \
                has no effect."
            .into();
    }
    if name.eq_ignore_ascii_case("options") {
        return "The 'options' directive has been replaced with the 'unsafe-inline' and 'unsafe-eval' source expressions \
                for the 'script-src' and 'style-src' directives. Please use those directives instead, as 'options' has no \
                effect."
            .into();
    }
    if name.eq_ignore_ascii_case("policy-uri") {
        return "The 'policy-uri' directive has been removed from the specification. Please specify a complete policy via \
                the Content-Security-Policy header."
            .into();
    }
    if name.eq_ignore_ascii_case("plugin-types") {
        return "The Content-Security-Policy directive 'plugin-types' has been removed from the specification. If you want \
                to block plugins, consider specifying \"object-src 'none'\" instead."
            .into();
    }
    format!("Unrecognized Content-Security-Policy directive '{name}'.")
}

/// `WarnIfDirectiveValueNotEmpty`.
fn warn_if_not_empty(name: &str, value: &str, errors: &mut Vec<String>) {
    if !value.is_empty() {
        errors.push(format!(
            "The Content Security Policy directive '{name}' should be empty, but was delivered with a value of '{value}'. \
             The directive has been applied, and the value ignored."
        ));
    }
}

/// `ParseReportDirective`.
fn parse_report_directive(base: &Url, value: &str, reporting_api: bool, out: &mut Vec<String>, errors: &mut Vec<String>) {
    let values: Vec<&str> = value.split(is_ws).filter(|s| !s.is_empty()).collect();
    if reporting_api && values.len() > 1 {
        errors.push(
            "The Content Security Policy directive 'report-to' contains more than one endpoint. Only the first one will \
             be used, the other ones will be ignored."
                .into(),
        );
    }
    for uri in values {
        if reporting_api {
            out.push(uri.to_string());
            break;
        }
        let Ok(url) = base.join(uri) else {
            errors.push(format!(
                "The Content Security Policy directive 'report-uri' specifies an invalid endpoint '{uri}'. It will be ignored."
            ));
            continue;
        };
        if base.scheme() == "https" && !crate::is_potentially_trustworthy(&url) {
            errors.push(format!(
                "The Content Security Policy directive 'report-uri' specifies as endpoint '{uri}'. This endpoint will be \
                 ignored since it violates the policy for Mixed Content."
            ));
            continue;
        }
        out.push(url.to_string());
    }
}

/// `ParseSourceList`.
fn parse_source_list(d: Directive, value: &str, errors: &mut Vec<String>) -> SourceList {
    let mut list = SourceList::default();
    let value = trim(value);
    if value.eq_ignore_ascii_case("'none'") {
        return list;
    }
    let tokens: Vec<&str> = value.split(is_ws).filter(|s| !s.is_empty()).collect();
    let name = d.name();
    let mut contains_none = false;
    for &e in &tokens {
        let is = |k: &str| e.eq_ignore_ascii_case(k);
        if is("'none'") {
            contains_none = true;
            continue;
        }
        if is("'self'") {
            list.allow_self = true;
            continue;
        }
        if is("*") {
            list.allow_star = true;
            continue;
        }
        if Directive::from_name(e).is_some() {
            errors.push(format!(
                "The Content-Security-Policy directive '{name}' contains '{e}' as a source expression. Did you want to add \
                 it as a directive and forget a semicolon?"
            ));
        }
        if let Some(source) = parse_source(name, e, errors) {
            list.sources.push(source);
            continue;
        }
        if d == Directive::FrameAncestors {
            errors.push(format!(
                "The Content-Security-Policy directive 'frame-ancestors' does not support the source expression '{e}'"
            ));
            continue;
        }
        // Ключевые слова inline и `eval` разбираются, их применение — часть 2 ADR 106 (SPEC);
        // `'unsafe-inline'` действует для `<style>` ([`InlineStyle`]).
        if is("'unsafe-inline'") {
            list.allow_inline = true;
            continue;
        }
        if is("'inline-speculation-rules'") {
            if !matches!(d, Directive::ScriptSrc | Directive::ScriptSrcElem) {
                errors.push(format!(
                    "The Content-Security-Policy directive '{name}' contains '{e}' as a source expression that is \
                     permitted only for 'script-src' and 'script-src-elem' directives. It will be ignored."
                ));
            }
            continue;
        }
        if is("'strict-dynamic'") {
            list.allow_dynamic = true;
            continue;
        }
        // `'strict-dynamic-url'` и `'eval-…'` — при `kCSPScriptSrcHashesInV1` (включена в 157),
        // действуют только с `CSPHashesV1` (экспериментальная): разбираются без применения;
        // `'report-sha…'` — алгоритм хеша отчёта Reporting API (долг).
        if ["'unsafe-eval'", "'wasm-eval'", "'wasm-unsafe-eval'", "'unsafe-hashes'", "'report-sample'"]
            .iter()
            .chain(&["'trusted-types-eval'", "'strict-dynamic-url'", "'report-sha256'", "'report-sha384'", "'report-sha512'"])
            .any(|k| is(k))
        {
            continue;
        }
        if let Some(nonce) = parse_nonce(e) {
            list.nonces.push(nonce);
        } else if let Some(h) = quoted(e).and_then(parse_unquoted_hash) {
            list.hashes.push(h);
        } else if let Some(h) = parse_prefixed_hash("'url-", e) {
            list.url_hashes.push(h);
        } else if parse_prefixed_hash("'eval-", e).is_none() {
            errors.push(format!(
                "The source list for the Content Security Policy directive '{name}' contains an invalid source: '{e}'. It \
                 will be ignored."
            ));
        }
    }
    if contains_none && tokens.iter().any(|t| !t.eq_ignore_ascii_case("'report-sample'") && !t.eq_ignore_ascii_case("'none'")) {
        errors.push(format!(
            "The Content-Security-Policy directive '{name}' contains the keyword 'none' alongside with other source \
             expressions. The keyword 'none' must be the only source expression in the directive value, otherwise it is \
             ignored."
        ));
    }
    list
}

/// `ParseSource`: `схема:`, `[схема://]хост[:порт][путь]`.
fn parse_source(name: &str, expression: &str, errors: &mut Vec<String>) -> Option<Source> {
    let mut s = Source { port: NO_PORT, ..Default::default() };
    let mut e = expression;
    let mut pos = e.find([':', '/']);
    if let Some(p) = pos.filter(|&p| e.as_bytes()[p] == b':') {
        if p + 1 == e.len() {
            return parse_scheme(&e[..p], &mut s).then_some(s);
        }
        if e.as_bytes()[p + 1] == b'/' {
            if p + 2 >= e.len() || e.as_bytes()[p + 2] != b'/' {
                return None;
            }
            if !parse_scheme(&e[..p], &mut s) {
                return None;
            }
            e = &e[p + 3..];
            pos = e.find([':', '/']);
        }
    }
    if !parse_host(&e[..pos.unwrap_or(e.len())], &mut s) {
        return None;
    }
    let Some(p) = pos else { return Some(s) };
    e = &e[p..];
    if e.starts_with(':') {
        let port_end = e.find('/');
        if !parse_port(&e[1..port_end.unwrap_or(e.len())], &mut s) {
            return None;
        }
        let Some(end) = port_end else { return Some(s) };
        e = &e[end..];
    }
    if e.is_empty() {
        return Some(s);
    }
    let q = e.find(['#', '?']);
    let parsed = parse_path(&e[..q.unwrap_or(e.len())], &mut s);
    if parsed && let Some(q) = q {
        let ignoring = if e.as_bytes()[q] == b'?' {
            "The query component, including the '?', will be ignored."
        } else {
            "The fragment identifier, including the '#', will be ignored."
        };
        errors.push(format!(
            "The source list for Content Security Policy directive '{name}' contains a source with an invalid path: '{e}'. \
             {ignoring}"
        ));
    }
    parsed.then_some(s)
}

fn parse_scheme(scheme: &str, s: &mut Source) -> bool {
    let mut c = scheme.chars();
    if !c.next().is_some_and(|c| c.is_ascii_alphabetic()) || !c.all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)) {
        return false;
    }
    s.scheme = scheme.to_ascii_lowercase();
    true
}

fn parse_host(host: &str, s: &mut Source) -> bool {
    let mut host = host;
    if host.is_empty() {
        return false;
    }
    if let Some(rest) = host.strip_prefix('*') {
        if rest.is_empty() {
            s.host_wildcard = true;
            return true;
        }
        let Some(rest) = rest.strip_prefix('.') else { return false };
        s.host_wildcard = true;
        host = rest;
    }
    if host.is_empty() {
        return false;
    }
    let pieces: Vec<&str> = host.split('.').collect();
    for (i, piece) in pieces.iter().enumerate() {
        if (piece.is_empty() && i + 1 < pieces.len()) || !piece.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            return false;
        }
    }
    s.host = host.to_ascii_lowercase();
    true
}

fn parse_port(port: &str, s: &mut Source) -> bool {
    if port.is_empty() {
        return false;
    }
    if port == "*" {
        s.port_wildcard = true;
        return true;
    }
    if !port.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    match port.parse::<i32>() {
        Ok(p) => {
            s.port = p;
            true
        }
        Err(_) => false,
    }
}

fn parse_path(path: &str, s: &mut Source) -> bool {
    if !path.starts_with('/') {
        return false;
    }
    s.path = decode_escapes(path);
    true
}

/// `DecodeUrlEscapeSequences(…, kUtf8OrIsomorphic)`: `%XX` — байты; не UTF-8 — побайтно в
/// U+0000–U+00FF.
fn decode_escapes(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        if b[i] == b'%'
            && let (Some(h), Some(l)) = (b.get(i + 1).copied().and_then(hex), b.get(i + 2).copied().and_then(hex))
        {
            out.push((h * 16 + l) as u8);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    match String::from_utf8(out) {
        Ok(s) => s,
        Err(e) => e.into_bytes().iter().map(|&c| c as char).collect(),
    }
}

/// `IsBase64`: знаки base64 и base64url, затем не больше двух `=`.
fn is_base64(e: &str) -> bool {
    let body = e.trim_end_matches('=');
    !body.is_empty()
        && e.len() - body.len() <= 2
        && body.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '_' | '/'))
}

/// `ParseNonce`: `'nonce-<base64>'`.
fn parse_nonce(e: &str) -> Option<String> {
    if e.len() < 8 || !e.as_bytes()[..7].eq_ignore_ascii_case(b"'nonce-") || !e.ends_with('\'') {
        return None;
    }
    let sub = &e[7..e.len() - 1];
    is_base64(sub).then(|| sub.to_string())
}

/// Выражение в одинарных кавычках без них.
fn quoted(e: &str) -> Option<&str> {
    (e.len() >= 2 && e.starts_with('\'') && e.ends_with('\'')).then(|| &e[1..e.len() - 1])
}

/// `ParseUnquotedHash`: `sha256-`, `sha-256-`… и значение base64 (`+`/`/` приводятся к base64url).
fn parse_unquoted_hash(e: &str) -> Option<Hash> {
    const PREFIXES: [(&str, HashAlgorithm); 7] = [
        ("sha256-", HashAlgorithm::Sha256),
        ("sha384-", HashAlgorithm::Sha384),
        ("sha512-", HashAlgorithm::Sha512),
        ("sha-256-", HashAlgorithm::Sha256),
        ("sha-384-", HashAlgorithm::Sha384),
        ("sha-512-", HashAlgorithm::Sha512),
        ("ed25519-", HashAlgorithm::Ed25519),
    ];
    for (prefix, algorithm) in PREFIXES {
        if e.len() >= prefix.len() && e.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes()) {
            let sub = &e[prefix.len()..];
            if !is_base64(sub) {
                return None;
            }
            return base64url_decode(sub).map(|value| Hash { algorithm, value });
        }
    }
    None
}

/// `ParsePrefixedHash`: `'url-…'`, `'eval-…'`.
fn parse_prefixed_hash(prefix: &str, e: &str) -> Option<Hash> {
    if e.len() <= prefix.len() || !e.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes()) || !e.ends_with('\'') {
        return None;
    }
    parse_unquoted_hash(&e[prefix.len()..e.len() - 1])
}

/// `Base64UrlDecode(…, IGNORE_PADDING)` после замены `+`→`-`, `/`→`_`.
fn base64url_decode(s: &str) -> Option<Vec<u8>> {
    let s = s.trim_end_matches('=');
    if s.len() % 4 == 1 {
        return None;
    }
    let val = |c: u8| -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => u32::from(c - b'A'),
            b'a'..=b'z' => u32::from(c - b'a') + 26,
            b'0'..=b'9' => u32::from(c - b'0') + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            _ => return None,
        })
    };
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    for chunk in s.as_bytes().chunks(4) {
        let mut acc = 0u32;
        for (i, &c) in chunk.iter().enumerate() {
            acc |= val(c)? << (18 - 6 * i);
        }
        let bytes = acc.to_be_bytes();
        out.extend_from_slice(&bytes[1..chunk.len()]);
    }
    Some(out)
}

/// Схема со стандартным разбором KURL (`IsStandard`): у прочих нет хоста и порта.
fn standard(url: &Url) -> bool {
    url.is_special()
}

/// `DefaultPortForProtocol`.
fn default_port(scheme: &str) -> i32 {
    match scheme {
        "http" | "ws" => 80,
        "https" | "wss" => 443,
        "ftp" => 21,
        _ => NO_PORT,
    }
}

/// `IsDefaultPortForProtocol`.
fn is_default_port(port: i32, scheme: &str) -> bool {
    port != NO_PORT && port == default_port(scheme)
}

/// Порт URL, если указан не по умолчанию (`KURL::HasPort`/`Port`).
fn url_port(url: &Url) -> i32 {
    if standard(url) { url.port().map_or(NO_PORT, i32::from) } else { NO_PORT }
}

fn url_host(url: &Url) -> &str {
    if standard(url) { url.host_str().unwrap_or("") } else { "" }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SchemeMatch {
    No,
    Upgrade,
    Exact,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PortMatch {
    No,
    Wildcard,
    Upgrade,
    Exact,
}

impl Source {
    fn scheme_matches(&self, protocol: &str, self_protocol: &str) -> SchemeMatch {
        let scheme = if self.scheme.is_empty() { self_protocol } else { &self.scheme };
        if scheme == protocol {
            SchemeMatch::Exact
        } else if (scheme == "http" && protocol == "https") || (scheme == "ws" && protocol == "wss") {
            SchemeMatch::Upgrade
        } else {
            SchemeMatch::No
        }
    }

    fn host_matches(&self, host: &str) -> bool {
        if self.host_wildcard {
            return self.host.is_empty() || host.strip_suffix(self.host.as_str()).is_some_and(|h| h.ends_with('.'));
        }
        self.host == host
    }

    fn path_matches(&self, url_path: &str) -> bool {
        if self.path.is_empty() || (self.path == "/" && url_path.is_empty()) {
            return true;
        }
        let path = decode_escapes(url_path);
        if self.path.ends_with('/') { path.starts_with(&self.path) } else { path == self.path }
    }

    fn port_matches(&self, self_protocol: &str, port: i32, protocol: &str) -> PortMatch {
        if self.port_wildcard {
            return PortMatch::Wildcard;
        }
        if port == self.port {
            return if port == NO_PORT { PortMatch::Wildcard } else { PortMatch::Exact };
        }
        let is_scheme_http = if self.scheme.is_empty() { self_protocol == "http" } else { self.scheme == "http" };
        if (self.port == 80 || ((self.port == NO_PORT || self.port == 443) && is_scheme_http))
            && (port == 443 || (port == NO_PORT && default_port(protocol) == 443))
        {
            return PortMatch::Upgrade;
        }
        if port == NO_PORT {
            return if is_default_port(self.port, protocol) { PortMatch::Exact } else { PortMatch::No };
        }
        if self.port == NO_PORT {
            return if is_default_port(port, protocol) { PortMatch::Exact } else { PortMatch::No };
        }
        PortMatch::No
    }

    fn scheme_only(&self) -> bool {
        self.host.is_empty() && !self.host_wildcard
    }

    /// `CSPSourceMatches`; после редиректа путь не сверяется.
    fn matches(&self, self_protocol: &str, url: &Url, redirected: bool) -> bool {
        let schemes = self.scheme_matches(url.scheme(), self_protocol);
        if schemes == SchemeMatch::No {
            return false;
        }
        if self.scheme_only() {
            return true;
        }
        let paths = redirected || self.path_matches(url.path());
        let ports = self.port_matches(self_protocol, url_port(url), url.scheme());
        let requires_upgrade = schemes == SchemeMatch::Upgrade || ports == PortMatch::Upgrade;
        let can_upgrade = schemes == SchemeMatch::Upgrade && matches!(ports, PortMatch::Upgrade | PortMatch::Wildcard);
        if requires_upgrade && !can_upgrade {
            return false;
        }
        self.host_matches(url_host(url)) && ports != PortMatch::No && paths
    }

    /// `CSPSourceMatchesAsSelf`.
    fn matches_as_self(&self, url: &Url) -> bool {
        let protocol = url.scheme();
        let schemes = self.scheme_matches(protocol, &self.scheme);
        if protocol == "file" && schemes == SchemeMatch::Exact {
            return true;
        }
        let hosts = self.host_matches(url_host(url));
        let port = url_port(url);
        let ports = self.port_matches(&self.scheme, port, protocol);
        if schemes == SchemeMatch::Exact && hosts && matches!(ports, PortMatch::Exact | PortMatch::Wildcard) {
            return true;
        }
        let ports_or_defaults = ports == PortMatch::Exact
            || ((is_default_port(self.port, &self.scheme) || self.port == NO_PORT)
                && (port == NO_PORT || is_default_port(port, protocol)));
        hosts && ports_or_defaults && (protocol == "https" || protocol == "wss" || self.scheme == "http")
    }
}

impl SourceList {
    /// `CSPSourceListAllows` (`*` у `ws:`/`wss:` — «allowed only if wildcard matches ws», то
    /// есть пропуск).
    fn allows(&self, self_origin: &Source, url: &Url, redirected: bool) -> bool {
        let protocol = url.scheme();
        if self.allow_star
            && (matches!(protocol, "http" | "https") || (!protocol.is_empty() && protocol.eq_ignore_ascii_case(&self_origin.scheme)))
        {
            return true;
        }
        if self.allow_self && self_origin.matches_as_self(url) {
            return true;
        }
        if self.sources.iter().any(|s| s.matches(&self_origin.scheme, url, redirected)) {
            return true;
        }
        self.allow_star && matches!(protocol, "ws" | "wss")
    }

    /// `CSPSourceListAllowNonce`.
    fn allow_nonce(&self, nonce: &str) -> bool {
        let n = nonce.trim_matches(|c: char| c.is_ascii_whitespace());
        !n.is_empty() && self.nonces.iter().any(|x| x == n)
    }

    /// `AreAllMatchingIntegrityChecksPresent`: все хеши атрибута `integrity` есть в списке.
    fn all_integrity_present(&self, integrity: &str) -> bool {
        let hashes: Vec<Hash> = integrity
            .split(is_ws)
            .filter_map(|t| {
                let t = t.split('?').next().unwrap_or(t);
                ["sha256-", "sha384-", "sha512-"].iter().any(|p| t.starts_with(p)).then(|| parse_unquoted_hash(t)).flatten()
            })
            .collect();
        !hashes.is_empty() && hashes.iter().all(|h| self.hashes.contains(h))
    }
}

/// `CheckDynamic`: `'strict-dynamic'` у директив скриптов; нет директивы — тоже да.
fn check_dynamic(list: Option<&SourceList>, effective: Directive) -> bool {
    effective.dynamic_applies() && list.is_none_or(|l| l.allow_dynamic)
}

/// Проверка URL (Blink `ContentSecurityPolicy::AllowFromSource`).
#[derive(Clone, Copy, Debug)]
pub struct Check<'a> {
    pub directive: Directive,
    pub url: &'a Url,
    /// URL до редиректов: в отчёт и событие; без редиректа — `url`.
    pub url_before_redirects: &'a Url,
    pub redirected: bool,
    /// `nonce` элемента (`script`, `link`, `style`); пусто — нет.
    pub nonce: &'a str,
    /// Атрибут `integrity` скрипта; пусто — нет.
    pub integrity: &'a str,
    /// Скрипт вставлен разборщиком (`kParserInserted`).
    pub parser_inserted: bool,
}

impl<'a> Check<'a> {
    /// Проверка URL без редиректа, `nonce` и `integrity`.
    pub fn url(directive: Directive, url: &'a Url) -> Self {
        Check { directive, url, url_before_redirects: url, redirected: false, nonce: "", integrity: "", parser_inserted: true }
    }
}

/// Нарушение политики: сообщение консоли и данные события и отчёта.
#[derive(Clone, Debug)]
pub struct Violation {
    /// Текст консоли (с концовкой «The action has been blocked.» или report-only).
    pub message: String,
    pub report_only: bool,
    /// Директива как в тексте политики (`violatedDirective` у отчёта: имя и значение).
    pub directive: String,
    /// Директива проверки (`effectiveDirective`).
    pub effective: Directive,
    /// URL до редиректов.
    pub blocked_url: String,
    /// Текст политики (`originalPolicy`).
    pub header: String,
    pub endpoints: Vec<String>,
    pub use_reporting_api: bool,
}

impl Policy {
    /// `OperativeDirective`: директива по fallback-цепочке и её список.
    fn operative(&self, d: Directive) -> (Directive, Option<&SourceList>) {
        let mut cur = Some(d);
        while let Some(t) = cur {
            if let Some((_, l)) = self.lists.iter().find(|(x, _)| *x == t) {
                return (t, Some(l));
            }
            cur = t.fallback(d);
        }
        (d, None)
    }

    fn raw_value(&self, d: Directive) -> &str {
        self.raw.iter().find(|(x, _)| *x == d).map_or("", |(_, v)| v)
    }

    /// `CSPDirectiveListAllowFromSource`.
    fn allow_from_source(&self, c: &Check<'_>, out: &mut Vec<Violation>) -> bool {
        use Directive::*;
        let t = c.directive;
        if t == ObjectSrc && c.url.scheme() == "about" {
            return true;
        }
        if t == WorkerSrc && check_dynamic(self.operative(WorkerSrc).1, WorkerSrc) {
            return true;
        }
        let (op, list) = self.operative(t);
        if matches!(t, ScriptSrcElem | StyleSrcElem) && list.is_some_and(|l| l.allow_nonce(c.nonce)) {
            return true;
        }
        if t == ScriptSrcElem {
            if !c.parser_inserted && check_dynamic(list, t) {
                return true;
            }
            if list.is_some_and(|l| l.all_integrity_present(c.integrity)) {
                return true;
            }
        }
        self.check_source(op, list, c, out)
    }

    /// `CheckSource`.
    fn check_source(&self, op: Directive, list: Option<&SourceList>, c: &Check<'_>, out: &mut Vec<Violation>) -> bool {
        let Some(list) = list else { return true };
        let mut suffix = "";
        if list.allows(&self.self_origin, c.url, c.redirected) {
            if check_dynamic(Some(list), c.directive) {
                suffix = " Note that 'strict-dynamic' is present, so host-based allowlisting is disabled.";
            } else if !list.url_hashes.is_empty() {
                suffix = " Note that the directive contains a URL hash, so host-based allowlisting is disabled.";
            } else {
                return true;
            }
        }
        out.push(self.violation_for_check_source(op, list, c, suffix));
        self.report_only
    }

    /// `ReportViolationForCheckSource` и `ReportViolation` (текст консоли).
    fn violation_for_check_source(&self, op: Directive, list: &SourceList, c: &Check<'_>, suffix: &str) -> Violation {
        use Directive::*;
        let prefix = match c.directive {
            BaseUri => "Setting the document's base URI to '",
            ConnectSrc => "Connecting to '",
            DefaultSrc => "Fetching content from '",
            FontSrc => "Loading the font '",
            FormAction => "Sending form data to '",
            ImgSrc => "Loading the image '",
            ManifestSrc => "Loading a manifest from '",
            MediaSrc => "Loading media from  '",
            ObjectSrc => "Loading plugin data from '",
            ScriptSrc | ScriptSrcAttr | ScriptSrcElem => "Loading the script '",
            StyleSrc | StyleSrcAttr | StyleSrcElem => "Loading the stylesheet '",
            WorkerSrc => "Creating a worker from '",
            _ => "",
        };
        let mut suffix = suffix.to_string();
        let (name, effective) = (op.name(), c.directive.name());
        if name != effective {
            suffix += &format!(" Note that '{effective}' was not explicitly set, so '{name}' is used as a fallback.");
        }
        if list.allow_star {
            suffix += &format!(
                " Note that '*' matches only URLs with network schemes ('http', 'https', 'ws', 'wss'), or URLs whose scheme \
                 matches `self`'s scheme. The scheme '{}:' must be added explicitly.",
                c.url.scheme()
            );
        }
        let raw = format!("{name} {}", self.raw_value(op));
        if matches!(c.directive, FrameSrc | FencedFrameSrc) {
            // Кадры проверяет сеть (`network::ReportViolation`, `ErrorMessage`): своя концовка
            // до заметок и перевод строки в конце; значение директивы — как в тексте (у сети —
            // сериализация списка, долг SPEC).
            let what = if c.directive == FencedFrameSrc { "' as a fenced frame" } else { "'" };
            let (ro, end) = if self.report_only {
                ("report-only ", "The violation has been logged, but no further action has been taken.")
            } else {
                ("", "The request has been blocked.")
            };
            let message = format!(
                "Framing '{}{what} violates the following {ro}Content Security Policy directive: \"{raw}\". {end}{}\n",
                crate::top_navigation::elided(c.url.as_str()),
                suffix
            );
            let mut v = self.violation(String::new(), raw, c.directive, c.url_before_redirects);
            v.message = message;
            return v;
        }
        let message = format!(
            "{prefix}{}' violates the following Content Security Policy directive: \"{raw}\".{suffix}",
            crate::top_navigation::elided(c.url.as_str())
        );
        self.violation(message, raw, c.directive, c.url_before_redirects)
    }

    /// `ReportViolation`: концовка по виду политики.
    fn violation(&self, message: String, directive: String, effective: Directive, blocked: &Url) -> Violation {
        let end = if self.report_only {
            " The policy is report-only, so the violation has been logged but no further action has been taken."
        } else {
            " The action has been blocked."
        };
        Violation {
            message: message + end,
            report_only: self.report_only,
            directive,
            effective,
            blocked_url: blocked.to_string(),
            header: self.header.clone(),
            endpoints: self.report_endpoints.clone(),
            use_reporting_api: self.use_reporting_api,
        }
    }
}

/// Политики документа (Blink `ContentSecurityPolicy::policies_`), консоль и отправитель событий
/// нарушений окна (у списка из [`policies`]).
#[derive(Clone, Debug, Default)]
pub struct CspList(Vec<Arc<Policy>>, Console, Option<crate::csp_violation::Reporter>);

impl CspList {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Разбор `value` как заголовка ответа (`enforce` — `Content-Security-Policy`, иначе
    /// `-Report-Only`) с self-источником `base`; ошибки разбора — в консоль.
    pub fn from_header(value: &str, enforce: bool, base: &Url, console: &Console) -> Self {
        let (p, errors) = parse_policies(value, !enforce, false, base);
        let list = CspList(p.into_iter().map(Arc::new).collect(), console.clone(), None);
        for e in errors {
            console.log("error", e);
        }
        list
    }

    /// `AllowFromSource`: все политики (у каждой — своё нарушение); `false` — запрет
    /// хотя бы одной принудительной. Нарушения — в `out`.
    pub fn allow(&self, c: &Check<'_>, out: &mut Vec<Violation>) -> bool {
        let mut allowed = true;
        for p in &self.0 {
            allowed &= p.allow_from_source(c, out);
        }
        allowed
    }

    /// У операционного списка директивы `d` хотя бы одной политики есть `nonce` или
    /// `'strict-dynamic'`: решение зависит от `nonce` и вставки разборщиком элемента.
    pub fn uses_nonce(&self, d: Directive) -> bool {
        self.0.iter().any(|p| p.operative(d).1.is_some_and(|l| !l.nonces.is_empty() || l.allow_dynamic))
    }

    /// У операционного списка директивы `d` хотя бы одной политики есть хеш: решение зависит от
    /// `integrity` элемента.
    pub fn uses_hashes(&self, d: Directive) -> bool {
        self.0.iter().any(|p| p.operative(d).1.is_some_and(|l| !l.hashes.is_empty()))
    }

    /// `AllowRequest` для `PREFETCH` (`AllowResourceHintRequestForPolicy`): принудительную
    /// политику достаточно пройти по любой директиве загрузки, иначе — по `default-src`.
    pub fn allow_resource_hint(&self, c: &Check<'_>, out: &mut Vec<Violation>) -> bool {
        use Directive::*;
        const HINT: [Directive; 13] = [
            ChildSrc, ConnectSrc, FontSrc, FrameSrc, ImgSrc, ManifestSrc, MediaSrc, ObjectSrc, ScriptSrc, ScriptSrcElem,
            StyleSrc, StyleSrcElem, WorkerSrc,
        ];
        self.0.iter().all(|p| {
            if !p.report_only && HINT.iter().any(|&d| p.allow_from_source(&Check { directive: d, ..*c }, &mut Vec::new())) {
                return true;
            }
            p.allow_from_source(&Check { directive: DefaultSrc, ..*c }, out)
        })
    }
}

/// Консоль страницы для сообщений самого браузера (Blink `ConsoleMessage` не из `console.*`):
/// источник, уровень (`verbose`, `info`, `warning`, `error`) и текст.
pub trait BrowserConsole {
    fn message(&self, source: ConsoleSource, level: &'static str, text: String);
}

/// Консоль страницы для сообщений CSP (Blink `ContentSecurityPolicy::LogToConsole`, источник
/// `kSecurity`): консоль страницы потока ([`set_csp_console`]), кадры пишут в неё же; нет
/// консоли или страница снята — молча.
#[derive(Clone, Default)]
pub struct Console(Option<Weak<dyn BrowserConsole>>);

impl std::fmt::Debug for Console {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() { "Console" } else { "Console(None)" })
    }
}

impl Console {
    fn log(&self, level: &'static str, text: String) {
        if let Some(c) = self.0.as_ref().and_then(Weak::upgrade) {
            c.message(ConsoleSource::Security, level, text);
        }
    }
}

thread_local! {
    /// Консоль страницы потока (как хозяин навигации: на потоке одна страница, `dom` держит
    /// слабо — без выделения памяти и без кадрового состояния окна).
    static CONSOLE: RefCell<Option<Weak<dyn BrowserConsole>>> = const { RefCell::new(None) };
}

/// Консоль страницы потока для ошибок разбора и нарушений политик её окон (новая страница
/// заменяет прежнюю; снятая страница — молча). Держится слабо, как хозяин навигации.
pub fn set_csp_console(console: Option<&Rc<dyn BrowserConsole>>) {
    CONSOLE.set(console.map(Rc::downgrade));
}

/// Сообщение браузера источника `source` в консоль страницы потока ([`set_csp_console`]),
/// как Blink `ExecutionContext::AddConsoleMessage`; нет консоли или страница снята — молча.
pub fn browser_message(source: ConsoleSource, level: &'static str, text: String) {
    if let Some(c) = CONSOLE.with_borrow(Clone::clone).as_ref().and_then(Weak::upgrade) {
        c.message(source, level, text);
    }
}

/// Консоль страницы потока.
fn console_of() -> Console {
    Console(CONSOLE.with_borrow(Clone::clone))
}

impl CspList {
    /// Нарушения в консоль страницы (Blink `ReportViolation`): уровень `error`, у report-only —
    /// `info`; у списка окна — и событие `securitypolicyviolation` задачей окна
    /// (`csp_violation`) с местом исполняемого сейчас скрипта.
    pub fn report(&self, cx: &mut Scope<'_, '_>, violations: &[Violation]) {
        for v in violations {
            self.1.log(if v.report_only { "info" } else { "error" }, v.message.clone());
        }
        if let Some(r) = &self.2 {
            r.send(cx, violations);
        }
    }
}

/// Криптографический nonce элемента `el` для проверки CSP его запроса (Blink `Element::nonce`:
/// внутренний слот, иначе атрибут `nonce`).
pub fn element_nonce<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> String {
    if let Some(r) = el.rare(cx)
        && let Some(v) = r.nonce.get(cx)
    {
        return v;
    }
    el.attribute(cx, "nonce").unwrap_or_default()
}

/// `nonce` и `integrity` элемента `link`, чей запрос (таблица стилей, предзагрузка) хозяин
/// ресурсов получает сейчас (Blink `LinkLoadParameters`: `nonce`, `integrity`): хозяин
/// зовётся синхронно, а `Fetch` их не несёт.
#[derive(Clone, Debug, Default)]
pub struct LinkAttrs {
    pub nonce: String,
    pub integrity: String,
    /// `link` создан разборщиком (Blink `HTMLLinkElement::IsLinkCreatedByParser`, у предзагрузки
    /// — `kParserInserted`, `link_loader.cc:136`).
    pub parser_inserted: bool,
}

thread_local! {
    /// Сведения `link` идущего запроса ([`with_link`]).
    static LINK: RefCell<Option<LinkAttrs>> = const { RefCell::new(None) };
}

/// `f` с сведениями `link` для запроса хозяину ресурсов ([`take_link_attrs`]).
pub(crate) fn with_link<'s, 'i, R>(
    cx: &mut Scope<'s, 'i>,
    link: Gc<'s, Node>,
    f: impl FnOnce(&mut Scope<'s, 'i>) -> R,
) -> R {
    let attrs = link_attrs(cx, link);
    let prev = LINK.replace(Some(attrs));
    let r = f(cx);
    LINK.set(prev);
    r
}

/// Сведения CSP элемента `link` (Blink `LinkLoadParameters`; созданный разборщиком — со строкой
/// разбора, у клона и созданного скриптом её нет).
pub(crate) fn link_attrs<'s>(cx: &mut Scope<'s, '_>, link: Gc<'s, Node>) -> LinkAttrs {
    LinkAttrs {
        nonce: element_nonce(cx, link),
        integrity: link.attribute(cx, "integrity").unwrap_or_default(),
        parser_inserted: link.parser_line() != 0,
    }
}

/// Сведения `link` запроса, который хозяин ресурсов получил сейчас; забирает первый запрос
/// (вложенные — `@import` разобранной синхронно таблицы — их не наследуют); вне запроса `link` —
/// пусто.
pub fn take_link_attrs() -> LinkAttrs {
    LINK.take().unwrap_or_default()
}

/// Политики документа окна `w`; [`CspList::report`] такого списка шлёт и события нарушений.
pub fn policies<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> CspList {
    let mut list = policies_of(cx, w);
    if !list.is_empty() {
        list.2 = crate::csp_violation::Reporter::new(cx, w);
    }
    list
}

/// Политики документа окна `w` без отправителя событий.
fn policies_of<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> CspList {
    let Some(f) = w.frames_state(cx) else { return CspList::default() };
    let policies = f.csp.borrow().clone();
    CspList(policies, console_of(), None)
}

/// Запрос подресурса окна `w`, который `dom` исполняет сам (`data:`), разрешён его политиками:
/// Blink проверяет CSP (`BaseFetchContext::CheckCSPForRequest`, `base_fetch_context.cc:280`)
/// раньше короткого пути `data:` (`:322`), а `data:` совпадает только с явной схемой `data:` в
/// списке источников (`*` её не покрывает, `csp_source_list.cc`). `hint` — `rel=prefetch`
/// (`AllowResourceHintRequestForPolicy`). Нарушения — в консоль страницы и события окна
/// (задачи ставятся сразу, раньше задач исхода запроса).
pub(crate) fn allow_request<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, c: &Check<'_>, hint: bool) -> bool {
    let list = policies_of(cx, w);
    if list.is_empty() {
        return true;
    }
    let mut violations = Vec::new();
    let allowed = if hint { list.allow_resource_hint(c, &mut violations) } else { list.allow(c, &mut violations) };
    list.report(cx, &violations);
    crate::csp_violation::queue(cx, w, &violations);
    allowed
}

/// Ответ [`allow_data`] для изображения без следа: нарушения никуда не попадают (кадр зрителя,
/// [`crate::screenshot::capture_frame`]).
pub(crate) fn data_image_allowed<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, url: &Url) -> bool {
    policies_of(cx, w).allow(&Check::url(Directive::ImgSrc, url), &mut Vec::new())
}

/// Директива подресурса вида `kind` (как назначение запроса у `page`); `rel=prefetch` — `None`
/// (проверка подсказки, [`allow_request`] с `hint`).
pub(crate) fn subresource_directive(kind: crate::Subresource) -> Option<Directive> {
    use crate::Subresource as S;
    Some(match kind {
        S::Style => Directive::StyleSrcElem,
        S::Image => Directive::ImgSrc,
        S::Script => Directive::ScriptSrcElem,
        S::Font => Directive::FontSrc,
        S::Track => Directive::MediaSrc,
        S::Fetch => Directive::ConnectSrc,
        S::Prefetch => return None,
    })
}

/// Запрос `data:` подресурса вида `kind` окна `w` без сведений элемента (`@font-face`, медиа,
/// изображение, `@import`) разрешён ([`allow_request`]).
pub(crate) fn allow_data<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, kind: crate::Subresource, url: &Url) -> bool {
    let d = subresource_directive(kind);
    allow_request(cx, w, &Check::url(d.unwrap_or(Directive::DefaultSrc), url), d.is_none())
}

/// Политики документа окна текущего контекста (`fetch`, XHR, `sendBeacon`); вне окна — пусто
/// (CSP воркеров — долг SPEC).
pub fn current_policies(cx: &mut Scope<'_, '_>) -> CspList {
    match node::current_window(cx) {
        Some(w) => policies(cx, w),
        None => CspList::default(),
    }
}

fn add<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, list: CspList) {
    if list.is_empty() {
        return;
    }
    note_inline_style(&list.0);
    Window::ensure_frames(w, cx).csp.borrow_mut().extend(list.0);
}

/// Заголовки `Content-Security-Policy` и `Content-Security-Policy-Report-Only` ответа документа
/// окна (Blink `AddContentSecurityPolicyFromHeaders`; несколько заголовков — через запятую).
pub fn set_csp_headers<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, enforce: Option<&str>, report_only: Option<&str>) {
    let (base, console) = (w.url(cx), console_of());
    for (value, enforce) in [(enforce, true), (report_only, false)] {
        if let Some(v) = value {
            add(cx, w, CspList::from_header(v, enforce, &base, &console));
        }
    }
}

/// Предок `head` (`InDocumentHead`).
fn in_head<'s>(cx: &mut Scope<'s, '_>, meta: Gc<'s, Node>) -> bool {
    let mut cur = meta.parent(cx);
    while let Some(n) = cur {
        if n.is_html_element("head") {
            return true;
        }
        cur = n.parent(cx);
    }
    false
}

/// Blink `HTMLMetaElement::ProcessHttpEquiv` для `content-security-policy` и
/// `-report-only` (`HttpEquiv::ProcessHttpEquivContentSecurityPolicy`): `meta` в `head`
/// документа с окном добавляет политики (self — происхождение окна); вне `head` и report-only —
/// только сообщение консоли.
pub(crate) fn process_meta<'s>(cx: &mut Scope<'s, '_>, meta: Gc<'s, Node>) {
    if !node::root_of(cx, meta).is_document() {
        return;
    }
    let Some(content) = meta.attribute(cx, "content") else { return };
    let Some(equiv) = meta.attribute(cx, "http-equiv") else { return };
    let enforce = equiv.eq_ignore_ascii_case("content-security-policy");
    if !enforce && !equiv.eq_ignore_ascii_case("content-security-policy-report-only") {
        return;
    }
    let Some((_, w)) = crate::subresources::active_window(cx, meta) else { return };
    let console = console_of();
    if !in_head(cx, meta) {
        console.log(
            "error",
            format!(
                "The Content Security Policy '{content}' was delivered via a <meta> element outside the document's \
                 <head>, which is disallowed. The policy has been ignored."
            ),
        );
        return;
    }
    if !enforce {
        console.log(
            "error",
            format!(
                "The report-only Content Security Policy '{content}' was delivered via a <meta> element, which is \
                 disallowed. The policy has been ignored."
            ),
        );
        return;
    }
    let base = crate::address::to_boundary(&w.origin_url(cx)).unwrap_or_else(|| w.url(cx));
    let (p, errors) = parse_policies(&content, false, true, &base);
    for e in errors {
        console.log("error", e);
    }
    add(cx, w, CspList(p.into_iter().map(Arc::new).collect(), console, None));
}

// ---------- содержимое `<style>` (Blink `AllowInline`, `kStyle`) ----------

thread_local! {
    /// На потоке есть политика, ограничивающая содержимое `<style>`.
    static INLINE_STYLE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Политика `p` может запретить содержимое `<style>` (report-only не запрещает).
fn limits_inline_style(p: &Policy) -> bool {
    !p.report_only && p.operative(Directive::StyleSrcElem).1.is_some()
}

fn note_inline_style(policies: &[Arc<Policy>]) {
    if policies.iter().any(|p| limits_inline_style(p)) {
        INLINE_STYLE.set(true);
    }
}

/// Есть ли на потоке политики, ограничивающие содержимое `<style>`.
pub(crate) fn any_inline_style() -> bool {
    INLINE_STYLE.get()
}

/// Проверка содержимого `<style>` политиками окна (Blink `ContentSecurityPolicy::AllowInline` с
/// `InlineType::kStyle`): политики и `nonce` — на момент вставки или правки элемента. Нарушения не
/// сообщаются (долг ADR 106).
#[derive(Clone, Debug)]
pub(crate) struct InlineStyle {
    policies: Vec<Arc<Policy>>,
    nonce: String,
}

impl InlineStyle {
    /// Проверка элемента `el` политиками окна `w`; `None` — ни одна содержимое не ограничивает.
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, el: Gc<'s, Node>) -> Option<Self> {
        let policies: Vec<_> = w.frames_state(cx)?.csp.borrow().iter().filter(|p| limits_inline_style(p)).cloned().collect();
        (!policies.is_empty()).then(|| InlineStyle { policies, nonce: element_nonce(cx, el) })
    }

    /// Все политики разрешают текст `content`.
    pub(crate) fn allows(&self, content: &str) -> bool {
        let mut digests = Digests { content, done: Default::default() };
        self.policies.iter().all(|p| p.allow_inline_style(&self.nonce, &mut digests))
    }
}

/// Хеши содержимого в UTF-8 (`FillInCSPHashValues`): каждый считается один раз и только если его
/// алгоритм есть в проверяемом списке.
struct Digests<'a> {
    content: &'a str,
    /// SHA-256, SHA-384, SHA-512.
    done: [Option<Vec<u8>>; 3],
}

impl Digests<'_> {
    /// `h` — хеш содержимого; подпись Ed25519 к содержимому не применяется.
    fn matches(&mut self, h: &Hash) -> bool {
        let (slot, hash) = match h.algorithm {
            HashAlgorithm::Sha256 => (0, untra_crypto::Hash::Sha256),
            HashAlgorithm::Sha384 => (1, untra_crypto::Hash::Sha384),
            HashAlgorithm::Sha512 => (2, untra_crypto::Hash::Sha512),
            HashAlgorithm::Ed25519 => return false,
        };
        *self.done[slot].get_or_insert_with(|| untra_crypto::digest(hash, self.content.as_bytes())) == h.value
    }
}

impl Policy {
    /// `CheckHashAgainstPolicy` или `CSPDirectiveListAllowInline` для `kStyle`.
    fn allow_inline_style(&self, nonce: &str, digests: &mut Digests<'_>) -> bool {
        self.operative(Directive::StyleSrcElem).1.is_none_or(|l| {
            l.allow_nonce(nonce)
                || l.hashes.iter().any(|h| digests.matches(h))
                || (l.allow_inline && l.nonces.is_empty() && l.hashes.is_empty())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ожидания сняты с Chrome for Testing 157 (`<style>.sheet` под каждой политикой).
    #[test]
    fn inline_style_like_chrome() {
        let base = Url::parse("http://a.test/").unwrap();
        let check = |policy: &str, report_only: bool, nonce: &str| {
            let (p, _) = parse_policies(policy, report_only, false, &base);
            let policies: Vec<_> = p.into_iter().filter(limits_inline_style).map(Arc::new).collect();
            InlineStyle { policies, nonce: nonce.into() }.allows("a{}")
        };
        for policy in ["style-src 'self'", "style-src *", "default-src 'self'", "style-src-elem 'self'", "style-src 'none'"] {
            assert!(!check(policy, false, "ok"), "{policy}");
            assert!(check(policy, true, ""), "report-only: {policy}");
        }
        for policy in ["style-src 'unsafe-inline'", "style-src-attr 'none'", "script-src 'none'", "default-src 'none'; style-src 'unsafe-inline'"] {
            assert!(check(policy, false, ""), "{policy}");
        }
        assert!(!check("style-src 'unsafe-inline', default-src 'self'", false, ""));
        assert!(!check("style-src 'unsafe-inline' 'nonce-ok'", false, ""));
        assert!(!check("style-src 'unsafe-inline' 'sha256-AAAA'", false, ""));
        assert!(check("style-src 'nonce-ok'", false, "ok"));
        assert!(!check("style-src 'nonce-ok'", false, "no"));
    }

    fn list(policy: &str, doc: &str) -> CspList {
        let (p, _) = parse_policies(policy, false, false, &Url::parse(doc).unwrap());
        CspList(p.into_iter().map(Arc::new).collect(), Console::default(), None)
    }

    fn allows(policy: &str, d: Directive, url: &str) -> bool {
        let u = Url::parse(url).unwrap();
        list(policy, "http://example.test/doc").allow(&Check::url(d, &u), &mut Vec::new())
    }

    #[test]
    fn sources_match_like_blink() {
        use Directive::*;
        assert!(allows("connect-src 'self'", ConnectSrc, "http://example.test/x"));
        assert!(allows("connect-src 'self'", ConnectSrc, "https://example.test/x"));
        assert!(!allows("connect-src 'self'", ConnectSrc, "http://www1.example.test/x"));
        assert!(allows("default-src *.example.test", ImgSrc, "http://www1.example.test/a.png"));
        assert!(!allows("default-src *.example.test", ImgSrc, "http://example.test/a.png"));
        assert!(allows("img-src http://a.test/p/", ImgSrc, "https://a.test/p/x.png"));
        assert!(!allows("img-src http://a.test/p/", ImgSrc, "http://a.test/q/x.png"));
        assert!(allows("img-src http://a.test:8000", ImgSrc, "http://a.test:8000/x"));
        assert!(!allows("img-src http://a.test:8000", ImgSrc, "http://a.test:8001/x"));
        assert!(allows("img-src data:", ImgSrc, "data:image/png,x"));
        assert!(!allows("img-src *", ImgSrc, "data:image/png,x"));
        assert!(allows("img-src *", ImgSrc, "https://any.test/"));
        assert!(!allows("script-src 'none'", ScriptSrcElem, "http://example.test/s.js"));
        assert!(allows("style-src 'none'", ImgSrc, "http://other.test/i.png"));
        // `worker-src` → `child-src` → `script-src`.
        assert!(!allows("script-src 'none'", WorkerSrc, "http://example.test/w.js"));
        assert!(allows("script-src 'none'; child-src *", WorkerSrc, "http://example.test/w.js"));
    }

    #[test]
    fn console_text_like_chrome() {
        let u = Url::parse("http://www1.example.test/x").unwrap();
        let mut out = Vec::new();
        assert!(!list("default-src 'self'", "http://example.test/").allow(&Check::url(Directive::ConnectSrc, &u), &mut out));
        assert_eq!(
            out[0].message,
            "Connecting to 'http://www1.example.test/x' violates the following Content Security Policy directive: \
             \"default-src 'self'\". Note that 'connect-src' was not explicitly set, so 'default-src' is used as a \
             fallback. The action has been blocked."
        );
        let (p, errors) = parse_policies("img-src 'none' foo; frame-ancestors 'none'; bogus", false, true, &u);
        assert_eq!(p.len(), 1);
        assert_eq!(
            errors,
            [
                "The Content-Security-Policy directive 'img-src' contains the keyword 'none' alongside with other source \
                 expressions. The keyword 'none' must be the only source expression in the directive value, otherwise it \
                 is ignored.",
                "The Content Security Policy directive 'frame-ancestors' is ignored when delivered via a <meta> element.",
                "Unrecognized Content-Security-Policy directive 'bogus'.",
            ]
        );
    }

    #[test]
    fn hashes_and_nonces() {
        let (p, _) = parse_policies("script-src 'nonce-abc' 'sha256-AAAA' 'sha-384-//8='", false, false, &Url::parse("http://a.test/").unwrap());
        let (_, l) = p[0].operative(Directive::ScriptSrcElem);
        let l = l.unwrap();
        assert_eq!(l.nonces, ["abc"]);
        assert_eq!(l.hashes.len(), 2);
        assert_eq!(l.hashes[1].value, [0xff, 0xff]);
        assert!(l.allow_nonce(" abc "));
    }

    fn allows_at(policy: &str, doc: &str, d: Directive, url: &str) -> bool {
        let u = Url::parse(url).unwrap();
        list(policy, doc).allow(&Check::url(d, &u), &mut Vec::new())
    }

    /// `manifest-src` с откатом на `default-src` и сопоставление источников (`csp_source.cc`,
    /// `csp_source_list.cc`) для адреса манифеста.
    #[test]
    fn manifest_src_like_blink() {
        use Directive::ManifestSrc as M;
        let doc = "https://a.test/dir/p.html";
        let at = |policy: &str, url: &str| allows_at(policy, doc, M, url);
        // Без `manifest-src` и `default-src` — разрешено; `manifest-src` главнее в обе стороны.
        assert!(at("img-src 'none'", "https://b.test/m.json"));
        assert!(!at("default-src 'none'", "https://a.test/m.json"));
        assert!(at("default-src 'none'; manifest-src 'self'", "https://a.test/m.json"));
        assert!(!at("default-src 'self'; manifest-src 'none'", "https://a.test/m.json"));
        // Все политики: одна запрещает — запрет.
        assert!(!at("default-src 'self', manifest-src 'none'", "https://a.test/m.json"));
        // `'self'`: схема и хост документа; `data:` — только явной схемой, `*` её не покрывает.
        assert!(at("default-src 'self'", "https://a.test/m.json"));
        assert!(!at("default-src 'self'", "https://b.test/m.json"));
        assert!(!at("default-src 'self'", "http://a.test/m.json"));
        assert!(!at("default-src 'self'", "data:application/json,{}"));
        assert!(!at("default-src *", "data:application/json,{}"));
        assert!(at("default-src 'self' data:", "data:application/json,{}"));
        // `*` — сетевые схемы; схема без хоста; хост с `*.` без голого домена.
        assert!(at("manifest-src *", "https://b.test/m.json"));
        assert!(at("manifest-src https:", "https://b.test/m.json"));
        assert!(!at("manifest-src https:", "http://b.test/m.json"));
        assert!(at("manifest-src *.b.test", "https://x.b.test/m.json"));
        assert!(!at("manifest-src *.b.test", "https://b.test/m.json"));
        // Порт: по умолчанию, `:*`, явный; `http:80` повышается до `https:443`.
        assert!(at("manifest-src https://b.test", "https://b.test:443/m.json"));
        assert!(!at("manifest-src https://b.test", "https://b.test:8443/m.json"));
        assert!(at("manifest-src https://b.test:*", "https://b.test:8443/m.json"));
        assert!(at("manifest-src http://b.test:80", "https://b.test/m.json"));
        assert!(at("manifest-src b.test", "https://b.test/m.json"));
        // Путь: точный и префикс с `/`, сравнение после раскодирования `%XX`.
        assert!(at("manifest-src https://b.test/m.json", "https://b.test/m.json"));
        assert!(!at("manifest-src https://b.test/m", "https://b.test/m.json"));
        assert!(at("manifest-src https://b.test/app/", "https://b.test/app/m.json"));
        assert!(!at("manifest-src https://b.test/app/", "https://b.test/other/m.json"));
        assert!(at("manifest-src https://b.test/a%20b.json", "https://b.test/a b.json"));
        // Ключевые слова не про адрес адреса не разрешают.
        assert!(!at("manifest-src 'unsafe-inline' 'nonce-abc' 'sha256-AAAA'", "https://a.test/m.json"));
        // Повышение `ws:` → `wss:` у `'self'` документа `http:`.
        assert!(allows_at("connect-src 'self'", "http://a.test/", Directive::ConnectSrc, "wss://a.test/s"));
        assert!(allows_at("connect-src 'self'", "http://a.test/", Directive::ConnectSrc, "ws://a.test/s"));
    }

    /// Заголовок и `<meta>` приходят с сайта: разбор любого входа без паник.
    #[test]
    fn parse_any_input() {
        let base = Url::parse("https://a.test/").unwrap();
        let inputs = [
            "", ";", ",", " ; , ;", "default-src", "default-src '", "default-src ''", "script-src 'nonce-é", "script-src 'nonce-aé'",
            "script-src 'nonce-", "script-src 'sha256-'", "script-src 'sha256-é'", "img-src é:", "img-src a://", "img-src a:/",
            "img-src :", "img-src //", "img-src *.", "img-src *.é", "img-src a.test:", "img-src a.test:99999999999", "img-src a.test:é",
            "img-src a.test/é?x#y", "img-src https://a.test:*/p?q", "img-src 'url-'", "img-src 'url-é'", "img-src 'eval-sha256-'",
            "dé-src x", "img-src \u{0}\u{7f}\u{fffd}", "report-uri é", "report-to", "sandbox é", "img-src %", "img-src a.test/%zz",
        ];
        for s in inputs {
            for meta in [false, true] {
                let (p, _) = parse_policies(s, false, meta, &base);
                let l = CspList(p.into_iter().map(Arc::new).collect(), Console::default(), None);
                let u = Url::parse("https://a.test/%C3%A9?x").unwrap();
                l.allow(&Check::url(Directive::ImgSrc, &u), &mut Vec::new());
            }
        }
    }
}
