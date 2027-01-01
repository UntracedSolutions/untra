#![forbid(unsafe_code)]
//! Доверенный ввод в подкадрах (Blink `EventHandler`, `MouseWheelEventManager`, `FocusController`):
//! точка окна страницы приходит документу кадра в его координатах с учётом рамки, отступа и
//! прокрутки обоих окон; четырёхугольники узла кадра — в координатах окна страницы. Профиль
//! windows-x64 (окно 929×861), виртуальные часы.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{
    KeyAction, KeyInput, LoadOptions, MOD_SHIFT, MouseAction, MouseButton, MouseInput, Page, Remote, RemoteOptions, RunLimits,
    RunOutcome, Url, WheelInput,
};

/// Блок содержимого кадра при прокрутке окна на 800 — с точки (108, 108); кнопка `b` при прокрутке
/// кадра на 350 — (20, 50) в его окне. Журнал общий: `тип@окно:цель`.
const PAGE: &str = r#"<!DOCTYPE html><style>body { margin: 0 }</style>
<script>var log = [], pos;
function tap(w, name) {
  for (const t of ['pointerover','pointerout','pointermove','pointerdown','pointerup','mouseover','mouseout','mousemove',
      'mousedown','mouseup','click','contextmenu','wheel','keydown','focus','blur'])
    w.addEventListener(t, e => {
      log.push(t + '@' + name + ':' + (e.target.id || e.target.nodeName || 'window'));
      if (e instanceof w.MouseEvent) pos = [e.clientX, e.clientY, e.screenX, e.screenY, e.pageY, e.view === w].join();
    }, true);
}
tap(window, 'p');</script>
<input id=i style='position:absolute;left:10px;top:810px;width:100px;height:20px'>
<iframe id=f style='position:absolute;left:100px;top:900px;width:300px;height:200px;border:5px solid;padding:3px'
 srcdoc='<style>body { margin: 0 }</style><div style="height:1000px"></div>
<button id=b style="position:absolute;left:20px;top:400px;width:100px;height:40px">B</button>
<input id=k style="position:absolute;left:150px;top:400px;width:100px;height:20px">
<script>parent.tap(window, "c")</script>'></iframe>
<button id=z style='position:absolute;left:600px;top:810px;width:60px;height:20px'>Z</button>
<div id=s style='height:3000px'></div>"#;

fn load() -> Page {
    let text = include_str!("../../../profile/examples/windows-x64-cft157-ref.json");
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

/// Страница с прокрученными окном (800) и кадром (350), указатель — над `s`, журнал пуст.
fn scrolled() -> Page {
    let mut p = load();
    ev(&mut p, "scrollTo(0, 800); f.contentWindow.scrollTo(0, 350)");
    idle(&mut p);
    mouse(&mut p, MouseAction::Move, (500.0, 300.0), MouseButton::None, 0);
    take_log(&mut p);
    p
}

fn idle(p: &mut Page) {
    let lim = RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) };
    assert_eq!(p.run_until_idle(lim), RunOutcome::Idle);
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

fn take_log(p: &mut Page) -> String {
    ev(p, "(() => { const s = log.join(' '); log = []; return s; })()")
}

fn mouse(p: &mut Page, action: MouseAction, (x, y): (f64, f64), button: MouseButton, buttons: u16) {
    let click_count = i32::from(action != MouseAction::Move);
    p.dispatch_mouse(&MouseInput { action, x, y, button, buttons, click_count, modifiers: 0, force: None });
}

fn click(p: &mut Page, at: (f64, f64)) {
    mouse(p, MouseAction::Move, at, MouseButton::None, 0);
    mouse(p, MouseAction::Down, at, MouseButton::Left, 1);
    mouse(p, MouseAction::Up, at, MouseButton::Left, 0);
}

fn wheel_down(p: &mut Page, (x, y): (f64, f64)) -> bool {
    let moved = p.dispatch_wheel(&WheelInput { x, y, delta_x: 0.0, delta_y: 100.0, ticks_x: 0.0, ticks_y: -1.0, modifiers: 0, buttons: 0 });
    idle(p);
    moved
}

