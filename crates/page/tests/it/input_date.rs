#![forbid(unsafe_code)]
//! Поля даты и времени от клавиш и мыши. Журнал `chrome_sequence` — запись Chrome 157; остальное —
//! `DateTimeEditElement`, `DateTimeNumericFieldElement`, `DateTimeSymbolicFieldElement` Blink.

use std::sync::Arc;
use std::time::Duration;
use untra_dom::MOD_SHIFT;
use untra_page::{KeyAction, KeyInput, LoadOptions, MouseAction, MouseButton, MouseInput, Page, RunLimits, RunOutcome};

fn load_as(language: &str, attrs: &str) -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let mut profile = untra_profile::load(text).expect("пример профиля");
    profile.locale.languages = vec![language.into()];
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(profile)), ..LoadOptions::DEFAULT };
    let html = format!(
        "<!DOCTYPE html><style>#d {{ position: absolute; left: 200px; top: 100px; margin: 0 }}</style>\
         <input id=d {attrs}><input id=next><script>var log = [];\
         for (const t of ['keydown', 'keypress', 'beforeinput', 'input', 'change', 'keyup', 'blur'])\
         d.addEventListener(t, e => log.push(t + (e.isTrusted ? '' : '!')));</script>"
    );
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    p
}

fn load(attrs: &str) -> Page {
    let mut p = load_as("en-US", attrs);
    ev(&mut p, "d.focus()");
    p
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn log(p: &mut Page) -> String {
    ev(p, "log.splice(0).join(' ')")
}

fn value(p: &mut Page) -> String {
    ev(p, "d.value")
}

fn send(p: &mut Page, key: &str, text: &str, modifiers: u16) {
    let down = if text.is_empty() { KeyAction::RawKeyDown } else { KeyAction::KeyDown };
    for (action, text) in [(down, text), (KeyAction::KeyUp, "")] {
        p.dispatch_key(&KeyInput {
            action,
            key: key.into(),
            code: String::new(),
            key_code: 0,
            text: text.into(),
            location: 0,
            repeat: false,
            modifiers,
            commands: Vec::new(),
        });
    }
}

fn press(p: &mut Page, key: &str) {
    send(p, key, "", 0);
}

fn typed(p: &mut Page, text: &str) {
    for c in text.chars() {
        send(p, &c.to_string(), &c.to_string(), 0);
    }
}

fn click(p: &mut Page, x: f64) {
    for (action, buttons) in [(MouseAction::Down, 1), (MouseAction::Up, 0)] {
        p.dispatch_mouse(&MouseInput { action, x, y: 110.0, button: MouseButton::Left, buttons, click_count: 1, modifiers: 0, force: None });
    }
}

#[test]
fn chrome_sequence() {
    let mut p = load_as("en-US", "type=date value=2026-01-15");
    click(&mut p, 213.0);
    assert_eq!(ev(&mut p, "document.activeElement.id"), "d");
    log(&mut p);
    let edit = "keydown keypress input change keyup";
    for (key, want) in [("0", ""), ("3", "2026-03-15"), ("2", "2026-03-02")] {
        typed(&mut p, key);
        assert_eq!((value(&mut p).as_str(), log(&mut p).as_str()), (want, edit), "{key}");
    }
    let steps = [
        ("ArrowUp", "2026-03-03", "keydown input change keyup"),
        ("ArrowRight", "2026-03-03", "keydown keyup"),
        ("Backspace", "", "keydown input change keyup"),
    ];
    for (key, want, events) in steps {
        press(&mut p, key);
        assert_eq!((value(&mut p).as_str(), log(&mut p).as_str()), (want, events), "{key}");
    }
}

/// Пустое поле: событий нет, пока дата не полна.
#[test]
fn whole_date() {
    let mut p = load("type=date");
    typed(&mut p, "1231");
    assert_eq!(value(&mut p), "");
    assert!(!log(&mut p).contains("input"));
    typed(&mut p, "2026");
    assert_eq!(value(&mut p), "2026-12-31");
    assert_eq!(log(&mut p).matches("input change").count(), 4);
    drop(p);
    let mut p = load_as("ru-RU", "type=date");
    ev(&mut p, "d.focus()");
    typed(&mut p, "31122026");
    assert_eq!(value(&mut p), "2026-12-31");
}

/// Щелчок выбирает поле под мышью: год — третье.
#[test]
fn click_selects_field() {
    let mut p = load_as("en-US", "type=date value=2026-01-15");
    click(&mut p, 265.0);
    press(&mut p, "ArrowUp");
    assert_eq!(value(&mut p), "2027-01-15");
    click(&mut p, 213.0);
    press(&mut p, "ArrowUp");
    assert_eq!(value(&mut p), "2027-02-15");
}

#[test]
fn time_twelve_hours() {
    let mut p = load("type=time");
    typed(&mut p, "0930");
    assert_eq!(value(&mut p), "");
    typed(&mut p, "p");
    assert_eq!(value(&mut p), "21:30");
    press(&mut p, "ArrowUp");
    assert_eq!(value(&mut p), "09:30");
    press(&mut p, "ArrowLeft");
    press(&mut p, "ArrowLeft");
    for want in ["10:30", "11:30", "12:30", "13:30"] {
        press(&mut p, "ArrowUp");
        assert_eq!(value(&mut p), want);
    }
    for want in ["12:30", "11:30"] {
        press(&mut p, "ArrowDown");
        assert_eq!(value(&mut p), want);
    }
    // Час больше 12 ставит PM.
    drop(p);
    let mut p = load("type=time");
    typed(&mut p, "1530");
    assert_eq!(value(&mut p), "15:30");
}

#[test]
fn time_step_and_seconds() {
    let mut p = load("type=time step=1800 value=10:00");
    press(&mut p, "ArrowRight");
    press(&mut p, "ArrowUp");
    assert_eq!(value(&mut p), "10:30");
    drop(p);
    let mut p = load("type=time step=1 value=10:00");
    press(&mut p, "ArrowRight");
    press(&mut p, "ArrowRight");
    typed(&mut p, "7");
    assert_eq!(value(&mut p), "10:00:07");
}

#[test]
fn month_week_datetime() {
    let mut p = load("type=month");
    typed(&mut p, "ma");
    press(&mut p, "ArrowRight");
    typed(&mut p, "2026");
    assert_eq!(value(&mut p), "2026-03");
    press(&mut p, "ArrowLeft");
    typed(&mut p, "m");
    assert_eq!(value(&mut p), "2026-05");
    drop(p);
    let mut p = load("type=week");
    typed(&mut p, "072026");
    assert_eq!(value(&mut p), "2026-W07");
    drop(p);
    let mut p = load_as("ru-RU", "type=datetime-local");
    ev(&mut p, "d.focus()");
    typed(&mut p, "31122026");
    press(&mut p, "ArrowRight");
    typed(&mut p, "1545");
    assert_eq!(value(&mut p), "2026-12-31T15:45");
}

/// `min` и `max` одного месяца сужают ход стрелок по дням, но не набор.
#[test]
fn arrows_follow_limits() {
    let mut p = load("type=date min=2026-02-10 max=2026-02-20 value=2026-02-20");
    press(&mut p, "ArrowRight");
    press(&mut p, "ArrowUp");
    assert_eq!(value(&mut p), "2026-02-10");
    press(&mut p, "ArrowDown");
    assert_eq!(value(&mut p), "2026-02-20");
    typed(&mut p, "28");
    assert_eq!(value(&mut p), "2026-02-28");
}

#[test]
fn tab_walks_fields() {
    let mut p = load("type=date value=2026-01-15");
    let at = |p: &mut Page| ev(p, "document.activeElement.id");
    // День, год, значок календаря.
    for _ in 0..3 {
        press(&mut p, "Tab");
        assert_eq!(at(&mut p), "d");
    }
    press(&mut p, "Tab");
    assert_eq!(at(&mut p), "next");
    send(&mut p, "Tab", "", MOD_SHIFT);
    assert_eq!(at(&mut p), "d");
    typed(&mut p, "5");
    assert_eq!(value(&mut p), "2026-01-15");
    send(&mut p, "Tab", "", MOD_SHIFT);
    press(&mut p, "ArrowUp");
    assert_eq!(value(&mut p), "2027-01-15");
}

/// Уход из поля дописывает набранное: «0» месяца становится январём.
#[test]
fn blur_commits_typed() {
    let mut p = load("type=date value=2026-03-15");
    typed(&mut p, "0");
    assert_eq!(value(&mut p), "");
    log(&mut p);
    ev(&mut p, "d.blur()");
    assert_eq!((value(&mut p).as_str(), log(&mut p).as_str()), ("2026-01-15", "input change blur"));
}

#[test]
fn not_editable() {
    let mut p = load("type=date value=2026-01-15 readonly");
    typed(&mut p, "3");
    press(&mut p, "ArrowUp");
    press(&mut p, "Backspace");
    assert_eq!(value(&mut p), "2026-01-15");
    assert!(!log(&mut p).contains("input"));
    drop(p);
    let mut p = load("type=date value=2026-01-15");
    ev(&mut p, "d.addEventListener('keydown', e => e.preventDefault())");
    typed(&mut p, "3");
    press(&mut p, "ArrowUp");
    assert_eq!(value(&mut p), "2026-01-15");
}

/// `min` позже `max`: пределы года меняются местами (`date_time_edit_element.cc:337`).
#[test]
fn reversed_limits() {
    let mut p = load("type=date min=2030-01-01 max=2020-01-01 value=2030-03-10");
    press(&mut p, "ArrowRight");
    press(&mut p, "ArrowRight");
    for (key, want) in [("ArrowUp", "2020-03-10"), ("ArrowDown", "2030-03-10"), ("ArrowDown", "2029-03-10")] {
        press(&mut p, key);
        assert_eq!(value(&mut p), want, "{key}");
    }
}

/// Обработчик `input` убрал поле или сменил его тип: набранное осталось, правка кончена.
#[test]
fn gone_in_handler() {
    for act in ["d.remove()", "d.type = 'text'"] {
        let mut p = load("type=date value=2026-03-15");
        ev(&mut p, &format!("window.d = d; d.addEventListener('input', () => {{ {act} }})"));
        typed(&mut p, "5");
        assert_eq!(value(&mut p), "2026-05-15", "{act}");
        press(&mut p, "ArrowUp");
        assert_eq!(value(&mut p), "2026-05-15", "{act}");
    }
}
