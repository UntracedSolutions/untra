#![forbid(unsafe_code)]
//! Ползунок `input type=range` от мыши и клавиш. Журнал протяжки — запись Chrome 157; остальное —
//! `RangeInputType` и `SliderThumbElement` Blink.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{KeyAction, KeyInput, LoadOptions, MouseAction, MouseButton, MouseInput, Page, RunLimits, RunOutcome};

/// Ползунок 150×16 с x=202 (внешний отступ 2px), середина по высоте — y=110: бегунок 16px, ход 134px.
fn load(attrs: &str, rest: &str) -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(profile)), ..LoadOptions::DEFAULT };
    let html = format!(
        "<!DOCTYPE html><style>body {{ margin: 0; height: 400px }}\
         #r {{ position: absolute; left: 200px; top: 100px; width: 150px; height: 16px }}</style>\
         {rest}<fieldset id=f style='border:0;margin:0;padding:0'><input type=range id=r {attrs}></fieldset><script>var log = [];\
         for (const t of ['pointerdown', 'pointermove', 'pointerup', 'mousedown', 'mousemove', 'mouseup', 'click', 'focus',\
         'focusin', 'gotpointercapture', 'lostpointercapture', 'input', 'change', 'keydown', 'keypress', 'keyup'])\
         r.addEventListener(t, e => log.push(t + (e.isTrusted ? '' : '!')));</script>"
    );
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    p
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn log(p: &mut Page) -> String {
    ev(p, "log.splice(0).join(' ')")
}

fn value(p: &mut Page) -> String {
    ev(p, "r.value")
}

/// Журнал без событий мыши и указателя: только `input` и `change`.
fn edits(p: &mut Page) -> String {
    ev(p, "log.splice(0).filter(t => t == 'input' || t == 'change').join(' ')")
}

fn send(p: &mut Page, action: MouseAction, (x, y): (f64, f64), buttons: u16) {
    let click_count = i32::from(action != MouseAction::Move);
    p.dispatch_mouse(&MouseInput { action, x, y, button: MouseButton::Left, buttons, click_count, modifiers: 0, force: None });
}

fn down(p: &mut Page, x: f64) {
    send(p, MouseAction::Down, (x, 110.0), 1);
}

fn drag(p: &mut Page, x: f64) {
    send(p, MouseAction::Move, (x, 110.0), 1);
}

fn up(p: &mut Page, x: f64) {
    send(p, MouseAction::Up, (x, 110.0), 0);
}

fn press(p: &mut Page, key: &str) {
    for action in [KeyAction::RawKeyDown, KeyAction::KeyUp] {
        p.dispatch_key(&KeyInput {
            action,
            key: key.into(),
            code: key.into(),
            key_code: 0,
            text: String::new(),
            location: 0,
            repeat: false,
            modifiers: 0,
            commands: Vec::new(),
        });
    }
}

/// Запись Chrome 157: нажатие на бегунке 275, движения 300 и 330, отпускание.
#[test]
fn drag_thumb() {
    let mut p = load("", "");
    down(&mut p, 275.0);
    assert_eq!(log(&mut p), "pointerdown mousedown focus focusin");
    assert_eq!(value(&mut p), "50");
    drag(&mut p, 300.0);
    assert_eq!(log(&mut p), "gotpointercapture pointermove mousemove input");
    assert_eq!(value(&mut p), "67");
    drag(&mut p, 330.0);
    assert_eq!(log(&mut p), "pointermove mousemove input");
    up(&mut p, 330.0);
    assert_eq!(log(&mut p), "pointerup mouseup change lostpointercapture click");
    assert_eq!(value(&mut p), "90");
    drag(&mut p, 250.0);
    assert_eq!((value(&mut p).as_str(), edits(&mut p).as_str()), ("90", ""));
}

/// Нажатие мимо бегунка ставит его под мышь; `change` — на отпускании и без смены значения.
#[test]
fn click_track() {
    let mut p = load("", "");
    down(&mut p, 330.0);
    assert_eq!(log(&mut p), "pointerdown mousedown input focus focusin");
    assert_eq!(value(&mut p), "90");
    up(&mut p, 330.0);
    assert_eq!(edits(&mut p), "change");
    down(&mut p, 330.0);
    up(&mut p, 330.0);
    assert_eq!(edits(&mut p), "change");
}

/// За краями и мимо ползунка по вертикали значение держится в `min` и `max`; шаг — от `min`.
#[test]
fn clamp_and_step() {
    let mut p = load("min=10 max=30 step=5 value=20", "");
    down(&mut p, 277.0);
    send(&mut p, MouseAction::Move, (600.0, 350.0), 1);
    assert_eq!(value(&mut p), "30");
    send(&mut p, MouseAction::Move, (0.0, 5.0), 1);
    assert_eq!(value(&mut p), "10");
    drag(&mut p, 202.0 + 8.0 + 134.0 * 0.3);
    assert_eq!(value(&mut p), "15");
    up(&mut p, 250.0);
    assert_eq!(edits(&mut p), "input input input change");
}