fn key(p: &mut Page, action: KeyAction, key: &str, code: &str, key_code: u32, text: &str, modifiers: u16) {
    p.dispatch_key(&KeyInput {
        action,
        key: key.into(),
        code: code.into(),
        key_code,
        text: text.into(),
        location: 0,
        repeat: false,
        modifiers,
        commands: Vec::new(),
    });
}

fn backend(p: &mut Page, expr: &str) -> u32 {
    let ctx = p.main_context();
    let opts = RemoteOptions { await_promise: false, return_by_value: false, group: None };
    match p.evaluate_remote(ctx, expr, &opts).expect("вычисление") {
        Remote::Object(o) => p.remote_backend_node_id(o.handle).expect("узел"),
        _ => panic!("не объект: {expr}"),
    }
}

const SCROLLS: &str = "[scrollY, f.contentWindow.scrollY].join()";

/// Четырёхугольник кнопки кадра — в координатах окна страницы; то, что видит страница, — в своих.
#[test]
fn quads_in_page_coordinates() {
    let mut p = scrolled();
    let b = backend(&mut p, "f.contentDocument.getElementById('b')");
    assert_eq!(p.node_quads(b).expect("quads"), [[128.0, 158.0, 228.0, 158.0, 228.0, 198.0, 128.0, 198.0]]);
    assert_eq!(p.node_box_model(b).expect("box").border, [128.0, 158.0, 228.0, 158.0, 228.0, 198.0, 128.0, 198.0]);
    assert_eq!(ev(&mut p, "(r => [r.x, r.y].join())(f.contentDocument.getElementById('b').getBoundingClientRect())"), "20,50");
}

/// Щелчок по кнопке кадра: документ владельца видит только границы `iframe`, цепочка — у кадра;
/// фокус страницы переходит к кадру.
#[test]
fn click_in_scrolled_frame() {
    let mut p = load();
    ev(&mut p, "scrollTo(0, 800); f.contentWindow.scrollTo(0, 350)");
    idle(&mut p);
    mouse(&mut p, MouseAction::Move, (500.0, 300.0), MouseButton::None, 0);
    ev(&mut p, "var base = pos.split(',').map(Number); log = []");
    click(&mut p, (178.0, 178.0));
    assert_eq!(
        take_log(&mut p),
        "pointerout@p:s pointerover@p:f mouseout@p:s mouseover@p:f \
         pointerover@c:b mouseover@c:b pointermove@c:b mousemove@c:b \
         pointerdown@c:b mousedown@c:b blur@p:window focus@c:window focus@c:b pointerup@c:b mouseup@c:b click@c:b"
    );
    let expect = ev(&mut p, "[70, 70, base[2] - base[0] + 178, base[3] - base[1] + 178, 420, true].join()");
    assert_eq!(ev(&mut p, "pos"), expect);
    assert_eq!(ev(&mut p, "document.activeElement.id + f.contentDocument.activeElement.id"), "fb");
}

/// Кадр в кадре: смещения складываются, `activeElement` каждого документа — владелец кадра ниже.
#[test]
fn nested_frame() {
    let mut p = scrolled();
    ev(
        &mut p,
        r#"{ const d = f.contentDocument, n = d.createElement('iframe'); n.id = 'n';
            n.style = 'position:absolute;left:10px;top:360px;width:100px;height:60px;border:2px solid';
            n.srcdoc = '<style>body { margin: 0 }</style><button id=m style="position:absolute;left:5px;top:5px;width:50px;height:30px">M</button>'
                + '<script>top.tap(window, "n")</script>';
            d.body.append(n); }"#,
    );
    idle(&mut p);
    let m = backend(&mut p, "f.contentDocument.getElementById('n').contentDocument.getElementById('m')");
    assert_eq!(p.node_quads(m).expect("quads"), [[125.0, 125.0, 175.0, 125.0, 175.0, 155.0, 125.0, 155.0]]);
    take_log(&mut p);
    click(&mut p, (140.0, 135.0));
    let log = take_log(&mut p);
    assert!(log.ends_with("pointerup@n:m mouseup@n:m click@n:m"), "{log}");
    assert!(!log.contains("mousemove@p") && !log.contains("mousemove@c") && !log.contains("click@c"), "{log}");
    assert!(ev(&mut p, "pos").starts_with("20,15,"));
    assert_eq!(
        ev(&mut p, "(d => [document.activeElement.id, d.activeElement.id, d.activeElement.contentDocument.activeElement.id].join())(f.contentDocument)"),
        "f,n,m"
    );
}

