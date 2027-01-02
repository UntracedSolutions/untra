// Copyright 2008, 2009, 2010, 2011 Apple Inc., Google Inc. (`third_party/blink/renderer/core/geolocation/
// geolocation.cc`, `geo_notifier.cc`); 2016 The Chromium Authors (`services/device/geolocation/
// geolocation_impl.cc`, `geolocation_context.cc`, `geolocation_provider_impl.cc`; BSD-3-Clause, см. LICENSE
// Chromium). Перенос на Rust — Untra (ADR 010 п. 5).
//! `navigator.geolocation`: запросы страницы ([`Geolocation`], Blink) и соединение с источником координат
//! ([`Browser`], браузерный процесс Chrome `GeolocationImpl`). Источник один на страницу ([`SOURCE`]):
//! переопределение автоматизации (CDP `Emulation.setGeolocationOverride`), иначе координаты профиля
//! ([`from_profile`]). Координат в профиле нет — источник молчит: запрос ждёт и кончается только своим
//! `timeout`.
//!
//! Страница всегда на переднем плане: остановка на скрытой вкладке (`PageVisibilityChanged`) не переносится.
//!
//! Ответы источника и смены права приходят задачами; соединение, закрытое к их приходу, узнаётся по номеру.

use crate::node::current_window;
use crate::permission_overrides::{self, Permission};
use crate::{Dom, Window};
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::time::Duration;
use untra_bindings::{
    GeolocationCoordinatesMethods, GeolocationMethods, GeolocationPositionErrorMethods, GeolocationPositionMethods, PermissionState,
    PositionOptions,
};
use untra_js::event_loop::{self, TaskHandle, TaskSource};
use untra_js::{Gc, GcCell, JsFunction, JsObject, JsValue, Member, MemberVec, Scope, Trace, TracedRef, Wrappable, WrapperSlot};
use untra_profile::Profile;

const GEOLOCATION: Permission = Permission { key: "geolocation", kind: "geolocation" };

const PERMISSION_DENIED: u16 = 1;
const POSITION_UNAVAILABLE: u16 = 2;
const TIMEOUT: u16 = 3;

const DENIED: &str = "User denied Geolocation";
/// Blink `SecurityOrigin::IsPotentiallyTrustworthyErrorMessage`.
const INSECURE: &str = "Only secure origins are allowed (see: https://goo.gl/Y0ZkNV).";
const POLICY: &str = "Geolocation has been disabled in this document by permissions policy.";
/// Начало строки — Blink `PermissionsPolicyViolationReportBody`.
const POLICY_CONSOLE: &str = "Permissions policy violation: Geolocation access has been blocked because of a permissions policy \
     applied to the current document. See https://crbug.com/414348233 for more details.";

// ---------------------------------------------------------------- источник

/// Координаты и время их получения (`device::mojom::Geoposition`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GeolocationFix {
    pub latitude: f64,
    pub longitude: f64,
    pub accuracy: f64,
    pub altitude: Option<f64>,
    pub altitude_accuracy: Option<f64>,
    pub heading: Option<f64>,
    pub speed: Option<f64>,
    /// Миллисекунды эпохи Unix.
    pub timestamp: u64,
}

impl GeolocationFix {
    /// `device::ValidateGeoposition`: негодное CDP отвергает (`Invalid geolocation`), страница не видит.
    pub fn is_valid(&self) -> bool {
        (-90.0..=90.0).contains(&self.latitude)
            && (-180.0..=180.0).contains(&self.longitude)
            && self.accuracy >= 0.0
            && self.timestamp != 0
    }
}

/// Переопределение автоматизации: координаты либо «источник недоступен» (команда без координат).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GeolocationOverride {
    Position(GeolocationFix),
    Unavailable,
}

/// Координаты профиля, полученные в момент `timestamp`; `None` — в профиле их нет.
///
/// Единственная точка чтения профиля: поля `geolocation` в нём пока нет.
fn from_profile(_profile: &Profile, _timestamp: u64) -> Option<GeolocationFix> {
    None
}

/// Источник страницы потока (Chrome `GeolocationContext` и `GeolocationProviderImpl`).
#[derive(Default)]
struct Source {
    over: Option<GeolocationOverride>,
    /// Последние координаты профиля: живут, пока есть подписчик.
    result: Option<GeolocationFix>,
    /// Номера подписанных соединений.
    subscribers: BTreeSet<u64>,
    /// Номер запуска: событие прежнего запуска не доставляется.
    run: u64,
    connections: u64,
}

thread_local! {
    static SOURCE: RefCell<Source> = RefCell::default();
}

fn overridden() -> Option<GeolocationOverride> {
    SOURCE.with_borrow(|s| s.over)
}

