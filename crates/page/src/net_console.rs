// Авторские права исходного файла Chromium 157.0.8103.78
// (third_party/blink/renderer/core/loader/mixed_content_checker.cc), дословно:
//   Copyright (C) 2012 Google Inc. All rights reserved.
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
// Перенесено из Chromium 157.0.8103.78: mixed_content_checker.cc
// (`RequestContextName`, `MixedContentChecker::CreateConsoleMessageAboutFetch`) и
// kurl.cc (`KURL::ElidedString`).

// Авторские права исходного файла Chromium 157.0.8103.78
// (third_party/blink/renderer/core/frame/frame_console.cc), дословно:
//   Copyright (C) 2013 Apple Inc. All rights reserved.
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
// Перенесено из Chromium 157.0.8103.78: frame_console.cc
// (`FrameConsole::ReportResourceResponseReceived`, `FrameConsole::DidFailLoading`).

//! Сетевые сообщения консоли кадра (Blink `FrameConsole`): ответ со статусом от 400 и сетевой
//! отказ запроса, который у Chrome идёт через `ResourceFetcher` кадра
//! (`ResourceLoadObserverForFrame::DidReceiveResponse`/`DidFailLoading`) или через
//! `DocumentLoader` (документ кадра). Источник `network`, уровень `error`: сообщение ложится в
//! хранилище консоли страницы (CDP `Log.entryAdded`); `FrameConsole::ReportMessageToClient` у
//! источника `network` ничего не делает, и странице как вызов `console.*` оно не видно. Пишет
//! обёртка загрузчика ([`crate::netlog`]) на потоке сети; журнал консоли переносит сообщения к
//! себе на потоке страницы.

use crate::console::ConsoleMessage;

/// Источник сообщений (`mojom::ConsoleMessageSource::kNetwork`, CDP `Log.LogEntry.source`).
pub(crate) const SOURCE: &str = "network";

/// `FrameConsole::ReportResourceResponseReceived`: ответ со статусом ниже 400 — без
/// сообщения (перенаправления 3xx загрузчик проходит сам, сообщение — по итоговому ответу).
/// Статусная строка — как в ответе (у HTTP/2 пусто: `… 404 ()`); URL — итоговый URL ответа.
pub(crate) fn response_received(status: u16, status_text: &str, url: String, request: u64) -> Option<ConsoleMessage> {
    if status < 400 {
        return None;
    }
    let text = format!("Failed to load resource: the server responded with a status of {status} ({status_text})");
    Some(ConsoleMessage::browser("error", Some(SOURCE), text, Some(url), Some(request)))
}

/// `FrameConsole::DidFailLoading`: `error` — описание ошибки загрузчика. Описание у Blink —
/// имя ошибки сети Chrome (`ResourceError::InitializeDescription` → `net::ExtendedErrorToString`,
/// `net::ERR_…`); отмена (`net::ERR_ABORTED`, `IsCancellation`) и блокировка ORB
/// (`net::ERR_BLOCKED_BY_ORB`, `WasBlockedByORB`: о ней сообщает сеть) — без сообщения.
/// Отказ загрузчика без имени ошибки Chrome (свой текст) — тоже без сообщения: текста Chrome для
/// него не знаем. URL — `ResourceError::FailingURL` (URL запроса).
/// Пояснение загрузчика после имени (`net::ERR_…: текст`) отбрасывается.
pub(crate) fn did_fail_loading(error: &str, url: String, request: u64) -> Option<ConsoleMessage> {
    let error = error.split_once(": ").map_or(error, |(name, _)| name);
    if !is_net_error_name(error) || error == "net::ERR_ABORTED" || error == "net::ERR_BLOCKED_BY_ORB" {
        return None;
    }
    let text = format!("Failed to load resource: {error}");
    Some(ConsoleMessage::browser("error", Some(SOURCE), text, Some(url), Some(request)))
}

/// Начало текста отказа загрузчика сети при блокировке смешанного содержимого
/// (`NetError::Blocked("mixed content: <URL>")`, `Display`: «request blocked: …»).
const MIXED_BLOCKED: &str = "request blocked: mixed content: ";

/// `RequestContextName` (`mixed_content_checker.cc:94-170`): слово типа ресурса в сообщении.
pub(crate) fn context_name(r: &crate::loader::Request) -> &'static str {
    use crate::loader::{Destination as D, RequestSource as S};
    match r.destination {
        D::Document | D::Iframe | D::Frame => "frame",
        D::Script => "script",
        D::Worker => "Worker script",
        D::Style => "stylesheet",
        D::Image => "image",
        D::Font => "font",
        D::Track => "Text Track",
        D::Audio => "audio file",
        D::Video => "video",
        D::Prefetch => "prefetch resource",
        D::Favicon => "favicon",
        D::Manifest => "manifest",
        D::Empty => match r.source {
            S::Fetch => "resource",
            S::Xhr => "XMLHttpRequest endpoint",
            S::Beacon => "Beacon endpoint",
        },
    }
}

