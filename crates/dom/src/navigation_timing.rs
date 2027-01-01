// Copyright 2010 Google Inc., 2016 The Chromium Authors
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
// Перенесено из Chromium 157.0.8103.78, third_party/blink/renderer/core/timing/
//   performance_navigation_timing.cc, performance_resource_timing.cc (цепочки подстановки
//   отметок, kHeaderSize), performance_timing.cc, performance_navigation.cc,
//   window_performance.cc (toJSON).

//! Navigation Timing L1/L2 (Blink `core/timing/`): отметки навигации окна ([`Record`]), запись
//! `PerformanceNavigationTiming` (поля `PerformanceResourceTiming` — по цепочкам подстановки
//! Blink), `performance.timing` и `performance.navigation`. Сетевые сведения — от хоста
//! ([`NavigationInfo`], [`set_navigation_info`]); без них фазы выборки — начало навигации,
//! ответ — пустой. Времена — тем же огрублением, что `performance.now()` (HR Time, 100 мкс).
//! Те же поля у записи `resource` ([`Resource`], [`add_resource_timing`]): её сведения — о своей
//! загрузке, времена — от её начала.

use crate::performance::{PerformanceEntry, coarsen};
use crate::{Dom, Window};
use std::cell::{Cell, RefCell};
use std::time::Duration;
use untra_bindings::{
    DocumentReadyState, NavigationTimingType, PerformanceNavigationMethods, PerformanceNavigationTimingMethods,
    PerformanceResourceTimingMethods, PerformanceServerTimingMethods, PerformanceTimingConfidenceMethods,
    PerformanceTimingMethods, RenderBlockingStatusType,
};
use untra_js::{AnyGc, Gc, JsObject, JsValue, Member, Scope, Trace, Wrappable, WrapperSlot, event_loop};

/// Имена атрибутов `PerformanceTiming` в порядке `performance_timing.idl` (генератор bindings).
pub(crate) const TIMING_NAMES: &[&str] = untra_bindings::PERFORMANCE_TIMING_ATTRIBUTES;

/// Blink `PerformanceResourceTiming::kHeaderSize`: оценка заголовков в `transferSize`.
const HEADER_SIZE: u64 = 300;

/// Вид навигации (Blink `WebNavigationType` → `NavigationTimingType`).
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum NavigationType {
    #[default]
    Navigate,
    Reload,
    BackForward,
}

/// Откуда тело ответа (Blink `mojom::CacheState`).
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum CacheState {
    /// Из сети.
    #[default]
    None,
    /// Кэш, подтверждённый сервером (304).
    Validated,
    /// Кэш без сети.
    Local,
}

/// Сведения хоста о навигации документа (Blink `ResourceTimingInfo` + `DocumentLoadTiming`).
/// Времена — от начала навигации; `elapsed` — от начала навигации до создания окна: на него
/// начало отсчёта окна (`timeOrigin`) сдвигается назад, если `performance` ещё не создан.
#[derive(Clone, Default, Debug)]
pub struct NavigationInfo {
    pub kind: NavigationType,
    /// Навигация несёт тело формы (Blink `DetermineNavigationType`: `is_form_submission`).
    pub form_submission: bool,
    pub redirect_count: u16,
    pub redirect_start: Option<Duration>,
    pub redirect_end: Option<Duration>,
    pub fetch_start: Duration,
    pub domain_lookup_start: Option<Duration>,
    pub domain_lookup_end: Option<Duration>,
    pub connect_start: Option<Duration>,
    pub connect_end: Option<Duration>,
    /// Начало рукопожатия TLS.
    pub ssl_start: Option<Duration>,
    pub connection_reused: bool,
    /// Ответ пришёл по защищённому транспорту (Blink `is_secure_transport`).
    pub secure_transport: bool,
    pub request_start: Option<Duration>,
    /// Начало заголовков ответа (не информационного).
    pub response_start: Option<Duration>,
    pub response_end: Option<Duration>,
    /// ALPN (`h2`, `http/1.1`, `h3`); неизвестен — пусто.
    pub next_hop_protocol: String,
    pub response_status: u16,
    pub content_encoding: String,
    pub encoded_body_size: u64,
    pub decoded_body_size: u64,
    pub cache: CacheState,
    pub elapsed: Duration,
}

/// Отметки документа окна (Blink `DocumentTiming`, `DocumentLoadTiming`) по часам цикла событий.
#[derive(Clone, Copy)]
enum Mark {
    DomInteractive,
    DclStart,
    DclEnd,
    DomComplete,
    LoadStart,
    LoadEnd,
}

