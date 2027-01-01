//! Человекоподобный `Input.dispatchMouseEvent` (ADR 016 п. 7): выключен — ровно как у Chrome, включён — траектория и удержание.

use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use untra_cdp::{Backend, CdpError, Config, Connection, HumanInput, TargetInfo};
use untra_input::{Actor, Environment, Point};

#[derive(Default)]
struct Rec(Mutex<Vec<(Instant, Value)>>);

impl Backend for Rec {
    fn targets(&self) -> Vec<TargetInfo> {
        vec![TargetInfo { id: "T1".into(), kind: "page".into(), ..Default::default() }]
    }
    fn create_page(&self, _: &str, _: Option<&str>) -> Result<TargetInfo, String> {
        Err("нет".into())
    }
    fn close_page(&self, _: &str) -> bool {
        false
    }
    fn page_command(&self, _: &str, method: &str, p: &Value) -> Result<Value, CdpError> {
        if method == "Input.dispatchMouseEvent" {
            self.0.lock().unwrap().push((Instant::now(), p.clone()));
        }
        Ok(json!({}))
    }
}

fn cfg() -> Config {
    Config {
        product: "Chrome/157".into(),
        user_agent: "UA".into(),
        file_path_style: "posix".into(),
        v8_version: "15".into(),
        webkit_version: "537.36".into(),
        revision: "@a".into(),
        browser_id: "bid".into(),
        browser_context_id: "CTX".into(),
    }
}

fn session(human: bool) -> (Connection, Arc<Rec>) {
    let b = Arc::new(Rec::default());
    let mut c = Connection::for_page(Arc::new(cfg()), b.clone(), "T1".into());
    if human {
        let actor = Actor::new(7, Environment::default(), Point::new(0.0, 0.0));
        c = c.with_human_input(Some(Arc::new(HumanInput::new(actor))));
    }
    (c, b)
}

fn mouse(c: &mut Connection, id: i64, ty: &str, x: i32, y: i32) {
    let mut p = json!({"type": ty, "x": x, "y": y, "button": "none", "buttons": 0});
    if ty != "mouseMoved" {
        p["button"] = json!("left");
        p["clickCount"] = json!(1);
    }
    let r = c.handle(&json!({"id": id, "method": "Input.dispatchMouseEvent", "params": p}).to_string());
    assert!(r.last().unwrap().contains("\"result\""), "{r:?}");
}

#[test]
fn off_is_exactly_chrome() {
    let (mut c, b) = session(false);
    for (i, (ty, x, y)) in [("mouseMoved", 10, 10), ("mouseMoved", 400, 300), ("mousePressed", 400, 300), ("mouseReleased", 400, 300)].into_iter().enumerate() {
        mouse(&mut c, i as i64 + 1, ty, x, y);
    }
    let log = b.0.lock().unwrap();
    assert_eq!(log.len(), 4);
    assert_eq!(log[1].1["x"], 400);
    assert!(log[3].0.duration_since(log[2].0).as_millis() < 5, "без флага удержания нет");
}

#[test]
fn on_expands_jump_into_path_and_holds_button() {
    let (mut c, b) = session(true);
    mouse(&mut c, 1, "mouseMoved", 10, 10);
    mouse(&mut c, 2, "mouseMoved", 600, 400);
    let n_move = b.0.lock().unwrap().len();
    assert!(n_move > 10, "прыжок разворачивается в путь: {n_move}");
    {
        let log = b.0.lock().unwrap();
        let last = &log.last().unwrap().1;
        assert_eq!((last["x"].as_i64(), last["y"].as_i64()), (Some(600), Some(400)), "путь заканчивается исходной точкой");
        let pts: Vec<(f64, f64)> = log.iter().skip(1).map(|(_, p)| (p["x"].as_f64().unwrap(), p["y"].as_f64().unwrap())).collect();
        let straight = pts.windows(3).all(|w| ((w[1].0 - w[0].0) * (w[2].1 - w[1].1) - (w[1].1 - w[0].1) * (w[2].0 - w[1].0)).abs() < 1e-9);
        assert!(!straight, "траектория не прямая");
        let gaps: Vec<u128> = log.windows(2).skip(1).map(|w| w[1].0.duration_since(w[0].0).as_micros()).collect();
        let (lo, hi) = (gaps.iter().min().unwrap(), gaps.iter().max().unwrap());
        assert!(hi > lo, "интервалы не равны");
    }
    mouse(&mut c, 3, "mousePressed", 600, 400);
    mouse(&mut c, 4, "mouseReleased", 600, 400);
    let log = b.0.lock().unwrap();
    let n = log.len();
    assert_eq!(log[n - 2].1["type"], "mousePressed");
    assert_eq!(log[n - 1].1["type"], "mouseReleased");
    let hold = log[n - 1].0.duration_since(log[n - 2].0).as_millis();
    let (lo, hi) = untra_input::bounds::CLICK_HOLD_MS;
    assert!(hold as f64 >= lo - 1.0 && hold as f64 <= hi + 50.0, "удержание из модели считается от нажатия в странице: {hold} мс");
}

