//! `navigator.geolocation`: запросы, ошибки, наблюдения и переопределение координат автоматизации. Ожидания
//! выведены из исходников Chromium 157 (`core/geolocation/geolocation.cc`, `geo_notifier.cc`,
//! `services/device/geolocation/geolocation_impl.cc`); сверены со съёмкой Chrome 157, кроме
//! ожидания на `prompt` (снят только headless, он отказывает сам) и возраста координат в `maximumAge`.
#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::Duration;
use untra_page::{
    Emulation, GeolocationFix, GeolocationOverride, LoadOptions, Page, PermissionOverride, PermissionOverrides, Reply, Request, ResourceLoader,
    Response, RunLimits, Url,
};
use untra_profile::types::PermissionState::{self, Denied, Granted, Prompt};

/// Журнал: `ok(имя)`, `err(имя)` — колбэки.
const LIB: &str = "<!DOCTYPE html><script>var log = [], geo = navigator.geolocation; \
    var ok = n => p => { log.push(n + ' ' + p.coords.latitude + ',' + p.coords.longitude) }; \
    var err = n => e => { log.push(n + ' ' + e.code + ' ' + e.message) };</script>";

/// Кадр `/ask`: запрос и наблюдение, ответы — сообщениями родителю.
const ASK: &str = "<script>var say = n => e => parent.postMessage(n + ' ' + (e.code || 'ok') + ' ' + e.message, '*'); \
    geo.getCurrentPosition(say('a'), say('a')); \
    parent.postMessage('id>0 ' + (geo.watchPosition(say('w'), say('w')) > 0), '*')</script>";

struct Site;

impl ResourceLoader for Site {
    fn start(&self, request: Request, reply: Reply) {
        let mut headers = vec![("content-type".to_string(), "text/html".to_string())];
        if request.url.as_str().ends_with("/policy") {
            headers.push(("Permissions-Policy".into(), "geolocation=()".into()));
        }
        let ask = if request.url.as_str().ends_with("/ask") { ASK } else { "" };
        reply.send(Ok(Response {
            nav: None,
            status: 200,
            status_text: String::new(),
            headers,
            body: [LIB, ask].concat().into_bytes(),
            url: request.url,
            redirects: vec![],
            tainting: Default::default(),
        }));
    }
}

const A: GeolocationFix = GeolocationFix {
    latitude: 55.75,
    longitude: 37.5,
    accuracy: 20.0,
    altitude: None,
    altitude_accuracy: None,
    heading: None,
    speed: None,
    timestamp: 1_700_000_000_000,
};
const B: GeolocationFix = GeolocationFix { latitude: -10.5, longitude: 120.25, ..A };

fn at(fix: GeolocationFix) -> Option<GeolocationOverride> {
    Some(GeolocationOverride::Position(fix))
}

fn permission(state: PermissionState) -> Vec<PermissionOverride> {
    vec![PermissionOverride { origins: None, kind: "geolocation".into(), state }]
}

struct Tab {
    page: Page,
    permissions: PermissionOverrides,
}

fn open(url: &str, state: PermissionState, geolocation: Option<GeolocationOverride>) -> Tab {
    let profile = untra_profile::load(include_str!("../../../profile/examples/windows-x64-chrome157-nogpu.json")).expect("профиль");
    let permissions = PermissionOverrides::default();
    permissions.replace(permission(state));
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(profile)),
        loader: Some(Arc::new(Site)),
        permission_overrides: Some(permissions.clone()),
        emulation: Some(Emulation { geolocation, ..Emulation::NONE }),
        ..LoadOptions::DEFAULT
    };
    let page = Page::load_url(Url::parse(url).expect("URL"), opts).expect("загрузка");
    let mut t = Tab { page, permissions };
    t.idle();
    t
}

fn tab(state: PermissionState, geolocation: Option<GeolocationOverride>) -> Tab {
    open("https://a.test/", state, geolocation)
}

impl Tab {
    fn idle(&mut self) {
        self.page.run_until_idle(RunLimits { max_tasks: 5000, max_time: Duration::from_secs(20) });
    }

    fn eval(&mut self, src: &str) -> String {
        self.page.evaluate(src).unwrap_or_else(|e| panic!("{src}: {e}"))
    }

    /// Журнал с прошлого чтения.
    fn log(&mut self) -> String {
        self.idle();
        self.eval("log.splice(0).join('|')")
    }

    /// Исполняет `src` (колбэков до конца сценария нет) и отдаёт журнал.
    fn run(&mut self, src: &str) -> String {
        assert_eq!(self.eval(&format!("{src}; log.join('|')")), "", "колбэки приходят задачами");
        self.log()
    }

    fn set(&mut self, o: Option<GeolocationOverride>) -> String {
        self.page.set_geolocation_override(o);
        self.log()
    }