/// Ставит (`None` — снимает) переопределение страницы потока. `top` — окно верхнего уровня живой страницы:
/// соединения всех её кадров получают новое значение; `None` — до создания окна, прежнее состояние стирается.
pub fn set_geolocation_override<'s>(cx: &mut Scope<'s, '_>, top: Option<Gc<'s, Window>>, over: Option<GeolocationOverride>) {
    SOURCE.with_borrow_mut(|s| {
        s.over = over;
        if top.is_none() {
            s.result = None;
            s.subscribers.clear();
            s.run += 1;
        }
    });
    let Some(top) = top else { return };
    let docs = crate::rendering::documents(cx, top);
    let mut i = 0;
    while let Some(w) = docs.v.get(cx, i) {
        i += 1;
        let Some(geo) = w.geolocation(cx) else { continue };
        if geo.state.get(cx).browser.is_none() {
            continue;
        }
        match over {
            Some(v) => override_set(cx, geo, v),
            None => start_listening(cx, geo),
        }
    }
}

/// Сейчас по системным часам окна, мс эпохи.
fn now_ms<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> u64 {
    let since = event_loop::now(cx).saturating_sub(w.time_origin(cx));
    (w.wall_origin(cx) + since.as_secs_f64() * 1000.0) as u64
}

/// Источник профиля запущен: одно событие с координатами на запуск, задачей окна верхнего уровня.
fn start_source<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, run: u64) {
    let top = crate::submission::top(cx, w);
    let wrapper = untra_js::to_js(cx, top);
    untra_js::with_context_of(cx, wrapper, |cx| {
        event_loop::post_task(cx, TaskSource::DomManipulation, move |cx| {
            source_event(cx, run);
            Ok(())
        });
    });
}

/// `GeolocationProviderImpl::NotifyClients`.
fn source_event(cx: &mut Scope<'_, '_>, run: u64) {
    if SOURCE.with_borrow(|s| s.run != run || s.subscribers.is_empty()) {
        return;
    }
    let Some(top) = current_window(cx) else { return };
    let now = now_ms(cx, top);
    let Some(mut fix) = top.profile().and_then(|p| from_profile(p, now)).filter(GeolocationFix::is_valid) else { return };
    // `LocationProviderWinrt`: высота без её точности не передаётся.
    fix.altitude = fix.altitude.filter(|_| fix.altitude_accuracy.is_some());
    SOURCE.with_borrow_mut(|s| s.result = Some(fix));
    let docs = crate::rendering::documents(cx, top);
    let mut i = 0;
    while let Some(w) = docs.v.get(cx, i) {
        i += 1;
        let Some(geo) = w.geolocation(cx) else { continue };
        if geo.state.get(cx).browser.is_some_and(|b| b.subscribed.is_some()) {
            location_update(cx, geo, GeolocationOverride::Position(fix));
        }
    }
}

// ---------------------------------------------------------------- соединение (GeolocationImpl)

/// Браузерный конец соединения.
#[derive(Clone, Copy, Default)]
struct Browser {
    /// Значение, ещё не отданное странице.
    current: Option<GeolocationOverride>,
    /// Страница ждёт значения (`QueryNextPosition`).
    waiting: bool,
    /// Подписка на источник профиля и её точность.
    subscribed: Option<bool>,
    high_accuracy: bool,
}

/// `OnLocationUpdate`: ждущая страница получает значение сразу, иначе оно ждёт её запроса.
fn location_update<'s>(cx: &mut Scope<'s, '_>, geo: Gc<'s, Geolocation>, value: GeolocationOverride) {
    let send = geo.browser(cx, |b| {
        b.current = (!b.waiting).then_some(value);
        std::mem::take(&mut b.waiting)
    });
    if send == Some(true) {
        reply(cx, geo, value);
    }
}

/// `QueryNextPosition`.
fn query_next_position<'s>(cx: &mut Scope<'s, '_>, geo: Gc<'s, Geolocation>) {
    let ready = geo.browser(cx, |b| {
        let v = b.current.take();
        b.waiting = v.is_none();
        v
    });
    if let Some(v) = ready.flatten() {
        reply(cx, geo, v);
    }
}

/// `GeolocationImpl::SetOverride`: ждущий запрос сначала получает ошибку, новое значение — следующий.
fn override_set<'s>(cx: &mut Scope<'s, '_>, geo: Gc<'s, Geolocation>, value: GeolocationOverride) {
    let waiting = geo.browser(cx, |b| {
        b.subscribed = None;
        std::mem::take(&mut b.waiting)
    });
    if waiting == Some(true) {
        reply(cx, geo, GeolocationOverride::Unavailable);
    }
    unsubscribe(geo.state.get(cx).connection);
    location_update(cx, geo, value);
}

