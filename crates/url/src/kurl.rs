// Перенесённая логика Chromium 157.0.8103.78 (ADR 010 п. 5), файлы
// third_party/blink/renderer/platform/weborigin/kurl.cc;
// лицензия Chromium — third_party/chromium-data/LICENSE. Заголовки исходных файлов:
//
// Заголовок kurl.cc:
// Copyright (C) 2004, 2007, 2008, 2011, 2012 Apple Inc. All rights reserved.
// Copyright (C) 2012 Research In Motion Limited. All rights reserved.
// Copyright (C) 2008, 2009, 2011 Google Inc. All rights reserved.
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions
// are met:
// 1. Redistributions of source code must retain the above copyright
//    notice, this list of conditions and the following disclaimer.
// 2. Redistributions in binary form must reproduce the above copyright
//    notice, this list of conditions and the following disclaimer in the
//    documentation and/or other materials provided with the distribution.
//
// THIS SOFTWARE IS PROVIDED BY APPLE INC. ``AS IS'' AND ANY
// EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
// IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR
// PURPOSE ARE DISCLAIMED.  IN NO EVENT SHALL APPLE COMPUTER, INC. OR
// CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL,
// EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO,
// PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR
// PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY
// OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
// (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
// OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

//! `Url` — перенос `blink::KURL` (Chromium 157): разобранный и
//! канонизированный URL с сеттерами частей.

use crate::parse::{Component, ComponentType, Parsed, parse_port};
use crate::util::{CLEAR, Replacements, is_standard, replace_components, resolve_relative, set_str};

/// Канонизированный URL. Невалидный URL хранит то, что успел записать
/// канонизатор, как и Chrome.
#[derive(Clone, Debug, Default)]
pub struct Url {
    string: Option<String>,
    parsed: Parsed,
    is_valid: bool,
    inner_url: Option<Box<Url>>,
}

fn remove_url_whitespace(s: &str) -> String {
    s.chars().filter(|&c| !matches!(c, '\t' | '\r' | '\n')).collect()
}

/// `ParsePortFromString`: ведущие цифры без лишних нулей.
fn parse_port_from_string(value: &str) -> &str {
    let digits = value.bytes().take_while(u8::is_ascii_digit).count();
    let mut zeros = value.bytes().take(digits).take_while(|&c| c == b'0').count();
    if zeros == digits && zeros > 0 {
        zeros -= 1;
    }
    &value[zeros..digits]
}

fn find_host_part(host: &str, is_special: bool) -> &str {
    let end = host
        .find(|c| matches!(c, '/' | '?' | '#') || (is_special && c == '\\'))
        .unwrap_or(host.len());
    &host[..end]
}

/// `blink::IsDefaultPortForProtocol`.
pub(crate) fn is_default_port_for_protocol(port: u16, protocol: &str) -> bool {
    match port {
        80 => protocol == "http" || protocol == "ws",
        443 => protocol == "https" || protocol == "wss",
        21 => protocol == "ftp",
        _ => false,
    }
}

impl Url {
    /// Пустой (null) URL: `KURL()`.
    pub fn null() -> Self {
        Self::default()
    }

    /// Разбор абсолютного URL: `KURL(NullUrl(), input)`.
    pub fn parse(input: &str) -> Self {
        Self::join(&Self::null(), input)
    }

    /// Разбор ссылки относительно `base`: `KURL(base, relative)`.
    pub fn join(base: &Url, relative: &str) -> Self {
        let mut out = Vec::with_capacity(base.string.as_deref().map_or(0, str::len) + relative.len());
        let mut parsed = Parsed::default();
        let base_spec = base.string.as_deref().map(str::as_bytes);
        let valid = resolve_relative(base_spec, &base.parsed, relative.as_bytes(), &mut out, &mut parsed);
        let mut url = Self { string: Some(into_string(out)), parsed, is_valid: valid, ..Self::default() };
        url.init_inner_url();
        url
    }