/// Состояние навигации окна: URL фиксации, создание документа (`domLoading`), отметки
/// документа и сведения хоста. Хранится в данных загрузки окна вне кучи cppgc: окно пустой
/// страницы не растёт.
#[derive(Default)]
pub(crate) struct Record {
    url: RefCell<Box<str>>,
    created: Cell<Duration>,
    marks: [Cell<Option<Duration>>; 6],
    info: RefCell<Option<Box<NavigationInfo>>>,
}

impl Record {
    /// Навигация документа окна: при создании окна и при новом документе в переиспользованном
    /// окне кадра.
    pub(crate) fn reset(&self, url: &str, created: Duration) {
        *self.url.borrow_mut() = url.into();
        self.created.set(created);
        for m in &self.marks {
            m.set(None);
        }
        *self.info.borrow_mut() = None;
    }

    pub(crate) fn url(&self) -> String {
        self.url.borrow().to_string()
    }

    /// Дошло ли до рассылки `DOMContentLoaded` и кончилась ли рассылка `load`.
    pub(crate) fn milestones(&self) -> (bool, bool) {
        let set = |m: Mark| self.marks[m as usize].get().is_some();
        (set(Mark::DclStart), set(Mark::LoadEnd))
    }

    /// Отметка ставится один раз (Blink `if (!document_timing_.DomInteractive())`).
    fn mark(&self, cx: &mut Scope<'_, '_>, m: Mark) {
        let c = &self.marks[m as usize];
        if c.get().is_none() {
            c.set(Some(event_loop::now(cx)));
        }
    }
}

/// Blink `Document::SetReadyState`: `domInteractive`/`domComplete` — до `readystatechange`.
pub(crate) fn on_ready_state(cx: &mut Scope<'_, '_>, w: &Window, ready: DocumentReadyState) {
    match ready {
        DocumentReadyState::Interactive => w.nav_timing().mark(cx, Mark::DomInteractive),
        DocumentReadyState::Complete => w.nav_timing().mark(cx, Mark::DomComplete),
        DocumentReadyState::Loading => {}
    }
}

/// Blink `Document::FinishedParsing`: вокруг рассылки `DOMContentLoaded`.
pub(crate) fn on_content_loaded(cx: &mut Scope<'_, '_>, w: &Window, end: bool) {
    w.nav_timing().mark(cx, if end { Mark::DclEnd } else { Mark::DclStart });
}

/// Blink `LocalDOMWindow::DispatchLoadEvent`: вокруг рассылки `load` окна; после неё запись
/// навигации — наблюдателям (нет `performance` — нет и их).
pub(crate) fn on_load_event(cx: &mut Scope<'_, '_>, w: &Window, end: bool) {
    w.nav_timing().mark(cx, if end { Mark::LoadEnd } else { Mark::LoadStart });
    if end && let Some(p) = w.performance.get(cx) {
        crate::performance::Performance::notify_navigation(p, cx);
    }
}

/// Сведения хоста о навигации документа окна `window` (до первого скрипта): сетевые фазы,
/// ответ, вид навигации. Если `performance` окна ещё не создан, начало отсчёта окна
/// сдвигается назад на `info.elapsed` — к началу навигации, как у Chrome.
pub fn set_navigation_info<'s>(cx: &mut Scope<'s, '_>, window: Gc<'s, Window>, info: NavigationInfo) {
    Window::shift_origin_back(window, cx, info.elapsed);
    *window.nav_timing().info.borrow_mut() = Some(Box::new(info));
}

/// Загрузка ресурса для записи `resource` (Blink `mojom::ResourceTimingInfo`).
pub struct ResourceInfo {
    /// URL запроса до перенаправлений (имя записи).
    pub name: String,
    /// `initiatorType` (Blink `fetch_initiator_type_names`).
    pub initiator: &'static str,
    /// Начало загрузки по часам цикла событий.
    pub start: Duration,
    /// Загрузка блокировала отрисовку (Blink `RenderBlockingBehavior::kBlocking`).
    pub render_blocking: bool,
    /// Проверка `Timing-Allow-Origin` пройдена (Blink `allow_timing_details`).
    pub allow_timing: bool,
    /// Заголовок `Content-Type` ответа — только у своего или разрешённого CORS ответа; `contentType`
    /// записи — его приведённый тип.
    pub content_type: String,
    /// Фазы (времена от `start`), протокол, размеры, статус; `kind` и `elapsed` не используются.
    pub net: NavigationInfo,
}

/// Сведения записи `resource` ([`PerformanceEntry::resource`]).
pub(crate) struct Resource {
    info: ResourceInfo,
    /// Начало загрузки от `timeOrigin`.
    start: Duration,
}