/// `StartListeningForUpdates`: новая подписка — первая либо при смене точности; известные источнику
/// координаты приходят сразу.
fn start_listening<'s>(cx: &mut Scope<'s, '_>, geo: Gc<'s, Geolocation>) {
    let fresh = geo.browser(cx, |b| {
        let fresh = b.subscribed != Some(b.high_accuracy);
        if fresh {
            b.subscribed = Some(b.high_accuracy);
            b.current = None;
        }
        fresh
    });
    if fresh != Some(true) {
        return;
    }
    let connection = geo.state.get(cx).connection;
    let (started, known) = SOURCE.with_borrow_mut(|s| {
        let first = s.subscribers.is_empty();
        s.subscribers.insert(connection);
        s.run += u64::from(first);
        (first.then_some(s.run), s.result)
    });
    if let Some(run) = started
        && let Some(w) = geo.window.get(cx)
    {
        start_source(cx, w, run);
    }
    if let Some(fix) = known {
        location_update(cx, geo, GeolocationOverride::Position(fix));
    }
}

/// Подписка снята; без подписчиков координаты забыты (`GeolocationProviderImpl::OnClientsChanged`).
fn unsubscribe(connection: u64) {
    SOURCE.with_borrow_mut(|s| {
        if s.subscribers.remove(&connection) && s.subscribers.is_empty() {
            s.result = None;
        }
    });
}

/// `SetHighAccuracyHint`: под переопределением оно отдаётся снова.
fn set_high_accuracy<'s>(cx: &mut Scope<'s, '_>, geo: Gc<'s, Geolocation>, high: bool) {
    geo.browser(cx, |b| b.high_accuracy = high);
    match overridden() {
        Some(v) => location_update(cx, geo, v),
        None => start_listening(cx, geo),
    }
}

/// Ответ `QueryNextPosition`; соединение закрыто раньше прихода — ответа нет.
fn reply<'s>(cx: &mut Scope<'s, '_>, geo: Gc<'s, Geolocation>, value: GeolocationOverride) {
    let connection = geo.state.get(cx).connection;
    post(cx, geo, move |cx, geo| {
        if geo.state.get(cx).connection == connection {
            position_updated(cx, geo, value);
        }
    });
}

// ---------------------------------------------------------------- запросы страницы (Blink)

/// Состояние соединения на стороне страницы.
#[derive(Clone, Copy, Default)]
struct State {
    /// Номер соединения, 0 — нет.
    connection: u64,
    /// Ответа на запрос права ещё нет (`permission_request_in_progress_`).
    permission_pending: bool,
    updating: bool,
    high_accuracy: bool,
    /// `None` — соединения нет или право на него не выдано.
    browser: Option<Browser>,
    /// Состояние права, за которым следит страница: с первой выдачи (`EnsurePermissionObserver`).
    observed: Option<PermissionState>,
}

#[derive(Trace)]
pub struct Geolocation {
    wrapper: WrapperSlot,
    window: Member<Window>,
    one_shots: MemberVec<Notifier>,
    watchers: MemberVec<Notifier>,
    last_position: Member<GeolocationPosition>,
    #[no_trace]
    state: GcCell<State>,
    /// Последний номер запроса.
    #[no_trace]
    serial: GcCell<u64>,
    /// Последний номер `watchPosition`.
    #[no_trace]
    last_watch: GcCell<i32>,
}

/// Запрос страницы (Blink `GeoNotifier`).
#[derive(Trace)]
struct Notifier {
    #[no_trace]
    serial: u64,
    /// Номер `watchPosition`; у `getCurrentPosition` — 0.
    #[no_trace]
    watch_id: i32,
    success: TracedRef,
    error: TracedRef,
    #[no_trace]
    high_accuracy: bool,
    #[no_trace]
    timeout: u32,
    #[no_trace]
    maximum_age: u32,
    #[no_trace]
    timer: GcCell<Option<TaskHandle>>,
    #[no_trace]
    use_cached: GcCell<bool>,
    fatal: Member<GeolocationPositionError>,
}

/// Запросы на время вызова колбэков (`Gc` в `Vec` запрещён).
#[derive(Trace)]
struct Bag {
    v: MemberVec<Notifier>,
}

impl Wrappable for Geolocation {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "Geolocation"
    }
}

