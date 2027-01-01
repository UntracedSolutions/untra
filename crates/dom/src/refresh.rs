// Авторские права исходных файлов Chromium 157.0.8103.78 (third_party/blink/renderer/), дословно:
// platform/network/http_parsers.cc:
//   Copyright (C) 2006 Alexey Proskuryakov (ap@webkit.org)
//   Copyright (C) 2006, 2007, 2008, 2009 Apple Inc. All rights reserved.
//   Copyright (C) 2009 Torch Mobile Inc. http://www.torchmobile.com/
//   Copyright (C) 2009 Google Inc. All rights reserved.
//   Copyright (C) 2011 Apple Inc. All Rights Reserved.
// core/loader/http_refresh_scheduler.cc:
//   Copyright (C) 2006, 2007, 2008, 2009, 2010 Apple Inc. All rights reserved.
//   Copyright (C) 2008 Nokia Corporation and/or its subsidiary(-ies)
//   Copyright (C) 2008, 2009 Torch Mobile Inc. All rights reserved.
//   (http://www.torchmobile.com/)
//   Copyright (C) 2009 Adam Barth. All rights reserved.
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
// Перенесено из Chromium 157.0.8103.78: http_parsers.cc (`ParseHTTPRefresh`, `ParseRefreshTime`),
// http_refresh_scheduler.cc (`HttpRefreshScheduler`). Шаги `Document::MaybeHandleHttpRefresh`
// (core/dom/document.cc, LGPL) — по поведению, свой код (ADR 010).

//! Обновление документа по `<meta http-equiv=refresh>` и заголовку ответа `Refresh` (Blink
//! `HttpEquiv::ProcessHttpEquivRefresh`, `Document::MaybeHandleHttpRefresh`,
//! `HttpRefreshScheduler`): разбор времени и URL, отказ `javascript:` и песочнице без
//! `allow-scripts` (только `meta`), одно запланированное обновление на документ (меньшая
//! задержка побеждает), отсчёт — с конца `load`, навигация окна документа: тот же URL —
//! перезагрузка, иначе при задержке до 1 с — замена записи истории.

use std::time::Duration;

use untra_js::event_loop::{TaskHandle, TaskSource, cancel_task, post_cancelable_delayed_task};
use untra_js::{Gc, Root, Scope};
use untra_url::Url;

use crate::history::Handling;
use crate::top_navigation::InitiatorKind;
use crate::{ConsoleSource, Window};

/// Откуда обновление (Blink `Document::HttpRefreshType`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    Meta,
    Header,
}

/// Blink `kMaxScheduledDelay`: `base::Seconds(INT32_MAX / 1000)`.
const MAX_DELAY_SECS: f64 = (i32::MAX / 1000) as f64;

/// Запланированное обновление документа окна (Blink `HttpRefreshScheduler`: `refresh_` и
/// `navigate_task_handle_`).
#[derive(Default)]
pub(crate) struct Scheduler {
    refresh: Option<Scheduled>,
    task: Option<TaskHandle>,
}

/// Blink `ScheduledHttpRefresh`.
struct Scheduled {
    delay: Duration,
    url: Url,
}

/// Blink `IsHTMLSpace`: разделитель у `meta`.
fn html_space(c: char) -> bool {
    matches!(c, ' ' | '\n' | '\t' | '\r' | '\x0c')
}

/// Blink `IsWhitespace` (http_parsers.cc): разделитель у заголовка.
fn header_space(c: char) -> bool {
    c == ' ' || c == '\t'
}

/// Blink `SkipWhiteSpace`: `true`, если после пропуска разбирать ещё есть что.
fn skip(s: &[char], pos: &mut usize, ws: fn(char) -> bool) -> bool {
    while *pos < s.len() && ws(s[*pos]) {
        *pos += 1;
    }
    *pos < s.len()
}

/// WTF `StripWhiteSpace` (`IsSpaceOrNewline`).
fn strip(s: &[char]) -> &[char] {
    let ws = crate::hints::is_space_or_newline;
    let start = s.iter().position(|&c| !ws(c)).unwrap_or(s.len());
    let end = s.iter().rposition(|&c| !ws(c)).map_or(start, |i| i + 1);
    &s[start..end]
}