#[test]
fn pen_is_untouched_other_pointer_types_are_mouse() {
    // input_handler.cc GetPointerType: мышь — всё, кроме "pen".
    let moved = |c: &mut Connection, id: i64, ty: &str, x: i32| {
        let p = json!({"type": "mouseMoved", "x": x, "y": 300, "button": "none", "buttons": 0, "pointerType": ty});
        c.handle(&json!({"id": id, "method": "Input.dispatchMouseEvent", "params": p}).to_string());
    };
    let (mut c, b) = session(true);
    moved(&mut c, 1, "pen", 10);
    moved(&mut c, 2, "pen", 600);
    assert_eq!(b.0.lock().unwrap().len(), 2, "перо: команды без изменений");
    let (mut c, b) = session(true);
    moved(&mut c, 1, "touch", 10);
    moved(&mut c, 2, "touch", 600);
    assert!(b.0.lock().unwrap().len() > 10, "иной pointerType считается мышью");
}

#[test]
fn same_seed_same_path() {
    let run = || {
        let (mut c, b) = session(true);
        mouse(&mut c, 1, "mouseMoved", 10, 10);
        mouse(&mut c, 2, "mouseMoved", 300, 200);
        let pts: Vec<Value> = b.0.lock().unwrap().iter().map(|(_, p)| json!([p["x"], p["y"]])).collect();
        pts
    };
    assert_eq!(run(), run());
}

/// Сцена: элементы сверху вниз `(узел, рамка, сдвигать можно)`.
const SCENE: [(u32, [f64; 4], bool); 4] = [
    (2, [380.0, 200.0, 40.0, 40.0], true),  // перекрывает правый край узла 1
    (1, [300.0, 200.0, 120.0, 40.0], true), // кнопка
    (3, [0.0, 300.0, 200.0, 100.0], false), // холст
    (4, [500.0, 500.0, 2.0, 2.0], true),    // очень маленький
];

fn top(x: f64, y: f64) -> Option<(u32, [f64; 4], bool)> {
    SCENE.into_iter().find(|(_, [l, t, w, h], _)| (*l..l + w).contains(&x) && (*t..t + h).contains(&y))
}

fn area(_: &str, x: f64, y: f64, at: Option<(f64, f64)>) -> Option<[f64; 4]> {
    let (node, rect, ok) = top(x, y)?;
    (ok && at.is_none_or(|(ax, ay)| top(ax, ay).is_some_and(|n| n.0 == node))).then_some(rect)
}

fn session_hit(seed: u64) -> (Connection, Arc<Rec>) {
    session_area(seed, area)
}

fn session_area(seed: u64, f: impl Fn(&str, f64, f64, Option<(f64, f64)>) -> Option<[f64; 4]> + Send + Sync + 'static) -> (Connection, Arc<Rec>) {
    let b = Arc::new(Rec::default());
    let actor = Actor::new(seed, Environment::default(), Point::new(0.0, 0.0));
    let human = HumanInput::new(actor).with_press_area(f);
    let c = Connection::for_page(Arc::new(cfg()), b.clone(), "T1".into()).with_human_input(Some(Arc::new(human)));
    (c, b)
}

fn drag(c: &mut Connection, id: i64, ty: &str, x: i32, y: i32, buttons: u8) {
    let button = if ty == "mouseMoved" { "none" } else { "left" };
    let p = json!({"type": ty, "x": x, "y": y, "button": button, "buttons": buttons, "clickCount": 1});
    c.handle(&json!({"id": id, "method": "Input.dispatchMouseEvent", "params": p}).to_string());
}

fn events(b: &Rec) -> Vec<(String, (f64, f64))> {
    let log = b.0.lock().unwrap();
    log.iter()
        .map(|(_, p)| (p["type"].as_str().unwrap().to_string(), (p["x"].as_f64().unwrap(), p["y"].as_f64().unwrap())))
        .collect()
}

/// Точки нажатий и отпусканий по порядку.
fn buttons(b: &Rec) -> Vec<(f64, f64)> {
    events(b).into_iter().filter(|e| e.0 != "mouseMoved").map(|e| e.1).collect()
}

fn click_at(c: &mut Connection, x: i32, y: i32) {
    mouse(c, 1, "mouseMoved", 10, 10);
    mouse(c, 2, "mouseMoved", x, y);
    mouse(c, 3, "mousePressed", x, y);
    mouse(c, 4, "mouseReleased", x, y);
}

