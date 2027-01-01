// Copyright 2014 The Chromium Authors
// Copyright 2018 The Chromium Authors
// Copyright (C) 2016 Google Inc. All rights reserved.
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
// Перенесено из Chromium 157.0.8103.78: third_party/blink/renderer/core/
//   frame/csp/content_security_policy.cc (`StripURLForUseInReport`,
//   `GatherSecurityPolicyViolationEventData`), frame/csp/csp_directive_list.cc (`CSPStripURL`),
//   frame/csp/execution_context_csp_delegate.cc (`DispatchViolationEvent`,
//   `DispatchViolationEventInternal`), events/security_policy_violation_event.cc.

//! Событие `securitypolicyviolation` (CSP3 §5.3 «report a violation», Blink
//! `ContentSecurityPolicy::ReportViolation` → `ExecutionContextCSPDelegate::DispatchViolationEvent`):
//! данные нарушения политики окна и задача источника `Networking`, которая рассылает
//! `SecurityPolicyViolationEvent` на документе окна. Решение «блокировать или нет» здесь не
//! принимается (ADR 106): событие только сообщает о нарушении, найденном [`crate::csp`].

use crate::csp::{Directive, Violation};
use crate::events::{Event, EventKind, Target, dispatch};
use crate::node::current_window;
use crate::{Dom, Window};
use untra_bindings::{
    EventInit, SecurityPolicyViolationEventDisposition, SecurityPolicyViolationEventInit,
    SecurityPolicyViolationEventMethods,
};
use untra_js::event_loop::{self, Sender, TaskSource};
use untra_js::{Fallible, Gc, Scope};

/// Поля `SecurityPolicyViolationEvent` (Blink `SecurityPolicyViolationEventInit`).
#[derive(Clone, Debug, Default)]
pub(crate) struct EventData {
    pub document_uri: String,
    pub referrer: String,
    pub blocked_uri: String,
    pub violated_directive: String,
    pub effective_directive: String,
    pub original_policy: String,
    /// `disposition` — `"report"` (политика report-only), иначе `"enforce"`.
    pub report: bool,
    pub source_file: String,
    pub status_code: u16,
    pub line_number: i32,
    pub column_number: i32,
    pub sample: String,
}

/// Сведения документа окна для данных нарушения (Blink `ContentSecurityPolicyDelegate`: `Url`,
/// `GetSecurityOrigin`, `GetDocumentReferrer`, `GetStatusCode`, `GetSourceLocation`).
#[derive(Clone, Debug)]
pub(crate) struct Doc {
    /// `documentURI`: URL документа, прогнанный через [`strip`] с `default-src`.
    uri: String,
    /// Происхождение документа строкой (`null` — непрозрачное).
    origin: String,
    referrer: String,
    /// HTTP-статус ответа документа (0 — ответа нет).
    status: u16,
    /// URL документа как есть: адрес места разборщика.
    url: String,
    /// Ключ разбора документа ([`crate::parser::parsing_line`]).
    parse_key: u64,
}

/// Место нарушения (Blink `SourceLocation`): строка и столбец с 1; строка 0 — места нет.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Place {
    url: String,
    line: i32,
    column: i32,
}

impl Doc {
    pub(crate) fn of<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Doc {
        let node = w.document(cx);
        let mut doc = Doc {
            uri: String::new(),
            origin: w.origin_text(cx),
            referrer: w.referrer(cx).unwrap_or_default(),
            status: crate::navigation_timing::info(&w, |i| i.response_status, 0),
            url: w.url(cx).into(),
            parse_key: node.parse_key(cx),
        };
        doc.uri = doc.strip(&doc.url, Directive::DefaultSrc);
        doc
    }

