//! Эмуляция DevTools (ADR 059): `setDeviceMetricsOverride` (окно просмотра, плотность, экран
//! и окно по Blink `ScreenMetricsEmulator::Apply`, события `resize`), сброс, медиа
//! (`setEmulatedMedia`), касание, перенос в навигацию через `LoadOptions::emulation`.
//! Исходные значения — из профиля примера, не зашитые строки.
#![forbid(unsafe_code)]

use std::sync::Arc;
use std::time::Duration;
use untra_page::{DeviceMetrics, Emulation, LoadOptions, Page, RunLimits, Url};
use untra_profile::Profile;
use untra_profile::types::{Orientation, OrientationType};

const LIMITS: RunLimits = RunLimits {
    max_tasks: 10_000,
    max_time: Duration::from_secs(5),
};

/// Профиль примера с частотой экрана (кадры — для событий `resize`) и плотностью 2: у переопределений
/// она 1, и видно, что действуют они, а не профиль.
fn profile() -> Profile {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let mut p = untra_profile::load(text).expect("пример профиля");
    p.screen.refresh_rate = Some(60.0);
    p.screen.device_pixel_ratio = 2.0;
    p
}

const STYLE: &str = "<!DOCTYPE html><style>
  @media (max-width: 1000px) { #w { order: 1 } }
  @media (resolution: 1dppx) { #r { order: 2 } }
  @media (device-width: 800px) { #d { order: 3 } }
  @media print { #m { order: 4 } }
  @media (prefers-color-scheme: light) { #c { order: 5 } }
  @media (prefers-reduced-motion: reduce) { #rd { order: 6 } }
  @media (pointer: coarse) and (hover: none) { #t { order: 7 } }
</style><div id=w></div><div id=r></div><div id=d></div><div id=m></div><div id=c></div>
<div id=rd></div><div id=t></div>";

fn load_with(html: &str, p: &Profile, emulation: Emulation) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://example.test/").expect("URL теста")),
        profile: Some(Arc::new(p.clone())),
        emulation: Some(emulation),
        ..LoadOptions::DEFAULT
    };
    Page::load_with(html.as_bytes(), opts).expect("загрузка")
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn order(p: &mut Page, id: &str) -> String {
    ev(p, &format!("getComputedStyle(document.getElementById('{id}')).order"))
}

/// Параметры Playwright по умолчанию: окно 1280×720, плотность 1, экран — размер окна.
fn playwright() -> DeviceMetrics {
    DeviceMetrics {
        width: 1280,
        height: 720,
        device_scale_factor: 1.0,
        screen_width: Some(1280),
        screen_height: Some(720),
        screen_orientation: Some(Orientation { kind: OrientationType::LandscapePrimary, angle: 0 }),
        ..DeviceMetrics::default()
    }
}

const GEOMETRY: &str = "[innerWidth, innerHeight, visualViewport.width, visualViewport.height, devicePixelRatio, \
     screen.width, screen.height, screen.availWidth, screen.availHeight, screen.availLeft, screen.availTop, \
     outerWidth, outerHeight, screenX, screenY].join()";

#[test]
fn desktop_override_like_blink() {
    let p = profile();
    let (s, w) = (&p.screen, &p.screen.window);
    let mut page = load_with("<!DOCTYPE html>", &p, Emulation::NONE);
    page.set_device_metrics_override(playwright()).expect("параметры");
    // Окно браузера на настольной эмуляции — из профиля; доступная область — весь экран.
    let want = format!(
        "1280,720,1280,720,1,1280,720,1280,720,0,0,{},{},{},{}",
        w.outer_width, w.outer_height, w.screen_x, w.screen_y
    );
    assert_eq!(ev(&mut page, GEOMETRY), want);

    // Экран не задан — экран профиля, доступная область — тоже весь экран; плотность 0 — профиль.
    let m = DeviceMetrics { width: 800, height: 600, ..DeviceMetrics::default() };
    page.set_device_metrics_override(m).expect("параметры");
    let want = format!(
        "800,600,800,600,{},{},{},{},{},0,0,{},{},{},{}",
        s.device_pixel_ratio, s.width, s.height, s.width, s.height, w.outer_width, w.outer_height, w.screen_x, w.screen_y
    );
    assert_eq!(ev(&mut page, GEOMETRY), want);

    // Сброс — снова профиль целиком.
    page.clear_device_metrics_override();
    let want = format!(
        "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}",
        w.inner_width,
        w.inner_height,
        w.inner_width,
        w.inner_height,
        s.device_pixel_ratio,
        s.width,
        s.height,
        s.avail_width,
        s.avail_height,
        s.avail_left,
        s.avail_top,
        w.outer_width,
        w.outer_height,
        w.screen_x,
        w.screen_y
    );
    assert_eq!(ev(&mut page, GEOMETRY), want);
}

#[test]
fn mobile_position_scale_and_float_dpr() {
    let p = profile();
    let w = &p.screen.window;
    let mut page = load_with("<!DOCTYPE html>", &p, Emulation::NONE);
    // Мобильная: окно — размер окна просмотра в (0, 0), экран — то же.
    let m = DeviceMetrics {
        width: 390,
        height: 844,
        device_scale_factor: 3.0,
        mobile: true,
        screen_orientation: Some(Orientation { kind: OrientationType::PortraitPrimary, angle: 0 }),
        ..DeviceMetrics::default()
    };
    page.set_device_metrics_override(m).expect("параметры");
    assert_eq!(ev(&mut page, GEOMETRY), "390,844,390,844,3,390,844,390,844,0,0,390,844,0,0");
    assert_eq!(ev(&mut page, "screen.orientation.type"), "portrait-primary");

    // Положение задаёт screenX/screenY; размер 0 — исходный, делённый на масштаб;
    // плотность — `float`, как у Chrome.
    let m = DeviceMetrics {
        device_scale_factor: 1.1,
        scale: Some(2.0),
        screen_width: Some(2000),
        screen_height: Some(1000),
        position_x: Some(10),
        position_y: Some(20),
        ..DeviceMetrics::default()
    };
    page.set_device_metrics_override(m).expect("параметры");
    let half = |v: u32| (f64::from(v) / 2.0).round();
    assert_eq!(
        ev(&mut page, "[innerWidth, innerHeight, devicePixelRatio, screen.width, outerWidth, screenX, screenY].join()"),
        format!(
            "{},{},{},2000,{},10,20",
            half(w.inner_width),
            half(w.inner_height),
            f64::from(1.1f32),
            w.outer_width
        )
    );
}

#[test]
fn invalid_params_keep_state() {
    let p = profile();
    let mut page = load_with("<!DOCTYPE html>", &p, Emulation::NONE);
    let bad = [
        DeviceMetrics { width: -1, ..DeviceMetrics::default() },
        DeviceMetrics { device_scale_factor: -1.0, ..DeviceMetrics::default() },
        DeviceMetrics { scale: Some(0.0), ..DeviceMetrics::default() },
        DeviceMetrics { scale: Some(11.0), ..DeviceMetrics::default() },
        DeviceMetrics { position_x: Some(5), position_y: Some(5), ..DeviceMetrics::default() },
        DeviceMetrics {
            screen_orientation: Some(Orientation { kind: OrientationType::LandscapePrimary, angle: 360 }),
            ..DeviceMetrics::default()
        },
    ];
    for m in bad {
        assert!(page.set_device_metrics_override(m.clone()).is_err(), "{m:?}");
    }
    assert_eq!(page.emulation(), &Emulation::NONE);
    assert_eq!(ev(&mut page, "innerWidth"), p.screen.window.inner_width.to_string());
    assert!(page.set_touch_emulation(true, Some(0)).is_err());
    assert!(page.set_touch_emulation(false, Some(17)).is_err());
}

#[test]
fn resize_events_window_then_visual_viewport() {
    let p = profile();
    let mut page = load_with("<!DOCTYPE html>", &p, Emulation::NONE);
    ev(
        &mut page,
        "window.log = []; addEventListener('resize', e => log.push('window:' + innerWidth + ':' + e.bubbles)); \
         visualViewport.addEventListener('resize', () => log.push('vv:' + visualViewport.width)); 0",
    );
    page.set_device_metrics_override(playwright()).expect("параметры");
    // Событие — в кадре, не синхронно.
    assert_eq!(ev(&mut page, "log.join()"), "");
    page.run_until_idle(LIMITS);
    assert_eq!(ev(&mut page, "log.join()"), "window:1280:false,vv:1280");

    // Только плотность — размер прежний, событий нет.
    page.set_device_metrics_override(DeviceMetrics { device_scale_factor: 2.0, ..playwright() }).expect("параметры");
    page.run_until_idle(LIMITS);
    assert_eq!(ev(&mut page, "log.length"), "2");

    page.clear_device_metrics_override();
    page.run_until_idle(LIMITS);
    let w = p.screen.window.inner_width;
    assert_eq!(ev(&mut page, "log.slice(2).join()"), format!("window:{w}:false,vv:{w}"));
}

#[test]
fn media_queries_follow_overrides() {
    let mut p = profile();
    // Шире порога `max-width: 1000px`: до переопределений не подходит ни один запрос.
    p.screen.window.inner_width = 1200;
    let mut page = load_with(STYLE, &p, Emulation::NONE);
    let ids = ["w", "r", "d", "m", "c", "rd", "t"];
    let all = |page: &mut Page| ids.iter().map(|id| order(page, id)).collect::<Vec<_>>().join(",");
    // Профиль: окно 1200 px, плотность 2, экран 1920, тёмная схема, мышь.
    assert_eq!(all(&mut page), "0,0,0,0,0,0,0");

    let m = DeviceMetrics {
        width: 900,
        height: 600,
        device_scale_factor: 1.0,
        screen_width: Some(800),
        screen_height: Some(600),
        ..DeviceMetrics::default()
    };
    page.set_device_metrics_override(m).expect("параметры");
    assert_eq!(all(&mut page), "1,2,3,0,0,0,0");

    let features = vec![
        ("prefers-color-scheme".to_owned(), " LIGHT ".to_owned()),
        ("prefers-reduced-motion".to_owned(), "reduce".to_owned()),
    ];
    page.set_emulated_media("print", features);
    // У `print` разрешение — 300dpi (Blink `EvalResolution`).
    assert_eq!(all(&mut page), "1,0,3,4,5,6,0");

    // Неверное значение — без переопределения; новый вызов заменяет прежние признаки.
    page.set_emulated_media("", vec![("prefers-color-scheme".to_owned(), "blue".to_owned())]);
    assert_eq!(all(&mut page), "1,2,3,0,0,0,0");

    page.set_touch_emulation(true, Some(5)).expect("касания");
    assert_eq!(all(&mut page), "1,2,3,0,0,0,7");
    assert_eq!(ev(&mut page, "navigator.maxTouchPoints"), "5");
    page.set_touch_emulation(false, None).expect("касания");
    assert_eq!(ev(&mut page, "navigator.maxTouchPoints"), p.navigator.max_touch_points.to_string());

    page.clear_device_metrics_override();
    assert_eq!(all(&mut page), "0,0,0,0,0,0,0");
}

#[test]
fn load_options_apply_before_first_script() {
    let p = profile();
    let mut e = Emulation::NONE;
    e.device_metrics = Some(playwright());
    e.media_type = "print".into();
    e.touch_points = Some(1);
    e.focus = true;
    let html = "<!DOCTYPE html><script>window.first = [innerWidth, devicePixelRatio, screen.width, \
                navigator.maxTouchPoints].join()</script>";
    let mut page = load_with(html, &p, e.clone());
    assert_eq!(ev(&mut page, "first"), "1280,1,1280,1");
    assert_eq!(page.emulation(), &e);
    // Страница и так в фокусе: эмуляция фокуса видимого не меняет.
    assert_eq!(ev(&mut page, "document.hasFocus()"), "true");
    page.set_focus_emulation(false);
    assert!(!page.emulation().focus);
    assert_eq!(ev(&mut page, "document.hasFocus()"), "true");
    drop(page);

    // Новая страница потока без переопределений — снова профиль.
    let mut page = load_with(html, &p, Emulation::NONE);
    assert_eq!(
        ev(&mut page, "first"),
        format!(
            "{},{},{},{}",
            p.screen.window.inner_width, p.screen.device_pixel_ratio, p.screen.width, p.navigator.max_touch_points
        )
    );
}
