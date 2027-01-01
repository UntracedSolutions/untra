#![forbid(unsafe_code)]
//! Доверенный ввод мыши и геометрия узла (ADR 015; `Page::dispatch_mouse`, `node_quads`,
//! `node_box_model`, `scroll_into_view`, `describe_backend_node`). Профиль windows-x64: окно
//! 929×861. Журнал событий страницы читается `evaluate` теста.

use std::sync::Arc;
use std::time::Duration;
use untra_dom::{MOD_CTRL, MouseAction, MouseButton, MouseInput};
use untra_page::{LoadOptions, Page, Remote, RemoteOptions, RunLimits, RunOutcome};

const LOG: &str = "<script>var log = []; function rec(e) { log.push(e.type + '@' + (e.target.id || e.target.nodeName)); }\
    for (const t of ['pointerover','pointerenter','pointerout','pointerleave','pointermove','pointerdown','pointerup',\
    'mouseover','mouseenter','mouseout','mouseleave','mousemove','mousedown','mouseup','click','auxclick','dblclick',\
    'contextmenu','focus','blur']) addEventListener(t, rec, true);</script>";

/// Профиль windows-x64 с частотой кадров 60 Гц (события `scroll` — в кадре).
fn profile() -> untra_profile::Profile {
    framed(include_str!("../../../profile/examples/windows-x64-cft157-ref.json"))
}

/// Профиль linux-x64 — где на Windows поведение другое.
fn linux_profile() -> untra_profile::Profile {
    framed(include_str!("../../../profile/examples/linux-x64-cft157-ref.json"))
}

fn framed(text: &str) -> untra_profile::Profile {
    let mut p = untra_profile::load(text).expect("пример профиля");
    p.screen.refresh_rate = Some(60.0);
    p
}

fn load(html: &str) -> Page {
    load_profile(html, profile())
}