/// Blink `ParseRefreshTime`: только цифры и `.`; со второй точки число обрезается; целые
/// секунды вниз.
fn refresh_time(src: &[char]) -> Option<f64> {
    let mut full_stops = 0;
    let mut end = src.len();
    for (i, &c) in src.iter().enumerate() {
        if c == '.' {
            full_stops += 1;
            if full_stops == 2 {
                end = i;
            }
        } else if !c.is_ascii_digit() {
            return None;
        }
    }
    let number: String = src[..end].iter().collect();
    number.parse::<f64>().ok().map(f64::floor)
}

/// Blink `ParseHTTPRefresh`: задержка в секундах и URL без разрешения (пусто — URL документа).
pub(crate) fn parse(refresh: &str, source: Source) -> Option<(f64, String)> {
    let ws = match source {
        Source::Meta => html_space,
        Source::Header => header_space,
    };
    let s: Vec<char> = refresh.chars().collect();
    let len = s.len();
    let mut pos = 0;
    if !skip(&s, &mut pos, ws) {
        return None;
    }
    while pos != len && s[pos] != ',' && s[pos] != ';' && !ws(s[pos]) {
        pos += 1;
    }
    let delay = refresh_time(strip(&s[..pos]))?;
    if pos == len {
        return Some((delay, String::new()));
    }
    skip(&s, &mut pos, ws);
    if pos < len && (s[pos] == ',' || s[pos] == ';') {
        pos += 1;
    }
    skip(&s, &mut pos, ws);
    let mut url = &s[pos..];
    // `url=…`; без `=` URL — вся строка.
    if url.len() >= 3 && url[..3].iter().collect::<String>().eq_ignore_ascii_case("url") {
        pos += 3;
        skip(&s, &mut pos, ws);
        if s.get(pos) == Some(&'=') {
            pos += 1;
            skip(&s, &mut pos, ws);
            url = &s[pos..];
        }
    }
    if let Some(&q) = url.first().filter(|&&c| c == '"' || c == '\'') {
        url = &url[1..];
        // Без закрывающей кавычки — всё после открывающей.
        if let Some(end) = url.iter().rposition(|&c| c == q) {
            url = &url[..end];
        }
    }
    Some((delay, strip(url).iter().collect()))
}

/// Blink `HttpEquiv::Process` для `refresh` (без учёта регистра): `meta` в дереве документа окна `w`.
pub(crate) fn http_equiv<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, equiv: &str, content: &str) {
    if equiv.eq_ignore_ascii_case("refresh") {
        handle(cx, w, content, Source::Meta);
    }
}

/// Заголовок ответа `Refresh` документа окна `w` (Blink `DocumentLoader::CommitNavigation` →
/// `MaybeHandleHttpRefresh(…, kHttpRefreshFromHeader)`): до разбора тела, после установки окна.
pub fn handle_http_refresh_header<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, value: Option<&str>) {
    handle(cx, w, value.unwrap_or_default(), Source::Header);
}

/// Blink `Document::MaybeHandleHttpRefresh`.
fn handle<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, content: &str, source: Source) {
    let Some((delay, raw)) = parse(content, source) else { return };
    let url = if raw.is_empty() {
        w.kurl(cx)
    } else {
        match Window::encoding_parse(w, cx, &raw) {
            Ok(u) => u,
            Err(_) => return,
        }
    };
    if url.protocol() == "javascript" {
        let doc = w.kurl(cx);
        crate::top_navigation::console_error_with(ConsoleSource::Security, |shown| {
            format!("Refused to refresh {} to a javascript: URL", crate::top_navigation::elided(&shown(doc.as_str())))
        });
        return;
    }
    if source == Source::Meta && crate::frames::sandbox_of(cx, w).automatic_features {
        crate::top_navigation::console_error(
            ConsoleSource::Security,
            "Refused to execute the redirect specified via '<meta http-equiv='refresh' content='...'>'. The document \
             is sandboxed, and the 'allow-scripts' keyword is not set."
                .into(),
        );
        return;
    }
    schedule(cx, w, delay, url);
}