#[test]
fn right_to_left() {
    let mut p = load("dir=rtl", "");
    down(&mut p, 330.0);
    up(&mut p, 330.0);
    assert_eq!(value(&mut p), "10");
    press(&mut p, "ArrowLeft");
    assert_eq!(value(&mut p), "11");
    press(&mut p, "ArrowUp");
    assert_eq!(value(&mut p), "12");
    press(&mut p, "ArrowRight");
    assert_eq!(value(&mut p), "11");
}

#[test]
fn vertical() {
    let mut p = load("style='writing-mode: vertical-lr; width: 16px; height: 150px'", "");
    send(&mut p, MouseAction::Down, (210.0, 102.0 + 8.0 + 120.0), 1);
    send(&mut p, MouseAction::Up, (210.0, 230.0), 0);
    assert_eq!(value(&mut p), "90");
    press(&mut p, "ArrowUp");
    assert_eq!(value(&mut p), "89");
    press(&mut p, "ArrowRight");
    assert_eq!(value(&mut p), "90");
}

/// Отметки `list` притягивают бегунок в пределах 5px; недопустимые и выключенные — нет.
#[test]
fn tick_marks() {
    let list = "<datalist id=l><option value=90><option value=20 disabled><option value=400></datalist>";
    let mut p = load("list=l", list);
    down(&mut p, 326.0);
    assert_eq!(value(&mut p), "90");
    drag(&mut p, 322.0);
    assert_eq!(value(&mut p), "84");
    drag(&mut p, 202.0 + 8.0 + 29.0);
    assert_eq!(value(&mut p), "22");
}

#[test]
fn disabled_and_prevented() {
    let mut p = load("disabled", "");
    down(&mut p, 330.0);
    drag(&mut p, 300.0);
    up(&mut p, 300.0);
    assert_eq!((value(&mut p).as_str(), edits(&mut p).as_str()), ("50", ""));
    drop(p);
    let mut p = load("", "");
    ev(&mut p, "r.addEventListener('mousedown', e => e.preventDefault())");
    down(&mut p, 330.0);
    drag(&mut p, 300.0);
    up(&mut p, 300.0);
    assert_eq!((value(&mut p).as_str(), edits(&mut p).as_str()), ("50", ""));
}

/// `disabled` посреди протяжки — у самого ползунка и у `fieldset` — кончает её с `change`.
#[test]
fn disabled_while_dragging() {
    for host in ["r", "f"] {
        let mut p = load("", "");
        down(&mut p, 275.0);
        drag(&mut p, 300.0);
        edits(&mut p);
        ev(&mut p, &format!("{host}.disabled = true"));
        assert_eq!(edits(&mut p), "change", "{host}");
        drag(&mut p, 330.0);
        up(&mut p, 330.0);
        assert_eq!((value(&mut p).as_str(), edits(&mut p).as_str()), ("67", ""), "{host}");
    }
}

/// Своя клавиша обработана и без смены значения: `change` тогда нет; чужая до ползунка не доходит.
#[test]
fn keys() {
    let mut p = load("step=5", "");
    ev(&mut p, "r.focus(); log = []");
    press(&mut p, "ArrowRight");
    assert_eq!(log(&mut p), "keydown input change keyup");
    assert_eq!(value(&mut p), "55");
    for (key, want) in [
        ("ArrowDown", "50"),
        ("PageUp", "60"),
        ("PageDown", "50"),
        ("End", "100"),
        ("ArrowUp", "100"),
        ("Home", "0"),
        ("a", "0"),
    ] {
        press(&mut p, key);
        assert_eq!(value(&mut p), want, "{key}");
    }
    log(&mut p);
    press(&mut p, "ArrowLeft");
    assert_eq!(log(&mut p), "keydown keyup");
}

#[test]
fn keys_step_any() {
    let mut p = load("step=any max=50 value=10", "");
    ev(&mut p, "r.focus()");
    press(&mut p, "ArrowRight");
    assert_eq!(value(&mut p), "10.5");
}

/// `max` меньше `min` — равен ему (`StepRange`): двигаться некуда.
#[test]
fn reversed_limits() {
    let mut p = load("min=50 max=10 value=20", "");
    assert_eq!(value(&mut p), "50");
    down(&mut p, 330.0);
    drag(&mut p, 250.0);
    up(&mut p, 250.0);
    assert_eq!((value(&mut p).as_str(), edits(&mut p).as_str()), ("50", "change"));
    for key in ["ArrowRight", "ArrowLeft", "PageUp", "Home", "End"] {
        press(&mut p, key);
        assert_eq!((value(&mut p).as_str(), edits(&mut p).as_str()), ("50", ""), "{key}");
    }
}

/// Обработчик `input` убрал ползунок или сменил его тип: протяжка кончена.
#[test]
fn gone_in_handler() {
    for act in ["r.remove()", "r.type = 'text'"] {
        let mut p = load("", "");
        ev(&mut p, &format!("window.r = r; r.addEventListener('input', () => {{ {act} }})"));
        down(&mut p, 330.0);
        assert_eq!(value(&mut p), "90", "{act}");
        drag(&mut p, 300.0);
        up(&mut p, 300.0);
        assert_eq!((value(&mut p).as_str(), edits(&mut p).as_str()), ("90", "input"), "{act}");
    }
}