impl Resource {
    fn values(&self) -> Values {
        let at = |t: Duration| coarsen(self.start + t);
        let i = &self.info.net;
        if self.info.allow_timing {
            return phases(i, at);
        }
        // Blink: без `allow_timing_details` фазы — 0, `fetchStart` — `startTime`, `responseEnd` виден.
        Values {
            fetch_start: at(Duration::ZERO),
            response_end: i.response_end.map_or(0.0, at),
            ..Values::default()
        }
    }

    pub(crate) fn name(&self) -> &str {
        &self.info.name
    }

    pub(crate) fn start(&self) -> f64 {
        coarsen(self.start)
    }

    /// `duration`: `responseEnd - startTime` (Blink `PerformanceEntry::duration`).
    pub(crate) fn duration(&self) -> f64 {
        self.values().response_end - coarsen(self.start)
    }
}

/// Запись `resource` о завершённой загрузке — в буфер `performance` окна `window` (`None` —
/// глобального объекта текущего контекста: воркер) и наблюдателям (Blink
/// `Performance::AddResourceTiming`). Зовётся до событий завершения загрузки: запись видна в них.
pub fn add_resource_timing<'s>(cx: &mut Scope<'s, '_>, window: Option<Gc<'s, Window>>, info: ResourceInfo) {
    use untra_bindings::WindowMethods as _;
    let p = match window {
        Some(w) => Some(Window::performance(w, cx)),
        None => crate::performance_observer::current_performance(cx),
    };
    let Some(p) = p else { return };
    let info = ResourceInfo { content_type: crate::mime::minimized(&info.content_type), ..info };
    let start = info.start.saturating_sub(p.origin());
    crate::performance::Performance::add_resource(p, cx, Resource { info, start });
}

/// Отметки навигации окна в мс от начала навигации (`None` — не было).
#[derive(Default)]
struct Values {
    redirect_start: Option<f64>,
    redirect_end: Option<f64>,
    fetch_start: f64,
    domain_lookup_start: f64,
    domain_lookup_end: f64,
    connect_start: f64,
    connect_end: f64,
    /// Начало TLS: `PerformanceTiming` — только замеренное, запись — с подстановкой.
    ssl_start: Option<f64>,
    secure_connection_start: f64,
    request_start: f64,
    response_start: f64,
    final_response_headers_start: f64,
    response_end: f64,
    dom_loading: f64,
    marks: [Option<f64>; 6],
}

fn values(cx: &mut Scope<'_, '_>, w: &Window) -> Values {
    let origin = w.time_origin(cx);
    let r = w.nav_timing();
    let at = |t: Duration| coarsen(t.saturating_sub(origin));
    let marks = std::array::from_fn(|i| r.marks[i].get().map(at));
    let dom_loading = at(r.created.get());
    let info = r.info.borrow();
    let Some(i) = info.as_deref() else {
        // Нет сведений: все фазы выборки — начало навигации (Blink: цепочки без `timing`).
        return Values { dom_loading, marks, ..Values::default() };
    };
    Values { dom_loading, marks, ..phases(i, coarsen) }
}

/// Фазы выборки `i` (Blink `PerformanceResourceTiming`: каждая фаза без замера — предыдущая);
/// `at` — время от начала загрузки в мс записи.
fn phases(i: &NavigationInfo, at: impl Fn(Duration) -> f64) -> Values {
    let ms = |d: Option<Duration>| d.map(&at);
    let fetch_start = at(i.fetch_start);
    let domain_lookup_start = ms(i.domain_lookup_start).unwrap_or(fetch_start);
    let domain_lookup_end = ms(i.domain_lookup_end).unwrap_or(domain_lookup_start);
    let connect_start = match i.connect_start {
        Some(_) if !i.connection_reused => ms(i.domain_lookup_end).or(ms(i.connect_start)).unwrap_or(domain_lookup_end),
        _ => domain_lookup_end,
    };
    let connect_end = match i.connect_end {
        Some(t) if !i.connection_reused => at(t),
        _ => connect_start,
    };
    let secure_connection_start = match (i.secure_transport, i.connection_reused) {
        (false, _) => 0.0,
        (true, true) => fetch_start,
        (true, false) => ms(i.ssl_start).unwrap_or(fetch_start),
    };
    let request_start = ms(i.request_start).unwrap_or(connect_end);
    let response_start = ms(i.response_start).unwrap_or(request_start);
    Values {
        redirect_start: ms(i.redirect_start),
        redirect_end: ms(i.redirect_end),
        fetch_start,
        domain_lookup_start,
        domain_lookup_end,
        connect_start,
        connect_end,
        ssl_start: ms(i.ssl_start).filter(|_| i.secure_transport),
        secure_connection_start,
        request_start,
        response_start,
        final_response_headers_start: ms(i.response_start).unwrap_or(0.0),
        response_end: ms(i.response_end).unwrap_or(response_start),
        ..Values::default()
    }
}