    fn permit(&mut self, state: PermissionState) -> String {
        self.permissions.replace(permission(state));
        self.page.permission_overrides_changed();
        self.log()
    }
}

/// Координат нет ни в профиле, ни у автоматизации: источник молчит, запрос кончается только сроком.
#[test]
fn without_a_source_only_the_timeout_answers() {
    let mut t = tab(Granted, None);
    assert_eq!(t.run("geo.getCurrentPosition(ok('a'), err('a')); geo.watchPosition(ok('w'), err('w'))"), "");
    assert_eq!(t.run("geo.getCurrentPosition(ok('b'), err('b'), {timeout: 50})"), "b 3 Timeout expired");
    assert_eq!(t.run("geo.getCurrentPosition(ok('c'), err('c'), {timeout: 0})"), "c 3 Timeout expired");
    // Без колбэка ошибки срок проходит молча.
    assert_eq!(t.run("geo.getCurrentPosition(ok('d'), null, {timeout: 5})"), "");
}

/// Срок наблюдения сообщается один раз, наблюдение живёт дальше.
#[test]
fn a_timed_out_watch_stays() {
    let mut t = tab(Granted, None);
    assert_eq!(t.run("geo.watchPosition(ok('w'), err('w'), {timeout: 50})"), "w 3 Timeout expired");
    assert_eq!(t.set(at(A)), "w 2 |w 55.75,37.5");
}

#[test]
fn denied_permission_fails_every_request() {
    let mut t = tab(Denied, at(A));
    let src = "geo.getCurrentPosition(ok('a'), err('a')); geo.watchPosition(ok('w'), err('w'))";
    assert_eq!(t.run(src), "a 1 User denied Geolocation|w 1 User denied Geolocation");
    // Наблюдение снято: выданное право его не оживляет.
    assert_eq!(t.permit(Granted), "");
    assert_eq!(t.set(at(B)), "");
}

/// На запрос права ответить некому: запрос ждёт, координаты не выдаются.
#[test]
fn unanswered_prompt_keeps_the_request_waiting() {
    let mut t = tab(Prompt, at(A));
    assert_eq!(t.run("geo.getCurrentPosition(ok('a'), err('a'))"), "");
    assert_eq!(t.run("geo.getCurrentPosition(ok('b'), err('b'), {timeout: 50})"), "b 3 Timeout expired");
}

#[test]
fn position_objects_and_json() {
    let full = GeolocationFix { altitude: Some(150.5), altitude_accuracy: Some(3.0), heading: Some(90.0), speed: Some(1.5), ..A };
    let mut t = tab(Granted, at(full));
    t.run("geo.getCurrentPosition(p => { P = p })");
    assert_eq!(t.eval("[P, P.coords].map(o => Object.prototype.toString.call(o)).join()"), "[object GeolocationPosition],[object GeolocationCoordinates]");
    assert_eq!(t.eval("String(P.coords === P.coords)"), "true");
    let coords = "{\"accuracy\":20,\"latitude\":55.75,\"longitude\":37.5,\"altitude\":150.5,\"altitudeAccuracy\":3,\"heading\":90,\"speed\":1.5}";
    assert_eq!(t.eval("JSON.stringify(P.coords)"), coords);
    assert_eq!(t.eval("JSON.stringify(P)"), format!("{{\"timestamp\":1700000000000,\"coords\":{coords}}}"));
    let own = "with (P.coords) [latitude, longitude, accuracy, altitude, altitudeAccuracy, heading, speed].join()";
    assert_eq!(t.eval(own), "55.75,37.5,20,150.5,3,90,1.5");
}

/// Blink `CreateGeoposition`: необязательное значение вне пределов — `null`, границы входят.
#[test]
fn optional_values_out_of_range_are_null() {
    let read = |altitude, altitude_accuracy, heading, speed| {
        let fix = GeolocationFix { altitude: Some(altitude), altitude_accuracy: Some(altitude_accuracy), heading: Some(heading), speed: Some(speed), ..A };
        let mut t = tab(Granted, at(fix));
        t.run("geo.getCurrentPosition(p => { P = p.coords })");
        t.eval("JSON.stringify([P.altitude, P.altitudeAccuracy, P.heading, P.speed])")
    };
    assert_eq!(read(-10000.0, -1.0, 360.5, -0.5), "[null,null,null,null]");
    assert_eq!(read(-9999.0, 0.0, 360.0, 0.0), "[-9999,0,360,0]");
}

#[test]
fn override_validity() {
    assert!(A.is_valid());
    for bad in [
        GeolocationFix { latitude: 90.5, ..A },
        GeolocationFix { longitude: -180.5, ..A },
        GeolocationFix { accuracy: -1.0, ..A },
        GeolocationFix { latitude: f64::NAN, ..A },
        GeolocationFix { timestamp: 0, ..A },
    ] {
        assert!(!bad.is_valid(), "{bad:?}");
    }
}