/// Уход мыши из кадра: события границ кадра — раньше событий владельца, `:hover` снят в обоих.
#[test]
fn mouse_leaves_frame() {
    let mut p = scrolled();
    mouse(&mut p, MouseAction::Move, (178.0, 178.0), MouseButton::None, 0);
    let hover = "[f.matches(':hover'), f.contentDocument.getElementById('b').matches(':hover')].join()";
    assert_eq!(ev(&mut p, hover), "true,true");
    take_log(&mut p);
    mouse(&mut p, MouseAction::Move, (500.0, 300.0), MouseButton::None, 0);
    assert_eq!(
        take_log(&mut p),
        "pointerout@c:b mouseout@c:b pointerout@p:f pointerover@p:s mouseout@p:f mouseover@p:s pointermove@p:s mousemove@p:s"
    );
    assert_eq!(ev(&mut p, hover), "false,false");
}

/// Нажатие в кадре держит мышь: движение и отпускание за его краем — документу кадра, следующее
/// движение — снова по точке.
#[test]
fn press_captures_frame() {
    let mut p = scrolled();
    mouse(&mut p, MouseAction::Move, (178.0, 178.0), MouseButton::None, 0);
    mouse(&mut p, MouseAction::Down, (178.0, 178.0), MouseButton::Left, 1);
    take_log(&mut p);
    mouse(&mut p, MouseAction::Move, (500.0, 300.0), MouseButton::Left, 1);
    assert!(ev(&mut p, "pos").starts_with("392,192,"));
    mouse(&mut p, MouseAction::Up, (500.0, 300.0), MouseButton::Left, 0);
    let log = take_log(&mut p);
    assert!(log.contains("mousemove@c:HTML") && log.contains("mouseup@c:HTML") && !log.contains("@p:"), "{log}");
    mouse(&mut p, MouseAction::Move, (500.0, 301.0), MouseButton::None, 0);
    let log = take_log(&mut p);
    assert!(log.ends_with("pointermove@p:s mousemove@p:s"), "{log}");
}

/// Вторая кнопка вне кадра захват первой не снимает: нажатие — странице, отпускание — кадру.
#[test]
fn second_button_keeps_frame_capture() {
    let mut p = scrolled();
    mouse(&mut p, MouseAction::Move, (178.0, 178.0), MouseButton::None, 0);
    mouse(&mut p, MouseAction::Down, (178.0, 178.0), MouseButton::Left, 1);
    take_log(&mut p);
    mouse(&mut p, MouseAction::Down, (500.0, 300.0), MouseButton::Right, 3);
    let log = take_log(&mut p);
    assert!(log.contains("mousedown@p:s") && !log.contains("mousedown@c:"), "{log}");
    mouse(&mut p, MouseAction::Up, (500.0, 300.0), MouseButton::Right, 1);
    let log = take_log(&mut p);
    assert!(log.contains("mouseup@c:HTML") && !log.contains("mouseup@p:"), "{log}");
}