pub(crate) fn info<T>(w: &Window, f: impl FnOnce(&NavigationInfo) -> T, default: T) -> T {
    w.nav_timing().info.borrow().as_deref().map_or(default, f)
}

/// Окно записи навигации (`PerformanceEntry::window`); у прочих записей его нет.
fn entry_window<'s>(cx: &mut Scope<'s, '_>, e: Gc<'s, PerformanceEntry>) -> Option<Gc<'s, Window>> {
    e.window.get(cx)
}

/// Отметки записи навигации или ресурса; без окна — нули.
fn entry_values<'s>(cx: &mut Scope<'s, '_>, e: Gc<'s, PerformanceEntry>) -> Values {
    match (e.resource(), entry_window(cx, e)) {
        (Some(r), _) => r.values(),
        (None, Some(w)) => values(cx, &w),
        (None, None) => Values::default(),
    }
}

fn nav_value<'s>(cx: &mut Scope<'s, '_>, e: Gc<'s, PerformanceEntry>, f: impl FnOnce(&Values) -> f64) -> f64 {
    f(&entry_values(cx, e))
}

/// Сведения об ответе записи навигации или ресурса.
fn entry_info<'s, T>(cx: &mut Scope<'s, '_>, e: Gc<'s, PerformanceEntry>, f: impl FnOnce(&NavigationInfo) -> T, default: T) -> T {
    match (e.resource(), entry_window(cx, e)) {
        (Some(r), _) => f(&r.info.net),
        (None, Some(w)) => info(&w, f, default),
        (None, None) => default,
    }
}

/// То, что видно только после проверки `Timing-Allow-Origin` (у навигации — всегда).
fn allowed_info<'s, T>(cx: &mut Scope<'s, '_>, e: Gc<'s, PerformanceEntry>, f: impl FnOnce(&NavigationInfo) -> T, default: T) -> T {
    if e.resource().is_some_and(|r| !r.info.allow_timing) {
        return default;
    }
    entry_info(cx, e, f, default)
}

fn entry_content_type<'s>(cx: &mut Scope<'s, '_>, e: Gc<'s, PerformanceEntry>) -> String {
    match (e.resource(), entry_window(cx, e)) {
        (Some(r), _) => r.info.content_type.clone(),
        (None, Some(w)) => content_type(cx, &w),
        (None, None) => String::new(),
    }
}

fn initiator(e: &PerformanceEntry) -> &'static str {
    e.resource().map_or("navigation", |r| r.info.initiator)
}

fn blocking_status(e: &PerformanceEntry) -> RenderBlockingStatusType {
    match e.resource() {
        Some(r) if r.info.render_blocking => RenderBlockingStatusType::Blocking,
        _ => RenderBlockingStatusType::NonBlocking,
    }
}

/// `duration` записи навигации — `loadEventEnd` (Blink `PerformanceNavigationTiming::duration`).
pub(crate) fn navigation_duration<'s>(cx: &mut Scope<'s, '_>, e: Gc<'s, PerformanceEntry>) -> f64 {
    nav_value(cx, e, |v| v.marks[Mark::LoadEnd as usize].unwrap_or(0.0))
}

fn nav_type(w: &Window) -> NavigationType {
    info(w, |i| i.kind, NavigationType::Navigate)
}

fn redirect_count(w: &Window) -> u16 {
    info(w, |i| i.redirect_count, 0)
}

fn content_type(cx: &mut Scope<'_, '_>, w: &Window) -> String {
    let doc = w.document(cx);
    <crate::Node as untra_bindings::DocumentMethods<Dom>>::content_type(doc, cx)
}

/// Blink `PerformanceResourceTiming::GetTransferSize`.
fn transfer_size(i: &NavigationInfo) -> u64 {
    match i.cache {
        CacheState::Local => 0,
        CacheState::Validated => HEADER_SIZE,
        CacheState::None => i.encoded_body_size + HEADER_SIZE,
    }
}