#[test]
fn double_click_keeps_one_point_inside_element() {
    let (mut c, b) = session_hit(7);
    click_at(&mut c, 360, 220);
    mouse(&mut c, 5, "mousePressed", 360, 220);
    mouse(&mut c, 6, "mouseReleased", 360, 220);
    let p = buttons(&b);
    assert_eq!(p.len(), 4);
    assert!(p.iter().all(|q| *q == p[0]), "обе пары в одной точке: {p:?}");
    assert_ne!(p[0], (360.0, 220.0), "не центр");
    assert_eq!(top(p[0].0, p[0].1).unwrap().0, 1);
    let ev = events(&b);
    let first = ev.iter().position(|e| e.0 == "mousePressed").unwrap();
    assert_eq!(ev[first - 1].1, p[0], "подвод пришёл в точку нажатия");
    assert!(ev[first..].iter().all(|e| e.1 == p[0]), "после нажатия указатель не двигается: {ev:?}");
}

#[test]
fn press_without_approach_moves_first() {
    let (mut c, b) = session_hit(7);
    mouse(&mut c, 1, "mousePressed", 360, 220);
    mouse(&mut c, 2, "mouseReleased", 360, 220);
    let ev = events(&b);
    let types: Vec<&str> = ev.iter().map(|e| e.0.as_str()).collect();
    assert_eq!(types, ["mouseMoved", "mousePressed", "mouseReleased"]);
    assert!(ev.iter().all(|e| e.1 == ev[0].1) && ev[0].1 != (360.0, 220.0), "{ev:?}");
}

#[test]
fn drag_has_no_jump_and_releases_at_client_point() {
    for end in [(700, 220), (362, 221)] {
        let (mut c, b) = session_hit(7);
        mouse(&mut c, 1, "mouseMoved", 10, 10);
        mouse(&mut c, 2, "mouseMoved", 360, 220);
        drag(&mut c, 3, "mousePressed", 360, 220, 1);
        let start = events(&b).len();
        let pressed = events(&b)[start - 1].1;
        let off = (pressed.0 - 360.0).hypot(pressed.1 - 220.0);
        for i in 1..=10 {
            drag(&mut c, 3 + i, "mouseMoved", 360 + (end.0 - 360) * i as i32 / 10, 220 + (end.1 - 220) * i as i32 / 10, 1);
        }
        drag(&mut c, 20, "mouseReleased", end.0, end.1, 0);
        let ev = events(&b);
        let last = ev.last().unwrap();
        assert_eq!((last.0.as_str(), last.1), ("mouseReleased", (f64::from(end.0), f64::from(end.1))));
        assert_eq!(ev[ev.len() - 2].1, last.1, "к точке отпускания пришли движением");
        let first = ev[start..].iter().find(|e| e.0 == "mouseMoved").unwrap().1;
        assert!((first.0 - pressed.0).hypot(first.1 - pressed.1) < 60.0, "без скачка от нажатия: {pressed:?} -> {first:?}");
        if end.0 == 700 {
            // Сдвиг убывает плавно: шаг пути не больше шага клиента плюс сдвиг.
            for w in ev[start - 1..].windows(2) {
                assert!((w[1].1.0 - w[0].1.0).hypot(w[1].1.1 - w[0].1.1) < 34.0 + off, "скачок {w:?}");
            }
        }
    }
}

#[test]
fn covered_element_keeps_point_on_same_node() {
    for seed in 0..40 {
        let (mut c, b) = session_hit(seed);
        click_at(&mut c, 360, 220);
        let p = buttons(&b)[0];
        assert_eq!(top(p.0, p.1).unwrap().0, 1, "seed {seed}: {p:?}");
    }
}

#[test]
fn canvas_and_empty_space_are_unchanged() {
    for (x, y) in [(100, 350), (50, 50)] {
        let (mut c, b) = session_hit(7);
        click_at(&mut c, x, y);
        assert!(buttons(&b).iter().all(|p| *p == (f64::from(x), f64::from(y))));
    }
}

#[test]
fn tiny_element_stays_inside() {
    for seed in 0..20 {
        let (mut c, b) = session_hit(seed);
        click_at(&mut c, 501, 501);
        let p = buttons(&b)[0];
        assert_eq!(top(p.0, p.1).unwrap().0, 4, "seed {seed}: {p:?}");
    }
}

