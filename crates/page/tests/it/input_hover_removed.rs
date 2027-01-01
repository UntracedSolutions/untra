#![forbid(unsafe_code)]
//! Мышь после снятия элемента под указателем (Blink `PointerEventManager::HandleRemoveSubtree`,
//! `MouseEventManager::HandleRemoveSubtree`, `BoundaryEventDispatcher::SendBoundaryEvents`).
//! Порядок событий — из WPT `uievents/mouse/`, файл назван у каждого теста.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{LoadOptions, MouseAction, MouseButton, MouseInput, Page, RunLimits, RunOutcome, Url};

/// `g` > `p` > `c` — одного размера в точке (0, 100); (200, 10) — над `body`.
const PAGE: &str = "<!DOCTYPE html><style>body { margin: 0; height: 300px } \
    #g { position: absolute; left: 0; top: 100px } #g, #p, #c, #h { width: 40px; height: 40px }</style>\
    <body id=b><div id=g><div id=p><div id=c></div></div></div><script>\
    var log = [];\
    const [b, g, p, c] = ['b', 'g', 'p', 'c'].map(i => document.getElementById(i));\
    function watch(types, ...nodes) {\
      for (const t of types.split(' ')) for (const n of nodes)\
        n.addEventListener(t, e => { if (e.target == n) log.push(t + '@' + n.id) }, true);\
    }\
    const MOUSE = 'mouseover mouseenter mouseout mouseleave mousemove';\
    </script>";

const INNER: (f64, f64) = (20.0, 120.0);
const BODY: (f64, f64) = (200.0, 10.0);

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

fn mouse(p: &mut Page, action: MouseAction, (x, y): (f64, f64)) {
    let button = if action == MouseAction::Move { MouseButton::None } else { MouseButton::Left };
    let buttons = u16::from(action == MouseAction::Down);
    let click_count = i32::from(action != MouseAction::Move);
    p.dispatch_mouse(&MouseInput { action, x, y, button, buttons, click_count, modifiers: 0, force: None });
}

fn drag(p: &mut Page, x: f64, y: f64) {
    let (action, button) = (MouseAction::Move, MouseButton::Left);
    p.dispatch_mouse(&MouseInput { action, x, y, button, buttons: 1, click_count: 0, modifiers: 0, force: None });
}

fn click(p: &mut Page, at: (f64, f64)) {
    mouse(p, MouseAction::Move, at);
    mouse(p, MouseAction::Down, at);
    mouse(p, MouseAction::Up, at);
}

/// Журнал с прошлого чтения.
fn log(p: &mut Page) -> String {
    ev(p, "log.splice(0).join(' ')")
}

/// `mouse_boundary_events_after_removing_last_over_element.html`, первый подтест: предки уже
/// получили `mouseenter` и второго не получают, а уход с них виден.
#[test]
fn removed_in_click() {
    let mut p = load();
    ev(&mut p, "watch(MOUSE, b, g, p, c); c.addEventListener('click', () => { c.remove(); log = [] })");
    click(&mut p, INNER);
    mouse(&mut p, MouseAction::Move, BODY);
    assert_eq!(log(&mut p), "mouseover@p mouseout@p mouseleave@p mouseleave@g mouseover@b mousemove@b");
}

/// То же для событий указателя, снято с Chrome 157: указатель остался на месте снятого — предок
/// получает `pointerover` без `pointerenter`, хотя место снятого он уже занял.
#[test]
fn pointer_stays_over_removed() {
    let mut p = load();
    ev(
        &mut p,
        "watch('pointerover pointerenter pointerout pointerleave pointermove', b, g, p, c); \
         c.addEventListener('click', () => { c.remove(); log = [] })",
    );
    click(&mut p, INNER);
    mouse(&mut p, MouseAction::Move, (21.0, 121.0));
    assert_eq!(log(&mut p), "pointerover@p pointermove@p");
    mouse(&mut p, MouseAction::Move, BODY);
    assert_eq!(log(&mut p), "pointerout@p pointerleave@p pointerleave@g pointerover@b pointermove@b");
}

/// Там же, второй подтест: снят корневой элемент тени — место занимает её хозяин.
#[test]
fn removed_in_shadow() {
    let mut p = load();
    ev(
        &mut p,
        "p.id = 'h'; c.remove(); const root = p.attachShadow({mode: 'open'}); root.innerHTML = '<div id=c style=\"width:40px;height:40px\"></div>'; \
         const inner = root.firstChild; watch(MOUSE, b, g, p, root, inner); \
         inner.addEventListener('click', () => { inner.remove(); log = [] })",
    );
    click(&mut p, INNER);
    mouse(&mut p, MouseAction::Move, BODY);
    assert_eq!(log(&mut p), "mouseover@h mouseout@h mouseleave@h mouseleave@g mouseover@b mousemove@b");
}