/// Значения `PerformanceTiming` по имени: мс от эпохи Unix, вниз до целого (Blink
/// `ToIntegerMilliseconds` псевдо-настенного времени); отметки не было — 0.
pub(crate) fn timing_value(cx: &mut Scope<'_, '_>, w: &Window, name: &str) -> Option<u64> {
    let v = values(cx, w);
    let wall = w.wall_origin(cx);
    let abs = |t: Option<f64>| t.map_or(0, |t| (wall + t).floor() as u64);
    let m = |k: Mark| abs(v.marks[k as usize]);
    Some(match name {
        "navigationStart" => abs(Some(0.0)),
        // Предыдущего документа того же происхождения нет (Blink `CanRequestFromPreviousDocument`).
        "unloadEventStart" | "unloadEventEnd" => 0,
        "redirectStart" => abs(v.redirect_start),
        "redirectEnd" => abs(v.redirect_end),
        "fetchStart" => abs(Some(v.fetch_start)),
        "domainLookupStart" => abs(Some(v.domain_lookup_start)),
        "domainLookupEnd" => abs(Some(v.domain_lookup_end)),
        "connectStart" => abs(Some(v.connect_start)),
        "connectEnd" => abs(Some(v.connect_end)),
        "secureConnectionStart" => abs(v.ssl_start),
        "requestStart" => abs(Some(v.request_start)),
        "responseStart" => abs(Some(v.response_start)),
        "responseEnd" => abs(Some(v.response_end)),
        "domLoading" => abs(Some(v.dom_loading)),
        "domInteractive" => m(Mark::DomInteractive),
        "domContentLoadedEventStart" => m(Mark::DclStart),
        "domContentLoadedEventEnd" => m(Mark::DclEnd),
        "domComplete" => m(Mark::DomComplete),
        "loadEventStart" => m(Mark::LoadStart),
        "loadEventEnd" => m(Mark::LoadEnd),
        _ => return None,
    })
}

/// Порядок ключей `performance.timing.toJSON()` у Chrome 157: обход `HashMap` имён Blink
/// (`PerformanceTiming::GetAttributeMapping`), снят с Chrome 157 (`JSON.stringify`).
const TIMING_JSON_ORDER: [&str; 21] = [
    "connectStart",
    "secureConnectionStart",
    "unloadEventEnd",
    "domainLookupStart",
    "domainLookupEnd",
    "responseStart",
    "connectEnd",
    "responseEnd",
    "requestStart",
    "domLoading",
    "redirectStart",
    "loadEventEnd",
    "domComplete",
    "navigationStart",
    "loadEventStart",
    "domContentLoadedEventEnd",
    "unloadEventStart",
    "redirectEnd",
    "domInteractive",
    "fetchStart",
    "domContentLoadedEventStart",
];

/// `performance.timing` (Navigation Timing L1): один на `performance` окна.
#[derive(Trace)]
pub struct PerformanceTiming {
    wrapper: WrapperSlot,
    window: Member<Window>,
}

impl Wrappable for PerformanceTiming {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "PerformanceTiming"
    }
}

impl PerformanceTiming {
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Gc<'s, Self> {
        let t = Gc::new(cx, PerformanceTiming { wrapper: WrapperSlot::new(), window: Member::empty() });
        t.window.set(cx, Some(w));
        t
    }

    fn get(this: Gc<'_, Self>, cx: &mut Scope<'_, '_>, name: &str) -> u64 {
        match this.window.get(cx) {
            Some(w) => timing_value(cx, &w, name).unwrap_or(0),
            None => 0,
        }
    }
}

macro_rules! timing_getters {
    ($($f:ident => $n:literal),* $(,)?) => {
        impl PerformanceTimingMethods<Dom> for PerformanceTiming {
            $(fn $f<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u64 {
                Self::get(this, cx, $n)
            })*
            fn to_json<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsObject<'s> {
                let o = JsObject::object(cx);
                for k in TIMING_JSON_ORDER {
                    let n = Self::get(this, cx, k) as f64;
                    let v = JsValue::number(cx, n);
                    let _ = o.create_data_property(cx, k, v);
                }
                o
            }
        }
    };
}

timing_getters! {
    navigation_start => "navigationStart",
    unload_event_start => "unloadEventStart",
    unload_event_end => "unloadEventEnd",
    redirect_start => "redirectStart",
    redirect_end => "redirectEnd",
    fetch_start => "fetchStart",
    domain_lookup_start => "domainLookupStart",
    domain_lookup_end => "domainLookupEnd",
    connect_start => "connectStart",
    connect_end => "connectEnd",
    secure_connection_start => "secureConnectionStart",
    request_start => "requestStart",
    response_start => "responseStart",
    response_end => "responseEnd",
    dom_loading => "domLoading",
    dom_interactive => "domInteractive",
    dom_content_loaded_event_start => "domContentLoadedEventStart",
    dom_content_loaded_event_end => "domContentLoadedEventEnd",
    dom_complete => "domComplete",
    load_event_start => "loadEventStart",
    load_event_end => "loadEventEnd",
}