    fn init_inner_url(&mut self) {
        self.inner_url = None;
        if !self.is_valid {
            return;
        }
        if let Some(inner) = self.parsed.inner.as_deref() {
            let begin = inner.scheme.begin as usize;
            let end = inner.length() as usize;
            let spec = self.as_str();
            let inner_spec = spec.get(begin..end.max(begin)).unwrap_or_default().to_owned();
            self.inner_url = Some(Box::new(Url::parse(&inner_spec)));
        }
    }

    /// `ComponentStringView`: у невалидного URL и пустых частей — пустая строка.
    fn component(&self, c: Component) -> &str {
        if !self.is_valid || c.is_empty() {
            return "";
        }
        let s = self.as_str();
        let begin = (c.begin as usize).min(s.len());
        let end = c.uend().min(s.len());
        s.get(begin..end).unwrap_or_default()
    }

    pub fn is_null(&self) -> bool {
        self.string.is_none()
    }

    pub fn is_empty(&self) -> bool {
        self.as_str().is_empty()
    }

    pub fn is_valid(&self) -> bool {
        self.is_valid
    }

    /// Строка URL (`GetString`).
    pub fn as_str(&self) -> &str {
        self.string.as_deref().unwrap_or_default()
    }

    /// Схема без двоеточия.
    pub fn protocol(&self) -> &str {
        self.component(self.parsed.scheme)
    }

    pub fn protocol_is(&self, protocol: &str) -> bool {
        self.protocol() == protocol
    }

    pub fn protocol_is_in_http_family(&self) -> bool {
        self.is_valid && (matches!(self.protocol(), "http" | "https"))
    }

    pub fn host(&self) -> &str {
        self.component(self.parsed.host)
    }

    /// Порт; `0`, если его нет.
    pub fn port(&self) -> u16 {
        if !self.is_valid || self.parsed.port.is_empty() {
            return 0;
        }
        parse_port(self.as_str().as_bytes(), self.parsed.port) as u16
    }

    pub fn user(&self) -> &str {
        self.component(self.parsed.username)
    }

    pub fn pass(&self) -> &str {
        self.component(self.parsed.password)
    }

    pub fn includes_credentials(&self) -> bool {
        !self.user().is_empty() || !self.pass().is_empty()
    }

    pub fn path(&self) -> &str {
        self.component(self.parsed.path)
    }

    /// Запрос без `?`; `None`, если его нет.
    pub fn query(&self) -> Option<&str> {
        self.parsed.query.is_valid().then(|| self.component(self.parsed.query))
    }

    pub fn query_with_leading_question_mark(&self) -> &str {
        if !self.parsed.query.is_valid() || !self.is_valid || self.parsed.query.is_empty() {
            return "";
        }
        &self.as_str()[self.parsed.query.begin as usize - 1..self.parsed.query.uend()]
    }

    /// Фрагмент без `#`; `None`, если его нет.
    pub fn fragment_identifier(&self) -> Option<&str> {
        self.parsed.r#ref.is_valid().then(|| self.component(self.parsed.r#ref))
    }

    pub fn fragment_identifier_with_leading_number_sign(&self) -> &str {
        if !self.parsed.r#ref.is_valid() || !self.is_valid || self.parsed.r#ref.is_empty() {
            return "";
        }
        &self.as_str()[self.parsed.r#ref.begin as usize - 1..self.parsed.r#ref.uend()]
    }

    pub fn has_fragment_identifier(&self) -> bool {
        self.parsed.r#ref.is_valid()
    }

    fn host_end(&self) -> i32 {
        self.parsed.count_before(ComponentType::Port, true)
    }

    fn path_start(&self) -> i32 {
        self.parsed.count_before(ComponentType::Path, false)
    }

    pub fn has_port(&self) -> bool {
        self.host_end() < self.path_start()
    }

    /// Хост и порт в строке URL разделены (`HostEnd() != PathStart()`).
    pub(crate) fn host_end_is_path_start(&self) -> bool {
        self.host_end() == self.path_start()
    }

    pub fn has_opaque_path(&self) -> bool {
        self.parsed.has_opaque_path
    }