    /// Blink `CaptureSourceLocation` окна: верхний кадр исполняемого JS; без JS — документ и
    /// строка его разборщика, если он сейчас разбирает (столбец — 1: html5ever его не даёт, SPEC
    /// dom); иначе места нет. Зовётся только при найденном нарушении.
    pub(crate) fn place(&self, cx: &mut Scope<'_, '_>) -> Place {
        let one_based = |n: u32| i32::try_from(n.saturating_add(1)).unwrap_or(i32::MAX);
        if let Some(f) = untra_js::current_script_frame(cx) {
            return Place { line: one_based(f.line), column: one_based(f.column), url: f.url };
        }
        match crate::parser::parsing_line(self.parse_key) {
            Some(line) => Place { url: self.url.clone(), line: i32::try_from(line).unwrap_or(i32::MAX), column: 1 },
            None => Place::default(),
        }
    }

    /// `sourceFile`, `lineNumber` и `columnNumber` места `p` (Blink
    /// `GatherSecurityPolicyViolationEventData`): URL без запроса (скрипт мог прийти по редиректу,
    /// crbug.com/1074317) через [`Doc::strip`]; неразборный — пусто, строка остаётся. У
    /// `frame-src` и `fenced-frame-src` нарушение сообщает процесс браузера: место чужого
    /// происхождения теряет строку (`RenderFrameHostCSPContext::SanitizeDataForUseInCspViolation`),
    /// а без строки события места не несут.
    fn source(&self, p: &Place, effective: Directive) -> (String, i32, i32) {
        let by_browser = matches!(effective, Directive::FrameSrc | Directive::FencedFrameSrc);
        if p.line == 0 || (by_browser && !self.same_origin(&p.url)) {
            return Default::default();
        }
        let file = url::Url::parse(&p.url).map_or_else(
            |_| String::new(),
            |mut u| {
                u.set_query(None);
                self.strip(u.as_str(), effective)
            },
        );
        (file, p.line, p.column)
    }

    /// Происхождение `url` — документа (непрозрачное не совпадает ни с каким).
    fn same_origin(&self, url: &str) -> bool {
        self.origin != "null" && crate::address::url_origin(&untra_url::Url::parse(url)) == self.origin
    }

    /// Blink `StripURLForUseInReport`: невалидный URL — пусто; схема не `http(s)`/`ws(s)` —
    /// только схема; чужое происхождение у `frame-src`, `object-src` и `fenced-frame-src`
    /// (crbug.com/633306) — только происхождение; иначе URL без фрагмента, имени и пароля
    /// (`CSPStripURL`).
    fn strip(&self, url: &str, effective: Directive) -> String {
        let Ok(mut u) = url::Url::parse(url) else { return String::new() };
        if !matches!(u.scheme(), "http" | "https" | "ws" | "wss") {
            return u.scheme().to_string();
        }
        if matches!(effective, Directive::FrameSrc | Directive::ObjectSrc | Directive::FencedFrameSrc) {
            // `SecurityOrigin::CanRequest`.
            if !self.same_origin(url) {
                return crate::address::url_origin(&untra_url::Url::parse(url));
            }
        }
        u.set_fragment(None);
        // У `http(s)`/`ws(s)` хост есть всегда: сброс имени и пароля не отказывает.
        let _ = u.set_username("");
        let _ = u.set_password(None);
        u.to_string()
    }

    /// Blink `GatherSecurityPolicyViolationEventData` для нарушения по URL (`kURLViolation`):
    /// `violatedDirective` и `effectiveDirective` — имя директивы проверки, `blockedURI` — URL
    /// до редиректов, место — `place` ([`Doc::place`]). Образца (`sample`, только у нарушений
    /// inline и `eval`) у таких нарушений нет (SPEC dom).
    pub(crate) fn event_data(&self, v: &Violation, place: &Place) -> EventData {
        let name = v.effective.name().to_string();
        let (source_file, line_number, column_number) = self.source(place, v.effective);
        EventData {
            document_uri: self.uri.clone(),
            referrer: self.referrer.clone(),
            blocked_uri: self.strip(&v.blocked_url, v.effective),
            violated_directive: name.clone(),
            effective_directive: name,
            original_policy: v.header.clone(),
            report: v.report_only,
            source_file,
            status_code: self.status,
            line_number,
            column_number,
            sample: String::new(),
        }
    }
}