/// `performance.navigation` (Navigation Timing L1).
#[derive(Trace)]
pub struct PerformanceNavigation {
    wrapper: WrapperSlot,
    window: Member<Window>,
}

impl Wrappable for PerformanceNavigation {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "PerformanceNavigation"
    }
}

impl PerformanceNavigation {
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Gc<'s, Self> {
        let n = Gc::new(cx, PerformanceNavigation { wrapper: WrapperSlot::new(), window: Member::empty() });
        n.window.set(cx, Some(w));
        n
    }
}

impl PerformanceNavigationMethods<Dom> for PerformanceNavigation {
    /// Blink `PerformanceNavigation::type`: `TYPE_NAVIGATE`, `TYPE_RELOAD`, `TYPE_BACK_FORWARD`.
    fn type_<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u16 {
        match this.window.get(cx).map(|w| nav_type(&w)) {
            Some(NavigationType::Reload) => 1,
            Some(NavigationType::BackForward) => 2,
            _ => 0,
        }
    }
    fn redirect_count<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u16 {
        this.window.get(cx).map_or(0, |w| redirect_count(&w))
    }
    fn to_json<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsObject<'s> {
        let o = JsObject::object(cx);
        let t = Self::type_(this, cx);
        let t = JsValue::number(cx, f64::from(t));
        let _ = o.create_data_property(cx, "type", t);
        let r = Self::redirect_count(this, cx);
        let r = JsValue::number(cx, f64::from(r));
        let _ = o.create_data_property(cx, "redirectCount", r);
        o
    }
}

/// `PerformanceServerTiming`: заголовка `Server-Timing` навигации у нас нет — список пуст.
#[derive(Trace)]
pub struct ServerTiming {
    wrapper: WrapperSlot,
}

impl Wrappable for ServerTiming {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "PerformanceServerTiming"
    }
}

impl PerformanceServerTimingMethods<Dom> for ServerTiming {}

/// `PerformanceTimingConfidence`: у Chrome — случайный ответ браузера (`base::RandDouble`,
/// `randomized_confidence_utils.cc`); случайного в отпечатке нет — `confidence` всегда `null`.
#[derive(Trace)]
pub struct TimingConfidence {
    wrapper: WrapperSlot,
}

impl Wrappable for TimingConfidence {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "PerformanceTimingConfidence"
    }
}

impl PerformanceTimingConfidenceMethods<Dom> for TimingConfidence {}

/// Поля `PerformanceResourceTiming` в порядке Blink `BuildJSONValue` (числа и строки).
fn resource_json<'s>(cx: &mut Scope<'s, '_>, e: Gc<'s, PerformanceEntry>, o: JsObject<'s>) {
    let blocking = match blocking_status(&e) {
        RenderBlockingStatusType::Blocking => "blocking",
        RenderBlockingStatusType::NonBlocking => "non-blocking",
    };
    let strings: [(&str, String); 6] = [
        ("initiatorType", initiator(&e).into()),
        ("deliveryType", allowed_info(cx, e, delivery_type, "").into()),
        ("nextHopProtocol", allowed_info(cx, e, |i| i.next_hop_protocol.clone(), String::new())),
        ("renderBlockingStatus", blocking.into()),
        ("contentType", entry_content_type(cx, e)),
        ("contentEncoding", entry_info(cx, e, |i| i.content_encoding.clone(), String::new())),
    ];
    for (k, v) in strings {
        let v = JsValue::string(cx, &v);
        let _ = o.create_data_property(cx, k, v);
    }
    // `ServiceWorkerStaticRouterTimingInfo` включён в Chrome 157: поля воркера — пустые.
    let worker: [(&str, Option<&str>); 5] = [
        ("workerStart", None),
        ("workerRouterEvaluationStart", None),
        ("workerCacheLookupStart", None),
        ("workerMatchedSourceType", Some("")),
        ("workerFinalSourceType", Some("")),
    ];
    for (k, s) in worker {
        let v = match s {
            Some(s) => JsValue::string(cx, s),
            None => JsValue::number(cx, 0.0),
        };
        let _ = o.create_data_property(cx, k, v);
    }
    let v = entry_values(cx, e);
    let n = |f: fn(&Values) -> f64| f(&v);
    let sizes = allowed_info(cx, e, |i| (transfer_size(i), i.encoded_body_size, i.decoded_body_size), (0, 0, 0));
    let status = entry_info(cx, e, |i| i.response_status, 0);
    let nums: [(&str, f64); 17] = [
        ("redirectStart", n(|v| v.redirect_start.unwrap_or(0.0))),
        ("redirectEnd", n(|v| v.redirect_end.unwrap_or(0.0))),
        ("fetchStart", n(|v| v.fetch_start)),
        ("domainLookupStart", n(|v| v.domain_lookup_start)),
        ("domainLookupEnd", n(|v| v.domain_lookup_end)),
        ("connectStart", n(|v| v.connect_start)),
        ("secureConnectionStart", n(|v| v.secure_connection_start)),
        ("connectEnd", n(|v| v.connect_end)),
        ("requestStart", n(|v| v.request_start)),
        ("responseStart", n(|v| v.response_start)),
        ("firstInterimResponseStart", 0.0),
        ("finalResponseHeadersStart", n(|v| v.final_response_headers_start)),
        ("responseEnd", n(|v| v.response_end)),
        ("transferSize", sizes.0 as f64),
        ("encodedBodySize", sizes.1 as f64),
        ("decodedBodySize", sizes.2 as f64),
        ("responseStatus", f64::from(status)),
    ];
    for (k, x) in nums {
        let x = JsValue::number(cx, x);
        let _ = o.create_data_property(cx, k, x);
    }
    let st = JsObject::array(cx, &[]);
    let _ = o.create_data_property(cx, "serverTiming", st.into());
}