    pub fn is_standard(&self) -> bool {
        if self.string.is_none() || self.parsed.scheme.is_empty() {
            return false;
        }
        is_standard(self.parsed.scheme.slice(self.as_str().as_bytes()))
    }

    pub fn is_hierarchical(&self) -> bool {
        self.is_standard() || (self.is_valid && !self.has_opaque_path())
    }

    pub fn can_set_host_or_port(&self) -> bool {
        self.is_hierarchical()
    }

    pub fn can_set_pathname(&self) -> bool {
        self.is_hierarchical()
    }

    pub fn can_remove_host(&self) -> bool {
        self.is_hierarchical() && !self.includes_credentials() && !self.has_port()
    }

    /// Вложенный URL `filesystem:` (после сеттеров не обновляется, как в Chrome).
    pub fn inner_url(&self) -> Option<&Url> {
        self.inner_url.as_deref()
    }

    fn replace(&mut self, repl: &Replacements, preserve_validity: bool) {
        let mut out = Vec::new();
        let mut parsed = Parsed::default();
        let spec = self.string.clone().unwrap_or_default();
        let valid = replace_components(spec.as_bytes(), &self.parsed, repl, &mut out, &mut parsed);
        if valid || !preserve_validity {
            self.is_valid = valid;
            self.parsed = parsed;
            self.string = Some(into_string(out));
        }
    }

    /// `SetProtocol`: `false`, если схема недопустима.
    pub fn set_protocol(&mut self, protocol: &str) -> bool {
        let new = protocol.split(':').next().unwrap_or_default();
        let mut canon = Vec::new();
        let mut comp = Component::INVALID;
        if !crate::canon::canonicalize_scheme(Some(new.as_bytes()), &mut canon, &mut comp) || comp.is_empty() {
            return false;
        }
        if is_special_scheme(self.protocol()) {
            let new_canon = comp.slice(&canon);
            if !is_special_scheme_bytes(new_canon) {
                return true;
            }
            let new_is_file = new_canon == b"file";
            let old_is_file = self.protocol_is("file");
            if new_is_file
                && !old_is_file
                && (self.has_port() || self.parsed.username.is_nonempty() || self.parsed.password.is_nonempty())
            {
                return true;
            }
            if !new_is_file && old_is_file && self.parsed.host.is_empty() {
                return true;
            }
        }
        let repl = Replacements { scheme: set_str(new.as_bytes()), ..Default::default() };
        self.replace(&repl, false);
        true
    }

    /// `SetHost`.
    pub fn set_host(&mut self, input: &str) {
        let host = remove_url_whitespace(input);
        let host = find_host_part(&host, self.is_standard());
        let repl = Replacements { host: set_str(host.as_bytes()), ..Default::default() };
        self.replace(&repl, false);
    }

    /// `SetHostAndPort`.
    pub fn set_host_and_port(&mut self, input: &str) {
        let orig = remove_url_whitespace(input);
        let host_and_port = find_host_part(&orig, self.is_standard());
        let terminator = match host_and_port.rfind(']') {
            Some(t) => t,
            None if host_and_port.starts_with('[') => host_and_port.len(),
            None => 0,
        };
        let colon = host_and_port.get(terminator..).and_then(|s| s.find(':')).map(|c| c + terminator);
        if colon == Some(0) {
            return;
        }
        let (host, port) = match colon {
            None => (host_and_port, ""),
            Some(c) => (&host_and_port[..c], parse_port_from_string(&host_and_port[c + 1..])),
        };
        self.replace(&Replacements { host: set_str(host.as_bytes()), ..Default::default() }, false);
        if self.is_valid && !port.is_empty() {
            self.replace(&Replacements { port: set_str(port.as_bytes()), ..Default::default() }, true);
        }
    }

    pub fn remove_port(&mut self) {
        if !self.has_port() {
            return;
        }
        self.replace(&Replacements { port: CLEAR, ..Default::default() }, false);
    }