/// `mousemove_after_mouseover_target_removed.html`: элемент снят или заменён в своём `mouseover` —
/// `mousemove` того же движения получает оставшийся предок, а не новый элемент под мышью.
#[test]
fn mousemove_goes_to_remaining_ancestor() {
    for (change, target) in [
        ("c.remove()", "p"),
        ("c.outerHTML = c.outerHTML", "p"),
        ("p.remove()", "g"),
        ("p.outerHTML = p.outerHTML", "g"),
    ] {
        let mut p = load();
        mouse(&mut p, MouseAction::Move, BODY);
        ev(
            &mut p,
            &format!(
                "c.addEventListener('mouseover', () => {{ {change} }}, {{once: true}}); \
                 g.addEventListener('mousemove', e => log.push(e.target.id))"
            ),
        );
        mouse(&mut p, MouseAction::Move, INNER);
        assert_eq!(log(&mut p), target, "{change}");
    }
}

/// `synthetic-mouse-enter-leave-over-out-button-state-after-target-removed.tentative.html`, подтесты,
/// которые проходит Chrome: снятие в `mousedown` даёт родителю `mouseover` без `mouseenter`.
#[test]
fn removed_in_mousedown() {
    let mut p = load();
    ev(&mut p, "watch('mouseover mouseenter', p, c); c.addEventListener('mousedown', () => { c.remove(); log = [] })");
    mouse(&mut p, MouseAction::Move, INNER);
    mouse(&mut p, MouseAction::Down, INNER);
    idle(&mut p);
    mouse(&mut p, MouseAction::Up, INNER);
    idle(&mut p);
    assert_eq!(log(&mut p), "mouseover@p");
}

/// Blink `MouseEventManager::HandleRemoveSubtree`: снятый нажатый узел забыт, и возвращённый на место
/// `click` не получает; снятие соседа нажатию не мешает.
#[test]
fn pressed_node_removed_and_returned() {
    let mut p = load();
    ev(&mut p, "watch('click', p, c); c.addEventListener('mousedown', () => { c.remove(); p.append(c) }, {once: true})");
    click(&mut p, INNER);
    assert_eq!(log(&mut p), "");
    ev(&mut p, "p.append(document.createElement('i')); c.addEventListener('mousedown', () => p.lastChild.remove(), {once: true})");
    click(&mut p, INNER);
    assert_eq!(log(&mut p), "click@c");
}

/// Blink `HandleRemoveSubtree` с `include_root == false`: дети сняты разом (`textContent`,
/// `replaceChildren`) — под мышью остаётся сам элемент.
#[test]
fn children_removed_at_once() {
    for change in ["p.textContent = ''", "p.replaceChildren()", "p.innerHTML = ''"] {
        let mut p = load();
        ev(&mut p, &format!("watch(MOUSE, b, g, p, c); c.addEventListener('click', () => {{ {change}; log = [] }})"));
        click(&mut p, INNER);
        mouse(&mut p, MouseAction::Move, BODY);
        assert_eq!(
            log(&mut p),
            "mouseover@p mouseout@p mouseleave@p mouseleave@g mouseover@b mousemove@b",
            "{change}"
        );
    }
}

/// Blink `DispatchMouseClickIfNeeded` → `ParentForClickEvent` (`FlatTreeTraversal::Parent`): нажатие и
/// отпускание на разных узлах тени без общего элемента в ней дают `click` хозяину, на узлах одного
/// слота — слоту.
#[test]
fn click_common_ancestor_in_flat_tree() {
    let two = "<div style='height:20px'></div><div style='height:20px'></div>";
    for (build, expected) in [
        (format!("root.innerHTML = \"{two}\""), "p"),
        (format!("p.innerHTML = \"{two}\"; root.innerHTML = '<slot id=s></slot>'"), "s"),
        // Слоты на разной глубине тени (снято в Chrome 157).
        (
            "p.innerHTML = \"<div slot=x style='height:20px'></div><div style='height:20px'></div>\"; \
             root.innerHTML = '<div id=w><div><slot name=x></slot></div><slot></slot></div>'"
                .into(),
            "w",
        ),
    ] {
        let mut p = load();
        ev(
            &mut p,
            &format!(
                "const root = p.attachShadow({{mode: 'open'}}); {build}; \
                 g.addEventListener('click', e => log.push(e.composedPath()[0].id))"
            ),
        );
        mouse(&mut p, MouseAction::Move, (20.0, 110.0));
        mouse(&mut p, MouseAction::Down, (20.0, 110.0));
        mouse(&mut p, MouseAction::Move, (20.0, 130.0));
        mouse(&mut p, MouseAction::Up, (20.0, 130.0));
        assert_eq!(log(&mut p), expected, "{build}");
    }
}

