#![forbid(unsafe_code)]
//! `Page::press_area` (ADR 016 п. 7): где точку нажатия можно сдвинуть, не сменив цели.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, RunOutcome};

fn load(html: &str) -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
    let profile = untra_profile::load(text).expect("пример профиля");
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(profile)), ..LoadOptions::DEFAULT };
    let doc = format!("<!DOCTYPE html><style>body {{ margin: 0 }} body > * {{ position: absolute }}</style>{html}");
    let mut p = Page::load_with(doc.as_bytes(), opts).expect("загрузка");
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
    p
}

fn area(p: &mut Page, x: f64, y: f64) -> Option<(f64, f64, f64, f64)> {
    p.press_area(x, y, None).map(|r| (r.x, r.y, r.w, r.h))
}

#[test]
fn same_node_not_same_box() {
    let mut p = load(
        "<button style='left:100px;top:100px;width:200px;height:100px'></button>\
         <div style='left:250px;top:100px;width:100px;height:100px'></div>",
    );
    assert_eq!(area(&mut p, 150.0, 150.0), Some((100.0, 100.0, 200.0, 100.0)));
    assert!(p.press_area(150.0, 150.0, Some((120.0, 120.0))).is_some());
    assert!(p.press_area(150.0, 150.0, Some((270.0, 150.0))).is_none(), "там перекрывший элемент");
    assert!(p.press_area(150.0, 150.0, Some((50.0, 50.0))).is_none());
}

#[test]
fn position_sensitive_targets_are_not_shifted() {
    let mut p = load(
        "<canvas style='left:0;top:100px' width=100 height=100></canvas>\
         <input style='left:200px;top:100px;width:100px;height:40px'>\
         <input type=range style='left:400px;top:100px;width:100px;height:40px;margin:0'>\
         <textarea style='left:600px;top:100px;width:100px;height:40px'></textarea>\
         <div contenteditable style='left:800px;top:100px;width:100px;height:40px'><b>x</b></div>\
         <img usemap=#m style='left:0;top:300px;width:100px;height:100px'>\
         <input type=submit style='left:200px;top:300px;width:100px;height:40px'>",
    );
    for x in [50.0, 250.0, 450.0, 650.0, 850.0] {
        assert_eq!(area(&mut p, x, 120.0), None, "x {x}");
    }
    assert_eq!(area(&mut p, 50.0, 350.0), None, "карта изображений");
    assert_eq!(area(&mut p, 900.0, 500.0), None, "пустое место");
    assert!(area(&mut p, 250.0, 320.0).is_some(), "кнопка-input");
}

#[test]
fn button_inside_iframe() {
    let inner = "<style>body{margin:0}button{position:absolute;left:10px;top:20px;width:80px;height:40px}</style><button></button>";
    let mut p = load(&format!("<iframe srcdoc='{inner}' style='left:600px;top:100px;width:200px;height:150px;border:5px solid'></iframe>"));
    assert_eq!(area(&mut p, 655.0, 145.0), Some((615.0, 125.0, 80.0, 40.0)));
    assert!(p.press_area(655.0, 145.0, Some((620.0, 130.0))).is_some());
    assert!(p.press_area(655.0, 145.0, Some((610.0, 112.0))).is_none(), "мимо кнопки внутри кадра");
    assert_eq!(area(&mut p, 750.0, 220.0), None, "body кадра");
    assert_eq!(area(&mut p, 602.0, 102.0), None, "рамка кадра");
}

#[test]
fn same_node_without_shift_is_empty_area() {
    let mut p = load("<canvas style='left:100px;top:100px' width=200 height=100></canvas>");
    assert_eq!(area(&mut p, 150.0, 150.0), None);
    let r = p.press_area(150.0, 150.0, Some((250.0, 150.0))).expect("узел тот же");
    assert_eq!((r.w, r.h), (0.0, 0.0));
    assert!(p.press_area(150.0, 150.0, Some((50.0, 50.0))).is_none(), "там другой узел");
}

/// Кнопка 200×100 в (100, 100) с содержимым `inner`; `.i` — иконка 20×20 в центре, `.l` — у левого края.
fn button(inner: &str) -> Page {
    load(&format!(
        "<style>.i,.l{{position:absolute;width:20px;height:20px;top:40px;left:90px}}.l{{left:10px}}</style>\
         <button style='left:100px;top:100px;width:200px;height:100px;border:0;padding:0'>{inner}</button>"
    ))
}

const BUTTON: Option<(f64, f64, f64, f64)> = Some((100.0, 100.0, 200.0, 100.0));
const CENTER: (f64, f64) = (200.0, 150.0);
const EDGE: Option<(f64, f64)> = Some((110.0, 110.0));