/// Blink `HttpRefreshScheduler::Schedule`.
fn schedule<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, delay: f64, url: Url) {
    if w.is_closed(cx) || !(0.0..=MAX_DELAY_SECS).contains(&delay) {
        return;
    }
    let delay = Duration::from_secs(delay as u64);
    if w.refresh().borrow().refresh.as_ref().is_some_and(|r| r.delay < delay) {
        return;
    }
    cancel(cx, w);
    w.refresh().borrow_mut().refresh = Some(Scheduled { delay, url });
    maybe_start_timer(cx, w);
}

/// Blink `HttpRefreshScheduler::MaybeStartTimer`: отсчёт — после `load` документа окна
/// (`LoadEventFinished`).
pub(crate) fn maybe_start_timer<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let delay = {
        let st = w.refresh().borrow();
        match &st.refresh {
            Some(r) if st.task.is_none() => r.delay,
            _ => return,
        }
    };
    if !w.completely_loaded(cx) || w.is_closed(cx) {
        return;
    }
    let doc = Root::new(w.document(cx));
    let window = Root::new(w);
    let handle = post_cancelable_delayed_task(cx, TaskSource::Networking, delay, move |cx| {
        let w = window.get(cx);
        if Gc::ptr_eq(w.document(cx), doc.get(cx)) && !w.is_closed(cx) {
            navigate_task(cx, w);
        }
        Ok(())
    });
    w.refresh().borrow_mut().task = Some(handle);
}

/// Blink `HttpRefreshScheduler::Cancel`: снимает задачу; запланированное остаётся.
pub(crate) fn cancel<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let task = w.refresh().borrow_mut().task.take();
    if let Some(h) = task {
        cancel_task(cx, h);
    }
}

/// Новый документ в окне (Blink `Document::Shutdown` прежнего): его обновление снято.
pub(crate) fn document_replaced<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    cancel(cx, w);
    w.refresh().borrow_mut().refresh = None;
}