/// `KURL::ElidedString`: длиннее 1024 знаков — первые 511, «...», последние 510.
pub(crate) fn elided(s: &str) -> String {
    let c: Vec<char> = s.chars().collect();
    if c.len() <= 1024 {
        return s.to_owned();
    }
    format!("{}...{}", c[..511].iter().collect::<String>(), c[c.len() - 510..].iter().collect::<String>())
}

/// `MixedContentChecker::CreateConsoleMessageAboutFetch` для заблокированного запроса: сеть
/// отказала по смешанному содержимому (адрес — тот, что проверен, после перенаправлений тоже).
/// Источник `security`, уровень `error`, без URL и номера запроса (`ConsoleMessage(source, level, message)`, :428-434); `page` — адрес документа кадра (`MainResourceUrlForFrame`).
/// Автоповышение image/audio/video сообщения не даёт (`ShouldAutoupgrade` — только счётчик).
pub(crate) fn mixed_content_blocked(error: &str, page: &str, context: &str) -> Option<ConsoleMessage> {
    let url = error.strip_prefix(MIXED_BLOCKED)?;
    let text = format!(
        "Mixed Content: The page at '{}' was loaded over HTTPS, but requested an insecure {context} '{}'. This request has been blocked; the content must be served over HTTPS.",
        elided(page),
        elided(url)
    );
    Some(ConsoleMessage::browser("error", Some("security"), text, None, None))
}

/// Имя ошибки сети Chrome (`net::ErrorToString`: `net::` и `ERR_` с заглавными буквами, цифрами
/// и `_`; у расширенных — ещё `.` и подробность).
fn is_net_error_name(s: &str) -> bool {
    let Some(name) = s.strip_prefix("net::ERR_") else { return false };
    let code = name.split_once('.').map_or(name, |(c, _)| c);
    !code.is_empty() && code.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn response_text_and_threshold() {
        assert!(response_received(399, "", "u".into(), 1).is_none());
        let m = response_received(404, "Not Found", "https://a.test/x".into(), 3).unwrap();
        assert_eq!(m.text, "Failed to load resource: the server responded with a status of 404 (Not Found)");
        assert_eq!((m.level, m.kind, m.source, m.url.as_deref(), m.request), ("error", None, Some("network"), Some("https://a.test/x"), Some(3)));
        assert_eq!(response_received(500, "", "u".into(), 1).unwrap().text, "Failed to load resource: the server responded with a status of 500 ()");
    }

    #[test]
    fn mixed_content_text() {
        let e = "request blocked: mixed content: http://b.test/s.js";
        let m = mixed_content_blocked(e, "https://a.test/", "script").unwrap();
        assert_eq!(m.text, "Mixed Content: The page at 'https://a.test/' was loaded over HTTPS, but requested an insecure script 'http://b.test/s.js'. This request has been blocked; the content must be served over HTTPS.");
        assert_eq!((m.level, m.source, m.kind, m.request, m.url), ("error", Some("security"), None, None, None));
        assert!(mixed_content_blocked("net::ERR_FAILED", "https://a.test/", "script").is_none());
        assert_eq!(elided(&"a".repeat(1025)).len(), 511 + 3 + 510);
    }

    #[test]
    fn failure_only_with_chrome_error_name() {
        assert_eq!(did_fail_loading("net::ERR_CONNECTION_REFUSED", "u".into(), 1).unwrap().text, "Failed to load resource: net::ERR_CONNECTION_REFUSED");
        assert!(did_fail_loading("net::ERR_ABORTED", "u".into(), 1).is_none());
        assert!(did_fail_loading("net::ERR_BLOCKED_BY_ORB", "u".into(), 1).is_none());
        for name in ["net::ERR_CONTENT_DECODING_FAILED", "net::ERR_ZSTD_WINDOW_SIZE_TOO_BIG", "net::ERR_PROXY_CONNECTION_FAILED"] {
            let m = did_fail_loading(&format!("{name}: HTTP: body: {name}"), "u".into(), 1).unwrap();
            assert_eq!(m.text, format!("Failed to load resource: {name}"));
        }
        assert!(did_fail_loading("net::ERR_ABORTED: HTTP: body: net::ERR_ABORTED", "u".into(), 1).is_none());
        assert!(did_fail_loading("connection: refused", "u".into(), 1).is_none());
        assert!(did_fail_loading("net::", "u".into(), 1).is_none());
    }
}
