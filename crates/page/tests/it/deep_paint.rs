#![forbid(unsafe_code)]
//! Снимок страницы с деревом глубиной 20 000 без боксов.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, ScreenshotParams};

const WINDOWS: &str = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");

/// Точка (5, 5) снимка: до цепочки элементов со стилем `css` — красный блок 10×10.
fn pixel(css: &str) -> [u8; 4] {
    let profile = untra_profile::load(WINDOWS).expect("пример профиля");
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(profile)), ..LoadOptions::DEFAULT };
    crate::testfonts::setup();
    let html = b"<!DOCTYPE html><body style='margin:0'><div style='width:10px;height:10px;background:red'></div>";
    let mut p = Page::load_with(html, opts).expect("загрузка");
    let script = format!(
        "const root = document.createElement('i'); let end = root; root.style = '{css}';
         for (let i = 1; i < 20000; i++) {{ end = end.appendChild(document.createElement('i')); end.style = '{css}'; }}
         end.append('x'); document.body.append(root); root.isConnected"
    );
    assert_eq!(p.evaluate(&script).expect("сценарий"), "true");
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
    let img = p.capture_screenshot_pixels(ScreenshotParams::default()).expect("снимок");
    img.pixel(5, 5).expect("точка")
}

/// [`pixel`] на потоке со стеком 64 МиБ, как у потоков страниц в программе (`untra-cli`, `tabs.rs::STACK`):
/// сборка боксов рекурсивна до предела вложенности. Обход отрисовки на малом стеке (2 МиБ) проверяет
/// `untra-layout`, `tests/layout/paint_walk.rs`.
fn pixel_on_page_stack(css: &'static str) -> [u8; 4] {
    std::thread::Builder::new().stack_size(64 << 20).spawn(move || pixel(css)).expect("поток").join().unwrap()
}

#[test]
fn deep_none() {
    assert_eq!(pixel_on_page_stack("display: none"), [255, 0, 0, 255]);
}

#[test]
fn deep_contents() {
    assert_eq!(pixel_on_page_stack("display: contents"), [255, 0, 0, 255]);
}
