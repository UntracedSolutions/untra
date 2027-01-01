#![forbid(unsafe_code)]
//! Снимок страницы (`Page::capture_screenshot`, ADR 064): пиксели простых страниц — фон холста,
//! рамка, текст, непрозрачность, прокрутка, `position: fixed`, область и масштаб, форматы и
//! ошибки параметров. Профиль windows-x64; окно, где не сказано иное, —
//! 200×100 при плотности 1 (`Emulation.setDeviceMetricsOverride`).

use std::sync::Arc;
use std::time::Duration;
use untra_page::{
    ClipRect, DeviceMetrics, LoadOptions, Page, Reply, Request, ResourceLoader, Response, Rgba, RunLimits, RunOutcome,
    ScreenshotError, ScreenshotFormat, ScreenshotImage, ScreenshotParams, Url,
};

const WINDOWS: &str = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
const LINUX: &str = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");

fn profile(text: &str) -> untra_profile::Profile {
    untra_profile::load(text).expect("пример профиля")
}

fn load_raw_with(html: &str, profile: untra_profile::Profile) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        // Не `about:blank`: у него в тёмном окне свой холст (`color_scheme::about_blank`).
        url: Some(Url::parse("https://example.test/").expect("URL теста")),
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    crate::testfonts::setup();
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    p
}

fn load(html: &str) -> Page {
    load_with(html, profile(WINDOWS))
}

fn load_with(html: &str, profile: untra_profile::Profile) -> Page {
    let mut p = load_raw_with(html, profile);
    let m = DeviceMetrics { width: 200, height: 100, device_scale_factor: 1.0, ..DeviceMetrics::default() };
    p.set_device_metrics_override(m).expect("метрики");
    p
}

/// Заголовок PNG: ширина, высота, тип цвета (`IHDR`).
fn png_header(png: &[u8]) -> (u32, u32, u8) {
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n", "подпись PNG");
    assert_eq!(&png[12..16], b"IHDR");
    let w = u32::from_be_bytes(png[16..20].try_into().unwrap());
    let h = u32::from_be_bytes(png[20..24].try_into().unwrap());
    (w, h, png[25])
}

/// Пиксели снимка с проверкой, что PNG тех же параметров того же размера.
fn shot(p: &mut Page, params: ScreenshotParams) -> Image {
    let img = p.capture_screenshot_pixels(params).expect("снимок");
    let png = p.capture_screenshot(params).expect("PNG");
    let (w, h, _) = png_header(&png);
    assert_eq!((w, h), (img.width, img.height));
    Image(img)
}

struct Image(ScreenshotImage);

impl std::ops::Deref for Image {
    type Target = ScreenshotImage;
    fn deref(&self) -> &ScreenshotImage {
        &self.0
    }
}

impl Image {
    fn at(&self, x: u32, y: u32) -> [u8; 4] {
        self.0.pixel(x, y).expect("пиксель в изображении")
    }
}

const WHITE: [u8; 4] = [255, 255, 255, 255];

#[test]
fn viewport_white_by_default() {
    let mut p = load("<!DOCTYPE html><body>");
    let img = shot(&mut p, ScreenshotParams::default());
    assert_eq!((img.width, img.height), (200, 100));
    assert_eq!(img.at(0, 0), WHITE);
    assert_eq!(img.at(199, 99), WHITE);
}

#[test]
fn canvas_background_from_body() {
    let mut p = load("<!DOCTYPE html><body style='background-color: rgb(0, 128, 0)'>");
    let img = shot(&mut p, ScreenshotParams::default());
    // Фон `body` переходит на холст: всё окно, включая поле `body`.
    assert_eq!(img.at(0, 0), [0, 128, 0, 255]);
    assert_eq!(img.at(199, 99), [0, 128, 0, 255]);
}

#[test]
fn transparent_background_override() {
    let mut p = load("<!DOCTYPE html><body style='margin: 0'><div style='width: 10px; height: 10px; background-color: rgb(255, 0, 0)'></div>");
    let params = ScreenshotParams { background_override: Some(Rgba::new(0, 0, 0, 0)), ..ScreenshotParams::default() };
    let img = shot(&mut p, params);
    assert_eq!(png_header(&p.capture_screenshot(params).unwrap()).2, 6, "PNG с альфой (RGBA)");
    assert_eq!(img.at(50, 50)[3], 0);
    assert_eq!(img.at(5, 5), [255, 0, 0, 255]);
}