fn load_profile(html: &str, profile: untra_profile::Profile) -> Page {
    let opts = LoadOptions { virtual_time: true, profile: Some(Arc::new(profile)), ..LoadOptions::DEFAULT };
    let doc = format!("<!DOCTYPE html><style>body {{ margin: 8px }}</style>{LOG}{html}");
    crate::testfonts::setup();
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

fn mouse(action: MouseAction, x: f64, y: f64, button: MouseButton, buttons: u16, click_count: i32) -> MouseInput {
    MouseInput { action, x, y, button, buttons, click_count, modifiers: 0, force: None }
}

/// Движение, нажатие и отпускание левой в точке (как Playwright `click`).
fn click(p: &mut Page, x: f64, y: f64, count: i32) {
    p.dispatch_mouse(&mouse(MouseAction::Move, x, y, MouseButton::None, 0, 0));
    p.dispatch_mouse(&mouse(MouseAction::Down, x, y, MouseButton::Left, 1, count));
    p.dispatch_mouse(&mouse(MouseAction::Up, x, y, MouseButton::Left, 0, count));
}

fn take_log(p: &mut Page) -> String {
    ev(p, "(() => { const s = log.join(' '); log = []; return s; })()")
}

fn backend(p: &mut Page, expr: &str) -> u32 {
    let ctx = p.main_context();
    let opts = RemoteOptions { await_promise: false, return_by_value: false, group: None };
    match p.evaluate_remote(ctx, expr, &opts).expect("вычисление") {
        Remote::Object(o) => p.remote_backend_node_id(o.handle).expect("узел"),
        _ => panic!("не объект: {expr}"),
    }
}

const BOX: &str = "<button id=b style='box-sizing:content-box; position:absolute; left:20px; top:30px; width:100px; height:40px; \
    border:2px solid; padding:3px; margin:5px'>B</button>";

/// Полная цепочка клика: события границ (указатель, затем мышь), движение, нажатие с фокусом,
/// отпускание и `click`; все события доверенные.
#[test]
fn click_chain_order_and_trust() {
    let mut p = load(BOX);
    // Рамка кнопки: 25..135 × 35..85.
    click(&mut p, 60.0, 50.0, 1);
    let log = take_log(&mut p);
    // `enter`/`leave` без слушателей у узлов цепочки окну не видны (Blink `BoundaryEventDispatcher`).
    let expect = "pointerover@b mouseover@b pointermove@b mousemove@b \
        pointerdown@b mousedown@b focus@b pointerup@b mouseup@b click@b";
    assert_eq!(log, expect.split_whitespace().collect::<Vec<_>>().join(" "));
    ev(&mut p, "var seen = []; for (const t of ['pointerdown','mousedown','mouseup','click']) addEventListener(t, e => \
        seen.push([e.type, e.constructor.name, e.isTrusted, e.detail, e.button, e.buttons, e.clientX, e.clientY, \
        e.pageX, e.offsetX, e.offsetY, e.bubbles, e.cancelable, e.composed, e.view === window].join()));");
    p.dispatch_mouse(&mouse(MouseAction::Down, 60.5, 50.25, MouseButton::Left, 1, 1));
    p.dispatch_mouse(&mouse(MouseAction::Up, 60.5, 50.25, MouseButton::Left, 0, 1));
    // `pointerdown` — дробные координаты; поле отступа начинается с 27, 37.
    let seen = ev(&mut p, "seen.join(' | ')");
    assert_eq!(
        seen,
        "pointerdown,PointerEvent,true,0,0,1,60.5,50.25,60.5,33.5,13.25,true,true,true,true | \
         mousedown,MouseEvent,true,1,0,1,60,50,60,34,13,true,true,true,true | \
         mouseup,MouseEvent,true,1,0,0,60,50,60,34,13,true,true,true,true | \
         click,PointerEvent,true,1,0,0,60,50,60,34,13,true,true,true,true"
    );
    let ptr = "new Promise(r => addEventListener('pointermove', e => r([e.pointerId, e.pointerType, e.isPrimary, \
        e.pressure, e.width, e.button, e.persistentDeviceId].join()), {once: true}))";
    ev(&mut p, &format!("var pm; {ptr}.then(v => pm = v)"));
    p.dispatch_mouse(&mouse(MouseAction::Move, 61.0, 51.0, MouseButton::None, 0, 0));
    assert_eq!(ev(&mut p, "pm"), "1,mouse,true,0,1,-1,1");
}

/// Экранные координаты — начало окна просмотра на экране из профиля плюс точка окна;
/// `movementX` — разность с прошлой точкой в тех же единицах, что `screenX`, при любом `devicePixelRatio`.
#[test]
fn screen_and_movement() {
    let mut p = load(BOX);
    p.dispatch_mouse(&mouse(MouseAction::Move, 10.0, 10.0, MouseButton::None, 0, 0));
    ev(&mut p, "var mv; addEventListener('mousemove', e => mv = [e.screenX - e.clientX, \
        screenX + (outerWidth - innerWidth) / 2, e.screenY - e.clientY, \
        screenY + outerHeight - innerHeight - (outerWidth - innerWidth) / 2, e.movementX, e.movementY].join())");
    p.dispatch_mouse(&mouse(MouseAction::Move, 15.0, 12.0, MouseButton::None, 0, 0));
    let v = ev(&mut p, "mv");
    let f: Vec<&str> = v.split(',').collect();
    assert_eq!(f[0], f[1], "{v}");
    assert_eq!(f[2], f[3], "{v}");
    assert_eq!(f[4], "5", "{v}");
    assert_eq!(f[5], "2", "{v}");
}

/// Второй щелчок серии: `click` с `detail` 2, затем `dblclick`.
#[test]
fn double_click() {
    let mut p = load(BOX);
    click(&mut p, 60.0, 50.0, 1);
    take_log(&mut p);
    ev(&mut p, "var det = []; addEventListener('click', e => det.push(e.detail)); addEventListener('dblclick', e => \
        det.push('dbl' + e.detail + e.constructor.name + e.isTrusted))");
    p.dispatch_mouse(&mouse(MouseAction::Down, 60.0, 50.0, MouseButton::Left, 1, 2));
    p.dispatch_mouse(&mouse(MouseAction::Up, 60.0, 50.0, MouseButton::Left, 0, 2));
    assert_eq!(take_log(&mut p), "pointerdown@b mousedown@b pointerup@b mouseup@b click@b dblclick@b");
    assert_eq!(ev(&mut p, "det.join()"), "2,dbl2MouseEventtrue");
}

/// Правая кнопка на Linux: `contextmenu` — после `mousedown` (на Windows — после `mouseup`), вместо `click` —
/// `auxclick`; Ctrl+левая меню не открывает — обычный `click`.
#[test]
fn right_button_and_ctrl_click_on_linux() {
    let mut p = load_profile(BOX, linux_profile());
    p.dispatch_mouse(&mouse(MouseAction::Move, 60.0, 50.0, MouseButton::None, 0, 0));
    take_log(&mut p);
    p.dispatch_mouse(&mouse(MouseAction::Down, 60.0, 50.0, MouseButton::Right, 2, 1));
    p.dispatch_mouse(&mouse(MouseAction::Up, 60.0, 50.0, MouseButton::Right, 0, 1));
    assert_eq!(take_log(&mut p), "pointerdown@b mousedown@b focus@b contextmenu@b pointerup@b mouseup@b auxclick@b");
    let ctrl = MouseInput { modifiers: MOD_CTRL, ..mouse(MouseAction::Down, 60.0, 50.0, MouseButton::Left, 1, 1) };
    p.dispatch_mouse(&ctrl);
    p.dispatch_mouse(&MouseInput { action: MouseAction::Up, buttons: 0, ..ctrl });
    assert_eq!(take_log(&mut p), "pointerdown@b mousedown@b pointerup@b mouseup@b click@b");
}

/// Перекрытая цель: событие получает верхний элемент; `pointer-events: none` пропускает к
/// нижнему. Смена цели — `out`/`leave` у прежней с `relatedTarget`.
#[test]
fn target_under_overlay() {
    let html = format!("{BOX}<div id=o style='position:absolute; left:0; top:0; width:80px; height:200px'></div>");
    let mut p = load(&html);
    click(&mut p, 60.0, 50.0, 1);
    let log = take_log(&mut p);
    assert!(log.ends_with("pointerdown@o mousedown@o pointerup@o mouseup@o click@o"), "{log}");
    assert!(!log.contains("@b"), "{log}");
    ev(&mut p, "var rel; b.addEventListener('mouseover', e => rel = e.relatedTarget.id); o.style.pointerEvents = 'none'");
    p.dispatch_mouse(&mouse(MouseAction::Move, 61.0, 50.0, MouseButton::None, 0, 0));
    assert_eq!(
        take_log(&mut p),
        "pointerout@o pointerover@b mouseout@o mouseover@b pointermove@b mousemove@b"
    );
    assert_eq!(ev(&mut p, "rel"), "o");
    assert_eq!(ev(&mut p, "document.elementFromPoint(61, 50).id"), "b");
}

/// `enter`/`leave` (Blink `BoundaryEventDispatcher::SendBoundaryEventsSameOrigin`): узлу цепочки —
/// только при его слушателе этого типа или перехватывающем у кого-то из цепочки (документ — да,
/// окно — нет); тогда — всей цепочке от общего предка, и окно видит их в фазе захвата.
#[test]
fn enter_leave_need_node_listeners() {
    let html = format!("{BOX}<div id=o style='position:absolute; left:0; top:200px; width:80px; height:80px'></div>");
    let mut p = load(&html);
    ev(&mut p, "b.addEventListener('mouseenter', () => {}); o.onpointerleave = () => {};");
    p.dispatch_mouse(&mouse(MouseAction::Move, 60.0, 50.0, MouseButton::None, 0, 0));
    assert_eq!(take_log(&mut p), "pointerover@b mouseover@b mouseenter@b pointermove@b mousemove@b");
    p.dispatch_mouse(&mouse(MouseAction::Move, 40.0, 240.0, MouseButton::None, 0, 0));
    assert_eq!(take_log(&mut p), "pointerout@b pointerover@o mouseout@b mouseover@o pointermove@o mousemove@o");
    p.dispatch_mouse(&mouse(MouseAction::Move, 60.0, 50.0, MouseButton::None, 0, 0));
    assert_eq!(
        take_log(&mut p),
        "pointerout@o pointerleave@o pointerover@b mouseout@o mouseover@b mouseenter@b pointermove@b mousemove@b"
    );
    // Перехватывающий у документа — события всей цепочке до общего предка (`BODY`).
    ev(&mut p, "document.addEventListener('pointerenter', () => {}, true)");
    p.dispatch_mouse(&mouse(MouseAction::Move, 40.0, 240.0, MouseButton::None, 0, 0));
    assert_eq!(take_log(&mut p), "pointerout@b pointerover@o pointerenter@o mouseout@b mouseover@o pointermove@o mousemove@o");
}

const NESTED: &str = "<div id=w style='position:absolute; left:0; top:200px; width:100px; height:100px'><div id=c \
    style='position:absolute; left:10px; top:10px; width:50px; height:50px'></div></div><div id=o style='position:absolute; \
    left:300px; top:200px; width:80px; height:80px'></div><div id=x></div>";

/// Цепочки предков для `leave`/`enter` — снимок до их рассылки (Blink `BuildAncestorChain`):
/// `leave` идёт всей снятой цепочке, даже если обработчик снял узел из дерева.
#[test]
fn leave_follows_ancestor_snapshot() {
    let mut p = load(NESTED);
    p.dispatch_mouse(&mouse(MouseAction::Move, 30.0, 230.0, MouseButton::None, 0, 0));
    ev(&mut p, "c.onpointerleave = () => c.remove(); w.onpointerleave = () => {};");
    take_log(&mut p);
    p.dispatch_mouse(&mouse(MouseAction::Move, 320.0, 240.0, MouseButton::None, 0, 0));
    let log = take_log(&mut p);
    assert!(log.starts_with("pointerout@c pointerleave@c pointerleave@w pointerover@o"), "{log}");
}

/// Цепочка `enter` снята до обработчиков `leave`: перенос узла в них новых предков в рассылку не
/// добавляет.
#[test]
fn enter_chain_is_taken_before_leave_handlers() {
    let mut p = load(NESTED);
    p.dispatch_mouse(&mouse(MouseAction::Move, 320.0, 240.0, MouseButton::None, 0, 0));
    ev(&mut p, "o.onpointerleave = () => x.append(w); for (const n of [x, w, c]) n.addEventListener('pointerenter', () => {});");
    take_log(&mut p);
    p.dispatch_mouse(&mouse(MouseAction::Move, 30.0, 230.0, MouseButton::None, 0, 0));
    let log = take_log(&mut p);
    assert!(log.starts_with("pointerout@o pointerleave@o pointerover@c pointerenter@w pointerenter@c mouseout@o"), "{log}");
    assert_eq!(ev(&mut p, "w.parentNode.id"), "x");
}

/// `label` во время своего щелчка по элементу управления (`processing_click_`) новый `click` не
/// обрабатывает; фокус — только элементу управления, фокусируемому мышью (`IsMouseFocusable`).
#[test]
fn label_click_reentry_and_mouse_focusable_control() {
    let html = "<input id=t style='position:absolute; left:200px; top:10px; width:100px; height:20px; margin:0'>\
        <input id=u style='position:absolute; left:200px; top:60px; width:100px; height:20px; margin:0'>\
        <label id=l for=t style='position:absolute; left:50px; top:10px; width:60px; height:20px'>L</label>\
        <label id=m for=mt>M</label><meter id=mt></meter>";
    let mut p = load(html);
    ev(&mut p, "var n = 0; t.addEventListener('click', () => { n++; if (n === 1) { u.focus(); l.click(); } })");
    click(&mut p, 80.0, 20.0, 1);
    assert_eq!(ev(&mut p, "[document.activeElement.id, n].join()"), "u,1");
    // Элемент управления не фокусируем: фокус не сдвигается, щелчок ему — есть.
    ev(&mut p, "var mc = 0; mt.addEventListener('click', () => mc++); u.focus(); m.click()");
    assert_eq!(ev(&mut p, "[document.activeElement.id, mc].join()"), "u,1");
}

/// Щелчок по `label` (Blink `HTMLLabelElement::DefaultEventHandlerInternal`): фокус элементу
/// управления, затем `DispatchSimulatedClick` с исходным `click` — доверенный `PointerEvent` с его
/// `detail`, `pointerId`, `pointerType`, координатами экрана и окна; `offsetX/Y` — от поля
/// отступа элемента управления.
#[test]
fn label_click_focuses_and_clicks_control() {
    let html = "<input id=t style='position:absolute; left:200px; top:10px; width:100px; height:20px; margin:0; \
        border:1px solid; padding:0'><label id=l for=t style='position:absolute; left:50px; top:10px; width:60px; \
        height:20px'>L</label>";
    let mut p = load(html);
    ev(&mut p, "var seen = []; t.addEventListener('click', e => seen.push([e.target.id, e.isTrusted, e.detail, \
        e.pointerId, e.pointerType, e.isPrimary, e.button, e.buttons, e.clientX, e.clientY, e.screenX - e.clientX, \
        e.screenY - e.clientY, e.offsetX, e.offsetY, e.constructor.name].join()))");
    click(&mut p, 80.0, 20.0, 1);
    let log = take_log(&mut p);
    assert!(log.ends_with("pointerup@l mouseup@l click@l focus@t click@t"), "{log}");
    assert_eq!(ev(&mut p, "document.activeElement.id"), "t");
    let seen = ev(&mut p, "seen.join(' | ')");
    let f: Vec<&str> = seen.split(',').collect();
    assert_eq!(f[..10].join(","), "t,true,1,1,mouse,false,0,0,80,20", "{seen}");
    assert_eq!(f[12..].join(","), "-121,9,PointerEvent", "{seen}");
    // Экранные координаты — исходного `click`.
    ev(&mut p, "var shift; l.addEventListener('click', e => shift = [e.screenX - e.clientX, e.screenY - e.clientY].join())");
    click(&mut p, 80.0, 20.0, 1);
    assert_eq!(ev(&mut p, "shift"), f[10..12].join(","));
    assert_ne!(f[10..12].join(","), "0,0", "{seen}");
    // `label.click()` из скрипта: недоверенный, без указателя, фокус — тоже.
    ev(&mut p, "t.blur(); seen = []; l.click()");
    assert_eq!(ev(&mut p, "document.activeElement.id"), "t");
    let seen = ev(&mut p, "seen.join(' | ')");
    assert!(seen.starts_with("t,false,0,-1,,false,0,0,0,0,"), "{seen}");
}

/// Отменённый `pointerdown`: совместимых событий мыши нет до `pointerup`, фокуса нет, `click` есть.
#[test]
fn canceled_pointerdown_suppresses_mouse() {
    let mut p = load(BOX);
    p.dispatch_mouse(&mouse(MouseAction::Move, 60.0, 50.0, MouseButton::None, 0, 0));
    ev(&mut p, "b.addEventListener('pointerdown', e => e.preventDefault())");
    take_log(&mut p);
    p.dispatch_mouse(&mouse(MouseAction::Down, 60.0, 50.0, MouseButton::Left, 1, 1));
    p.dispatch_mouse(&mouse(MouseAction::Move, 62.0, 50.0, MouseButton::Left, 1, 0));
    p.dispatch_mouse(&mouse(MouseAction::Up, 62.0, 50.0, MouseButton::Left, 0, 1));
    p.dispatch_mouse(&mouse(MouseAction::Move, 63.0, 50.0, MouseButton::None, 0, 0));
    assert_eq!(take_log(&mut p), "pointerdown@b pointermove@b pointerup@b click@b pointermove@b mousemove@b");
    assert_eq!(ev(&mut p, "document.activeElement.nodeName"), "BODY");
}

/// Выключенный элемент управления: `mousedown`/`mouseup`/`click` не доходят ни до него, ни до
/// предков; события указателя и `mousemove` — доходят.
#[test]
fn disabled_control() {
    let html = "<div id=w><button id=d disabled style='position:absolute; left:20px; top:30px; width:100px; \
        height:40px'>D</button></div>";
    let mut p = load(html);
    click(&mut p, 60.0, 50.0, 1);
    let log = take_log(&mut p);
    assert!(log.ends_with("pointermove@d mousemove@d pointerdown@d pointerup@d"), "{log}");
    assert!(!log.contains("click") && !log.contains("mousedown"), "{log}");
}

/// Действия по умолчанию `click`: флажок, `label`, ссылка на фрагмент; `preventDefault` их
/// отменяет.
#[test]
fn default_actions() {
    let html = "<input type=checkbox id=c style='position:absolute; left:10px; top:10px; width:20px; height:20px; margin:0'>\
        <label id=l for=c style='position:absolute; left:50px; top:10px; width:60px; height:20px'>L</label>\
        <a id=a href='#frag' style='position:absolute; left:10px; top:50px; width:60px; height:20px; display:block'>A</a>";
    let mut p = load(html);
    click(&mut p, 20.0, 20.0, 1);
    assert_eq!(ev(&mut p, "c.checked"), "true");
    click(&mut p, 80.0, 20.0, 1);
    assert_eq!(ev(&mut p, "c.checked"), "false");
    ev(&mut p, "c.addEventListener('click', e => e.preventDefault())");
    click(&mut p, 20.0, 20.0, 1);
    assert_eq!(ev(&mut p, "c.checked"), "false");
    click(&mut p, 30.0, 60.0, 1);
    idle(&mut p);
    assert_eq!(ev(&mut p, "location.hash"), "#frag");
}

/// Геометрия по `backendNodeId`: рамки, блочная модель, текст — сам текст; без бокса и без узла —
/// тексты ошибок Chrome.
#[test]
fn node_geometry() {
    let html = format!("{BOX}<p id=t style='position:absolute; left:200px; top:100px; margin:0; font-size:20px'>\
        <span>ab</span>cd</p><div id=n style='display:none'></div>");
    let mut p = load(&html);
    let b = backend(&mut p, "b");
    assert_eq!(p.node_quads(b).expect("рамки"), vec![[25.0, 35.0, 135.0, 35.0, 135.0, 85.0, 25.0, 85.0]]);
    let m = p.node_box_model(b).expect("модель");
    assert_eq!(m.border, [25.0, 35.0, 135.0, 35.0, 135.0, 85.0, 25.0, 85.0]);
    assert_eq!(m.padding, [27.0, 37.0, 133.0, 37.0, 133.0, 83.0, 27.0, 83.0]);
    assert_eq!(m.content, [30.0, 40.0, 130.0, 40.0, 130.0, 80.0, 30.0, 80.0]);
    assert_eq!(m.margin, [20.0, 30.0, 140.0, 30.0, 140.0, 90.0, 20.0, 90.0]);
    assert_eq!((m.width, m.height), (110, 50));
    // Текст «cd» — справа от «ab» в той же строке; совпадает с `Range.getClientRects` не нужно —
    // сравниваем с рамкой `span` и абзаца.
    let text = backend(&mut p, "t.lastChild");
    let q = p.node_quads(text).expect("текст");
    let span = ev(&mut p, "(() => { const r = t.firstElementChild.getBoundingClientRect(); return [r.right, r.top, r.bottom].join(); })()");
    let s: Vec<f64> = span.split(',').map(|v| v.parse().expect("число")).collect();
    assert_eq!(q.len(), 1);
    assert_eq!((q[0][0], q[0][1], q[0][7]), (s[0], s[1], s[2]), "{q:?} {span}");
    let pw: f64 = ev(&mut p, "t.getBoundingClientRect().right").parse().expect("число");
    assert_eq!(q[0][2], pw);
    let n = backend(&mut p, "n");
    assert_eq!(p.node_quads(n).unwrap_err(), "Could not compute content quads.");
    assert_eq!(p.node_box_model(n).unwrap_err(), "Could not compute box model.");
    assert_eq!(p.scroll_into_view(n, None).unwrap_err(), "Node does not have a layout object");
    let gone = backend(&mut p, "let x = document.createElement('div'); x");
    assert_eq!(p.scroll_into_view(gone, None).unwrap_err(), "Node is detached from document");
    assert_eq!(p.node_quads(999_999).unwrap_err(), "No node found for given backend id");
}

/// `scrollIntoViewIfNeeded`: видимый — без прокрутки; ниже окна — в центр окна, `scrollY`,
/// событие `scroll`; затем проверка попадания и `clientX`/`pageY` с учётом прокрутки.
#[test]
fn scroll_into_view_and_click() {
    let html = "<div style='height:3000px'><i id=v style='display:block; height:20px'></i></div><button id=far style='position:absolute; left:20px; top:2000px; \
        width:100px; height:40px'>F</button>";
    let mut p = load(html);
    ev(&mut p, "var sc = 0; addEventListener('scroll', () => sc++)");
    let top = backend(&mut p, "v");
    p.scroll_into_view(top, None).expect("видимый");
    assert_eq!(ev(&mut p, "scrollY"), "0");
    let far = backend(&mut p, "far");
    p.scroll_into_view(far, None).expect("прокрутка");
    // Центр: 2000 + (40 - 861) / 2 = 1589.5.
    let y: f64 = ev(&mut p, "scrollY").parse().expect("число");
    assert!((y - 1589.5).abs() <= 0.5, "{y}");
    idle(&mut p);
    assert_eq!(ev(&mut p, "sc"), "1");
    let q = p.node_quads(far).expect("рамки")[0];
    assert!((q[1] - (2000.0 - y)).abs() < 1e-9, "{q:?}");
    let (cx, cy) = ((q[0] + q[2]) / 2.0, (q[1] + q[5]) / 2.0);
    ev(&mut p, "var at; far.addEventListener('click', e => at = [e.clientY, e.pageY].join())");
    click(&mut p, cx, cy, 1);
    assert_eq!(ev(&mut p, "at"), format!("{},{}", cy.floor(), (cy + y).floor()));
    // Повтор — уже видно, прокрутки нет.
    p.scroll_into_view(far, None).expect("видимый");
    assert_eq!(ev(&mut p, "scrollY"), format!("{y}"));
    // Видна частично (10 px снизу) — к ближнему краю: низ кнопки к низу окна, 2040 - 861.
    assert_eq!(p.scroll_window_to(None, Some(2000.0 - 861.0 + 10.0)), (0, 1149));
    p.scroll_into_view(far, None).expect("частично");
    assert_eq!(ev(&mut p, "scrollY"), "1179");
    assert_eq!(p.scroll_window_to(None, Some(0.0)), (0, 0));
    assert_eq!(ev(&mut p, "scrollY"), "0");
}

/// Описание узла без исполнения JS: тип, имена, значение, атрибуты, дети, кадр.
#[test]
fn describe_node() {
    let mut p = load("<div id=d class='x y'>t<i></i></div><iframe id=f srcdoc='<p>'></iframe>");
    let d = backend(&mut p, "d");
    let info = p.describe_backend_node(d).expect("описание");
    let s = &info.description;
    assert_eq!((s.node_type, s.node_name.as_str(), s.local_name.as_str()), (1, "DIV", "div"));
    assert_eq!(s.attributes, vec!["id", "d", "class", "x y"]);
    assert_eq!((s.child_node_count, s.connected), (2, true));
    assert_eq!(info.frame_id, None);
    assert_eq!(info.owner_frame_id, Some(p.main_frame()));
    let t = backend(&mut p, "d.firstChild");
    let ts = p.describe_backend_node(t).expect("текст").description;
    assert_eq!((ts.node_type, ts.node_name.as_str(), ts.node_value.as_str(), ts.local_name.as_str()), (3, "#text", "t", ""));
    let f = backend(&mut p, "f");
    let fi = p.describe_backend_node(f).expect("кадр");
    assert!(fi.frame_id.is_some_and(|id| id != p.main_frame()), "{fi:?}");
    let doc = backend(&mut p, "document");
    assert_eq!(p.describe_backend_node(doc).expect("документ").frame_id, Some(p.main_frame()));
}

const FIELD: &str = "<input id=i value='alpha beta' style='position:absolute; left:20px; top:30px; width:300px; \
    height:20px; padding:0; border:0; font:16px monospace'>\
    <script>var sc = []; document.addEventListener('selectionchange', e => sc.push(e.target.id || e.target.nodeName));</script>";

/// `selectionchange` поля — одно на изменение; нажатие в ту же каретку события не ставит
/// (`FrameSelection::SetSelectionDeprecated`).
#[test]
fn field_selectionchange_only_on_change() {
    let mut p = load_text(FIELD);
    click(&mut p, 60.0, 40.0, 1);
    idle(&mut p);
    assert_eq!(ev(&mut p, "sc.join()"), "i");
    ev(&mut p, "sc = []; 0");
    click(&mut p, 60.0, 40.0, 1);
    idle(&mut p);
    assert_eq!(ev(&mut p, "sc.join()"), "");
    click(&mut p, 100.0, 40.0, 1);
    idle(&mut p);
    assert_eq!(ev(&mut p, "sc.join()"), "i");
}

/// Профиль windows-x64, замер текста — шрифтами, которые есть на машине сборки: на Linux шрифтов
/// Windows нет (ширины нулевые), берётся список шрифтов примера linux-x64.
fn load_text(html: &str) -> Page {
    load_text_on(profile(), html)
}

fn load_text_on(mut prof: untra_profile::Profile, html: &str) -> Page {
    if crate::testfonts::host_has_linux_fonts() {
        let text = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");
        prof.fonts = untra_profile::load(text).expect("пример профиля").fonts;
    }
    load_profile(html, prof)
}

/// Точка чуть правее левого края символа `off` однострочного моноширинного текстового узла
/// `node` (выражение); данные узла без схлопываемых пробелов.
fn at(p: &mut Page, node: &str, off: u32) -> (f64, f64) {
    let len: f64 = ev(p, &format!("({node}).length")).parse().expect("длина");
    let id = backend(p, node);
    let quads = p.node_quads(id).expect("прямоугольники текста");
    assert_eq!(quads.len(), 1, "{node}");
    let q = quads[0];
    assert!(q[2] > q[0], "нет ширины текста: {node}");
    (q[0] + (q[2] - q[0]) * f64::from(off) / len + 1.0, (q[1] + q[5]) / 2.0)
}

fn down(p: &mut Page, (x, y): (f64, f64), count: i32) {
    p.dispatch_mouse(&mouse(MouseAction::Down, x, y, MouseButton::Left, 1, count));
}

fn drag(p: &mut Page, (x, y): (f64, f64)) {
    p.dispatch_mouse(&mouse(MouseAction::Move, x, y, MouseButton::Left, 1, 0));
}

fn up(p: &mut Page, (x, y): (f64, f64), count: i32) {
    p.dispatch_mouse(&mouse(MouseAction::Up, x, y, MouseButton::Left, 0, count));
}

/// Текст выделения и смещения anchor, focus.
const SEL: &str = "(() => { const s = getSelection(); return s + '|' + s.anchorOffset + ',' + s.focusOffset; })()";

const TEXT: &str = "<p id=t style='font:16px monospace; margin:0'>alpha beta gamma delta</p>\
    <script>var ss = 0, stop = false; document.addEventListener('selectstart', e => { ss++; if (stop) e.preventDefault(); });\
    var t = document.getElementById('t').firstChild;</script>";

/// На Linux нажатие в выделении и движение перетаскивают выделенное: `selectstart` нет, выделение
/// цело и после отпускания в точке нажатия (Chrome 157.0.8103.78 linux64, headless=new, CDP).
#[test]
fn drag_from_inside_selection_keeps() {
    let text = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");
    let mut p = load_profile(TEXT, untra_profile::load(text).expect("пример профиля"));
    ev(&mut p, "getSelection().setBaseAndExtent(t, 0, t, 16); 0");
    let (a, b) = (at(&mut p, "t", 6), at(&mut p, "t", 10));
    down(&mut p, a, 1);
    drag(&mut p, b);
    drag(&mut p, b);
    assert_eq!(ev(&mut p, SEL), "alpha beta gamma|0,16");
    assert_eq!(ev(&mut p, "ss"), "0");
    drag(&mut p, a);
    up(&mut p, a, 1);
    assert_eq!(ev(&mut p, SEL), "alpha beta gamma|0,16");
}

/// Отменённый `selectstart` нажатия: каретки нет, первая протяжка спрашивает снова.
#[test]
fn drag_after_canceled_selectstart() {
    let mut p = load_text(TEXT);
    ev(&mut p, "stop = true; 0");
    let (a, b) = (at(&mut p, "t", 6), at(&mut p, "t", 10));
    down(&mut p, a, 1);
    drag(&mut p, b);
    up(&mut p, b, 1);
    assert_eq!(ev(&mut p, "getSelection().rangeCount"), "0");
}

/// Протяжка после двойного щелчка — словами, в обе стороны от первого слова
/// (`ExtendSelectionAsDirectional` с `kWord`). Слова — как в Chrome 157.0.8103.78 linux64,
/// headless=new, CDP (`beta|6,10`, `beta gamma|6,16`, `alpha beta|10,0`). На Windows двойной щелчок
/// берёт и пробел после слова: `beta |6,11` выведено из исходников Blink (settings.json5
/// `selectTrailingWhitespaceEnabled` — `Win: true`, selection_controller.cc
/// `AdjustSelectionWithTrailingWhitespace`), в Chrome для Windows не снято.
#[test]
fn drag_by_words_and_paragraphs() {
    let html = format!("{TEXT}<p id=u style='font:16px monospace; margin:0'>one two</p>");
    let mut win = load_text(&html);
    let b = at(&mut win, "t", 7);
    click(&mut win, b.0, b.1, 1);
    down(&mut win, b, 2);
    assert_eq!(ev(&mut win, SEL), "beta |6,11");
    drop(win);
    let mut p = load_text_on(linux_profile(), &html);
    let (b, g, a) = (at(&mut p, "t", 7), at(&mut p, "t", 12), at(&mut p, "t", 2));
    click(&mut p, b.0, b.1, 1);
    down(&mut p, b, 2);
    assert_eq!(ev(&mut p, SEL), "beta|6,10");
    drag(&mut p, g);
    assert_eq!(ev(&mut p, SEL), "beta gamma|6,16");
    drag(&mut p, a);
    assert_eq!(ev(&mut p, SEL), "alpha beta|10,0");
    drag(&mut p, g);
    assert_eq!(ev(&mut p, SEL), "beta gamma|6,16");
    up(&mut p, g, 2);
    // Тройной щелчок: абзац до начала следующего; протяжка — абзацами.
    let one = at(&mut p, "document.getElementById('u').firstChild", 1);
    ev(&mut p, "getSelection().removeAllRanges(); 0");
    down(&mut p, b, 3);
    assert_eq!(ev(&mut p, "getSelection().focusNode.id + getSelection().focusOffset"), "u0");
    drag(&mut p, one);
    assert_eq!(ev(&mut p, "getSelection().anchorOffset + ',' + getSelection().focusNode.data + getSelection().focusOffset"), "0,one two7");
    up(&mut p, one, 3);
}

const WORDS_FIELD: &str =
    "<input id=i value='alpha beta gamma' style='position:absolute; left:20px; top:30px; width:400px; height:20px; \
     padding:0; border:0; font:16px monospace'><span id=r style='position:absolute; top:200px; font:16px monospace'>0123456789</span>";

/// Протяжка после двойного щелчка в поле ввода — словами, с направлением: согласованный профиль linux-x64,
/// снято в Chrome 157.0.8103.78 linux64, headless=new, CDP.
#[test]
fn drag_by_words_in_field_linux() {
    let text = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");
    let mut p = load_profile(WORDS_FIELD, untra_profile::load(text).expect("пример профиля"));
    let w: f64 = ev(&mut p, "document.getElementById('r').getBoundingClientRect().width / 10").parse().expect("ширина");
    let pt = |i: f64| (20.0 + w * i + 1.0, 40.0);
    let sel = "(i => i.selectionStart + ',' + i.selectionEnd + ',' + i.selectionDirection)(document.getElementById('i'))";
    click(&mut p, pt(7.0).0, 40.0, 1);
    down(&mut p, pt(7.0), 2);
    assert_eq!(ev(&mut p, sel), "6,10,forward");
    drag(&mut p, pt(12.0));
    assert_eq!(ev(&mut p, sel), "6,16,forward");
    drag(&mut p, pt(2.0));
    assert_eq!(ev(&mut p, sel), "0,10,backward");
    up(&mut p, pt(2.0), 2);
    // Протяжка символами назад: опорная точка — место нажатия.
    click(&mut p, pt(14.0).0, 40.0, 1);
    down(&mut p, pt(8.0), 1);
    drag(&mut p, pt(4.0));
    drag(&mut p, pt(3.0));
    assert_eq!(ev(&mut p, sel), "3,8,backward");
    drag(&mut p, pt(11.0));
    assert_eq!(ev(&mut p, sel), "8,11,forward");
    up(&mut p, pt(11.0), 1);
}

/// Слово — через границы строчных элементов и текстовых узлов, по правилам ICU. Профиль linux-x64:
/// на Windows к слову добавляется пробел после него ([`drag_by_words_and_paragraphs`]).
#[test]
fn double_click_word_across_nodes() {
    let mut p = load_text_on(
        linux_profile(),
        "<p id=t style='font:16px monospace; margin:0'>say foo<b>bar</b><i>baz</i>, can't 3.14 x:y <span \
         style='display:inline-block'>in</span>out</p><script>var t = document.getElementById('t');</script>",
    );
    let word = |p: &mut Page, node: &str, off: u32| {
        ev(p, "getSelection().removeAllRanges(); 0");
        let (x, y) = at(p, node, off);
        click(p, x, y, 1);
        click(p, x, y, 2);
        ev(p, "'' + getSelection()")
    };
    assert_eq!(word(&mut p, "t.querySelector('b').firstChild", 1), "foobarbaz");
    assert_eq!(ev(&mut p, "getSelection().anchorNode === t.firstChild && getSelection().anchorOffset"), "4");
    assert_eq!(ev(&mut p, "getSelection().focusNode === t.querySelector('i').firstChild && getSelection().focusOffset"), "3");
    let rest = "t.childNodes[3]";
    assert_eq!(word(&mut p, rest, 4), "can't");
    assert_eq!(word(&mut p, rest, 10), "3.14");
    assert_eq!(word(&mut p, rest, 13), "x");
    // `inline-block` слово не обрывает (Chrome 157.0.8103.78 linux64, headless=new, CDP).
    assert_eq!(word(&mut p, "t.lastChild", 1), "inout");
    assert_eq!(word(&mut p, "t.querySelector('span').firstChild", 1), "inout");
}

/// Тройной щелчок: абзац до `br` через узлы, последний абзац — до конца содержимого.
#[test]
fn triple_click_paragraph() {
    let mut p = load_text(
        "<div id=t style='font:16px monospace'>one <b>two</b><br>three <i>four</i></div>\
         <script>var t = document.getElementById('t');</script>",
    );
    let (x, y) = at(&mut p, "t.querySelector('b').firstChild", 1);
    click(&mut p, x, y, 3);
    assert_eq!(ev(&mut p, "[getSelection().anchorNode === t.firstChild, getSelection().anchorOffset, \
        getSelection().focusNode === t, getSelection().focusOffset].join()"), "true,0,true,3");
    ev(&mut p, "getSelection().removeAllRanges(); 0");
    let (x, y) = at(&mut p, "t.childNodes[3]", 1);
    click(&mut p, x, y, 3);
    assert_eq!(ev(&mut p, "'' + getSelection()"), "three four");
}

/// `onfocus = select()`: нажатие мышью выделение обработчика не снимает, протяжки без движения
/// нет (`SelectionState::kExtendedSelection`). Chrome 157.0.8103.78 linux64, headless=new, CDP:
/// `0,10` после нажатия и после отпускания.
#[test]
fn focus_handler_selection_survives_press() {
    let mut p = load_text(FIELD);
    ev(&mut p, "document.getElementById('i').onfocus = e => e.target.select(); 0");
    let sel = "(i => i.selectionStart + ',' + i.selectionEnd)(document.getElementById('i'))";
    down(&mut p, (60.0, 40.0), 1);
    assert_eq!(ev(&mut p, sel), "0,10");
    up(&mut p, (60.0, 40.0), 1);
    assert_eq!(ev(&mut p, sel), "0,10");
}

/// `getSelection().toString()` по видимому выделению и `TextIterator`: переводы строк блоков и
/// абзацев, табуляции ячеек, схлопнутые пробелы, невыделяемое. Снято в Chrome 157.0.8103.78
/// linux64, headless=new.
#[test]
fn selection_to_string_rendered() {
    let cases = [
        ("<div id=a></div>\n<div id=b><p>one</p>\n</div>", "sel(a,0,b,0)", ""),
        ("<p>one</p>\n<p>two</p>\n<div>three</div>", "s.selectAllChildren(document.body)", "one\n\ntwo\n\nthree"),
        ("<table><tr><td>a</td><td>b</td></tr><tr><td>c</td><td>d</td></tr></table>x", "s.selectAllChildren(document.body)", "a\tb\nc\td\nx"),
        ("<div>a  b <b> c</b><br>d<span style='user-select:none'>no</span>e<span style='visibility:hidden'>h</span><span style='display:none'>n</span></div>", "s.selectAllChildren(document.body)", "a b c\nde"),
        ("<div style='text-transform:uppercase'>straße  x</div><pre>p  q\nr</pre>", "s.selectAllChildren(document.body)", "STRASSE X\np  q\nr"),
        ("<p id=a>alpha beta</p><p id=b>gamma</p>", "sel(a.firstChild,6,b.firstChild,3)", "beta\n\ngam"),
        ("<p id=a>alpha beta</p><p id=b>gamma</p>", "sel(a.firstChild,6,b,0)", "beta\n\n"),
        ("<ul><li>a</li><li>b</li></ul><img src='data:,' width=9 height=9><span>c</span>", "s.selectAllChildren(document.body)", "a\nb\nc"),
        ("<div id=a> lead <i>x</i> </div><script>1</script><div>tail</div>", "s.selectAllChildren(a)", "lead x"),
        ("a<div style='float:left'>f</div>b<input value=v>c<button>k</button>d", "s.selectAllChildren(document.body)", "afbckd"),
        ("<details><summary>s</summary>hid</details><div style='width:0;height:0;overflow:hidden'>clip</div>z", "s.selectAllChildren(document.body)", "s\nz"),
        ("x<table style='display:inline-table'><tr><td>a</td><td>b</td></tr></table>y<h1>h</h1>t", "s.selectAllChildren(document.body)", "x \na\tb\n y\nh\nt"),
        ("<div id=a>a</div><div id=b contenteditable>e</div><div>c</div>", "s.selectAllChildren(document.body)", "a\ne\nc"),
        ("<div id=a>foo   bar</div>", "sel(a.firstChild,3,a.firstChild,5)", " "),
        ("<div id=a>foo   bar</div>", "sel(a.firstChild,4,a.firstChild,8)", "ba"),
        ("<select><option>o1<option>o2</select>q<textarea>tt</textarea>", "s.selectAllChildren(document.body)", "q"),
    ];
    let mut bad = Vec::new();
    for (html, sel, want) in cases {
        let mut p = load_text(html);
        let got = ev(
            &mut p,
            &format!(
                "(() => {{ const s = getSelection(), sel = (n, o, m, p) => s.setBaseAndExtent(n, o, m, p), \
                 a = document.getElementById('a'), b = document.getElementById('b'); {sel}; return '' + s; }})()"
            ),
        );
        if got != want {
            bad.push(format!("{html} {sel}: {got:?}, в Chrome {want:?}"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// `selectstart` двойного и тройного щелчка меняет дерево: укороченный или удалённый текст —
/// выделения нет, вставка соседа ему не мешает. Снято в Chrome 157.0.8103.78 linux64,
/// headless=new, CDP.
#[test]
fn selectstart_mutates_tree() {
    for (act, count, want) in [
        ("t.data='alpha'", 2, "0"),
        ("t.data='alpha'", 3, "0"),
        ("t.remove()", 2, "0"),
        ("t.remove()", 3, "0"),
        ("t.parentNode.remove()", 2, "0"),
        ("t.parentNode.prepend('zz')", 2, "1 gamma"),
    ] {
        let mut p = load_text(TEXT);
        let at = at(&mut p, "t", 12);
        click(&mut p, at.0, at.1, 1);
        if count == 3 {
            click(&mut p, at.0, at.1, 2);
        }
        ev(&mut p, &format!("getSelection().removeAllRanges(); document.addEventListener('selectstart', () => {{ {act} }}); 0"));
        down(&mut p, at, count);
        assert_eq!(ev(&mut p, "(s => (s.rangeCount + ' ' + s).trim())(getSelection())"), want, "{act} {count}");
    }
}

/// Точка в составном символе — край графемного кластера (Chrome 157.0.8103.78 linux64: `e` с
/// U+0301 — 0 или 2).
#[test]
fn click_snaps_to_grapheme() {
    let mut p = load_text(
        "<p style='font:40px monospace; margin:0'><span id=t>e\u{301}</span>ab</p>",
    );
    let w: f64 = ev(&mut p, "document.getElementById('t').getBoundingClientRect().width")
        .parse()
        .expect("ширина");
    for (part, want) in [(0.1, "0"), (0.3, "0"), (0.45, "0"), (0.55, "2"), (0.7, "2"), (0.9, "2")] {
        click(&mut p, 8.0 + w * part, 31.0, 1);
        assert_eq!(ev(&mut p, "getSelection().anchorOffset"), want, "{part}");
    }
}

/// Цель `selectstart` нажатия — внутренний узел проверки попадания (Blink `DispatchSelectStart`
/// с `HitTestResult::InnerNode`): на тексте — текстовый узел, вне текста — элемент (Chrome
/// 157.0.8103.78 linux64, headless=new, CDP: `#text` у абзаца и у `label`).
#[test]
fn selectstart_target_is_inner_node() {
    let mut p = load_text(
        "<style>html, body { margin: 0; padding: 0 } body { width: 800px; height: 600px; position: relative; \
         overflow: hidden; font: 16px/20px monospace } p, label, input { position: absolute; box-sizing: border-box; \
         margin: 0; padding: 0 }</style>\
         <label id=lbl for=txt style='left: 260px; top: 120px; width: 120px; height: 20px; display: block'>label</label>\
         <input id=txt style='left: 420px; top: 20px; width: 200px; height: 30px'>\
         <p id=para style='left: 20px; top: 260px; width: 600px; height: 60px'>alpha beta gamma delta epsilon</p>\
         <script>var ss = []; addEventListener('selectstart', e => ss.push(e.target.id || e.target.nodeName), true);</script>",
    );
    for (x, y, want) in [(25.0, 270.0, "#text"), (300.0, 130.0, "#text"), (370.0, 130.0, "lbl"), (25.0, 310.0, "para")] {
        ev(&mut p, "ss = []; getSelection().removeAllRanges(); document.activeElement.blur(); 0");
        click(&mut p, x, y, 1);
        assert_eq!(ev(&mut p, "ss.join(' ')"), want, "{x},{y}");
    }
}

/// Цель `selectstart` не зависит от предыдущего ввода: после наведения, щелчков разными кнопками
/// и сброса полей (`value`, `textContent`) нажатие на текст абзаца даёт текстовый узел, как в
/// первом нажатии (Chrome 157 linux по CDP).
#[test]
fn selectstart_target_after_prior_input() {
    let mut p = load_text(
        "<style>html, body { margin: 0; padding: 0 } body { width: 800px; height: 600px; position: relative; \
         overflow: hidden; font: 16px/20px monospace } div, button, label, input, textarea, p { position: absolute; \
         box-sizing: border-box; margin: 0; padding: 0 }</style>\
         <div id=outer style='left: 20px; top: 20px; width: 200px; height: 200px'><div id=inner style='left: 50px; \
         top: 50px; width: 100px; height: 100px'></div></div>\
         <button id=btn type=button style='left: 260px; top: 20px; width: 120px; height: 40px; border: 0; font: inherit'>button</button>\
         <label id=lbl for=txt style='left: 260px; top: 120px; width: 120px; height: 20px; display: block'>label</label>\
         <input id=txt style='left: 420px; top: 20px; width: 200px; height: 30px; font: inherit'>\
         <textarea id=ta style='left: 420px; top: 70px; width: 200px; height: 80px; font: inherit'></textarea>\
         <div id=ce contenteditable style='left: 420px; top: 170px; width: 200px; height: 40px'></div>\
         <p id=para style='left: 20px; top: 260px; width: 600px; height: 60px'>alpha beta gamma delta epsilon</p>\
         <script>var ss = []; addEventListener('selectstart', e => ss.push(e.target.id || e.target.nodeName), true);</script>",
    );
    let reset = "ss = []; if (document.activeElement !== document.body) document.activeElement.blur(); \
                 getSelection().removeAllRanges(); txt.value = ''; ta.value = ''; ce.textContent = ''; 0";
    let mv = |p: &mut Page, x, y| p.dispatch_mouse(&mouse(MouseAction::Move, x, y, MouseButton::None, 0, 0));
    for (x, y) in [(700.0, 500.0), (30.0, 30.0), (80.0, 80.0), (100.0, 100.0), (30.0, 30.0), (700.0, 500.0)] {
        mv(&mut p, x, y);
    }
    ev(&mut p, reset);
    click(&mut p, 320.0, 40.0, 1);
    ev(&mut p, reset);
    click(&mut p, 100.0, 100.0, 1);
    click(&mut p, 100.0, 100.0, 2);
    for (button, buttons) in [(MouseButton::Right, 2), (MouseButton::Middle, 4)] {
        ev(&mut p, reset);
        mv(&mut p, 100.0, 100.0);
        p.dispatch_mouse(&mouse(MouseAction::Down, 100.0, 100.0, button, buttons, 1));
        p.dispatch_mouse(&mouse(MouseAction::Up, 100.0, 100.0, button, 0, 1));
    }
    ev(&mut p, reset);
    click(&mut p, 320.0, 40.0, 1);
    idle(&mut p);
    ev(&mut p, reset);
    click(&mut p, 25.0, 270.0, 1);
    assert_eq!(ev(&mut p, "ss.join(' ')"), "#text", "абзац");
    ev(&mut p, reset);
    click(&mut p, 300.0, 130.0, 1);
    assert_eq!(ev(&mut p, "ss.join(' ')"), "#text", "label");
}