    /// `SetPort(const String&)`: `false`, если порт не разобран.
    pub fn set_port_str(&mut self, input: &str) -> bool {
        let port = remove_url_whitespace(input);
        let digits = parse_port_from_string(&port);
        if digits.is_empty() {
            return false;
        }
        match digits.parse::<u32>() {
            Ok(v) if v <= u32::from(u16::MAX) => {
                self.set_port(v as u16);
                true
            }
            _ => false,
        }
    }

    /// `SetPort(uint16_t)`: порт по умолчанию снимается.
    pub fn set_port(&mut self, port: u16) {
        if is_default_port_for_protocol(port, self.protocol()) {
            self.remove_port();
            return;
        }
        let s = port.to_string();
        self.replace(&Replacements { port: set_str(s.as_bytes()), ..Default::default() }, false);
    }

    pub fn set_user(&mut self, user: &str) {
        if user.is_empty() && !self.parsed.username.is_valid() {
            return;
        }
        self.replace(&Replacements { username: set_str(user.as_bytes()), ..Default::default() }, false);
    }

    pub fn set_pass(&mut self, pass: &str) {
        if pass.is_empty() && !self.parsed.password.is_valid() {
            return;
        }
        self.replace(&Replacements { password: set_str(pass.as_bytes()), ..Default::default() }, false);
    }

    /// `SetFragmentIdentifier`: `None` убирает фрагмент.
    pub fn set_fragment_identifier(&mut self, input: Option<&str>) {
        if input.is_none() && !self.parsed.r#ref.is_valid() {
            return;
        }
        let fragment = input.map(remove_url_whitespace);
        let r#ref = match &fragment {
            None => CLEAR,
            Some(f) => set_str(f.as_bytes()),
        };
        self.replace(&Replacements { r#ref, ..Default::default() }, false);
    }

    pub fn remove_fragment_identifier(&mut self) {
        if !self.has_fragment_identifier() {
            return;
        }
        self.replace(&Replacements { r#ref: CLEAR, ..Default::default() }, false);
    }

    /// `SetQuery`: `None` убирает запрос, ведущий `?` отбрасывается.
    pub fn set_query(&mut self, input: Option<&str>) {
        let query = input.map(remove_url_whitespace);
        let value = match &query {
            None => CLEAR,
            Some(q) => set_str(q.strip_prefix('?').unwrap_or(q).as_bytes()),
        };
        self.replace(&Replacements { query: value, ..Default::default() }, false);
    }

    pub fn set_path(&mut self, input: &str) {
        let path = remove_url_whitespace(input);
        self.replace(&Replacements { path: set_str(path.as_bytes()), ..Default::default() }, false);
    }
}

impl PartialEq for Url {
    fn eq(&self, other: &Self) -> bool {
        self.as_str() == other.as_str()
    }
}

impl Eq for Url {}

impl std::fmt::Display for Url {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

fn into_string(out: Vec<u8>) -> String {
    String::from_utf8(out).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

fn is_special_scheme(s: &str) -> bool {
    is_special_scheme_bytes(s.as_bytes())
}

/// `SchemeRegistry::IsSpecialScheme`.
fn is_special_scheme_bytes(s: &[u8]) -> bool {
    matches!(s, b"ftp" | b"file" | b"http" | b"https" | b"ws" | b"wss")
}

#[cfg(test)]
mod audit_tests {
    use super::Url;

    #[test]
    fn protocol_follows_setters_and_invalid() {
        let mut u = Url::parse("http://example.com/");
        assert_eq!(u.protocol(), "http");
        assert!(u.protocol_is_in_http_family());
        assert!(u.set_protocol("https"));
        assert_eq!(u.protocol(), "https");
        assert!(!Url::parse("").protocol_is_in_http_family());
        assert_eq!(Url::parse("http://").protocol(), "");
        let r = Url::join(&Url::parse("ftp://h/a/b"), "../c");
        assert_eq!(r.as_str(), "ftp://h/c");
        assert_eq!(r.protocol(), "ftp");
    }
}
