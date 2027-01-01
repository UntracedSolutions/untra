#![forbid(unsafe_code)]
//! Картинки на снимке страницы (`Page::capture_screenshot`): SVG в `img` (как значок Hacker News
//! `y18.svg`), значки через `mask-image` и `background-image` с SVG в `data:` (как значки
//! Википедии), растровые `img` с `object-fit` и плитки фона (как картинки статей Хабра).
//! Окно 200×100 при плотности 1, ресурсы — из памяти.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{
    DeviceMetrics, LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, RunOutcome, ScreenshotImage,
    ScreenshotParams, Tainting, Url,
};

/// Значок Hacker News (`y18.svg`): оранжевый квадрат с белой «Y».
const Y18: &str = r##"<svg height="18" viewBox="4 4 188 188" width="18" xmlns="http://www.w3.org/2000/svg"><path d="m4 4h188v188h-188z" fill="#f60"/><path d="m73.2521756 45.01 22.7478244 47.39130083 22.7478244-47.39130083h19.56569631l-34.32352071 64.48661468v41.49338532h-15.98v-41.49338532l-34.32352071-64.48661468z" fill="#fff"/></svg>"##;

/// PNG 4×2, сплошной `rgb(0, 128, 255)`.
const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAQAAAACCAIAAADwyuo0AAAAD0lEQVR4nGNgaPiPQMgcAJO6C/kR1rgoAAAAAElFTkSuQmCC";

const WHITE: [u8; 4] = [255, 255, 255, 255];
const BLUE: [u8; 4] = [0, 128, 255, 255];

struct Server;

impl ResourceLoader for Server {
    fn start(&self, request: Request, reply: Reply) {
        let (ty, body) = match request.url.path() {
            "/y18.svg" => ("image/svg+xml", Y18.as_bytes().to_vec()),
            "/a.png" => ("image/png", base64(PNG)),
            _ => ("text/plain", Vec::new()),
        };
        let status = if body.is_empty() { 404 } else { 200 };
        let url = request.url.clone();
        reply.send(Ok(Response {
            status,
            headers: vec![("content-type".into(), ty.into())],
            body,
            url,
            redirects: vec![],
            status_text: String::new(),
            tainting: Tainting::Basic,
            nav: None,
        }));
    }
}

fn base64(s: &str) -> Vec<u8> {
    let val = |c: u8| match c {
        b'A'..=b'Z' => c - b'A',
        b'a'..=b'z' => c - b'a' + 26,
        b'0'..=b'9' => c - b'0' + 52,
        b'+' => 62,
        _ => 63,
    };
    let bits: Vec<u8> = s.bytes().filter(|&c| c != b'=').map(val).collect();
    bits.chunks(4)
        .flat_map(|q| {
            let n = q.iter().enumerate().fold(0u32, |n, (i, &v)| n | (u32::from(v) << (18 - 6 * i)));
            n.to_be_bytes()[1..q.len()].to_vec()
        })
        .collect()
}

fn load(body: &str) -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/page.html").unwrap()),
        loader: Some(Arc::new(Server)),
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    let html = format!("<!DOCTYPE html><body style='margin: 0'>{body}");
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    let m = DeviceMetrics { width: 200, height: 100, device_scale_factor: 1.0, ..DeviceMetrics::default() };
    p.set_device_metrics_override(m).expect("метрики");
    p
}

/// Снимок окна; PNG того же снимка — в `CARGO_TARGET_TMPDIR/paint_images/<name>.png` (сравнение
/// глазами с Chrome).
fn shot(p: &mut Page, name: &str) -> ScreenshotImage {
    let png = p.capture_screenshot(ScreenshotParams::default()).expect("снимок PNG");
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("paint_images");
    std::fs::create_dir_all(&dir).expect("каталог снимков");
    std::fs::write(dir.join(format!("{name}.png")), png).expect("запись снимка");
    p.capture_screenshot_pixels(ScreenshotParams::default()).expect("снимок")
}

fn at(img: &ScreenshotImage, x: u32, y: u32) -> [u8; 4] {
    img.pixel(x, y).expect("пиксель в изображении")
}

/// SVG-документ в `img`: рисуется с размером бокса (Blink `SVGImage::DrawForContainer`).
#[test]
fn svg_in_img() {
    let mut p = load("<img src='/y18.svg' width='18' height='18' style='display: block'>");
    let img = shot(&mut p, "svg_in_img");
    assert_eq!(at(&img, 1, 1), [255, 102, 0, 255]);
    assert_eq!(at(&img, 16, 16), [255, 102, 0, 255]);
    // Ножка «Y»: x 88–104, y 109–151 в `viewBox` → 8,0–9,6 и 10,0–14,1 пикселя.
    let stem = at(&img, 8, 12);
    assert!(stem[0] == 255 && stem[1] > 230 && stem[2] > 230, "белая ножка: {stem:?}");
    assert_eq!(at(&img, 20, 5), WHITE);
}