/// Отправитель событий нарушений политик окна для проверок, у которых окна под рукой нет
/// ([`crate::csp::CspList::report`] у `untra-page`): сведения документа и канал в задачи
/// `Networking` окна.
#[derive(Clone)]
pub(crate) struct Reporter {
    doc: Doc,
    tx: Sender<EventData>,
}

impl std::fmt::Debug for Reporter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Reporter").field("doc", &self.doc).finish_non_exhaustive()
    }
}

impl Reporter {
    /// Отправитель для окна `w`; окно снято (контекста нет) — `None`.
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Option<Reporter> {
        let doc = Doc::of(cx, w);
        let wrapper = untra_js::to_js(cx, w);
        let tx = untra_js::with_context_of(cx, wrapper, |cx| {
            event_loop::channel(cx, TaskSource::Networking, |cx, data: EventData| {
                fire(cx, data);
                Ok(())
            })
        })?;
        Some(Reporter { doc, tx })
    }

    /// Blink `DispatchViolationEvent`: события нарушений одной проверки — задачами `Networking`
    /// окна, с местом текущего исполнения. Без нарушений стек не снимается.
    pub(crate) fn send(&self, cx: &mut Scope<'_, '_>, violations: &[Violation]) {
        if violations.is_empty() {
            return;
        }
        let place = self.doc.place(cx);
        for v in violations {
            self.tx.send(self.doc.event_data(v, &place));
        }
    }
}

/// Нарушения политик окна `w`, найденные проверкой `dom` (с областью): события — задачами
/// `Networking` окна сразу, в порядке нарушений.
pub(crate) fn queue<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, violations: &[Violation]) {
    if violations.is_empty() {
        return;
    }
    let doc = Doc::of(cx, w);
    let place = doc.place(cx);
    let wrapper = untra_js::to_js(cx, w);
    untra_js::with_context_of(cx, wrapper, |cx| {
        for v in violations {
            let data = doc.event_data(v, &place);
            event_loop::post_task(cx, TaskSource::Networking, move |cx| {
                fire(cx, data);
                Ok(())
            });
        }
    });
}

/// Blink `DispatchViolationEventInternal` в окне текущего контекста: цель — документ окна
/// (нарушения по URL элемента не несут, `csp_directive_list.cc` `ReportViolation`); событие
/// доверенное, всплывает, не отменяется, `composed`.
fn fire(cx: &mut Scope<'_, '_>, data: EventData) {
    let Some(w) = current_window(cx) else { return };
    let doc = w.document(cx);
    let e = Event::new(cx, EventKind::SecurityPolicyViolation, "securitypolicyviolation".into(), &FLAGS, true);
    e.set_csp(cx, data);
    dispatch(cx, Target::Node(doc), e, None);
}

/// Флаги `SecurityPolicyViolationEvent` при любом создании: Blink задаёт их в конструкторе
/// (`Bubbles::kYes`, `Cancelable::kNo`, `ComposedMode::kComposed`), `EventInit` словаря не
/// читается.
const FLAGS: EventInit = EventInit { bubbles: true, cancelable: false, composed: true };