/// Blink `HandleMouseReleaseEventUpdateStates` → `InvalidateClick`: отпускание без своего нажатия
/// `click` не даёт.
#[test]
fn second_release_without_press() {
    let mut p = load();
    ev(&mut p, "watch('mouseup click', c)");
    click(&mut p, INNER);
    mouse(&mut p, MouseAction::Up, INNER);
    assert_eq!(log(&mut p), "mouseup@c click@c mouseup@c");
}

/// События границ идут по плоскому дереву и при слотах на разной глубине тени: общий предок —
/// `w` в тени, повторного `mouseenter` ни у него, ни у хозяина нет (снято в Chrome 157).
#[test]
fn boundary_events_between_slots_of_different_depth() {
    let mut p = load();
    ev(
        &mut p,
        "const root = p.attachShadow({mode: 'open'}); \
         root.innerHTML = '<div id=w><div id=i><slot name=x></slot></div><slot name=y></slot></div>'; \
         p.innerHTML = '<div id=x slot=x style=\"height:20px\"></div><div id=y slot=y style=\"height:20px\"></div>'; \
         watch('mouseenter mouseleave', g, p, x, y, root.getElementById('w'), root.getElementById('i'))",
    );
    for (y, expected) in [
        (110.0, "mouseenter@g mouseenter@p mouseenter@w mouseenter@i mouseenter@x"),
        (130.0, "mouseleave@x mouseleave@i mouseenter@y"),
        (110.0, "mouseleave@y mouseenter@i mouseenter@x"),
    ] {
        mouse(&mut p, MouseAction::Move, (20.0, y));
        assert_eq!(log(&mut p), expected);
    }
}

/// Протяжка, чей обработчик `mousemove` снял цель попадания или лишил её бокса: это движение
/// выделение не тянет, следующее — тянет (Blink `MouseEventManager::HandleMouseDraggedEvent`;
/// снято в Chrome 157).
#[test]
fn drag_target_removed_in_mousemove() {
    let text = "second line";
    for (inner, change, first) in [
        (text, "", "Range"),
        (text, "x.remove()", "Caret"),
        (text, "o.remove()", "Caret"),
        (text, "x.style.display = 'none'", "Caret"),
        (text, "x.textContent = 'other words'", "Caret"),
        ("", "", "Range"),
        ("", "x.remove()", "Caret"),
        ("", "x.style.display = 'none'", "Caret"),
    ] {
        let mut p = load();
        ev(
            &mut p,
            &format!(
                "b.innerHTML = \"<style>#t, #o, #x {{ height: 40px }}</style><div id=t>hello world</div>\
                 <div id=o><div id=x>{inner}</div></div><div>third line</div>\"; \
                 x.addEventListener('mousemove', () => {{ {change} }}, {{once: true}})"
            ),
        );
        mouse(&mut p, MouseAction::Move, (2.0, 10.0));
        mouse(&mut p, MouseAction::Down, (2.0, 10.0));
        for ((x, y), expected) in [((40.0, 50.0), first), ((42.0, 51.0), "Range")] {
            drag(&mut p, x, y);
            assert_eq!(ev(&mut p, "getSelection().type"), expected, "«{inner}», {change}, x={x}");
        }
    }
}

/// То же при отменённом `selectstart` нажатия: движение, снявшее цель, нового `selectstart` не
/// даёт, его даёт следующее (снято в Chrome 157).
#[test]
fn drag_after_target_removed_asks_selectstart_later() {
    for (change, first) in [("", "selectstart move selectstart"), ("x.remove()", "selectstart move")] {
        let mut p = load();
        ev(
            &mut p,
            &format!(
                "b.innerHTML = \"<style>#t, #x {{ height: 40px }}</style><div id=t>hello world</div>\
                 <div id=x>second line</div><div>third line</div>\"; getSelection().collapse(t.firstChild, 3); \
                 document.addEventListener('selectstart', e => {{ log.push(e.type); if (log.length == 1) e.preventDefault() }}); \
                 x.addEventListener('mousemove', () => {{ log.push('move'); {change} }}, {{once: true}})"
            ),
        );
        mouse(&mut p, MouseAction::Move, (2.0, 10.0));
        mouse(&mut p, MouseAction::Down, (2.0, 10.0));
        for ((x, y), expected) in [((40.0, 50.0), first), ((42.0, 51.0), "selectstart move selectstart")] {
            drag(&mut p, x, y);
            assert_eq!(ev(&mut p, "log.join(' ')"), expected, "{change}, x={x}");
        }
    }
}