/// Кадр, скрытый после нажатия, мышь не держит: отпускание — элементу под точкой.
#[test]
fn hidden_frame_loses_capture() {
    let mut p = scrolled();
    mouse(&mut p, MouseAction::Move, (178.0, 178.0), MouseButton::None, 0);
    mouse(&mut p, MouseAction::Down, (178.0, 178.0), MouseButton::Left, 1);
    ev(&mut p, "f.style.display = 'none'");
    idle(&mut p);
    take_log(&mut p);
    mouse(&mut p, MouseAction::Up, (500.0, 300.0), MouseButton::Left, 0);
    let log = take_log(&mut p);
    assert!(log.contains("mouseup@p:s") && !log.contains("mouseup@c:"), "{log}");
}

/// `movementX`/`Y` первого движения после возвращения в кадр — 0, следующего — от прошлой точки.
#[test]
fn movement_restarts_on_reentry() {
    let mut p = scrolled();
    ev(&mut p, "var mv = []; f.contentWindow.addEventListener('mousemove', e => mv.push(e.movementX + ',' + e.movementY))");
    for at in [(178.0, 178.0), (500.0, 300.0), (200.0, 180.0), (205.0, 187.0)] {
        mouse(&mut p, MouseAction::Move, at, MouseButton::None, 0);
    }
    assert_eq!(ev(&mut p, "mv.join(' ')"), "0,0 0,0 5,7");
}

/// Последние полпикселя у края содержимого (408) — ещё документ кадра, дальше — его владелец.
#[test]
fn fractional_point_at_frame_edge() {
    let mut p = scrolled();
    mouse(&mut p, MouseAction::Move, (407.7, 178.0), MouseButton::None, 0);
    let log = take_log(&mut p);
    assert!(log.contains("mousemove@c:") && !log.contains("mousemove@p:"), "{log}");
    mouse(&mut p, MouseAction::Move, (408.0, 178.0), MouseButton::None, 0);
    let log = take_log(&mut p);
    assert!(log.ends_with("pointermove@p:f mousemove@p:f"), "{log}");
}

/// Полоса прокрутки кадра: цель — его корневой элемент, `click` после отпускания нет, фокус прежний
/// (снято в Chrome 157 linux).
#[test]
fn frame_scrollbar_targets_root() {
    let mut p = scrolled();
    assert_eq!(ev(&mut p, "f.contentDocument.documentElement.clientWidth"), "285");
    ev(&mut p, "i.focus({ preventScroll: true })");
    take_log(&mut p);
    click(&mut p, (400.0, 178.0));
    assert_eq!(
        take_log(&mut p),
        "pointerout@p:s pointerover@p:f mouseout@p:s mouseover@p:f \
         pointerover@c:HTML mouseover@c:HTML pointermove@c:HTML mousemove@c:HTML \
         pointerdown@c:HTML mousedown@c:HTML pointerup@c:HTML mouseup@c:HTML"
    );
    assert_eq!(ev(&mut p, "[document.activeElement.id, f.contentDocument.documentElement.matches(':hover')].join()"), "i,true");
}

/// Документ `srcdoc` без `<!DOCTYPE>` — не quirks (HTML «initial», html_document.cc:71).
#[test]
fn srcdoc_is_not_quirks() {
    let mut p = load();
    assert_eq!(ev(&mut p, "f.contentDocument.compatMode"), "CSS1Compat");
}

/// Колесо над кадром: событие — только его документу, крутится кадр, а у края — окно страницы.
#[test]
fn wheel_scrolls_frame_then_page() {
    let mut p = scrolled();
    assert!(wheel_down(&mut p, (178.0, 178.0)));
    assert_eq!(ev(&mut p, SCROLLS), "800,450");
    ev(&mut p, "f.contentWindow.scrollTo(0, 800)");
    idle(&mut p);
    assert!(wheel_down(&mut p, (178.0, 178.0)));
    assert_eq!(ev(&mut p, SCROLLS), "900,800");
    let log = take_log(&mut p);
    assert!(log.contains("wheel@c:") && !log.contains("wheel@p:"), "{log}");
}