#[test]
fn layout_change_after_approach_falls_back_to_client_point() {
    // Наведение подменило элемент: после пути проверка `at` не сходится.
    let asked = std::sync::atomic::AtomicUsize::new(0);
    let (mut c, b) = session_area(7, move |t, x, y, at| {
        if at.is_some() && asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst) > 0 {
            return None;
        }
        area(t, x, y, at)
    });
    click_at(&mut c, 360, 220);
    let p = buttons(&b);
    assert!(p.iter().all(|q| *q == (360.0, 220.0)), "{p:?}");
    let ev = events(&b);
    let first = ev.iter().position(|e| e.0 == "mousePressed").unwrap();
    assert_eq!(ev[first - 1].1, (360.0, 220.0), "указатель вернулся движением");
}

#[test]
fn chosen_point_depends_only_on_seed() {
    let run = |seed| {
        let (mut c, b) = session_hit(seed);
        click_at(&mut c, 360, 220);
        buttons(&b)
    };
    assert_eq!(run(7), run(7));
    assert_ne!(run(7), run(8), "другое зерно — другая точка");
}

#[test]
fn off_flag_and_no_geometry_keep_coordinates() {
    for human in [true, false] {
        let (mut c, b) = session(human);
        click_at(&mut c, 360, 220);
        assert!(buttons(&b).iter().all(|p| *p == (360.0, 220.0)));
    }
}

fn wheel(c: &mut Connection, id: i64, x: i32, y: i32) {
    let p = json!({"type": "mouseWheel", "x": x, "y": y, "deltaX": 0, "deltaY": 100});
    c.handle(&json!({"id": id, "method": "Input.dispatchMouseEvent", "params": p}).to_string());
}

#[test]
fn wheel_after_click_goes_where_pointer_stands() {
    let (mut c, b) = session_hit(7);
    click_at(&mut c, 360, 220);
    let pressed = buttons(&b)[0];
    assert_ne!(pressed, (360.0, 220.0));
    let n = events(&b).len();
    wheel(&mut c, 5, 360, 220);
    assert_eq!(events(&b)[n..], [("mouseWheel".to_string(), pressed)]);
    // Другая точка — как прислана.
    wheel(&mut c, 6, 100, 100);
    assert_eq!(events(&b).last().unwrap().1, (100.0, 100.0));
}

/// Ответ геометрии после нажатия.
type After = fn(f64, f64, Option<(f64, f64)>) -> Option<[f64; 4]>;

/// Геометрия меняется, когда страница получила `mousePressed`: `after` отвечает вместо [`area`].
fn click_then_layout(after: After) -> Vec<(String, (f64, f64))> {
    let slot: Arc<std::sync::Mutex<Option<Arc<Rec>>>> = Arc::default();
    let seen = slot.clone();
    let (mut c, b) = session_area(7, move |t, x, y, at| {
        let pressed = seen.lock().unwrap().as_ref().is_some_and(|b| events(b).iter().any(|e| e.0 == "mousePressed"));
        if pressed { after(x, y, at) } else { area(t, x, y, at) }
    });
    *slot.lock().unwrap() = Some(b.clone());
    click_at(&mut c, 360, 220);
    events(&b)
}

fn assert_released_where_pressed(ev: &[(String, (f64, f64))]) {
    let down = ev.iter().position(|e| e.0 == "mousePressed").unwrap();
    assert_ne!(ev[down].1, (360.0, 220.0));
    assert_eq!(ev[down + 1..], [("mouseReleased".to_string(), ev[down].1)], "без движения между ними");
}

#[test]
fn empty_area_releases_without_moving() {
    // Тот же узел под обеими точками, но сдвигать в нём уже нельзя (пустая область).
    let ev = click_then_layout(|_, _, at| at.map(|_| [0.0; 4]));
    assert_released_where_pressed(&ev);
}

/// Кнопка с иконкой: область — кнопка, хотя узел под точкой — иконка (`Page::press_area`).
#[test]
fn click_on_nested_icon_spreads_over_button() {
    const BUTTON: [f64; 4] = [300.0, 200.0, 120.0, 40.0];
    const ICON: [f64; 4] = [352.0, 212.0, 16.0, 16.0];
    let inside = |[l, t, w, h]: [f64; 4], x: f64, y: f64| (l..l + w).contains(&x) && (t..t + h).contains(&y);
    let mut outside_icon = 0;
    for seed in 0..20 {
        let (mut c, b) = session_area(seed, move |_, x, y, at| {
            (inside(BUTTON, x, y) && at.is_none_or(|(ax, ay)| inside(BUTTON, ax, ay))).then_some(BUTTON)
        });
        click_at(&mut c, 360, 220);
        let p = buttons(&b);
        assert!(p.len() == 2 && p[0] == p[1], "seed {seed}: {p:?}");
        assert!(p[0] != (360.0, 220.0) && inside(BUTTON, p[0].0, p[0].1), "seed {seed}: {p:?}");
        outside_icon += usize::from(!inside(ICON, p[0].0, p[0].1));
    }
    assert!(outside_icon > 0, "точка не заперта в иконке");
}
