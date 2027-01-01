// Перенесённая логика Chromium 157.0.8103.78 (ADR 010 п. 5), файлы
// third_party/blink/renderer/core/url/url_utils_read_only.cc,
// third_party/blink/renderer/core/url/url_utils.cc;
// лицензия Chromium — third_party/chromium-data/LICENSE. Заголовки исходных файлов:
//
// Заголовок url_utils_read_only.cc:
// Copyright (C) 2011 Google Inc. All rights reserved.
// Copyright (C) 2012 Motorola Mobility Inc.
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions
// are met:
//
// 1.  Redistributions of source code must retain the above copyright
//     notice, this list of conditions and the following disclaimer.
// 2.  Redistributions in binary form must reproduce the above copyright
//     notice, this list of conditions and the following disclaimer in the
//     documentation and/or other materials provided with the distribution.
//
// THIS SOFTWARE IS PROVIDED BY APPLE AND ITS CONTRIBUTORS "AS IS" AND ANY
// EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED
// WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
// DISCLAIMED. IN NO EVENT SHALL APPLE OR ITS CONTRIBUTORS BE LIABLE FOR ANY
// DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES
// (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES;
// LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND
// ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
// (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF
// THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
//
// Заголовок url_utils.cc:
// Copyright (C) 2011 Google Inc. All rights reserved.
// Copyright (C) 2012 Motorola Mobility Inc.
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions
// are met:
//
// 1.  Redistributions of source code must retain the above copyright
//     notice, this list of conditions and the following disclaimer.
// 2.  Redistributions in binary form must reproduce the above copyright
//     notice, this list of conditions and the following disclaimer in the
//     documentation and/or other materials provided with the distribution.
//
// THIS SOFTWARE IS PROVIDED BY APPLE AND ITS CONTRIBUTORS "AS IS" AND ANY
// EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED
// WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
// DISCLAIMED. IN NO EVENT SHALL APPLE OR ITS CONTRIBUTORS BE LIABLE FOR ANY
// DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES
// (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES;
// LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND
// ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
// (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF
// THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

//! Геттеры и сеттеры интерфейса `URLUtils` (`URL`, `<a>`, `<area>`,
//! `Location`): перенос `blink::UrlUtilsReadOnly` и `blink::UrlUtils`.
//!
//! Сеттер возвращает `Some(новый URL)` там, где Blink вызывает `SetURL`,
//! и `None`, если URL не меняется.

use crate::kurl::{Url, is_default_port_for_protocol};
use crate::origin::Origin;

/// `href`: у null-URL — исходная строка `input`.
pub fn href(url: &Url, input: &str) -> String {
    if url.is_null() { input.to_owned() } else { url.as_str().to_owned() }
}

pub fn origin(url: &Url) -> String {
    if url.is_null() {
        return String::new();
    }
    Origin::from_url(url).serialize()
}

pub fn protocol(url: &Url) -> String {
    format!("{}:", url.protocol())
}

pub fn username(url: &Url) -> String {
    url.user().to_owned()
}

pub fn password(url: &Url) -> String {
    url.pass().to_owned()
}

pub fn host(url: &Url) -> String {
    if url.host_end_is_path_start() || is_default_port_for_protocol(url.port(), url.protocol()) {
        return url.host().to_owned();
    }
    format!("{}:{}", url.host(), url.port())
}

pub fn hostname(url: &Url) -> String {
    url.host().to_owned()
}

pub fn port(url: &Url) -> String {
    if url.has_port() { url.port().to_string() } else { String::new() }
}

pub fn pathname(url: &Url) -> String {
    url.path().to_owned()
}

pub fn search(url: &Url) -> String {
    url.query_with_leading_question_mark().to_owned()
}

pub fn hash(url: &Url) -> String {
    url.fragment_identifier_with_leading_number_sign().to_owned()
}

pub fn set_protocol(url: &Url, value: &str) -> Option<Url> {
    if url.is_null() {
        return None;
    }
    let mut kurl = url.clone();
    kurl.set_protocol(value);
    Some(kurl)
}

fn valid(kurl: Url) -> Option<Url> {
    kurl.is_valid().then_some(kurl)
}

pub fn set_username(url: &Url, value: &str) -> Option<Url> {
    if url.is_null() {
        return None;
    }
    let mut kurl = url.clone();
    kurl.set_user(value);
    valid(kurl)
}

pub fn set_password(url: &Url, value: &str) -> Option<Url> {
    if url.is_null() {
        return None;
    }
    let mut kurl = url.clone();
    kurl.set_pass(value);
    valid(kurl)
}

pub fn set_host(url: &Url, value: &str) -> Option<Url> {
    if (value.is_empty() && !url.can_remove_host()) || !url.can_set_host_or_port() {
        return None;
    }
    let mut kurl = url.clone();
    kurl.set_host_and_port(value);
    valid(kurl)
}

pub fn set_hostname(url: &Url, value: &str) -> Option<Url> {
    if (value.is_empty() && !url.can_remove_host()) || !url.can_set_host_or_port() {
        return None;
    }
    let mut kurl = url.clone();
    kurl.set_host(value);
    valid(kurl)
}

pub fn set_port(url: &Url, value: &str) -> Option<Url> {
    if !url.can_set_host_or_port() {
        return None;
    }
    let mut kurl = url.clone();
    if value.is_empty() {
        kurl.remove_port();
    } else {
        kurl.set_port_str(value);
    }
    valid(kurl)
}

pub fn set_pathname(url: &Url, value: &str) -> Option<Url> {
    if !url.can_set_pathname() {
        return None;
    }
    let mut kurl = url.clone();
    kurl.set_path(value);
    valid(kurl)
}

pub fn set_search(url: &Url, value: &str) -> Option<Url> {
    if !url.is_valid() {
        return None;
    }
    let mut kurl = url.clone();
    if value.is_empty() || value == "?" {
        kurl.set_query(None);
    } else {
        kurl.set_query(Some(value));
    }
    valid(kurl)
}

pub fn set_hash(url: &Url, value: &str) -> Option<Url> {
    if url.is_null() {
        return None;
    }
    let mut kurl = url.clone();
    if let Some(rest) = value.strip_prefix('#') {
        kurl.set_fragment_identifier(Some(rest));
    } else if value.is_empty() {
        kurl.remove_fragment_identifier();
    } else {
        kurl.set_fragment_identifier(Some(value));
    }
    valid(kurl)
}