/// Blink `GetDeliveryType`: из сети — `""`, из кэша — `cache`.
fn delivery_type(i: &NavigationInfo) -> &'static str {
    match i.cache {
        CacheState::Local | CacheState::Validated => "cache",
        CacheState::None => "",
    }
}

/// `toJSON` записи `resource` (Blink `PerformanceResourceTiming::BuildJSONValue`).
pub(crate) fn resource_entry_json<'s>(cx: &mut Scope<'s, '_>, e: Gc<'s, PerformanceEntry>) -> JsObject<'s> {
    let o = crate::performance::entry_json(cx, e);
    resource_json(cx, e, o);
    o
}

/// `toJSON` записи навигации: поля `PerformanceEntry`, `PerformanceResourceTiming`, затем свои
/// (Blink `PerformanceNavigationTiming::BuildJSONValue`; `notRestoredReasons` и `confidence` —
/// `null`).
pub(crate) fn navigation_json<'s>(cx: &mut Scope<'s, '_>, e: Gc<'s, PerformanceEntry>) -> JsObject<'s> {
    let o = crate::performance::entry_json(cx, e);
    resource_json(cx, e, o);
    let w = entry_window(cx, e);
    let v = w.map(|w| values(cx, &w));
    let m = |k: Mark| v.as_ref().and_then(|v| v.marks[k as usize]).unwrap_or(0.0);
    let nums = [
        ("unloadEventStart", 0.0),
        ("unloadEventEnd", 0.0),
        ("domInteractive", m(Mark::DomInteractive)),
        ("domContentLoadedEventStart", m(Mark::DclStart)),
        ("domContentLoadedEventEnd", m(Mark::DclEnd)),
        ("domComplete", m(Mark::DomComplete)),
        ("loadEventStart", m(Mark::LoadStart)),
        ("loadEventEnd", m(Mark::LoadEnd)),
    ];
    for (k, x) in nums {
        let x = JsValue::number(cx, x);
        let _ = o.create_data_property(cx, k, x);
    }
    let t = JsValue::string(cx, type_name(w.map_or(NavigationType::Navigate, |w| nav_type(&w))));
    let _ = o.create_data_property(cx, "type", t);
    let r = JsValue::number(cx, f64::from(w.map_or(0, |w| redirect_count(&w))));
    let _ = o.create_data_property(cx, "redirectCount", r);
    for k in ["activationStart", "criticalCHRestart"] {
        let z = JsValue::number(cx, 0.0);
        let _ = o.create_data_property(cx, k, z);
    }
    for k in ["notRestoredReasons", "confidence"] {
        let z = JsValue::null(cx);
        let _ = o.create_data_property(cx, k, z);
    }
    o
}

fn type_name(t: NavigationType) -> &'static str {
    match t {
        NavigationType::Navigate => "navigate",
        NavigationType::Reload => "reload",
        NavigationType::BackForward => "back_forward",
    }
}

/// `NotRestoredReasons`: bfcache у нас нет — `notRestoredReasons` всегда `null`.
#[derive(Trace)]
pub struct NotRestoredReasons {
    wrapper: WrapperSlot,
}