#[test]
fn nested_content_belongs_to_button() {
    for inner in [
        "<span class=i></span>",
        "<svg class=i viewBox='0 0 20 20'><path d='M0 0h20v20H0z'/></svg>",
        "<div class=i><span style='position:absolute;inset:0'><b style='position:absolute;inset:0'></b></span></div>",
    ] {
        let mut p = button(inner);
        assert_eq!(area(&mut p, CENTER.0, CENTER.1), BUTTON, "{inner}");
        let r = p.press_area(CENTER.0, CENTER.1, EDGE).expect("та же кнопка");
        assert!(r.w > 0.0, "{inner}");
        assert!(p.press_area(CENTER.0, CENTER.1, Some((50.0, 50.0))).is_none(), "мимо кнопки: {inner}");
    }
}

#[test]
fn icon_center_shifts_inside_icon() {
    let mut p = button("<span class=l></span>");
    assert_eq!(area(&mut p, 120.0, 150.0), Some((110.0, 140.0, 20.0, 20.0)));
    assert_eq!(area(&mut p, CENTER.0, CENTER.1), BUTTON);
}

#[test]
fn controls_with_nested_content() {
    let style = "left:100px;top:100px;width:200px;height:100px;display:block";
    let icon = "<span style='position:absolute;left:90px;top:40px;width:20px;height:20px'></span>";
    for (open, close) in [("a href=#x", "a"), ("div role=button", "div"), ("div role=link", "div")] {
        let mut p = load(&format!("<{open} style='{style}'>{icon}</{close}>"));
        assert_eq!(area(&mut p, CENTER.0, CENTER.1), BUTTON, "{open}");
    }
    for (open, close) in [
        ("a", "a"),
        ("div", "div"),
        ("div role=group", "div"),
        ("div role=tab", "div"),
        ("div role=option", "div"),
        ("div role='LINK x'", "div"),
        ("label", "label"),
    ] {
        let mut p = load(&format!("<{open} style='{style}'>{icon}</{close}>"));
        assert_eq!(area(&mut p, CENTER.0, CENTER.1), ICON, "цель — сам узел: {open}");
        assert!(p.press_area(CENTER.0, CENTER.1, EDGE).is_none(), "{open}");
    }
    let mut p = load(&format!("<details open style='left:100px;top:100px'><summary style='{style};position:relative;left:0;top:0'>{icon}</summary><p>x</p></details>"));
    assert_eq!(area(&mut p, CENTER.0, CENTER.1), ICON, "summary");
    assert!(p.press_area(CENTER.0, CENTER.1, EDGE).is_none(), "summary");
}

#[test]
fn slotted_icon_belongs_to_shadow_host_control() {
    let mut p = load(
        "<x-b role=button style='left:100px;top:100px;width:200px;height:100px'><template shadowrootmode=open>\
         <div><slot></slot></div></template><span style='position:absolute;left:90px;top:40px;width:20px;height:20px'></span></x-b>",
    );
    assert_eq!(area(&mut p, CENTER.0, CENTER.1), BUTTON);
    assert!(p.press_area(CENTER.0, CENTER.1, EDGE).is_some_and(|r| r.w > 0.0));
}

#[test]
fn shadow_root_listener_limits_target() {
    let mut p = load(
        "<x-b role=button style='left:100px;top:100px;width:200px;height:100px'><template shadowrootmode=open>\
         <div><slot></slot></div></template><span style='position:absolute;left:90px;top:40px;width:20px;height:20px'></span></x-b>\
         <script>document.querySelector('x-b').shadowRoot.addEventListener('click', () => {})</script>",
    );
    assert_eq!(area(&mut p, CENTER.0, CENTER.1), ICON);
    assert!(p.press_area(CENTER.0, CENTER.1, EDGE).is_none());
}

#[test]
fn icon_in_shadow_is_not_raised_to_outer_button() {
    let mut p = button(
        "<x-i><template shadowrootmode=open><span style='position:absolute;left:90px;top:40px;width:20px;height:20px'></span></template></x-i>",
    );
    assert_ne!(area(&mut p, CENTER.0, CENTER.1), BUTTON);
    assert!(p.press_area(CENTER.0, CENTER.1, EDGE).is_none());
}

#[test]
fn nested_icon_inside_iframe() {
    let inner = "<style>body{margin:0}button{position:absolute;left:10px;top:20px;width:80px;height:40px;border:0;padding:0}\
                 span{position:absolute;left:30px;top:10px;width:20px;height:20px}</style><button><span></span></button>";
    let mut p = load(&format!("<iframe srcdoc='{inner}' style='left:600px;top:100px;width:200px;height:150px;border:0'></iframe>"));
    assert_eq!(area(&mut p, 650.0, 140.0), Some((610.0, 120.0, 80.0, 40.0)));
    assert!(p.press_area(650.0, 140.0, Some((615.0, 125.0))).is_some());
}