impl Geolocation {
    pub(crate) fn new<'s>(cx: &mut Scope<'s, '_>, w: Option<Gc<'s, Window>>) -> Gc<'s, Geolocation> {
        let geo = Gc::new(
            cx,
            Geolocation {
                wrapper: WrapperSlot::new(),
                window: Member::empty(),
                one_shots: MemberVec::new(),
                watchers: MemberVec::new(),
                last_position: Member::empty(),
                state: GcCell::new(State::default()),
                serial: GcCell::new(0),
                last_watch: GcCell::new(0),
            },
        );
        geo.window.set(cx, w);
        geo
    }

    /// Окно, пока его контекст жив (Blink `GetFrame()`).
    fn live_window<'s>(&self, cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Window>> {
        self.window.get(cx).filter(|w| !w.is_closed(cx))
    }

    fn browser<R>(&self, cx: &mut Scope<'_, '_>, f: impl FnOnce(&mut Browser) -> R) -> Option<R> {
        self.state.with(cx, |s| s.browser.as_mut().map(f))
    }

    fn has_listeners(&self, cx: &Scope<'_, '_>) -> bool {
        !self.one_shots.is_empty(cx) || !self.watchers.is_empty(cx)
    }

    /// Следующий свободный номер `watchPosition` (Blink `ExecutionContext::CircularSequentialID`): счётчик свой,
    /// с номерами таймеров не связан.
    fn next_watch_id(&self, cx: &mut Scope<'_, '_>) -> i32 {
        loop {
            let id = self.last_watch.with(cx, |n| {
                *n = n.checked_add(1).unwrap_or(1);
                *n
            });
            if find(cx, &self.watchers, |n| n.watch_id == id).is_none() {
                return id;
            }
        }
    }

    fn notifier<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        watch_id: i32,
        success: JsFunction<'s>,
        error: Option<JsFunction<'s>>,
        options: &PositionOptions,
    ) -> Gc<'s, Notifier> {
        let serial = this.serial.with(cx, |n| {
            *n += 1;
            *n
        });
        let n = Gc::new(
            cx,
            Notifier {
                serial,
                watch_id,
                success: TracedRef::empty(),
                error: TracedRef::empty(),
                high_accuracy: options.enable_high_accuracy,
                timeout: options.timeout,
                maximum_age: options.maximum_age,
                timer: GcCell::new(None),
                use_cached: GcCell::new(false),
                fatal: Member::empty(),
            },
        );
        n.success.set(cx, Some(success.into()));
        n.error.set(cx, error.map(Into::into));
        n
    }
}

impl GeolocationMethods<Dom> for Geolocation {
    fn get_current_position<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        success_callback: JsFunction<'s>,
        error_callback: Option<JsFunction<'s>>,
        options: PositionOptions,
    ) {
        let Some(w) = this.live_window(cx) else { return };
        let n = Self::notifier(this, cx, 0, success_callback, error_callback, &options);
        this.one_shots.push(cx, n);
        start_request(cx, this, w, n);
    }

    fn watch_position<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        success_callback: JsFunction<'s>,
        error_callback: Option<JsFunction<'s>>,
        options: PositionOptions,
    ) -> i32 {
        let Some(w) = this.live_window(cx) else { return 0 };
        let id = this.next_watch_id(cx);
        let n = Self::notifier(this, cx, id, success_callback, error_callback, &options);
        this.watchers.push(cx, n);
        start_request(cx, this, w, n);
        id
    }

    fn clear_watch<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, watch_id: i32) {
        if watch_id <= 0 {
            return;
        }
        let Some(n) = find(cx, &this.watchers, |n| n.watch_id == watch_id) else { return };
        stop_timer(cx, n);
        remove(cx, &this.watchers, n.serial);
        if !this.has_listeners(cx) {
            stop_updating(cx, this);
        }
    }
}

fn find<'s>(cx: &mut Scope<'s, '_>, list: &MemberVec<Notifier>, is: impl Fn(&Notifier) -> bool) -> Option<Gc<'s, Notifier>> {
    let mut i = 0;
    while let Some(n) = list.get(cx, i) {
        if is(&n) {
            return Some(n);
        }
        i += 1;
    }
    None
}

fn remove(cx: &mut Scope<'_, '_>, list: &MemberVec<Notifier>, serial: u64) {
    let mut i = 0;
    while let Some(n) = list.get(cx, i) {
        if n.serial == serial {
            list.remove(cx, i);
            return;
        }
        i += 1;
    }
}

/// Задача окна объекта; окно к её приходу закрыто — ничего.
fn post<'s, F>(cx: &mut Scope<'s, '_>, geo: Gc<'s, Geolocation>, run: F)
where
    F: for<'a, 'i> FnOnce(&mut Scope<'a, 'i>, Gc<'a, Geolocation>) + 'static,
{
    let Some(w) = geo.window.get(cx) else { return };
    let wrapper = untra_js::to_js(cx, w);
    untra_js::with_context_of(cx, wrapper, |cx| {
        event_loop::post_task(cx, TaskSource::DomManipulation, move |cx| {
            if let Some(geo) = current(cx) {
                run(cx, geo);
            }
            Ok(())
        });
    });
}

/// Объект окна исполняемой задачи.
fn current<'s>(cx: &mut Scope<'s, '_>) -> Option<Gc<'s, Geolocation>> {
    let w = current_window(cx).filter(|w| !w.is_closed(cx))?;
    w.geolocation(cx)
}

fn start_timer<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>, n: Gc<'s, Notifier>, delay: Duration) {
    let serial = n.serial;
    let wrapper = untra_js::to_js(cx, w);
    let timer = untra_js::with_context_of(cx, wrapper, |cx| {
        event_loop::post_cancelable_delayed_task(cx, TaskSource::DomManipulation, delay, move |cx| {
            if let Some(geo) = current(cx) {
                timer_fired(cx, geo, serial);
            }
            Ok(())
        })
    });
    n.timer.set(cx, timer);
}