/// Встроенный `<svg>` (Blink `LayoutSVGRoot`): значок из спрайта документа (`use` → `symbol` в
/// скрытом `<svg>`), `fill: currentColor` из CSS элемента; второй — фигура с атрибутом `fill`.
#[test]
fn inline_svg_sprite_and_current_color() {
    let mut p = load(
        "<svg style='display: none'><symbol id='i' viewBox='0 0 10 10'><path d='M0 0h5v10H0z'/></symbol></svg>\
         <div style='color: rgb(0, 128, 0)'><svg width='20' height='20' style='display: block; fill: currentColor'>\
         <use href='#i'/></svg></div>\
         <svg width='20' height='10' style='display: block'><rect width='10' height='10' fill='red'/></svg>",
    );
    let img = shot(&mut p, "inline_svg_sprite_and_current_color");
    assert_eq!(at(&img, 5, 10), [0, 128, 0, 255]);
    assert_eq!(at(&img, 15, 10), WHITE);
    assert_eq!(at(&img, 5, 25), [255, 0, 0, 255]);
    assert_eq!(at(&img, 15, 25), WHITE);
}

/// Значок маской (`mask-image` с SVG в `data:`) поверх `background-color`, как значки Википедии.
#[test]
fn mask_image_icon() {
    let svg = "data:image/svg+xml,%3Csvg xmlns=%27http://www.w3.org/2000/svg%27 width=%2720%27 height=%2720%27%3E%3Cpath d=%27M0 0h10v20H0z%27/%3E%3C/svg%3E";
    let mut p = load(&format!(
        "<div style='width: 20px; height: 20px; background-color: rgb(32, 33, 34); mask-image: url(\"{svg}\"); \
         mask-repeat: no-repeat'></div>\
         <div style='width: 20px; height: 20px; background-color: rgb(32, 33, 34); \
         -webkit-mask: url(\"{svg}\") no-repeat center / 10px'></div>"
    ));
    let img = shot(&mut p, "mask_image_icon");
    assert_eq!(at(&img, 5, 10), [32, 33, 34, 255]);
    assert_eq!(at(&img, 15, 10), WHITE);
    // Значок 10×10 по центру второго бокса: тёмная — левая половина, 5–10 по x, 25–35 по y.
    assert_eq!(at(&img, 7, 30), [32, 33, 34, 255]);
    assert_eq!(at(&img, 12, 30), WHITE);
    assert_eq!(at(&img, 7, 22), WHITE);
}

/// `background-image` с SVG в `data:` без повтора.
#[test]
fn background_svg_no_repeat() {
    let svg = "data:image/svg+xml,%3Csvg xmlns=%27http://www.w3.org/2000/svg%27 width=%2710%27 height=%2710%27%3E%3Crect width=%2710%27 height=%2710%27 fill=%27red%27/%3E%3C/svg%3E";
    let mut p = load(&format!(
        "<div style='width: 40px; height: 20px; background: url(\"{svg}\") no-repeat right bottom'></div>"
    ));
    let img = shot(&mut p, "background_svg_no_repeat");
    assert_eq!(at(&img, 35, 15), [255, 0, 0, 255]);
    assert_eq!(at(&img, 5, 5), WHITE);
    assert_eq!(at(&img, 35, 5), WHITE);
}

/// Растровые `img` (PNG): размер из атрибутов, `object-fit: contain` — по центру поля содержимого.
#[test]
fn raster_img_and_object_fit() {
    let mut p = load(
        "<img src='/a.png' width='40' height='20' style='display: block'>\
         <img src='/a.png' width='40' height='40' style='display: block; object-fit: contain'>",
    );
    let img = shot(&mut p, "raster_img_and_object_fit");
    assert_eq!(at(&img, 2, 2), BLUE);
    assert_eq!(at(&img, 37, 17), BLUE);
    // Второй: 40×20 в 40×40 — полосы по 10 сверху и снизу.
    assert_eq!(at(&img, 20, 25), WHITE);
    assert_eq!(at(&img, 20, 40), BLUE);
    assert_eq!(at(&img, 20, 55), WHITE);
}

/// Плитки фона из PNG: `background-size` и повтор по x.
#[test]
fn background_png_tiles() {
    let mut p = load("<div style='width: 50px; height: 20px; background: url(/a.png) repeat-x 0 0 / 8px 4px'></div>");
    let img = shot(&mut p, "background_png_tiles");
    assert_eq!(at(&img, 1, 1), BLUE);
    assert_eq!(at(&img, 45, 2), BLUE);
    assert_eq!(at(&img, 45, 10), WHITE);
}


/// Цель `use` — цепочка из 20 000 вложенных `g`, построенная скриптом в скрытом `<svg>` (глубина
/// DOM из скрипта не ограничена): дерево SVG из DOM собирается, обходится и освобождается без
/// рекурсии, снимок без переполнения стека. Цепочка пустая — рисовать в ней нечего ни Chrome, ни нам.
#[test]
fn inline_svg_deep_dom_tree() {
    let mut p = load(
        "<svg style='display: none'><defs id='h'></defs></svg>\
         <svg width='20' height='20' style='display: block'><rect width='10' height='10' fill='red'/><use href='#d'/></svg>\
         <script>const NS = 'http://www.w3.org/2000/svg'; let e = document.createElementNS(NS, 'g');\
         for (let i = 0; i < 20000; i++) { const g = document.createElementNS(NS, 'g'); g.appendChild(e); e = g; }\
         e.id = 'd'; document.getElementById('h').appendChild(e);</script>",
    );
    let img = shot(&mut p, "inline_svg_deep_dom_tree");
    assert_eq!(at(&img, 5, 5), [255, 0, 0, 255]);
    assert_eq!(at(&img, 15, 5), WHITE);
}