/// Blink `HttpRefreshScheduler::NavigateTask`: инициатор — окно документа; URL, равный URL
/// документа без фрагмента (документ не начальный пустой), — перезагрузка (с фрагментом —
/// обычная навигация, она же к фрагменту); иначе задержка до 1 с — замена записи истории.
fn navigate_task<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let Some(r) = ({
        let mut st = w.refresh().borrow_mut();
        st.task = None;
        st.refresh.take()
    }) else {
        return;
    };
    let initial = w.frames_state(cx).is_some_and(|f| f.initial.get(cx));
    let same = crate::address::equal_except_fragment(&w.kurl(cx), &r.url) && !initial;
    if same && !r.url.has_fragment_identifier() && w.parent_window(cx).is_none() {
        crate::location::reload(cx, w);
        return;
    }
    // Перезагрузка кадра — навигацией к тому же URL (вида загрузки у навигации кадра нет).
    let how = if (same && !r.url.has_fragment_identifier()) || (!same && r.delay <= Duration::from_secs(1)) {
        Handling::Replace
    } else {
        Handling::Push
    };
    let nav = crate::location::Nav {
        source: w,
        kind: InitiatorKind::Script,
        post: None,
        referrer_policy: None,
        decided: true,
        element: None,
        trusted: false,
    };
    crate::location::navigate_with(cx, w, r.url, how, nav);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Таблица parsing.html (WPT html/semantics/document-metadata/the-meta-element/
    /// pragma-directives/attr-meta-http-equiv-refresh): вход — `None` (отказ) или
    /// (время, URL до разрешения; пусто — URL документа).
    const CASES: &[(&str, Option<(f64, &str)>)] = &[
        ("", None),
        ("1", Some((1.0, ""))),
        ("1 ", Some((1.0, ""))),
        ("1\t", Some((1.0, ""))),
        ("1\r", Some((1.0, ""))),
        ("1\n", Some((1.0, ""))),
        ("1\x0c", Some((1.0, ""))),
        ("1;", Some((1.0, ""))),
        ("1,", Some((1.0, ""))),
        ("1; url=foo", Some((1.0, "foo"))),
        ("1, url=foo", Some((1.0, "foo"))),
        ("1 url=foo", Some((1.0, "foo"))),
        ("1;\turl=foo", Some((1.0, "foo"))),
        ("1,\turl=foo", Some((1.0, "foo"))),
        ("1\turl=foo", Some((1.0, "foo"))),
        ("1;\rurl=foo", Some((1.0, "foo"))),
        ("1,\rurl=foo", Some((1.0, "foo"))),
        ("1\rurl=foo", Some((1.0, "foo"))),
        ("1;\nurl=foo", Some((1.0, "foo"))),
        ("1,\nurl=foo", Some((1.0, "foo"))),
        ("1\nurl=foo", Some((1.0, "foo"))),
        ("1;\x0curl=foo", Some((1.0, "foo"))),
        ("1,\x0curl=foo", Some((1.0, "foo"))),
        ("1\x0curl=foo", Some((1.0, "foo"))),
        ("1url=foo", None),
        ("1x;url=foo", None),
        ("1 x;url=foo", Some((1.0, "x;url=foo"))),
        ("1;;url=foo", Some((1.0, ";url=foo"))),
        ("  1  ;  url  =  foo", Some((1.0, "foo"))),
        ("  1  ,  url  =  foo", Some((1.0, "foo"))),
        ("  1  ;  foo", Some((1.0, "foo"))),
        ("  1  ,  foo", Some((1.0, "foo"))),
        ("  1  url  =  foo", Some((1.0, "foo"))),
        ("1; url=foo ", Some((1.0, "foo"))),
        ("1; url=\"foo\"bar", Some((1.0, "foo"))),
        ("1; url='foo'bar", Some((1.0, "foo"))),
        ("1; url=\"foo'bar", Some((1.0, "foo'bar"))),
        ("1; url foo", Some((1.0, "url foo"))),
        ("1; urlfoo", Some((1.0, "urlfoo"))),
        ("1; urfoo", Some((1.0, "urfoo"))),
        ("1; ufoo", Some((1.0, "ufoo"))),
        ("1; \"foo\"bar", Some((1.0, "foo"))),
        ("; foo", None),
        (";foo", None),
        (", foo", None),
        (",foo", None),
        ("foo", None),
        ("+1; url=foo", None),
        ("-1; url=foo", None),
        ("+0; url=foo", None),
        ("-0; url=foo", None),
        ("0; url=foo", Some((0.0, "foo"))),
        ("+1; foo", None),
        ("-1; foo", None),
        ("+0; foo", None),
        ("-0; foo", None),
        ("0; foo", Some((0.0, "foo"))),
        ("+1", None),
        ("-1", None),
        ("+0", None),
        ("-0", None),
        ("0", Some((0.0, ""))),
        ("1.9; url=foo", Some((1.0, "foo"))),
        ("1.9..5.; url=foo", Some((1.0, "foo"))),
        (".9; url=foo", Some((0.0, "foo"))),
        ("0.9; url=foo", Some((0.0, "foo"))),
        ("0...9; url=foo", Some((0.0, "foo"))),
        ("0...; url=foo", Some((0.0, "foo"))),
        ("1e0; url=foo", None),
        ("1e1; url=foo", None),
        ("10e-1; url=foo", None),
        ("-0.1; url=foo", None),
    ];

    #[test]
    fn parse_meta_table() {
        for &(input, want) in CASES {
            let got = parse(input, Source::Meta);
            assert_eq!(got.as_ref().map(|(t, u)| (*t, u.as_str())), want, "{input:?}");
        }
        // `1; url=f\to\no`: табуляция и перевод строки остаются до разбора URL (его разбор их снимает).
        assert_eq!(parse("1; url=f\to\no", Source::Meta), Some((1.0, "f\to\no".into())));
    }

    #[test]
    fn parse_header_whitespace() {
        // У заголовка разделители — только пробел и табуляция.
        assert_eq!(parse("1;\turl=foo", Source::Header), Some((1.0, "foo".into())));
        assert_eq!(parse("1 url=foo", Source::Header), Some((1.0, "foo".into())));
        assert_eq!(parse("1\x0curl=foo", Source::Header), None);
        assert_eq!(parse("  1  ,  url  =  foo", Source::Header), Some((1.0, "foo".into())));
        assert_eq!(parse("1; url", Source::Header), Some((1.0, "url".into())));
    }

    #[test]
    fn delay_bound() {
        assert_eq!(MAX_DELAY_SECS, 2_147_483.0);
        assert_eq!(parse("2147484", Source::Header).map(|p| p.0), Some(2_147_484.0));
    }
}
