// Перенесённая логика Chromium 157.0.8103.78 (ADR 010 п. 5), файлы
// third_party/blink/renderer/platform/weborigin/security_origin.cc,
// third_party/blink/renderer/platform/weborigin/kurl.cc;
// лицензия Chromium — third_party/chromium-data/LICENSE. Заголовки исходных файлов:
//
// Заголовок security_origin.cc:
// Copyright (C) 2007 Apple Inc. All rights reserved.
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
// 3.  Neither the name of Apple Computer, Inc. ("Apple") nor the names of
//     its contributors may be used to endorse or promote products derived
//     from this software without specific prior written permission.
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

//! Origin URL: перенос `blink::SecurityOrigin::Create(const KURL&)` и его
//! сериализации (Chromium 157).

use crate::kurl::Url;
use crate::util::NO_ACCESS_SCHEMES;

/// Origin. Непрозрачный origin у Chrome уникален; сравнение таких origin —
/// забота потребителя.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Origin {
    Opaque,
    Tuple { scheme: String, host: String, port: u16 },
}

/// `blink::DefaultPortForProtocol`.
fn default_port_for_protocol(protocol: &str) -> u16 {
    match protocol {
        "http" | "ws" => 80,
        "https" | "wss" => 443,
        "ftp" => 21,
        _ => 0,
    }
}

fn should_use_inner_url(url: &Url) -> bool {
    url.protocol_is("blob") || url.protocol_is("filesystem")
}

fn extract_inner_url(url: &Url) -> Url {
    match url.inner_url() {
        Some(inner) => inner.clone(),
        None => Url::parse(url.path()),
    }
}

fn should_treat_as_opaque(url: &Url) -> bool {
    if !url.is_valid() {
        return true;
    }
    let inner;
    let relevant = if should_use_inner_url(url) {
        inner = extract_inner_url(url);
        if !inner.is_valid() || should_use_inner_url(&inner) {
            return true;
        }
        &inner
    } else {
        url
    };
    if NO_ACCESS_SCHEMES.contains(&relevant.protocol()) {
        return true;
    }
    // Нестандартная схема непрозрачна; исключение — локальная `file`.
    !relevant.is_standard() && !relevant.protocol_is("file")
}

fn create_internal(url: &Url) -> Origin {
    let port = if url.has_port() || !url.is_valid() || !url.is_standard() {
        url.port()
    } else {
        default_port_for_protocol(url.protocol())
    };
    Origin::Tuple { scheme: url.protocol().to_owned(), host: url.host().to_owned(), port }
}

impl Origin {
    /// `SecurityOrigin::Create(url)`.
    pub fn from_url(url: &Url) -> Self {
        if should_treat_as_opaque(url) {
            return Origin::Opaque;
        }
        if should_use_inner_url(url) {
            return create_internal(&extract_inner_url(url));
        }
        create_internal(url)
    }

    pub fn is_opaque(&self) -> bool {
        matches!(self, Origin::Opaque)
    }

    /// `SecurityOrigin::ToString`.
    pub fn serialize(&self) -> String {
        match self {
            Origin::Opaque => "null".to_owned(),
            Origin::Tuple { scheme, .. } if scheme == "file" => "file://".to_owned(),
            Origin::Tuple { scheme, host, port } => {
                let default = default_port_for_protocol(scheme);
                if default != 0 && *port != default {
                    format!("{scheme}://{host}:{port}")
                } else {
                    format!("{scheme}://{host}")
                }
            }
        }
    }
}