#[test]
fn border_and_background_boxes() {
    let mut p = load(
        "<!DOCTYPE html><body style='margin: 0'><div style='width: 20px; height: 20px; \
         border: 4px solid rgb(255, 0, 0); background-color: rgb(0, 0, 255)'></div>",
    );
    let img = shot(&mut p, ScreenshotParams::default());
    assert_eq!(img.at(1, 1), [255, 0, 0, 255]);
    assert_eq!(img.at(26, 26), [255, 0, 0, 255]);
    assert_eq!(img.at(14, 14), [0, 0, 255, 255]);
    assert_eq!(img.at(29, 29), WHITE);
}

/// Профиль с шрифтами ОС хоста: шрифты ищутся в системе (`untra-gfx`, только семейства профиля),
/// а ворота на linux гоняются с профилем windows-x64, шрифтов которого (`Times New Roman` и т. п.)
/// на хосте нет — строка не замерялась бы и не рисовалась. Признаки и всё прочее — windows-x64;
/// на linux раздел `fonts` — из профиля linux-x64 (его семейства на хосте есть).
fn profile_with_host_fonts() -> untra_profile::Profile {
    let mut p = profile(WINDOWS);
    if crate::testfonts::host_has_linux_fonts() {
        p.fonts = profile(LINUX).fonts;
    }
    p
}

#[test]
fn text_is_drawn() {
    let html = "<!DOCTYPE html><body style='margin: 0'><p style='margin: 0; font-size: 40px'>Hello</p>";
    let mut p = load_with(html, profile_with_host_fonts());
    let img = shot(&mut p, ScreenshotParams::default());
    let inked = (0..50).flat_map(|y| (0..200).map(move |x| (x, y))).filter(|&(x, y)| img.at(x, y) != WHITE).count();
    assert!(inked > 50, "текст не нарисован: {inked} пикселей");
    // Ниже строки текста — пусто.
    assert!((60..100).all(|y| (0..200).all(|x| img.at(x, y) == WHITE)));
}

/// Отдаёт тестовую гарнитуру KaTeX Main (латиница без кириллицы) на любой запрос.
struct FontServer;

impl ResourceLoader for FontServer {
    fn start(&self, request: Request, reply: Reply) {
        reply.send(Ok(Response {
            status: 200,
            headers: vec![("content-type".into(), "font/woff2".into())],
            body: include_bytes!("../../../gfx/tests/data/webfont/KaTeX_Main-Regular.woff2").to_vec(),
            url: request.url,
            redirects: vec![],
            status_text: String::new(),
            tainting: Default::default(),
            nav: None,
        }));
    }
}

/// Закрашенная часть снимка строки `text` шрифтом `family`: ширина и пиксели.
fn ink(text: &str, family: &str) -> (u32, Vec<[u8; 4]>) {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("URL")),
        loader: Some(Arc::new(FontServer)),
        profile: Some(Arc::new(profile_with_host_fonts())),
        ..LoadOptions::DEFAULT
    };
    let html = format!(
        "<!DOCTYPE html><style>@font-face {{ font-family: k; src: url(/k.woff2) }}</style>\
         <body style='margin: 0'><p style='margin: 0; font: 40px {family}'>{text}</p>"
    );
    crate::testfonts::setup();
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    let m = DeviceMetrics { width: 200, height: 100, device_scale_factor: 1.0, ..DeviceMetrics::default() };
    p.set_device_metrics_override(m).expect("метрики");
    let img = shot(&mut p, ScreenshotParams::default());
    let inked: Vec<(u32, u32)> =
        (0..100).flat_map(|y| (0..200).map(move |x| (x, y))).filter(|&(x, y)| img.at(x, y) != WHITE).collect();
    let x = inked.iter().map(|p| p.0);
    let y = inked.iter().map(|p| p.1);
    let (x0, x1) = (x.clone().min().expect("строка нарисована"), x.max().unwrap());
    let (y0, y1) = (y.clone().min().unwrap(), y.max().unwrap());
    (x1 - x0 + 1, (y0..=y1).flat_map(|y| (x0..=x1).map(move |x| (x, y))).map(|(x, y)| img.at(x, y)).collect())
}

