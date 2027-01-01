#![forbid(unsafe_code)]
//! Состояние указателя мыши при переходе между документом и его кадром (Blink
//! `PointerEventFactory::SetLastPosition`, `PointerEventManager::SendMouseAndPointerBoundaryEvents`).

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, MouseAction, MouseButton, MouseInput, Page, RunLimits, RunOutcome, Url};

const PAGE: &str = "<!DOCTYPE html><style>body { margin: 0 }</style><script>var log = [];</script>\
    <iframe id=f style='position:absolute;left:0;top:0;width:200px;height:200px;border:0' srcdoc='<p>1</p>'></iframe>\
    <div id=d style='position:absolute;left:300px;top:0;width:100px;height:100px'></div>";

fn load() -> Page {
    let text = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");
    let profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("URL теста")),
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(PAGE.as_bytes(), opts).expect("загрузка");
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

fn mouse(p: &mut Page, action: MouseAction, (x, y): (f64, f64), buttons: u16) {
    let button = if action == MouseAction::Move { MouseButton::None } else { MouseButton::Left };
    let click_count = i32::from(action != MouseAction::Move);
    p.dispatch_mouse(&MouseInput { action, x, y, button, buttons, click_count, modifiers: 0, force: None });
}

/// Кадр появился под неподвижной мышью: поддельное движение запоминает её точку, и `movementX`
/// первого настоящего движения в кадре — сдвиг от неё.
#[test]
fn fake_move_remembers_position() {
    let mut p = load();
    ev(&mut p, "f.style.display = 'none'");
    idle(&mut p);
    mouse(&mut p, MouseAction::Move, (50.0, 50.0), 0);
    ev(&mut p, "f.style.display = ''");
    idle(&mut p);
    ev(
        &mut p,
        "for (const t of ['pointermove', 'mousemove']) \
         f.contentWindow.addEventListener(t, e => log.push(t + ' ' + e.movementX + ',' + e.movementY))",
    );
    mouse(&mut p, MouseAction::Move, (55.0, 57.0), 0);
    assert_eq!(ev(&mut p, "log.join(' ')"), "pointermove 5,7 mousemove 5,7");
}

/// Отменённый `pointerdown` глушит события мыши до движения без кнопок, в том числе ушедшего в
/// кадр: следующее нажатие в документе даёт `mousedown`.
#[test]
fn move_into_frame_restores_mouse_events() {
    let mut p = load();
    ev(
        &mut p,
        "d.addEventListener('pointerdown', e => e.preventDefault(), {once: true}); \
         for (const t of ['pointerdown', 'mousedown']) d.addEventListener(t, () => log.push(t))",
    );
    mouse(&mut p, MouseAction::Move, (350.0, 50.0), 0);
    mouse(&mut p, MouseAction::Down, (350.0, 50.0), 1);
    assert_eq!(ev(&mut p, "log.join(' ')"), "pointerdown");
    // Кнопка отпущена вне окна: отпускания страница не видела.
    mouse(&mut p, MouseAction::Move, (50.0, 50.0), 0);
    mouse(&mut p, MouseAction::Down, (350.0, 50.0), 1);
    assert_eq!(ev(&mut p, "log.join(' ')"), "pointerdown pointerdown mousedown");
}