#[test]
fn unavailable_override_is_an_error() {
    let mut t = tab(Granted, Some(GeolocationOverride::Unavailable));
    assert_eq!(t.run("geo.getCurrentPosition(ok('a'), err('a'))"), "a 2 ");
    // Одиночный запрос снят.
    assert_eq!(t.set(at(A)), "");
}

/// `GeolocationImpl::SetOverride`: ждущее наблюдение получает ошибку 2, затем новые координаты; снятое
/// переопределение возвращает источник профиля — он молчит.
#[test]
fn a_watch_follows_the_override() {
    let mut t = tab(Granted, at(A));
    assert_eq!(t.run("id = geo.watchPosition(ok('w'), err('w'))"), "w 55.75,37.5");
    assert_eq!(t.set(at(B)), "w 2 |w -10.5,120.25");
    assert_eq!(t.set(None), "");
    assert_eq!(t.set(at(A)), "w 2 |w 55.75,37.5");
    assert_eq!(t.run("geo.clearWatch(id)"), "");
    assert_eq!(t.set(at(B)), "");
}

/// Запрос при ждущем наблюдении отвечает вместе с ним. Каждая смена точности отдаёт переопределение заново
/// (`GeolocationImpl::SetHighAccuracyHint`): на запрос с высокой точностью и на возврат к обычной после него.
#[test]
fn a_request_joins_the_waiting_watch() {
    let mut t = tab(Granted, at(A));
    assert_eq!(t.run("geo.watchPosition(ok('w'), err('w'))"), "w 55.75,37.5");
    assert_eq!(t.run("geo.getCurrentPosition(ok('a'), err('a'))"), "");
    assert_eq!(t.run("geo.getCurrentPosition(ok('b'), err('b'), {enableHighAccuracy: true})"), "a 55.75,37.5|b 55.75,37.5|w 55.75,37.5|w 55.75,37.5");
}

#[test]
fn maximum_age_uses_the_last_position() {
    // Время координат впереди часов страницы — кэш годен при любом maximumAge, кроме нуля.
    let mut t = tab(Granted, at(GeolocationFix { timestamp: 4_000_000_000_000, ..A }));
    t.run("geo.getCurrentPosition(p => { P = p })");
    assert_eq!(t.set(None), "");
    assert_eq!(t.run("geo.getCurrentPosition(p => log.push(p === P), err('a'), {maximumAge: 1000})"), "true");
    assert_eq!(t.run("geo.getCurrentPosition(ok('b'), err('b'), {timeout: 50})"), "b 3 Timeout expired");
    // Смена права стирает последние координаты.
    assert_eq!(t.permit(Denied), "");
    assert_eq!(t.permit(Granted), "");
    assert_eq!(t.run("geo.getCurrentPosition(ok('c'), err('c'), {maximumAge: 1000, timeout: 50})"), "c 3 Timeout expired");
    // Старше maximumAge — кэш не годен.
    drop(t);
    let mut t = tab(Granted, at(A));
    t.run("geo.getCurrentPosition(p => { P = p })");
    t.set(None);
    assert_eq!(t.run("geo.getCurrentPosition(ok('d'), err('d'), {maximumAge: 1000, timeout: 50})"), "d 3 Timeout expired");
}

#[test]
fn revoked_permission_ends_a_watch_once() {
    let mut t = tab(Granted, at(A));
    assert_eq!(t.run("geo.watchPosition(ok('w'), err('w'))"), "w 55.75,37.5");
    assert_eq!(t.permit(Denied), "w 1 User denied Geolocation");
    assert_eq!(t.permit(Granted), "");
    assert_eq!(t.set(at(B)), "");
}

/// Счётчик наблюдений отдельный от таймеров: наблюдение не сдвигает номера `setTimeout`, номера совпадают.
/// Снято в Chrome 157 (Windows и Linux).
#[test]
fn watch_ids_have_their_own_counter() {
    let mut t = tab(Granted, at(A));
    let src = "var a = setTimeout(() => {}), b = geo.watchPosition(ok('w')), c = setTimeout(() => {}), d = geo.watchPosition(() => {}); \
        [b - a, c - b, d - c, c - a].join()";
    assert_eq!(t.eval(src), "0,1,0,1");
    // clearTimeout с номером наблюдения его не снимает, негодный номер clearWatch — ничего.
    assert_eq!(t.run("clearTimeout(b); geo.clearWatch(0); geo.clearWatch(-1); geo.clearWatch(b + 100); clearTimeout(d)"), "w 55.75,37.5");
    // clearWatch с номером таймера таймер не снимает.
    drop(t);
    let mut t = tab(Granted, at(A));
    assert_eq!(t.run("geo.clearWatch(setTimeout(() => { log.push('timer') }, 100))"), "timer");
}