/// Строка рисуется теми же шрифтами, которыми её мерила раскладка: грань `@font-face`, а символ
/// без глифа в ней — запасным шрифтом, а не `.notdef` первого.
#[test]
fn text_uses_web_and_fallback_fonts() {
    let host = profile_with_host_fonts().fonts.defaults.sans_serif;
    let list = format!("k, \"{host}\"").replace('"', "&quot;");
    let host = format!("&quot;{host}&quot;");
    let web = ink("A", &list);
    assert_ne!(web, ink("A", &host), "латиница — гранью документа");
    let cyrillic = ink("Ж", &list);
    assert_eq!(cyrillic, ink("Ж", &host), "кириллица — запасным шрифтом");
    // Отрезки одной строки идут друг за другом, а не внахлёст.
    assert!(ink("AЖ", &list).0 + 8 > web.0 + cyrillic.0);
}

#[test]
fn opacity_group() {
    let mut p = load(
        "<!DOCTYPE html><body style='margin: 0'><div style='width: 20px; height: 20px; \
         background-color: rgb(0, 0, 255); opacity: 0.5'></div>",
    );
    let img = shot(&mut p, ScreenshotParams::default());
    let [r, g, b, a] = img.at(10, 10);
    assert!((126..=129).contains(&r) && (126..=129).contains(&g), "{r} {g}");
    assert_eq!((b, a), (255, 255));
}

#[test]
fn clip_and_scale_size() {
    let mut p = load("<!DOCTYPE html><body style='margin: 0'><div style='width: 20px; height: 20px; background-color: rgb(255, 0, 0)'></div>");
    let params = ScreenshotParams { clip: Some(ClipRect::new(10.0, 10.0, 30.0, 20.0)), scale: 2.0, ..ScreenshotParams::default() };
    let img = shot(&mut p, params);
    assert_eq!((img.width, img.height), (60, 40));
    // Документные (10, 10)–(20, 20) — красные: в снимке (0, 0)–(20, 20).
    assert_eq!(img.at(0, 0), [255, 0, 0, 255]);
    assert_eq!(img.at(19, 19), [255, 0, 0, 255]);
    assert_eq!(img.at(21, 21), WHITE);
}

#[test]
fn device_pixel_ratio_multiplies_size() {
    // Плотность 2 и окно 1200×657 заданы явно: у примера плотность 1, умножения не видно.
    let mut hidpi = profile(WINDOWS);
    hidpi.screen.device_pixel_ratio = 2.0;
    (hidpi.screen.window.inner_width, hidpi.screen.window.inner_height) = (1200, 657);
    let mut p = load_raw_with("<!DOCTYPE html><body>", hidpi);
    let params = ScreenshotParams { clip: Some(ClipRect::new(0.0, 0.0, 10.0, 5.0)), ..ScreenshotParams::default() };
    let img = shot(&mut p, params);
    assert_eq!((img.width, img.height), (20, 10));
    let img = shot(&mut p, ScreenshotParams::default());
    assert_eq!((img.width, img.height), (2400, 1314));
}

#[test]
fn jpeg_and_invalid_params() {
    let mut p = load("<!DOCTYPE html><body>");
    let jpeg = p.capture_screenshot(ScreenshotParams { format: ScreenshotFormat::Jpeg { quality: 80 }, ..ScreenshotParams::default() });
    assert_eq!(&jpeg.expect("JPEG")[..2], [0xFF, 0xD8]);
    let bad = [
        ScreenshotParams { format: ScreenshotFormat::Jpeg { quality: 101 }, ..ScreenshotParams::default() },
        ScreenshotParams { scale: 0.0, ..ScreenshotParams::default() },
        ScreenshotParams { clip: Some(ClipRect::new(0.0, 0.0, 0.0, 10.0)), ..ScreenshotParams::default() },
        ScreenshotParams { clip: Some(ClipRect::new(0.0, 0.0, 10.0, -1.0)), ..ScreenshotParams::default() },
    ];
    for params in bad {
        assert_eq!(p.capture_screenshot(params), Err(ScreenshotError::InvalidParams), "{params:?}");
    }
    let huge = ScreenshotParams { clip: Some(ClipRect::new(0.0, 0.0, 100_000.0, 10.0)), ..ScreenshotParams::default() };
    assert!(matches!(p.capture_screenshot(huge), Err(ScreenshotError::TooLarge { .. })));
}

