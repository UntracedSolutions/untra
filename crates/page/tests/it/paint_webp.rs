#![forbid(unsafe_code)]
//! WebP на снимке страницы: `img` и `background-image`; обрезанный файл не рисуется (как в Chrome).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use untra_page::{
    DeviceMetrics, LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, ScreenshotParams,
    Url,
};

/// `red3x3-lossless.webp` из тестов Blink: 3×3, в Chrome — сплошной `rgb(254, 0, 0)`.
const RED: &str = "UklGRhwAAABXRUJQVlA4TA8AAAAvAoAAAAcQ9Y/+ByKi/wEA";

#[test]
fn webp_in_img_and_background() {
    let cut = &RED[..40];
    let html = format!(
        "<!DOCTYPE html><body style='margin: 0'>\
         <img src='data:image/webp;base64,{RED}' width='20' height='20' style='display: block'>\
         <div style='width: 20px; height: 20px; background: url(data:image/webp;base64,{RED})'></div>\
         <img src='data:image/webp;base64,{cut}' width='20' height='20' style='display: block'>"
    );
    let profile = untra_profile::load(include_str!("../../../profile/examples/windows-x64-cft157-ref.json"));
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(profile.expect("пример профиля"))),
        // Не `about:blank`: у него в тёмном окне свой холст (`color_scheme::about_blank`).
        url: Some(Url::parse("https://example.test/").expect("URL теста")),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    let m = DeviceMetrics { width: 60, height: 60, device_scale_factor: 1.0, ..DeviceMetrics::default() };
    p.set_device_metrics_override(m).expect("метрики");
    let img = p.capture_screenshot_pixels(ScreenshotParams::default()).expect("снимок");
    assert_eq!(img.pixel(10, 10), Some([254, 0, 0, 255]), "img");
    assert_eq!(img.pixel(10, 30), Some([254, 0, 0, 255]), "фон");
    assert_eq!(img.pixel(30, 10), Some([255, 255, 255, 255]), "рядом");
    assert_eq!(img.pixel(10, 50), Some([255, 255, 255, 255]), "обрезанный");
}

/// Файлы по адресу.
struct Files(HashMap<String, Vec<u8>>);

impl ResourceLoader for Files {
    fn start(&self, request: Request, reply: Reply) {
        reply.send(Ok(Response {
            nav: None,
            status: 200,
            status_text: String::new(),
            headers: vec![("content-type".into(), "image/webp".into())],
            body: self.0.get(request.url.path()).cloned().expect("файл"),
            url: request.url,
            redirects: vec![],
            tainting: Default::default(),
        }));
    }
}

/// События `img` у битых и обрезанных WebP — таблица снята с Chrome 157. Ошибка разбора блоков —
/// `error`; обрезанный файл из сети — `load` с размером, как только он известен, а в `data:`, где
/// все байты приходят сразу, — `error`.
#[test]
fn broken_webp_events_match_chrome() {
    let still = include_bytes!("../../../gfx/tests/data/webp/test3.webp").as_slice();
    let anim = include_bytes!("../../../gfx/tests/data/webp/webp-animated.webp").as_slice();
    let mut vp8x_only = b"RIFF\x16\0\0\0WEBPVP8X\x0a\0\0\0".to_vec();
    vp8x_only.extend([0, 0, 0, 0, 63, 0, 0, 63, 0, 0]);
    let garbage = [b"RIFF\x3a\0\0\0WEBPVP8L\x2d\0\0\0", &still[20..25], &[0xff; 40], &[0]].concat();
    let err = "error 0x0";
    // Имя, файл, событие из сети, событие `data:`.
    let table: &[(&str, &[u8], &str, &str)] = &[
        ("ok", still, "load 64x64", "load 64x64"),
        ("still-14", &still[..14], err, err),
        ("still-20", &still[..20], err, err),
        ("still-25", &still[..25], "load 64x64", err),
        ("still-40", &still[..40], "load 64x64", err),
        ("garbage", &garbage, "load 64x64", "load 64x64"),
        ("vp8x-only", &vp8x_only, err, err),
        ("anim-60", &anim[..60], err, err),
        ("anim-100", &anim[..100], err, err),
        ("anim-200", &anim[..200], "load 11x29", err),
        ("anim-339", &anim[..339], "load 11x29", err),
        ("invalid", include_bytes!("../data/webp/invalid-animated-webp.webp"), err, err),
        ("invalid3", include_bytes!("../data/webp/invalid-animated-webp3.webp"), err, err),
        ("truncated", include_bytes!("../data/webp/truncated.webp"), "load 483x258", "load 483x258"),
        ("half", include_bytes!("../data/webp/x-cut-half.webp"), "load 128x128", err),
    ];
    let script: String = table.iter().map(|(name, body, ..)| {
        let hex: String = body.iter().map(|b| format!("%{b:02x}")).collect();
        format!("go('{name} net', '/{name}'); go('{name} data', 'data:image/webp,{hex}');")
    }).collect();
    let html = format!(
        "<!DOCTYPE html><script>const log = {{}}; const go = (k, u) => {{ const i = new Image; \
         i.onload = i.onerror = e => {{ log[k] = `${{e.type}} ${{i.naturalWidth}}x${{i.naturalHeight}}`; }}; \
         i.src = u; }}; {script}</script>"
    );
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").unwrap()),
        loader: Some(Arc::new(Files(table.iter().map(|(n, b, ..)| (format!("/{n}"), b.to_vec())).collect()))),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    let mut bad = Vec::new();
    for (name, _, net, data) in table {
        for (how, want) in [("net", net), ("data", data)] {
            let got = p.evaluate(&format!("log['{name} {how}']")).expect("журнал");
            if got != *want {
                bad.push(format!("{name} {how}: {got}, в Chrome {want}"));
            }
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}