/// Колбэки идут по снимку списка: `clearWatch` намеченный вызов не отменяет.
#[test]
fn callbacks_run_over_a_snapshot() {
    let mut t = tab(Granted, at(A));
    let src = "geo.watchPosition(() => { log.push('1'); geo.clearWatch(second) }); var second = geo.watchPosition(() => { log.push('2') })";
    assert_eq!(t.run(src), "1|2");
    assert_eq!(t.set(at(B)), "1");
}

#[test]
fn callback_this_and_exceptions() {
    let mut t = tab(Granted, at(A));
    let src = "onerror = m => { log.push(m) }; \
        geo.watchPosition(function () { 'use strict'; log.push(String(this)); throw new Error('x') }); geo.watchPosition(ok('w'))";
    assert_eq!(t.run(src), "undefined|Uncaught Error: x|w 55.75,37.5");
}

#[test]
fn insecure_context_is_refused() {
    let mut t = open("http://a.test/", Granted, at(A));
    let text = "1 Only secure origins are allowed (see: https://goo.gl/Y0ZkNV).";
    let src = "geo.getCurrentPosition(ok('a'), err('a')); log2 = geo.watchPosition(ok('w'), err('w')) > 0";
    assert_eq!(t.run(src), format!("a {text}|w {text}"));
    assert_eq!(t.eval("String(log2)"), "true");
}

/// Строка консоли при запрете политикой, снята в Chrome 157.
const POLICY_CONSOLE: &str = "Permissions policy violation: Geolocation access has been blocked because of a permissions policy applied to the \
    current document. See https://crbug.com/414348233 for more details.";

#[test]
fn permissions_policy_refuses_and_reports() {
    let mut t = open("https://a.test/policy", Granted, at(A));
    let got = t.run("geo.getCurrentPosition(ok('a'), err('a'))");
    assert_eq!(got, "a 1 Geolocation has been disabled in this document by permissions policy.");
    assert_eq!(t.page.console_lines(), [("error", POLICY_CONSOLE.to_string())]);
}

/// Кадр чужого источника без `allow`: политика кадра запрещает, хотя главному документу можно и право выдано.
/// Снято в Chrome 157; кадр с `allow` не снят.
#[test]
fn cross_origin_frame_is_refused() {
    let mut t = tab(Granted, at(A));
    let src = "onmessage = e => { log.push(e.data) }; var f = document.createElement('iframe'); f.src = 'https://b.test/ask'; \
        document.documentElement.append(f)";
    let text = "1 Geolocation has been disabled in this document by permissions policy.";
    assert_eq!(t.run(src), format!("id>0 true|a {text}|w {text}"));
    let line = ("error", POLICY_CONSOLE.to_string());
    assert_eq!(t.page.console_lines(), [line.clone(), line]);
}

const FRAME: &str = "var f = document.createElement('iframe'); f.src = '/f'; document.documentElement.append(f)";

/// Снятый кадр: `getCurrentPosition` молчит, `watchPosition` — 0, начатые запросы не отвечают.
#[test]
fn detached_frame() {
    let mut t = tab(Granted, at(A));
    t.run(FRAME);
    let src = "var g = f.contentWindow.navigator.geolocation; g.getCurrentPosition(ok('a'), err('a')); f.remove(); \
        g.getCurrentPosition(ok('b'), err('b')); var id = g.watchPosition(ok('w'), err('w'))";
    assert_eq!(t.run(src), "");
    assert_eq!(t.eval("String(id)"), "0");
    assert_eq!(t.set(at(B)), "");
}

/// Объект ответа — из realm колбэка, а не окна, у которого запрошены координаты.
#[test]
fn position_comes_from_the_callback_realm() {
    let mut t = tab(Granted, at(A));
    t.run(FRAME);
    let src = "f.contentWindow.navigator.geolocation.getCurrentPosition(p => { \
        log.push(p instanceof GeolocationPosition, p instanceof f.contentWindow.GeolocationPosition) })";
    assert_eq!(t.run(src), "true|false");
}

/// Члены словаря читаются по алфавиту, выключенный в Chrome 157 `accuracyMode` странице не виден.
#[test]
fn options_are_read_once_in_order() {
    let mut t = tab(Granted, at(A));
    let src = "var o = new Proxy({}, {get: (_, k) => { reads.push(k) }}), reads = []; geo.getCurrentPosition(() => {}, null, o)";
    t.run(src);
    assert_eq!(t.eval("reads.join()"), "enableHighAccuracy,maximumAge,timeout");
}