fn stop_timer<'s>(cx: &mut Scope<'s, '_>, n: Gc<'s, Notifier>) {
    if let Some(t) = n.timer.with(cx, Option::take) {
        event_loop::cancel_task(cx, t);
    }
}

fn stop_timers<'s>(cx: &mut Scope<'s, '_>, geo: Gc<'s, Geolocation>) {
    for list in [&geo.one_shots, &geo.watchers] {
        let mut i = 0;
        while let Some(n) = list.get(cx, i) {
            stop_timer(cx, n);
            i += 1;
        }
    }
}

/// `Geolocation::StartRequest`.
fn start_request<'s>(cx: &mut Scope<'s, '_>, geo: Gc<'s, Geolocation>, w: Gc<'s, Window>, n: Gc<'s, Notifier>) {
    let refused = if !w.secure_context(cx) {
        Some(INSECURE)
    } else if !crate::permissions_policy::feature_enabled(cx, &w, "geolocation") {
        crate::top_navigation::console_error(crate::ConsoleSource::Violation, POLICY_CONSOLE.into());
        Some(POLICY)
    } else {
        None
    };
    if let Some(message) = refused {
        let e = GeolocationPositionError::new(cx, PERMISSION_DENIED, message);
        n.fatal.set(cx, Some(e));
        start_timer(cx, w, n, Duration::ZERO);
        return;
    }
    if has_suitable_cached_position(cx, geo, w, n.maximum_age) {
        n.use_cached.set(cx, true);
        start_timer(cx, w, n, Duration::ZERO);
        return;
    }
    // Срок по умолчанию (0xFFFFFFFF мс — 49 суток) не ставится: он лишь держал бы цикл событий.
    if n.timeout != u32::MAX {
        start_timer(cx, w, n, Duration::from_millis(u64::from(n.timeout)));
    }
    update_state(cx, geo);
}

fn has_suitable_cached_position<'s>(cx: &mut Scope<'s, '_>, geo: Gc<'s, Geolocation>, w: Gc<'s, Window>, maximum_age: u32) -> bool {
    let Some(last) = geo.last_position.get(cx) else { return false };
    maximum_age != 0 && last.timestamp > now_ms(cx, w).saturating_sub(u64::from(maximum_age))
}

/// `GeoNotifier::TimerFired`: отказ, готовые координаты либо истёкший `timeout`.
fn timer_fired<'s>(cx: &mut Scope<'s, '_>, geo: Gc<'s, Geolocation>, serial: u64) {
    let is = |n: &Notifier| n.serial == serial;
    let Some(n) = find(cx, &geo.one_shots, is).or_else(|| find(cx, &geo.watchers, is)) else { return };
    n.timer.set(cx, None);
    if let Some(e) = n.fatal.get(cx) {
        invoke(cx, &n.error, e);
        remove(cx, &geo.one_shots, serial);
        remove(cx, &geo.watchers, serial);
    } else if n.use_cached.get(cx) {
        n.use_cached.set(cx, false);
        // Смена права между запросом и вызовом стирает координаты — вызова нет.
        if let Some(p) = geo.last_position.get(cx) {
            invoke(cx, &n.success, p);
        }
        remove(cx, &geo.one_shots, serial);
        if geo.has_listeners(cx) {
            update_state(cx, geo);
        }
    } else {
        let e = GeolocationPositionError::new(cx, TIMEOUT, "Timeout expired");
        invoke(cx, &n.error, e);
        remove(cx, &geo.one_shots, serial);
    }
    if !geo.has_listeners(cx) {
        stop_updating(cx, geo);
    }
}

/// Вызов колбэка в его realm (Blink `InvokeAndReportException(nullptr, …)`): `this` — `undefined`, исключение
/// сообщается; realm снят — вызова нет.
fn invoke<'s, T: Wrappable>(cx: &mut Scope<'s, '_>, callback: &TracedRef, value: Gc<'s, T>) {
    let Some(f) = callback.get(cx).and_then(JsValue::as_function) else { return };
    untra_js::with_context_of(cx, f.into(), |cx| {
        let arg: JsValue = untra_js::to_js(cx, value).into();
        let this = JsValue::undefined(cx);
        if let Err(e) = f.call_caught(cx, this, &[arg]) {
            event_loop::report_caught(cx, e);
        }
    });
}

