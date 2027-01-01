// Copyright 2012 The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file of Chromium.
//
// Перенесено из Chromium 157.0.8103.78: chrome/renderer/loadtimes_extension_bindings.cc
//   (`GetLoadTimes`, `GetCSI`, `GetCSITransitionType`, `GetNavigationType`),
//   third_party/blink/renderer/core/loader/frame_loader.cc (`DetermineNavigationType`),
//   net/socket/next_proto.cc (`NextProtoToString`), net/http/http_connection_info.cc
//   (`HttpConnectionInfoToString`).

//! Значения `chrome.loadTimes()` и `chrome.csi()` окна (расширение V8 `LoadTimes` Chrome):
//! из записи навигации окна — тех же отметок, что `performance.timing`, и сведений хоста о
//! навигации. Объекты JS строит хост страницы.

use crate::Window;
use crate::navigation_timing::{NavigationType, info, timing_value};
use untra_js::{Scope, event_loop};

/// Результат `chrome.loadTimes()`; поля — в порядке свойств объекта Chrome.
#[derive(Clone, Debug, PartialEq)]
pub struct LoadTimes {
    pub request_time: f64,
    pub start_load_time: f64,
    pub commit_load_time: f64,
    pub finish_document_load_time: f64,
    pub finish_load_time: f64,
    pub first_paint_time: f64,
    pub first_paint_after_load_time: f64,
    pub navigation_type: &'static str,
    pub was_fetched_via_spdy: bool,
    pub was_npn_negotiated: bool,
    pub npn_negotiated_protocol: String,
    pub was_alternate_protocol_available: bool,
    pub connection_info: String,
}

/// Результат `chrome.csi()`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Csi {
    pub start_e: f64,
    pub onload_t: f64,
    pub page_t: f64,
    pub tran: i32,
}

/// Blink `WebNavigationType` документа при фиксации (`DetermineNavigationType` без события:
/// `LinkClicked` при фиксации не возникает).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum WebNavigationType {
    FormSubmitted,
    BackForward,
    Reload,
    FormResubmitted,
    Other,
}

fn web_navigation_type(w: &Window) -> WebNavigationType {
    let (kind, form) = info(w, |i| (i.kind, i.form_submission), (NavigationType::Navigate, false));
    match (form, kind) {
        (true, NavigationType::Navigate) => WebNavigationType::FormSubmitted,
        (true, _) => WebNavigationType::FormResubmitted,
        (false, NavigationType::Reload) => WebNavigationType::Reload,
        (false, NavigationType::BackForward) => WebNavigationType::BackForward,
        (false, NavigationType::Navigate) => WebNavigationType::Other,
    }
}

/// `GetNavigationType`.
fn navigation_type_name(t: WebNavigationType) -> &'static str {
    match t {
        WebNavigationType::FormSubmitted => "FormSubmitted",
        WebNavigationType::BackForward => "BackForward",
        WebNavigationType::Reload => "Reload",
        WebNavigationType::FormResubmitted => "FormResubmitted",
        WebNavigationType::Other => "Other",
    }
}

/// `GetCSITransitionType`.
fn csi_transition_type(t: WebNavigationType) -> i32 {
    match t {
        WebNavigationType::FormSubmitted | WebNavigationType::FormResubmitted => 0,
        WebNavigationType::BackForward => 6,
        WebNavigationType::Reload => 16,
        WebNavigationType::Other => 15,
    }
}

/// Сведения о соединении ответа документа: `was_fetched_via_spdy`, `was_alpn_negotiated`,
/// `alpn_negotiated_protocol`, `connection_info` заголовков ответа Chrome. Ответа из сети нет
/// (`data:`, `about:`) — пустой протокол ALPN; ответ без известного протокола — `unknown`.
/// По HTTPS протокол HTTP/1.x считается согласованным через ALPN (`http/1.1`): Chrome
/// предлагает его в ClientHello, а итог согласования хост не передаёт.
fn connection(w: &Window) -> (bool, bool, String, String) {
    let (proto, secure) = info(w, |i| (i.next_hop_protocol.clone(), i.secure_transport), (String::new(), false));
    match proto.as_str() {
        "h2" | "h3" => (true, true, proto.clone(), proto),
        p if p.starts_with("http/1.") => {
            let alpn = if secure { "http/1.1" } else { "unknown" };
            (false, secure, alpn.into(), proto)
        }
        _ => {
            let url = w.nav_timing().url();
            let network = url.starts_with("http:") || url.starts_with("https:");
            (false, false, if network { "unknown" } else { "" }.into(), "unknown".into())
        }
    }
}

/// Отметка `performance.timing` окна в секундах (`WebPerformanceMetricsForReporting`).
fn seconds(cx: &mut Scope<'_, '_>, w: &Window, name: &str) -> f64 {
    timing_value(cx, w, name).unwrap_or(0) as f64 / 1000.0
}

/// `chrome.loadTimes()` окна `w`. Отрисовки нет: `firstPaintTime` — 0, как у документа без
/// первой отрисовки.
pub fn chrome_load_times(cx: &mut Scope<'_, '_>, w: &Window) -> LoadTimes {
    let request_time = seconds(cx, w, "navigationStart");
    let (spdy, npn, alpn, conn) = connection(w);
    LoadTimes {
        request_time,
        start_load_time: request_time,
        commit_load_time: seconds(cx, w, "responseStart"),
        finish_document_load_time: seconds(cx, w, "domContentLoadedEventEnd"),
        finish_load_time: seconds(cx, w, "loadEventEnd"),
        first_paint_time: 0.0,
        first_paint_after_load_time: 0.0,
        navigation_type: navigation_type_name(web_navigation_type(w)),
        was_fetched_via_spdy: spdy,
        was_npn_negotiated: npn,
        npn_negotiated_protocol: alpn,
        was_alternate_protocol_available: false,
        connection_info: conn,
    }
}

/// `chrome.csi()` окна `w`: `pageT` — от начала навигации до текущего момента по часам окна
/// (`base::Time::Now`, мкс).
pub fn chrome_csi(cx: &mut Scope<'_, '_>, w: &Window) -> Csi {
    let start = timing_value(cx, w, "navigationStart").unwrap_or(0);
    let dcl = timing_value(cx, w, "domContentLoadedEventEnd").unwrap_or(0);
    let since = event_loop::now(cx).saturating_sub(w.time_origin(cx));
    let now_us = ((w.wall_origin(cx) + since.as_secs_f64() * 1000.0) * 1000.0).floor();
    Csi {
        start_e: start as f64,
        onload_t: dcl as f64,
        page_t: (now_us - start as f64 * 1000.0) / 1000.0,
        tran: csi_transition_type(web_navigation_type(w)),
    }
}