#[test]
fn nested_control_is_another_target() {
    let mut p = load(
        "<a href=#x style='left:100px;top:100px;width:200px;height:100px'>\
         <span style='position:absolute;left:90px;top:40px;width:20px;height:20px'></span>\
         <button style='position:absolute;right:0;top:0;width:30px;height:30px;border:0;padding:0'><i style='position:absolute;inset:0'></i></button></a>",
    );
    assert_eq!(area(&mut p, CENTER.0, CENTER.1), BUTTON);
    assert!(p.press_area(CENTER.0, CENTER.1, EDGE).is_some());
    assert!(p.press_area(CENTER.0, CENTER.1, Some((285.0, 115.0))).is_none(), "крестик — другая цель");
    assert_eq!(area(&mut p, 285.0, 115.0), Some((270.0, 100.0, 30.0, 30.0)), "сам крестик");
}

#[test]
fn canvas_inside_button_is_not_shifted() {
    let mut p = button("<canvas class=l width=20 height=20></canvas><span class=i></span>");
    assert_eq!(area(&mut p, 120.0, 150.0), None);
    for (from, to) in [(CENTER, (120.0, 150.0)), ((120.0, 150.0), CENTER)] {
        let r = p.press_area(from.0, from.1, Some(to)).expect("кнопка та же");
        assert_eq!((r.w, r.h), (0.0, 0.0), "{from:?} -> {to:?}");
    }
    assert!(p.press_area(CENTER.0, CENTER.1, EDGE).is_some_and(|r| r.w > 0.0));
}

const ICON: Option<(f64, f64, f64, f64)> = Some((190.0, 140.0, 20.0, 20.0));

/// Кнопка с обёрткой `u` и иконкой `b` в центре; `script` ставит слушателей.
fn listening(script: &str) -> Page {
    button(&format!("<u class=i><b style='position:absolute;inset:0'></b></u><script>const q = s => document.querySelector(s); {script}</script>"))
}

#[test]
fn own_listener_limits_target() {
    for script in [
        "q('b').addEventListener('click', () => {})",
        "q('u').addEventListener('click', () => {})",
        "q('u').addEventListener('pointerdown', () => {}, true)",
        "q('b').onmouseup = () => {}",
        "q('u').setAttribute('onmousedown', '1')",
    ] {
        let mut p = listening(script);
        assert_eq!(area(&mut p, CENTER.0, CENTER.1), ICON, "{script}");
        assert!(p.press_area(CENTER.0, CENTER.1, EDGE).is_none(), "с иконки на кнопку: {script}");
        assert!(p.press_area(110.0, 110.0, Some(CENTER)).is_none(), "с кнопки на иконку: {script}");
        assert!(p.press_area(110.0, 110.0, Some((290.0, 190.0))).is_some(), "мимо иконки: {script}");
    }
}

#[test]
fn listener_on_control_or_above_does_not_limit() {
    for script in [
        "q('button').addEventListener('click', () => {})",
        "document.body.addEventListener('mousedown', () => {})",
        "q('b').addEventListener('mousemove', () => {})",
        "const f = () => {}; q('b').addEventListener('click', f); q('b').removeEventListener('click', f)",
    ] {
        let mut p = listening(script);
        assert_eq!(area(&mut p, CENTER.0, CENTER.1), BUTTON, "{script}");
        assert!(p.press_area(CENTER.0, CENTER.1, EDGE).is_some(), "{script}");
    }
}

#[test]
fn wrapped_link_uses_line_under_point() {
    let mut p = load(
        "<div style='left:100px;top:100px;width:100px;font-size:0'><a href=#x>\
         <span style='display:inline-block;width:80px;height:20px'></span><wbr>\
         <span style='display:inline-block;width:60px;height:20px'></span></a></div>",
    );
    let first = area(&mut p, 140.0, 110.0).expect("первая строка");
    let second = area(&mut p, 130.0, 130.0).expect("вторая строка");
    assert!(first.1 + first.3 <= second.1 + 1.0, "{first:?} {second:?}");
}

#[test]
fn own_focus_limits_target() {
    let mut p = button("<u class=i tabindex=0><b style='position:absolute;inset:0'></b></u>");
    assert_eq!(area(&mut p, CENTER.0, CENTER.1), ICON);
    assert!(p.press_area(CENTER.0, CENTER.1, EDGE).is_none());
    assert!(p.press_area(110.0, 110.0, Some(CENTER)).is_none());
}