/// `Geolocation::UpdateGeolocationState`.
fn update_state<'s>(cx: &mut Scope<'s, '_>, geo: Gc<'s, Geolocation>) {
    if geo.live_window(cx).is_none() {
        return;
    }
    if geo.state.get(cx).connection == 0 {
        connect(cx, geo);
    }
    update_accuracy(cx, geo);
    let query = geo.state.with(cx, |s| !s.permission_pending && !std::mem::replace(&mut s.updating, true));
    if query {
        query_next_position(cx, geo);
    }
}

/// `UpdateAccuracyHint`: высокая точность — пока её просит хотя бы один запрос.
fn update_accuracy<'s>(cx: &mut Scope<'s, '_>, geo: Gc<'s, Geolocation>) {
    let high = [&geo.one_shots, &geo.watchers].into_iter().any(|list| find(cx, list, |n| n.high_accuracy).is_some());
    let changed = geo.state.with(cx, |s| std::mem::replace(&mut s.high_accuracy, high) != high && s.browser.is_some());
    if changed {
        set_high_accuracy(cx, geo, high);
    }
}

fn permission<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) -> Option<PermissionState> {
    let profile = w.profile().cloned();
    permission_overrides::state(cx, profile.as_deref(), Some(w), GEOLOCATION).ok().map(|a| a.state())
}

/// `EnsureGeolocationConnection`: запрос права. На `prompt` ответа нет — отвечать некому; запрос страницы
/// ждёт, пока не выйдет его `timeout`.
fn connect<'s>(cx: &mut Scope<'s, '_>, geo: Gc<'s, Geolocation>) {
    let connection = SOURCE.with_borrow_mut(|s| {
        s.connections += 1;
        s.connections
    });
    geo.state.with(cx, |s| {
        s.connection = connection;
        s.permission_pending = true;
    });
    post(cx, geo, move |cx, geo| {
        if geo.state.get(cx).connection != connection {
            return;
        }
        let Some(w) = geo.window.get(cx) else { return };
        match permission(cx, w) {
            Some(PermissionState::Granted) => granted(cx, geo),
            Some(PermissionState::Denied) => permission_error(cx, geo),
            Some(PermissionState::Prompt) | None => {}
        }
    });
}

/// Право выдано: браузер создаёт соединение (`GeolocationContext::BindGeolocation`), страница запрашивает
/// координаты.
fn granted<'s>(cx: &mut Scope<'s, '_>, geo: Gc<'s, Geolocation>) {
    if !geo.has_listeners(cx) {
        stop_updating(cx, geo);
        return;
    }
    let high = geo.state.with(cx, |s| {
        s.permission_pending = false;
        s.browser = Some(Browser::default());
        s.observed = Some(PermissionState::Granted);
        s.high_accuracy
    });
    match overridden() {
        Some(v) => location_update(cx, geo, v),
        None => start_listening(cx, geo),
    }
    if high {
        set_high_accuracy(cx, geo, true);
    }
    update_state(cx, geo);
}

/// Отказ или отзыв права: соединение закрыто, все запросы получают ошибку.
fn permission_error<'s>(cx: &mut Scope<'s, '_>, geo: Gc<'s, Geolocation>) {
    disconnect(cx, geo);
    geo.last_position.set(cx, None);
    let e = GeolocationPositionError::new(cx, PERMISSION_DENIED, DENIED);
    handle_error(cx, geo, e, true);
}

/// `ResetGeolocationConnection`.
fn disconnect<'s>(cx: &mut Scope<'s, '_>, geo: Gc<'s, Geolocation>) {
    let connection = geo.state.with(cx, |s| {
        s.updating = false;
        s.permission_pending = false;
        s.browser = None;
        std::mem::take(&mut s.connection)
    });
    unsubscribe(connection);
}

/// `Geolocation::StopUpdating`.
fn stop_updating<'s>(cx: &mut Scope<'s, '_>, geo: Gc<'s, Geolocation>) {
    disconnect(cx, geo);
    geo.state.with(cx, |s| s.high_accuracy = false);
    stop_timers(cx, geo);
}

/// `Geolocation::OnPositionUpdated`: негодные координаты молча отброшены, следующие не запрошены.
fn position_updated<'s>(cx: &mut Scope<'s, '_>, geo: Gc<'s, Geolocation>, value: GeolocationOverride) {
    geo.state.with(cx, |s| s.updating = false);
    match value {
        GeolocationOverride::Position(fix) => {
            if !fix.is_valid() {
                return;
            }
            let position = GeolocationPosition::new(cx, &fix);
            geo.last_position.set(cx, Some(position));
            stop_timers(cx, geo);
            let (one_shots, watchers) = take_notifiers(cx, geo);
            call_all(cx, geo, one_shots, |cx, n| invoke(cx, &n.success, position));
            call_all(cx, geo, watchers, |cx, n| invoke(cx, &n.success, position));
        }
        GeolocationOverride::Unavailable => {
            let e = GeolocationPositionError::new(cx, POSITION_UNAVAILABLE, "");
            handle_error(cx, geo, e, false);
        }
    }
    if geo.has_listeners(cx) {
        update_state(cx, geo);
    } else {
        stop_updating(cx, geo);
    }
}

