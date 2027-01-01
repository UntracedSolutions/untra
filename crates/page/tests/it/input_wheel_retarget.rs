#![forbid(unsafe_code)]
//! Цель прокрутки колеса после неотменённого блокирующего `wheel`: составитель ищет её заново по
//! точке (cc `InputHandler::ScrollBegin` → `HitTestScrollNode` → `FindNodeToLatch`,
//! cc/input/input_handler.cc:242,263), а не по цели события. Профиль windows-x64 (окно 929×861),
//! виртуальные часы.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, RunOutcome, WheelInput};

fn load(html: &str) -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(profile)), ..LoadOptions::DEFAULT };
    let doc = format!("<!DOCTYPE html><style>body {{ margin: 0 }}</style>{html}");
    let mut p = Page::load_with(doc.as_bytes(), opts).expect("загрузка");
    idle(&mut p);
    p
}

fn idle(p: &mut Page) {
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn wheel_down(p: &mut Page, x: f64, y: f64) -> bool {
    let input = WheelInput { x, y, delta_x: 0.0, delta_y: 100.0, ticks_x: 0.0, ticks_y: -1.0, modifiers: 0, buttons: 0 };
    let moved = p.dispatch_wheel(&input);
    idle(p);
    moved
}

/// Два контейнера прокрутки в одной точке; блокирующий слушатель снимает верхний (цель `wheel` —
/// его содержимое). Под точкой теперь нижний контейнер: крутится он, окно стоит.
#[test]
fn wheel_removed_target_scrolls_scroller_under_point() {
    let mut p = load(
        "<div id=low style='position:absolute;left:0;top:0;width:200px;height:100px;overflow:auto'>\
         <div style='height:1000px'></div></div>\
         <div id=up style='position:absolute;left:0;top:0;width:200px;height:100px;overflow:auto'>\
         <div id=in style='height:1000px'></div></div><div style='height:3000px'></div>\
         <script>var t = []; addEventListener('wheel', e => { t.push(e.target.id); up.remove(); }, \
         { passive: false })</script>",
    );
    assert!(wheel_down(&mut p, 50.0, 50.0));
    assert_eq!(ev(&mut p, "t + ':' + low.scrollTop + ',' + scrollY"), "in:100,0");
}

/// Снятый контейнер прокрутки открыл под точкой простой блок: прокручиваемого под точкой нет —
/// крутится окно (cc `HitTestScrollNode`: ни одного прокрутчика — узел окна, :1886-1897).
#[test]
fn wheel_removed_target_nothing_under_point_scrolls_window() {
    let mut p = load(
        "<div id=plain style='position:absolute;left:0;top:0;width:200px;height:100px'></div>\
         <div id=up style='position:absolute;left:0;top:0;width:200px;height:100px;overflow:auto'>\
         <div id=in style='height:1000px'></div></div><div style='height:3000px'></div>\
         <script>addEventListener('wheel', e => up.remove(), { passive: false })</script>",
    );
    assert!(wheel_down(&mut p, 50.0, 50.0));
    assert_eq!(ev(&mut p, "scrollY"), "100");
}