/// Выборки точки многих зёрен из области центра: ни одна принятая не в `other` (рамка на экране), хотя
/// сами выборки туда попадают.
fn never_lands_on(p: &mut Page, other: untra_input::Rect) {
    use untra_input::{Actor, Environment, Point};
    let r = p.press_area(CENTER.0, CENTER.1, None).expect("область");
    let (mut refused, mut taken) = (0, 0);
    for seed in 0..300 {
        let q = Actor::new(seed, Environment::default(), Point::new(0.0, 0.0)).pick_point(r);
        let ok = p.press_area(CENTER.0, CENTER.1, Some((q.x, q.y))).is_some_and(|r| r.w > 0.0);
        if (other.x..other.x + other.w).contains(&q.x) && (other.y..other.y + other.h).contains(&q.y) {
            assert!(!ok, "зерно {seed}: {q:?}");
            refused += 1;
        } else {
            taken += usize::from(ok);
        }
    }
    assert!(refused > 0 && taken > 0, "отвергнуто {refused}, принято {taken}");
    // Отпускание и колесо: цель та же, область пустая.
    let c = other.center();
    let r = p.press_area(CENTER.0, CENTER.1, Some((c.x, c.y))).expect("цель та же");
    assert_eq!((r.w, r.h), (0.0, 0.0));
}

#[test]
fn delegated_cross_inside_link_is_never_pressed() {
    let mut p = load(
        "<a href=#x style='left:100px;top:100px;width:200px;height:100px'>\
         <i class=remove style='position:absolute;left:115px;top:30px;width:40px;height:40px'></i></a>\
         <script>document.addEventListener('click', e => e.target.closest('.remove') && e.preventDefault())</script>",
    );
    assert_eq!(area(&mut p, CENTER.0, CENTER.1), BUTTON);
    never_lands_on(&mut p, untra_input::Rect::new(215.0, 130.0, 40.0, 40.0));
}

#[test]
fn sibling_of_icon_is_not_chosen() {
    let mut p = button("<span class=i></span><em style='position:absolute;left:115px;top:30px;width:40px;height:40px'></em>");
    assert_eq!(area(&mut p, CENTER.0, CENTER.1), BUTTON);
    never_lands_on(&mut p, untra_input::Rect::new(215.0, 130.0, 40.0, 40.0));
}

#[test]
fn transformed_button() {
    let button = |t: &str| {
        load(&format!(
            "<button style='left:100px;top:100px;width:200px;height:100px;border:0;padding:0;transform:{t}'>\
             <span style='position:absolute;left:90px;top:40px;width:20px;height:20px'></span></button>"
        ))
    };
    {
        let mut p = button("translate(50px, 0)");
        assert_eq!(area(&mut p, 250.0, 150.0), Some((150.0, 100.0, 200.0, 100.0)));
        assert!(p.press_area(250.0, 150.0, EDGE).is_none(), "прежнее место кнопки");
    }
    let mut p = button("rotate(45deg)");
    let r = p.press_area(CENTER.0, CENTER.1, None).expect("повёрнутая кнопка");
    assert!(r.w > 200.0, "{r:?}");
    assert!(p.press_area(CENTER.0, CENTER.1, Some((r.x + 5.0, r.y + 5.0))).is_none(), "угол оболочки вне кнопки");
    assert!(p.press_area(CENTER.0, CENTER.1, Some((220.0, 170.0))).is_some_and(|r| r.w > 0.0));
}

#[test]
fn clipped_button() {
    let mut p = load(
        "<div style='left:100px;top:100px;width:200px;height:70px;overflow:hidden'>\
         <button style='position:absolute;left:0;top:0;width:200px;height:100px;border:0;padding:0'>\
         <span style='position:absolute;left:90px;top:40px;width:20px;height:20px'></span></button></div>",
    );
    assert!(p.press_area(CENTER.0, CENTER.1, EDGE).is_some_and(|r| r.w > 0.0));
    assert!(p.press_area(CENTER.0, CENTER.1, Some((200.0, 185.0))).is_none(), "обрезанная часть");
}

#[test]
fn disabled_button_keeps_its_area() {
    let mut p = load(
        "<button disabled style='left:100px;top:100px;width:200px;height:100px;border:0;padding:0'>\
         <span style='position:absolute;left:90px;top:40px;width:20px;height:20px'></span></button>",
    );
    assert_eq!(area(&mut p, CENTER.0, CENTER.1), BUTTON);
    assert!(p.press_area(CENTER.0, CENTER.1, EDGE).is_some_and(|r| r.w > 0.0));
}

#[test]
fn pointer_events_none() {
    {
        let mut p = button("<span class=i style='pointer-events:none'></span>");
        assert_eq!(area(&mut p, CENTER.0, CENTER.1), BUTTON);
        assert!(p.press_area(110.0, 110.0, Some(CENTER)).is_some_and(|r| r.w > 0.0), "под иконкой сама кнопка");
    }
    let mut p = load("<button style='left:100px;top:100px;width:200px;height:100px;pointer-events:none'><span></span></button>");
    assert_eq!(area(&mut p, CENTER.0, CENTER.1), None, "нажатие проходит сквозь кнопку");
}