/// Колесо в последних полпикселя у края кадра — его документу, `clientX` дробной точки не округлён вверх.
#[test]
fn wheel_at_fractional_frame_edge() {
    let mut p = scrolled();
    assert!(wheel_down(&mut p, (407.7, 178.0)));
    assert_eq!(ev(&mut p, SCROLLS), "800,450");
    let log = take_log(&mut p);
    assert!(log.contains("wheel@c:") && !log.contains("wheel@p:"), "{log}");
    assert!(ev(&mut p, "pos").starts_with("299,"));
}

/// Отменённый `wheel` кадра не крутит ни кадр, ни страницу.
#[test]
fn prevented_wheel_in_frame() {
    let mut p = scrolled();
    ev(&mut p, "f.contentWindow.addEventListener('wheel', e => e.preventDefault(), { passive: false })");
    assert!(!wheel_down(&mut p, (178.0, 178.0)));
    assert_eq!(ev(&mut p, SCROLLS), "800,350");
}

/// Прокрутка к узлу кадра крутит и кадр, и окно страницы: щелчок в середину четырёхугольника попадает.
#[test]
fn scroll_into_view_through_owner() {
    let mut p = load();
    let b = backend(&mut p, "f.contentDocument.getElementById('b')");
    p.scroll_into_view(b, None).expect("прокрутка");
    idle(&mut p);
    let q = p.node_quads(b).expect("quads")[0];
    assert!(q[0] >= 0.0 && q[1] >= 0.0 && q[4] <= 929.0 && q[5] <= 861.0, "{q:?}");
    click(&mut p, ((q[0] + q[4]) / 2.0, (q[1] + q[5]) / 2.0));
    let log = take_log(&mut p);
    assert!(log.ends_with("click@c:b"), "{log}");
}

/// Клавиатура и вставка текста — документу кадра в фокусе; щелчок в странице возвращает фокус ей.
#[test]
fn keyboard_follows_frame_focus() {
    let mut p = scrolled();
    click(&mut p, (300.0, 168.0));
    key(&mut p, KeyAction::KeyDown, "a", "KeyA", 65, "a", 0);
    p.insert_text("bc");
    assert_eq!(ev(&mut p, "f.contentDocument.getElementById('k').value + '|' + i.value"), "abc|");
    let log = take_log(&mut p);
    assert!(log.contains("keydown@c:k") && !log.contains("keydown@p:"), "{log}");
    click(&mut p, (50.0, 20.0));
    let log = take_log(&mut p);
    assert!(log.contains("blur@c:k blur@c:window focus@p:window focus@p:i"), "{log}");
    p.insert_text("d");
    assert_eq!(ev(&mut p, "f.contentDocument.getElementById('k').value + '|' + i.value"), "abc|d");
}

/// Tab входит в документ кадра и выходит к следующему элементу страницы, Shift+Tab — обратно.
#[test]
fn tab_crosses_frame_borders() {
    let mut p = scrolled();
    ev(&mut p, "i.focus()");
    let mut seen = Vec::new();
    for mods in [0, 0, 0, MOD_SHIFT, MOD_SHIFT, MOD_SHIFT] {
        key(&mut p, KeyAction::RawKeyDown, "Tab", "Tab", 9, "", mods);
        seen.push(ev(&mut p, "document.activeElement === f ? f.contentDocument.activeElement.id : document.activeElement.id"));
    }
    assert_eq!(seen, ["b", "k", "z", "k", "b", "i"]);
}

/// `iframe.focus()`: в фокусе страницы кадр — клавиши идут его `body`; снятый кадр фокус отдаёт.
#[test]
fn frame_element_focus() {
    let mut p = scrolled();
    ev(&mut p, "f.focus()");
    assert_eq!(take_log(&mut p), "blur@p:window focus@c:window focus@p:f");
    key(&mut p, KeyAction::RawKeyDown, "x", "KeyX", 88, "", 0);
    assert_eq!(take_log(&mut p), "keydown@c:BODY");
    ev(&mut p, "f.remove()");
    take_log(&mut p);
    key(&mut p, KeyAction::RawKeyDown, "x", "KeyX", 88, "", 0);
    assert_eq!(take_log(&mut p), "keydown@p:BODY");
}
