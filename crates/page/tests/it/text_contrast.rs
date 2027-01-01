#![forbid(unsafe_code)]
//! `fonts.text_contrast` и `fonts.text_gamma` профиля Windows: пиксели текста холста, `OffscreenCanvas` в воркере и снимка
//! страницы. Текст чёрный: на белый контраст не действует.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{DeviceMetrics, LoadOptions, Page, RunLimits, ScreenshotParams, Url};

const HTML: &str = "<!DOCTYPE html><meta charset=utf-8><style>body { margin: 8px; font: 15px Arial; color: #000 }</style>\
    <p>Cwm fjordbank glyphs vext quiz</p>";

/// Рисует на холсте `c`; ответ — все байты `getImageData`.
const DRAW: &str = "const x=c.getContext('2d'); x.font='15px Arial'; x.fillText('Cwm fjordbank glyphs vext quiz',2,20);
    return x.getImageData(0,0,120,30).data.join();";

/// Прочитанное сайтом и снимок.
#[derive(PartialEq)]
struct Seen {
    canvas: String,
    worker: String,
    shot: Vec<u8>,
}

/// Текст эталонного профиля с записанными полями раздела `fonts`.
fn profile_text(fields: &[(&str, Option<f64>)]) -> String {
    const LAST: &str = "\"subpixel_positioning\": true";
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    assert_eq!(text.matches(LAST).count(), 1);
    let set: String = fields.iter().filter_map(|(name, v)| v.map(|v| format!(", \"{name}\": {v}"))).collect();
    text.replace(LAST, &format!("{LAST}{set}"))
}

fn load(contrast: Option<f64>, gamma: Option<f64>) -> Page {
    let text = profile_text(&[("text_contrast", contrast), ("text_gamma", gamma)]);
    let profile = untra_profile::load(&text).expect("профиль");
    let opts = LoadOptions {
        url: Some(Url::parse("https://a.test/dir/page.html").expect("URL")),
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    crate::testfonts::setup();
    Page::load_with(HTML.as_bytes(), opts).expect("загрузка")
}

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
}

fn read(p: &mut Page) -> Seen {
    let mut ev = |src: &str| {
        let v = p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"));
        idle(p);
        v
    };
    let canvas = ev(&format!(
        "(()=>{{ const c=document.createElement('canvas'); c.width=120; c.height=30; {DRAW} }})()"
    ));
    let src = format!("{:?}", format!("postMessage((()=>{{ const c=new OffscreenCanvas(120,30); {DRAW} }})());"));
    ev(&format!(
        "window.out='нет'; {{ const w=new Worker(URL.createObjectURL(new Blob([{src}],{{type:'text/javascript'}})));
         w.onmessage=e=>{{ out=e.data; w.terminate(); }}; w.onerror=e=>{{ out='ошибка '+e.message; }}; }} 0"
    ));
    let worker = ev("out");
    p.set_device_metrics_override(DeviceMetrics { width: 300, height: 60, device_scale_factor: 1.0, ..DeviceMetrics::default() })
        .expect("метрики");
    let shot = p.capture_screenshot_pixels(ScreenshotParams::default()).expect("снимок").rgba;
    Seen { canvas, worker, shot }
}

/// Чтение дважды на одной странице и ещё раз на новой — одно и то же, воркер — как окно.
#[track_caller]
fn seen(contrast: Option<f64>, gamma: Option<f64>) -> Seen {
    let what = format!("{contrast:?} {gamma:?}");
    let mut p = load(contrast, gamma);
    let first = read(&mut p);
    assert_eq!(first.canvas.split(',').count(), 120 * 30 * 4, "{what}");
    assert!(first.canvas.split(',').any(|v| v != "0"), "{what}: холст пуст");
    assert!(first.shot.chunks(4).any(|c| c[0] < 128), "{what}: на снимке нет текста");
    assert!(first.worker == first.canvas, "{what}: воркер отличается от окна");
    assert!(read(&mut p) == first, "{what}: второе чтение другое");
    // Страница на потоке одна: движок держит на нём один изолят.
    drop(p);
    assert!(read(&mut load(contrast, gamma)) == first, "{what}: новая страница другая");
    first
}

#[test]
fn profile_contrast_and_gamma_reach_canvas_worker_and_page() {
    let base = seen(None, None);
    assert!(seen(Some(1.0), Some(0.0)) == base, "без полей — контраст 1.0 и кривая sRGB");
    let contrast = seen(Some(0.2), None);
    let gamma = seen(None, Some(2.2));
    for (what, a, b) in [("контраст", &contrast, &base), ("гамма", &gamma, &base), ("гамма и контраст", &gamma, &contrast)] {
        assert!(a.canvas != b.canvas, "{what}: холст не изменился");
        assert!(a.shot != b.shot, "{what}: снимок не изменился");
    }
}

/// Пределы значений — из схемы, той же проверкой, что при запуске (`check_format`).
#[test]
fn out_of_range_values_are_refused() {
    for (name, value, ok) in [
        ("text_contrast", 0.0, true),
        ("text_contrast", 1.0, true),
        ("text_contrast", 1.01, false),
        ("text_contrast", -0.01, false),
        ("text_gamma", 0.0, true),
        ("text_gamma", 3.99, true),
        ("text_gamma", 4.0, false),
        ("text_gamma", -0.01, false),
    ] {
        let found = untra_profile::check_format(&profile_text(&[(name, Some(value))]), None).violations;
        assert_eq!(found.is_empty(), ok, "{name} {value}: {found:?}");
    }
}