/// Списки на время вызовов: одиночные запросы сняты, наблюдения — копия. Поэтому `clearWatch` из колбэка
/// намеченный вызов не отменяет, как в Chrome.
fn take_notifiers<'s>(cx: &mut Scope<'s, '_>, geo: Gc<'s, Geolocation>) -> (Gc<'s, Bag>, Gc<'s, Bag>) {
    let one_shots = Gc::new(cx, Bag { v: MemberVec::new() });
    while let Some(n) = geo.one_shots.get(cx, 0) {
        geo.one_shots.remove(cx, 0);
        one_shots.v.push(cx, n);
    }
    let watchers = Gc::new(cx, Bag { v: MemberVec::new() });
    let mut i = 0;
    while let Some(n) = geo.watchers.get(cx, i) {
        watchers.v.push(cx, n);
        i += 1;
    }
    (one_shots, watchers)
}

/// Вызывает `f` по списку, пока окно не закрыто.
fn call_all<'s, 'i>(
    cx: &mut Scope<'s, 'i>,
    geo: Gc<'s, Geolocation>,
    list: Gc<'s, Bag>,
    f: impl Fn(&mut Scope<'s, 'i>, Gc<'s, Notifier>),
) {
    let mut i = 0;
    while let Some(n) = list.v.get(cx, i) {
        if geo.live_window(cx).is_none() {
            return;
        }
        f(cx, n);
        i += 1;
    }
}

/// `Geolocation::HandleError`. `fatal` — отказ в праве: сняты и наблюдения. Иначе запросы, которым готов кэш,
/// ошибки не получают, а сроки наблюдений идут дальше.
fn handle_error<'s>(cx: &mut Scope<'s, '_>, geo: Gc<'s, Geolocation>, error: Gc<'s, GeolocationPositionError>, fatal: bool) {
    if fatal {
        stop_timers(cx, geo);
    }
    let (one_shots, watchers) = take_notifiers(cx, geo);
    if fatal {
        while !geo.watchers.is_empty(cx) {
            geo.watchers.remove(cx, 0);
        }
    }
    for list in [one_shots, watchers] {
        call_all(cx, geo, list, |cx, n| {
            if fatal || !n.use_cached.get(cx) {
                invoke(cx, &n.error, error);
            }
        });
    }
    if !geo.has_listeners(cx) {
        stop_updating(cx, geo);
    }
    if fatal {
        return;
    }
    let closed = geo.live_window(cx).is_none();
    let mut i = 0;
    while let Some(n) = one_shots.v.get(cx, i) {
        i += 1;
        if n.use_cached.get(cx) && !closed {
            geo.one_shots.push(cx, n);
        } else {
            stop_timer(cx, n);
        }
    }
}

/// Замены прав изменились: координаты, известные странице, забыты (`OnPermissionStatusChange`); право отозвано —
/// соединение закрыто (`GeolocationContext::OnPermissionUpdated`).
pub(crate) fn permission_changed<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let Some(geo) = w.geolocation(cx) else { return };
    let state = geo.state.get(cx);
    if state.observed.is_none() {
        return;
    }
    let now = permission(cx, w);
    if now == state.observed || now.is_none() {
        return;
    }
    let revoked = now != Some(PermissionState::Granted) && state.browser.is_some();
    geo.state.with(cx, |s| {
        s.observed = now;
        if revoked {
            s.browser = None;
        }
    });
    if revoked {
        unsubscribe(state.connection);
    }
    post(cx, geo, move |cx, geo| {
        geo.last_position.set(cx, None);
        if revoked && geo.state.get(cx).connection == state.connection {
            permission_error(cx, geo);
        }
    });
}

/// Контекст окна уничтожен (`Geolocation::ContextDestroyed`).
pub(crate) fn context_destroyed<'s>(cx: &mut Scope<'s, '_>, w: Gc<'s, Window>) {
    let Some(geo) = w.geolocation(cx) else { return };
    stop_updating(cx, geo);
    for list in [&geo.one_shots, &geo.watchers] {
        while !list.is_empty(cx) {
            list.remove(cx, 0);
        }
    }
    geo.last_position.set(cx, None);
}

// ---------------------------------------------------------------- объекты ответа