impl Wrappable for NotRestoredReasons {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "NotRestoredReasons"
    }
}

impl untra_bindings::NotRestoredReasonsMethods<Dom> for NotRestoredReasons {}

macro_rules! resource_times {
    ($($f:ident => |$v:ident| $e:expr),* $(,)?) => {
        $(fn $f<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
            nav_value(cx, this, |$v| $e)
        })*
    };
}

impl PerformanceResourceTimingMethods<Dom> for PerformanceEntry {
    fn initiator_type<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        initiator(&this).into()
    }
    fn next_hop_protocol<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        allowed_info(cx, this, |i| i.next_hop_protocol.clone(), String::new())
    }
    fn delivery_type<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        allowed_info(cx, this, delivery_type, "").into()
    }
    fn worker_start<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f64 {
        0.0
    }
    fn worker_router_evaluation_start<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f64 {
        0.0
    }
    fn worker_cache_lookup_start<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f64 {
        0.0
    }
    fn worker_matched_source_type<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        String::new()
    }
    fn worker_final_source_type<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        String::new()
    }
    resource_times! {
        redirect_start => |v| v.redirect_start.unwrap_or(0.0),
        redirect_end => |v| v.redirect_end.unwrap_or(0.0),
        fetch_start => |v| v.fetch_start,
        domain_lookup_start => |v| v.domain_lookup_start,
        domain_lookup_end => |v| v.domain_lookup_end,
        connect_start => |v| v.connect_start,
        connect_end => |v| v.connect_end,
        secure_connection_start => |v| v.secure_connection_start,
        request_start => |v| v.request_start,
        response_start => |v| v.response_start,
        response_end => |v| v.response_end,
        final_response_headers_start => |v| v.final_response_headers_start,
    }
    fn first_interim_response_start<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f64 {
        0.0
    }
    fn transfer_size<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u64 {
        allowed_info(cx, this, transfer_size, 0)
    }
    fn encoded_body_size<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u64 {
        allowed_info(cx, this, |i| i.encoded_body_size, 0)
    }
    fn decoded_body_size<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u64 {
        allowed_info(cx, this, |i| i.decoded_body_size, 0)
    }
    fn server_timing<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Vec<AnyGc<'s>> {
        Vec::new()
    }
    fn render_blocking_status<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> RenderBlockingStatusType {
        blocking_status(&this)
    }
    fn response_status<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> i16 {
        entry_info(cx, this, |i| i.response_status, 0) as i16
    }
    fn content_type<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        entry_content_type(cx, this)
    }
    fn content_encoding<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        entry_info(cx, this, |i| i.content_encoding.clone(), String::new())
    }
    fn to_json<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsObject<'s> {
        <PerformanceEntry as untra_bindings::PerformanceEntryMethods<Dom>>::to_json(this, cx)
    }
}

macro_rules! nav_marks {
    ($($f:ident => $m:expr),* $(,)?) => {
        $(fn $f<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> f64 {
            nav_value(cx, this, |v| v.marks[$m as usize].unwrap_or(0.0))
        })*
    };
}

impl PerformanceNavigationTimingMethods<Dom> for PerformanceEntry {
    fn unload_event_start<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f64 {
        0.0
    }
    fn unload_event_end<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f64 {
        0.0
    }
    nav_marks! {
        dom_interactive => Mark::DomInteractive,
        dom_content_loaded_event_start => Mark::DclStart,
        dom_content_loaded_event_end => Mark::DclEnd,
        dom_complete => Mark::DomComplete,
        load_event_start => Mark::LoadStart,
        load_event_end => Mark::LoadEnd,
    }
    fn type_<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> NavigationTimingType {
        match entry_window(cx, this).map_or(NavigationType::Navigate, |w| nav_type(&w)) {
            NavigationType::Navigate => NavigationTimingType::Navigate,
            NavigationType::Reload => NavigationTimingType::Reload,
            NavigationType::BackForward => NavigationTimingType::BackForward,
        }
    }
    fn redirect_count<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u16 {
        entry_window(cx, this).map_or(0, |w| redirect_count(&w))
    }
    fn not_restored_reasons<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Option<Gc<'s, NotRestoredReasons>> {
        None
    }
    fn confidence<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Option<Gc<'s, TimingConfidence>> {
        None
    }
    fn critical_ch_restart<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f64 {
        0.0
    }
    /// Blink `PerformanceNavigationTimingActivationStart`: без пререндера отметки нет — 0.
    fn activation_start<'s>(_this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f64 {
        0.0
    }
    fn to_json<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsObject<'s> {
        navigation_json(cx, this)
    }
}