const SCROLLED: &str = "<!DOCTYPE html><body style='margin: 0'><div style='height: 300px'></div>\
    <div style='height: 50px; background-color: rgb(255, 0, 0)'></div><div style='height: 2000px'></div>\
    <div style='position: fixed; left: 0; top: 0; width: 10px; height: 10px; background-color: rgb(0, 0, 255)'></div>";

#[test]
fn scroll_moves_content_not_fixed() {
    let mut p = load(SCROLLED);
    let img = shot(&mut p, ScreenshotParams::default());
    assert_eq!(img.at(50, 5), WHITE);
    assert_eq!(img.at(2, 2), [0, 0, 255, 255]);
    assert_eq!(p.scroll_window_to(None, Some(300.0)), (0, 300));
    let img = shot(&mut p, ScreenshotParams::default());
    assert_eq!(img.at(50, 5), [255, 0, 0, 255]);
    assert_eq!(img.at(50, 49), [255, 0, 0, 255]);
    assert_eq!(img.at(50, 51), WHITE);
    assert_eq!(img.at(2, 2), [0, 0, 255, 255], "fixed — на месте в окне");
}

#[test]
fn beyond_viewport_whole_document() {
    let mut p = load(SCROLLED);
    p.scroll_window_to(None, Some(300.0));
    let params = ScreenshotParams { capture_beyond_viewport: true, ..ScreenshotParams::default() };
    let img = shot(&mut p, params);
    assert_eq!((img.width, img.height), (200, 2350));
    assert_eq!(img.at(50, 299), WHITE);
    assert_eq!(img.at(50, 300), [255, 0, 0, 255]);
    assert_eq!(img.at(2, 2), [0, 0, 255, 255]);
    assert_eq!(img.at(2, 302), [255, 0, 0, 255]);
    // Прокрутка окна после снимка — прежняя.
    assert_eq!(p.evaluate("scrollY").unwrap(), "300");
}

/// Тёмные пиксели внутри поля 200×60 у верхнего левого угла окна (рамки и отступов у поля нет).
fn field_ink(p: &mut Page) -> usize {
    let img = shot(p, ScreenshotParams::default());
    (5..55).flat_map(|y| (5..195).map(move |x| (x, y))).filter(|&(x, y)| img.at(x, y)[0] < 128).count()
}

const FIELD: &str = "display: block; box-sizing: border-box; width: 200px; height: 60px; margin: 0; border: 0; \
     padding: 0; outline: none; appearance: none; background: white; color: black; font: 40px sans-serif";

/// Текст поля на снимке — живое значение, а не атрибуты: `.value` из скрипта и `Input.insertText`
/// у `input`, `selectedIndex` у `select` (`LTree::control` → `layout::control_with`).
#[test]
fn field_text_from_live_state() {
    let html = format!(
        "<!DOCTYPE html><body style='margin: 0'><input id=f value='' style='{FIELD}'>\
         <select id=s style='{FIELD}; display: none'><option></option><option>WW</option></select>"
    );
    let mut p = load_with(&html, profile_with_host_fonts());
    assert_eq!(field_ink(&mut p), 0, "пустое поле");
    p.evaluate("var f = document.getElementById('f'); f.value = 'WW'").unwrap();
    assert!(field_ink(&mut p) > 50, ".value не нарисован");
    p.evaluate("var f = document.getElementById('f'); f.value = ''; f.focus()").unwrap();
    assert_eq!(field_ink(&mut p), 0, "значение сброшено");
    p.insert_text("WW");
    assert_eq!(p.evaluate("var f = document.getElementById('f'); f.value").unwrap(), "WW");
    assert!(field_ink(&mut p) > 50, "Input.insertText не нарисован");
    p.evaluate("var f = document.getElementById('f'); f.remove(); document.getElementById('s').style.display = 'block'").unwrap();
    assert_eq!(field_ink(&mut p), 0, "пустой первый пункт");
    p.evaluate("document.getElementById('s').selectedIndex = 1").unwrap();
    assert!(field_ink(&mut p) > 50, "selectedIndex не нарисован");
}