/// `SecurityPolicyViolationEvent` (Blink `security_policy_violation_event.cc`).
impl SecurityPolicyViolationEventMethods<Dom> for Event {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, type_: String) -> Fallible<Gc<'s, Self>> {
        Ok(Event::new(cx, EventKind::SecurityPolicyViolation, type_, &FLAGS, false))
    }
    fn constructor_2<'s>(
        cx: &mut Scope<'s, '_>,
        type_: String,
        init: SecurityPolicyViolationEventInit,
    ) -> Fallible<Gc<'s, Self>> {
        let e = Event::new(cx, EventKind::SecurityPolicyViolation, type_, &FLAGS, false);
        e.set_csp(
            cx,
            EventData {
                document_uri: init.document_uri,
                referrer: init.referrer,
                blocked_uri: init.blocked_uri,
                violated_directive: init.violated_directive,
                effective_directive: init.effective_directive,
                original_policy: init.original_policy,
                report: matches!(init.disposition, SecurityPolicyViolationEventDisposition::Report),
                source_file: init.source_file,
                status_code: init.status_code,
                line_number: init.line_number,
                column_number: init.column_number,
                sample: init.sample,
            },
        );
        Ok(e)
    }
    fn document_uri<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.with_csp(cx, |d| d.document_uri.clone())
    }
    fn referrer<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.with_csp(cx, |d| d.referrer.clone())
    }
    fn blocked_uri<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.with_csp(cx, |d| d.blocked_uri.clone())
    }
    fn violated_directive<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.with_csp(cx, |d| d.violated_directive.clone())
    }
    fn effective_directive<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.with_csp(cx, |d| d.effective_directive.clone())
    }
    fn original_policy<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.with_csp(cx, |d| d.original_policy.clone())
    }
    fn disposition<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> SecurityPolicyViolationEventDisposition {
        if this.with_csp(cx, |d| d.report) {
            SecurityPolicyViolationEventDisposition::Report
        } else {
            SecurityPolicyViolationEventDisposition::Enforce
        }
    }
    fn source_file<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.with_csp(cx, |d| d.source_file.clone())
    }
    fn status_code<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u16 {
        this.with_csp(cx, |d| d.status_code)
    }
    fn line_number<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> i32 {
        this.with_csp(cx, |d| d.line_number)
    }
    fn column_number<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> i32 {
        this.with_csp(cx, |d| d.column_number)
    }
    fn sample<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.with_csp(cx, |d| d.sample.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(origin: &str) -> Doc {
        Doc {
            uri: String::new(),
            origin: origin.into(),
            referrer: String::new(),
            status: 0,
            url: String::new(),
            parse_key: 0,
        }
    }

    /// Место в событии: без запроса, фрагмента и имени; не `http(s)` — схема; неразборный адрес —
    /// пусто со строкой; чужой скрипт у `frame-src` места не даёт, у прочих — даёт.
    #[test]
    fn source_for_report() {
        let d = doc("http://a.test");
        let at = |url: &str, e| d.source(&Place { url: url.into(), line: 3, column: 7 }, e);
        let some = |file: &str| (file.to_string(), 3, 7);
        let none = (String::new(), 0, 0);
        assert_eq!(at("http://u:p@b.test/s.js?q=1#f", Directive::ConnectSrc), some("http://b.test/s.js"));
        assert_eq!(at("data:text/javascript,x", Directive::ConnectSrc), some("data"));
        assert_eq!(at("", Directive::ConnectSrc), some(""));
        assert_eq!(at("http://a.test/s.js?q", Directive::FrameSrc), some("http://a.test/s.js"));
        assert_eq!(at("http://b.test/s.js", Directive::FrameSrc), none);
        assert_eq!(at("http://b.test/s.js", Directive::ObjectSrc), some("http://b.test"));
        assert_eq!(d.source(&Place { url: "http://a.test/".into(), ..Place::default() }, Directive::ImgSrc), none);
        let opaque = doc("null").source(&Place { url: "http://a.test/".into(), line: 3, column: 7 }, Directive::FrameSrc);
        assert_eq!(opaque, none);
    }

    #[test]
    fn strip_for_report() {
        let d = doc("http://a.test");
        assert_eq!(d.strip("not a url", Directive::ImgSrc), "");
        assert_eq!(d.strip("data:image/png;base64,AA", Directive::ImgSrc), "data");
        assert_eq!(d.strip("blob:http://a.test/x", Directive::ImgSrc), "blob");
        assert_eq!(d.strip("http://u:p@b.test/p?q=1#f", Directive::ImgSrc), "http://b.test/p?q=1");
        assert_eq!(d.strip("http://b.test/p?q=1#f", Directive::FrameSrc), "http://b.test");
        assert_eq!(d.strip("http://b.test/p", Directive::ObjectSrc), "http://b.test");
        assert_eq!(d.strip("http://a.test/p#f", Directive::FrameSrc), "http://a.test/p");
        assert_eq!(doc("null").strip("http://a.test/p", Directive::FrameSrc), "http://a.test");
    }
}