#[derive(Trace)]
pub struct GeolocationPosition {
    wrapper: WrapperSlot,
    coords: Member<GeolocationCoordinates>,
    #[no_trace]
    timestamp: u64,
}

impl Wrappable for GeolocationPosition {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "GeolocationPosition"
    }
}

impl GeolocationPosition {
    /// Blink `CreateGeoposition`: необязательные значения вне пределов — `null`.
    fn new<'s>(cx: &mut Scope<'s, '_>, fix: &GeolocationFix) -> Gc<'s, GeolocationPosition> {
        let coords = Gc::new(
            cx,
            GeolocationCoordinates {
                wrapper: WrapperSlot::new(),
                latitude: fix.latitude,
                longitude: fix.longitude,
                accuracy: fix.accuracy,
                altitude: fix.altitude.filter(|v| *v > -10000.0),
                altitude_accuracy: fix.altitude_accuracy.filter(|v| *v >= 0.0),
                heading: fix.heading.filter(|v| (0.0..=360.0).contains(v)),
                speed: fix.speed.filter(|v| *v >= 0.0),
            },
        );
        let p = Gc::new(cx, GeolocationPosition { wrapper: WrapperSlot::new(), coords: Member::empty(), timestamp: fix.timestamp });
        p.coords.set(cx, Some(coords));
        p
    }
}

impl GeolocationPositionMethods<Dom> for GeolocationPosition {
    fn coords<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> Gc<'s, GeolocationCoordinates> {
        this.coords.get(cx).expect("координаты")
    }
    fn timestamp<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> u64 {
        this.timestamp
    }
    /// Blink `Geoposition::toJSON`: порядок ключей — свой, не IDL.
    fn to_json<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsObject<'s> {
        let o = JsObject::object(cx);
        let timestamp = JsValue::number(cx, this.timestamp as f64);
        let coords = Self::coords(this, cx);
        let coords = GeolocationCoordinates::to_json(coords, cx);
        let _ = o.create_data_property(cx, "timestamp", timestamp);
        let _ = o.create_data_property(cx, "coords", coords.into());
        o
    }
}

#[derive(Trace)]
pub struct GeolocationCoordinates {
    wrapper: WrapperSlot,
    #[no_trace]
    latitude: f64,
    #[no_trace]
    longitude: f64,
    #[no_trace]
    accuracy: f64,
    #[no_trace]
    altitude: Option<f64>,
    #[no_trace]
    altitude_accuracy: Option<f64>,
    #[no_trace]
    heading: Option<f64>,
    #[no_trace]
    speed: Option<f64>,
}

impl Wrappable for GeolocationCoordinates {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "GeolocationCoordinates"
    }
}

impl GeolocationCoordinatesMethods<Dom> for GeolocationCoordinates {
    fn latitude<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f64 {
        this.latitude
    }
    fn longitude<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f64 {
        this.longitude
    }
    fn altitude<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Option<f64> {
        this.altitude
    }
    fn accuracy<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> f64 {
        this.accuracy
    }
    fn altitude_accuracy<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Option<f64> {
        this.altitude_accuracy
    }
    fn heading<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Option<f64> {
        this.heading
    }
    fn speed<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> Option<f64> {
        this.speed
    }
    /// Blink `GeolocationCoordinates::toJSON`: порядок ключей — свой, не IDL.
    fn to_json<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> JsObject<'s> {
        let o = JsObject::object(cx);
        for (key, value) in [
            ("accuracy", Some(this.accuracy)),
            ("latitude", Some(this.latitude)),
            ("longitude", Some(this.longitude)),
            ("altitude", this.altitude),
            ("altitudeAccuracy", this.altitude_accuracy),
            ("heading", this.heading),
            ("speed", this.speed),
        ] {
            let v = match value {
                Some(x) => JsValue::number(cx, x),
                None => JsValue::null(cx),
            };
            let _ = o.create_data_property(cx, key, v);
        }
        o
    }
}

#[derive(Trace)]
pub struct GeolocationPositionError {
    wrapper: WrapperSlot,
    #[no_trace]
    code: u16,
    #[no_trace]
    message: &'static str,
}

impl GeolocationPositionError {
    fn new<'s>(cx: &mut Scope<'s, '_>, code: u16, message: &'static str) -> Gc<'s, GeolocationPositionError> {
        Gc::new(cx, GeolocationPositionError { wrapper: WrapperSlot::new(), code, message })
    }
}

impl Wrappable for GeolocationPositionError {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        "GeolocationPositionError"
    }
}

impl GeolocationPositionErrorMethods<Dom> for GeolocationPositionError {
    fn code<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> u16 {
        this.code
    }
    fn message<'s>(this: Gc<'s, Self>, _cx: &mut Scope<'s, '_>) -> String {
        this.message.to_string()
    }
}
