use untra_input::bounds::*;
use untra_input::*;

fn env(device: Device, hz: f64) -> Environment {
    Environment {
        device,
        poll_hz: hz,
        wheel_step_px: 100.0,
        double_click_interval_ms: 500.0,
    }
}

fn persona(seed: u64, device: Device) -> Persona {
    Persona::from_seed(seed, env(device, 125.0))
}

fn monotone(s: &Schedule) {
    let mut prev = 0.0;
    for e in &s.events {
        assert!(
            e.t_ms.is_finite() && e.t_ms >= 0.0 && e.t_ms >= prev,
            "время убывает: {} < {prev}",
            e.t_ms
        );
        prev = e.t_ms;
    }
}

fn moves(s: &Schedule) -> Vec<(f64, i32, i32)> {
    s.events
        .iter()
        .filter_map(|e| match e.kind {
            RawKind::MouseMove { x, y, .. } => Some((e.t_ms, x, y)),
            _ => None,
        })
        .collect()
}

#[test]
fn deterministic_per_seed_and_differs_across_seeds() {
    let run = |seed: u64| {
        let mut rng = Rng::new(seed);
        let p = Persona::generate(&mut rng, env(Device::Mouse, 500.0));
        let mut s = plan_click(
            &p,
            &mut rng,
            Point::new(10.0, 10.0),
            Rect::new(600.0, 300.0, 120.0, 40.0),
            ClickOptions::default(),
        );
        s.append(
            plan_typing(
                &p,
                &mut rng,
                "Hello, World!",
                TypingOptions {
                    typos: true,
                    ..Default::default()
                },
            ),
            300.0,
        );
        s.append(
            plan_scroll(&p, &mut rng, Point::new(5.0, 5.0), 1234.0, Mode::Human),
            100.0,
        );
        s
    };
    assert_eq!(run(7), run(7));
    assert_ne!(run(7), run(8));
}

#[test]
fn move_reaches_target_monotone_and_within_speed_bounds() {
    for seed in 0..40 {
        for &hz in &[125.0, 500.0, 1000.0] {
            let p = Persona::from_seed(seed, env(Device::Mouse, hz));
            let mut rng = Rng::new(seed * 31 + 1);
            let from = Point::new(40.0, 700.0);
            let to = Point::new(
                100.0 + (seed * 53 % 1500) as f64,
                50.0 + (seed * 17 % 600) as f64,
            );
            let s = plan_move(&p, &mut rng, from, to, 30.0, Mode::Human);
            monotone(&s);
            let m = moves(&s);
            let last = m.last().expect("есть движение");
            assert_eq!((last.1, last.2), (to.x.round() as i32, to.y.round() as i32));
            let (mut pt, mut px, mut py) = (0.0, from.x.round() as i32, from.y.round() as i32);
            for &(t, x, y) in &m {
                let dt = (t - pt).max(0.5);
                let v = f64::from((x - px).pow(2) + (y - py).pow(2)).sqrt() / dt * 1000.0;
                // Один шаг за один период опроса не должен давать скорость выше предела.
                if t - pt >= 1000.0 / hz * 0.7 {
                    assert!(
                        v <= MAX_POINTER_SPEED,
                        "скорость {v} px/s (seed {seed}, {hz} Гц)"
                    );
                }
                (pt, px, py) = (t, x, y);
            }
            let d = from.dist(to);
            if d > 100.0 {
                assert!(
                    s.duration_ms() >= MOVE_DURATION_MS.0 * 0.9,
                    "слишком быстро"
                );
                assert!(s.duration_ms() <= MOVE_DURATION_MS.1 * 1.5 + 400.0);
            }
        }
    }
}

#[test]
fn move_is_not_a_straight_constant_line() {
    let p = persona(3, Device::Mouse);
    let mut rng = Rng::new(3);
    let s = plan_move(
        &p,
        &mut rng,
        Point::new(0.0, 0.0),
        Point::new(1000.0, 0.0),
        40.0,
        Mode::Human,
    );
    let m = moves(&s);
    assert!(m.len() > 20);
    assert!(m.iter().any(|&(_, _, y)| y != 0), "путь без кривизны");
}

#[test]
fn closed_loop_head_and_replan() {
    let p = persona(5, Device::Mouse);
    let mut rng = Rng::new(5);
    let s = plan_move(
        &p,
        &mut rng,
        Point::new(0.0, 0.0),
        Point::new(900.0, 400.0),
        40.0,
        Mode::Human,
    );
    let head = s.head(s.duration_ms() / 2.0);
    assert!(!head.events.is_empty() && head.events.len() < s.events.len());
    let (cx, cy) = head.last_pointer().unwrap();
    let new_to = Point::new(950.0, 450.0);
    let s2 = plan_move(
        &p,
        &mut rng,
        Point::new(f64::from(cx), f64::from(cy)),
        new_to,
        40.0,
        Mode::Human,
    );
    let last = moves(&s2).pop().unwrap();
    assert_eq!((last.1, last.2), (950, 450));
}

#[test]
fn click_lands_inside_target_not_always_center_and_pairs_match() {
    let rect = Rect::new(333.3, 211.7, 90.0, 30.0);
    let mut centers = 0;
    let n = 300;
    for seed in 0..n {
        let p = persona(seed, Device::Mouse);
        let mut rng = Rng::new(seed + 1000);
        let opts = ClickOptions {
            kind: if seed % 3 == 0 {
                ClickKind::Double
            } else {
                ClickKind::Single
            },
            ..Default::default()
        };
        let s = plan_click(&p, &mut rng, Point::new(5.0, 5.0), rect, opts);
        monotone(&s);
        let mut downs = Vec::new();
        let mut ups = Vec::new();
        for e in &s.events {
            match e.kind {
                RawKind::MouseDown {
                    x, y, click_count, ..
                } => {
                    assert!(
                        rect.contains(Point::new(f64::from(x), f64::from(y))),
                        "вне цели: {x},{y}"
                    );
                    downs.push((e.t_ms, click_count));
                }
                RawKind::MouseUp {
                    x, y, click_count, ..
                } => {
                    assert!(rect.contains(Point::new(f64::from(x), f64::from(y))));
                    ups.push((e.t_ms, click_count));
                }
                _ => {}
            }
        }
        assert_eq!(downs.len(), ups.len());
        assert_eq!(downs.len(), if seed % 3 == 0 { 2 } else { 1 });
        for (d, u) in downs.iter().zip(&ups) {
            assert_eq!(d.1, u.1);
            let hold = u.0 - d.0;
            assert!(
                (CLICK_HOLD_MS.0..=CLICK_HOLD_MS.1).contains(&hold),
                "удержание {hold}"
            );
        }
        if downs.len() == 2 {
            assert!(
                downs[1].0 - downs[0].0 < 500.0,
                "двойной клик дольше интервала ОС"
            );
            assert!(ups[0].0 < downs[1].0);
        }
        let c = rect.center();
        let first = s.events.iter().find_map(|e| match e.kind {
            RawKind::MouseDown { x, y, .. } => Some((x, y)),
            _ => None,
        });
        if let Some((x, y)) = first
            && f64::from(x) == c.x.round()
            && f64::from(y) == c.y.round()
        {
            centers += 1;
        }
        // Нажатие позже прихода указателя на заметную паузу.
        // Последнее движение до первого нажатия (сдвиг во время удержания — позже).
        let first_idx = s
            .events
            .iter()
            .position(|e| matches!(e.kind, RawKind::MouseDown { .. }))
            .unwrap();
        let first_down = s.events[first_idx].t_ms;
        let last_move = s.events[..first_idx]
            .iter()
            .rev()
            .find(|e| matches!(e.kind, RawKind::MouseMove { .. }))
            .map_or(0.0, |e| e.t_ms);
        assert!(first_down - last_move >= CLICK_DWELL_MS.0 - 1e-9);
    }
    assert!(centers < n / 4, "слишком часто ровно центр: {centers}");
}

#[test]
fn click_point_inside_small_and_fractional_rects() {
    let p = persona(1, Device::Mouse);
    let mut rng = Rng::new(1);
    for i in 0..500 {
        let r = Rect::new(
            f64::from(i) * 0.37,
            10.3,
            1.0 + f64::from(i % 5),
            1.0 + f64::from(i % 3),
        );
        let pt = click_point(&p, &mut rng, r);
        assert!(r.contains(pt) || r.w < 2.0 || r.h < 2.0, "{pt:?} вне {r:?}");
    }
}

fn is_balanced(s: &Schedule) {
    use std::collections::HashMap;
    let mut open: HashMap<String, f64> = HashMap::new();
    for e in &s.events {
        match &e.kind {
            RawKind::KeyDown { code, .. } => {
                let id = code.clone();
                assert!(open.insert(id, e.t_ms).is_none(), "двойной keydown");
            }
            RawKind::KeyUp { code, .. } => {
                let id = code.clone();
                let d = open.remove(&id).expect("keyup без keydown");
                assert!(e.t_ms > d - 1e-9);
            }
            _ => {}
        }
    }
    assert!(open.is_empty(), "клавиша не отпущена");
}

#[test]
fn typing_text_equals_input_with_and_without_typos() {
    let text = "The Quick brown fox, jumps over: 13 lazy dogs!\nNew line (ok)? é";
    for seed in 0..60 {
        let p = persona(seed, Device::Mouse);
        for &typos in &[false, true] {
            for &mode in &[Mode::Human, Mode::Fast] {
                let mut rng = Rng::new(seed);
                let s = plan_typing(&p, &mut rng, text, TypingOptions { mode, typos });
                monotone(&s);
                is_balanced(&s);
                assert_eq!(typed_text(&s.events), text);
            }
        }
    }
}

#[test]
fn typing_intervals_holds_and_shift_state() {
    let text = "Hello World, THIS is a Test. Another sentence follows here!";
    for seed in 0..40 {
        let p = persona(seed, Device::Mouse);
        let mut rng = Rng::new(seed ^ 0xABCD);
        let s = plan_typing(&p, &mut rng, text, TypingOptions::default());
        let mut shift = false;
        let mut chars = text.chars();
        let mut last_down: Option<f64> = None;
        let mut downs: std::collections::HashMap<String, f64> = Default::default();
        for e in &s.events {
            match &e.kind {
                RawKind::KeyDown { key, code, .. } if key == "Shift" => {
                    assert!(!shift);
                    assert!(code.starts_with("Shift"));
                    shift = true;
                }
                RawKind::KeyUp { key, .. } if key == "Shift" => {
                    assert!(shift);
                    shift = false;
                }
                RawKind::KeyDown { key, code, .. } => {
                    let c = chars.next().unwrap();
                    assert_eq!(key, &c.to_string());
                    assert_eq!(shift, stroke_for(c).shift, "Shift для {c:?}");
                    assert_eq!(*code, stroke_for(c).code);
                    if let Some(l) = last_down {
                        let iv = e.t_ms - l;
                        assert!(
                            (KEY_INTERVAL_MS.0..=KEY_INTERVAL_MS.1).contains(&iv),
                            "интервал {iv}"
                        );
                    }
                    last_down = Some(e.t_ms);
                    downs.insert(code.to_string(), e.t_ms);
                }
                RawKind::KeyUp { code, .. } => {
                    let hold = e.t_ms - downs[code.as_str()];
                    assert!(
                        (KEY_HOLD_MS.0..=KEY_HOLD_MS.1).contains(&hold),
                        "удержание {hold}"
                    );
                }
                _ => {}
            }
        }
        assert!(!shift && chars.next().is_none());
    }
}

#[test]
fn typing_intervals_depend_on_pair() {
    // Разные пары знаков дают разные средние интервалы (не один и тот же ритм).
    let p = persona(9, Device::Mouse);
    let mean = |text: &str| {
        let mut sum = 0.0;
        let mut n = 0.0;
        for seed in 0..200 {
            let s = plan_typing(&p, &mut Rng::new(seed), text, TypingOptions::default());
            let d: Vec<f64> = s
                .events
                .iter()
                .filter(|e| matches!(e.kind, RawKind::KeyDown { .. }))
                .map(|e| e.t_ms)
                .collect();
            sum += d[1] - d[0];
            n += 1.0;
        }
        sum / n
    };
    let alternate = mean("ak"); // разные руки
    let same_key = mean("aa");
    assert!(same_key > alternate);
}

#[test]
fn fast_mode_is_faster_but_keeps_full_chain() {
    let p = persona(2, Device::Mouse);
    let text = "hello world";
    let h = plan_typing(&p, &mut Rng::new(1), text, TypingOptions::default());
    let f = plan_typing(
        &p,
        &mut Rng::new(1),
        text,
        TypingOptions {
            mode: Mode::Fast,
            typos: false,
        },
    );
    assert!(f.duration_ms() < h.duration_ms() / 2.0);
    assert_eq!(f.events.len(), h.events.len());
    let r = Rect::new(100.0, 100.0, 80.0, 30.0);
    let hc = plan_click(
        &p,
        &mut Rng::new(1),
        Point::new(0.0, 0.0),
        r,
        ClickOptions::default(),
    );
    let fc = plan_click(
        &p,
        &mut Rng::new(1),
        Point::new(0.0, 0.0),
        r,
        ClickOptions {
            mode: Mode::Fast,
            ..Default::default()
        },
    );
    assert!(fc.duration_ms() < hc.duration_ms() / 2.0);
    assert!(
        fc.events
            .iter()
            .any(|e| matches!(e.kind, RawKind::MouseDown { .. }))
    );
    assert!(
        fc.events
            .iter()
            .any(|e| matches!(e.kind, RawKind::MouseUp { .. }))
    );
}

fn wheel_sum(s: &Schedule) -> f64 {
    s.events
        .iter()
        .map(|e| {
            if let RawKind::Wheel { dy, .. } = e.kind {
                dy
            } else {
                0.0
            }
        })
        .sum()
}

#[test]
fn wheel_scroll_sums_to_target_with_pauses() {
    for seed in 0..40 {
        let p = persona(seed, Device::Mouse);
        for &dy in &[40.0, 250.0, 1234.0, -980.0, 5000.0] {
            let s = plan_scroll(
                &p,
                &mut Rng::new(seed),
                Point::new(300.0, 300.0),
                dy,
                Mode::Human,
            );
            monotone(&s);
            assert!(
                (wheel_sum(&s) - dy).abs() <= (50.0f64).max(100.0 - dy.abs()) + 1e-9,
                "сумма {} для {dy}",
                wheel_sum(&s)
            );
            assert_eq!(wheel_sum(&s).signum(), dy.signum());
            for w in s.events.windows(2) {
                let gap = w[1].t_ms - w[0].t_ms;
                assert!(
                    gap >= WHEEL_TICK_MS.0 - 1e-9 && gap <= WHEEL_PAUSE_MS.1 + 1e-9,
                    "пауза {gap}"
                );
            }
            for e in &s.events {
                if let RawKind::Wheel { dy, .. } = e.kind {
                    assert_eq!(dy.abs(), 100.0);
                }
            }
        }
    }
    // Большая прокрутка содержит паузы на чтение.
    let p = persona(1, Device::Mouse);
    let s = plan_scroll(
        &p,
        &mut Rng::new(1),
        Point::new(1.0, 1.0),
        6000.0,
        Mode::Human,
    );
    assert!(
        s.events
            .windows(2)
            .any(|w| w[1].t_ms - w[0].t_ms >= WHEEL_PAUSE_MS.0)
    );
}

#[test]
fn trackpad_scroll_is_a_stream_with_inertia_and_exact_sum() {
    for seed in 0..30 {
        let p = persona(seed, Device::Trackpad);
        for &dy in &[37.0, 800.0, -1500.0] {
            let s = plan_scroll(
                &p,
                &mut Rng::new(seed),
                Point::new(10.0, 10.0),
                dy,
                Mode::Human,
            );
            monotone(&s);
            assert_eq!(wheel_sum(&s), dy.round());
            assert!(s.events.len() > 3);
            if dy.abs() > 500.0 {
                // Инерция: после пика дельты убывают, конец тише середины.
                let n = s.events.len();
                let mag = |i: usize| {
                    if let RawKind::Wheel { dy, .. } = s.events[i].kind {
                        dy.abs()
                    } else {
                        0.0
                    }
                };
                assert!(mag(n - 2) < mag(n / 3).max(mag(n / 3 + 1)));
            }
        }
    }
}

#[test]
fn zero_work_gives_empty_schedules() {
    let p = persona(1, Device::Mouse);
    let mut rng = Rng::new(1);
    assert!(
        plan_scroll(&p, &mut rng, Point::new(0.0, 0.0), 0.0, Mode::Human)
            .events
            .is_empty()
    );
    assert!(
        plan_move(
            &p,
            &mut rng,
            Point::new(5.2, 5.1),
            Point::new(4.9, 5.4),
            10.0,
            Mode::Human
        )
        .events
        .is_empty()
    );
    assert!(
        plan_typing(&p, &mut rng, "", TypingOptions::default())
            .events
            .is_empty()
    );
}

#[test]
fn rng_is_reproducible_and_unit_range() {
    let mut a = Rng::new(42);
    let mut b = Rng::new(42);
    for _ in 0..1000 {
        let (x, y) = (a.unit(), b.unit());
        assert_eq!(x, y);
        assert!((0.0..1.0).contains(&x));
    }
}

#[test]
fn personas_vary_and_stay_in_bounds() {
    let a = persona(1, Device::Mouse);
    let b = persona(2, Device::Mouse);
    assert_ne!(a, b);
    assert_eq!(a, persona(1, Device::Mouse));
    for seed in 0..200 {
        let p = persona(seed, Device::Mouse);
        let cpm = 60_000.0 / p.key_interval_median_ms;
        assert!((TYPING_CPM.0..=TYPING_CPM.1).contains(&cpm));
    }
}

#[test]
fn typing_intervals_in_bounds_with_typos() {
    let text = "typing with deliberate mistakes, quickly and carefully";
    for seed in 0..200 {
        let p = persona(seed, Device::Mouse);
        let s = plan_typing(
            &p,
            &mut Rng::new(seed),
            text,
            TypingOptions {
                mode: Mode::Human,
                typos: true,
            },
        );
        let downs: Vec<f64> = s
            .events
            .iter()
            .filter_map(|e| match &e.kind {
                RawKind::KeyDown { key, .. } if key != "Shift" => Some(e.t_ms),
                _ => None,
            })
            .collect();
        for w in downs.windows(2) {
            let iv = w[1] - w[0];
            assert!(
                (KEY_INTERVAL_MS.0..=KEY_INTERVAL_MS.1).contains(&iv),
                "интервал {iv}"
            );
        }
    }
}

#[test]
fn double_click_fits_small_os_interval() {
    let rect = Rect::new(100.0, 100.0, 60.0, 30.0);
    for &interval in &[200.0, 300.0, 500.0] {
        for seed in 0..200 {
            let env = Environment {
                double_click_interval_ms: interval,
                ..env(Device::Mouse, 125.0)
            };
            let p = Persona::from_seed(seed, env);
            for &mode in &[Mode::Human, Mode::Fast] {
                let opts = ClickOptions {
                    kind: ClickKind::Double,
                    mode,
                    ..Default::default()
                };
                let s = plan_click(&p, &mut Rng::new(seed), Point::new(0.0, 0.0), rect, opts);
                monotone(&s);
                let downs: Vec<f64> = s
                    .events
                    .iter()
                    .filter(|e| matches!(e.kind, RawKind::MouseDown { .. }))
                    .map(|e| e.t_ms)
                    .collect();
                let ups: Vec<f64> = s
                    .events
                    .iter()
                    .filter(|e| matches!(e.kind, RawKind::MouseUp { .. }))
                    .map(|e| e.t_ms)
                    .collect();
                assert!(
                    downs[1] - downs[0] <= interval,
                    "{} > {interval}",
                    downs[1] - downs[0]
                );
                assert!(ups[0] < downs[1]);
            }
        }
    }
}

#[test]
fn fast_mode_respects_speed_limit_on_long_moves() {
    for seed in 0..20 {
        let p = persona(seed, Device::Mouse);
        let s = plan_move(
            &p,
            &mut Rng::new(seed),
            Point::new(0.0, 0.0),
            Point::new(3500.0, 900.0),
            30.0,
            Mode::Fast,
        );
        let m = moves(&s);
        let (mut pt, mut px, mut py) = (0.0, 0, 0);
        for &(t, x, y) in &m {
            let v =
                f64::from((x - px).pow(2) + (y - py).pow(2)).sqrt() / (t - pt).max(0.5) * 1000.0;
            if t - pt >= 5.6 {
                assert!(v <= MAX_POINTER_SPEED, "скорость {v}");
            }
            (pt, px, py) = (t, x, y);
        }
    }
}

struct OneBox(Rect);
impl Geometry for OneBox {
    fn visible_rect(&self, node: u64) -> Option<Rect> {
        (node == 1).then_some(self.0)
    }
}

#[test]
fn actor_tracks_pointer_and_is_deterministic() {
    let mk = || Actor::new(7, Environment::default(), Point::new(5.0, 5.0));
    let geo = OneBox(Rect::new(400.0, 300.0, 120.0, 40.0));
    let (mut a, mut b) = (mk(), mk());
    let sa = a
        .click_node(&geo, 1, Button::Left, ClickKind::Single)
        .unwrap();
    let sb = b
        .click_node(&geo, 1, Button::Left, ClickKind::Single)
        .unwrap();
    assert_eq!(sa, sb);
    monotone(&sa);
    let (x, y) = sa.last_pointer().unwrap();
    assert_eq!(a.pointer(), Point::new(f64::from(x), f64::from(y)));
    assert!(geo.0.contains(a.pointer()));
    assert_eq!(
        a.click_node(&geo, 2, Button::Left, ClickKind::Single),
        Err(ActionError::NotVisible(2))
    );
    assert_eq!(a.key("Nope"), Err(ActionError::UnknownKey("Nope".into())));
    let k = a.key("Enter").unwrap();
    assert_eq!(k.events.len(), 2);
    assert!(k.events[1].t_ms >= KEY_HOLD_MS.0 && k.events[1].t_ms <= KEY_HOLD_MS.1);
    // Следующее движение начинается оттуда, где закончилось предыдущее.
    let m = a.move_to(Point::new(50.0, 50.0), 20.0);
    assert_eq!(m.last_pointer(), Some((50, 50)));
    assert_eq!(typed_text(&a.type_text("Hi, you", false).events), "Hi, you");
    assert!(!a.wheel(Point::new(50.0, 50.0), 300.0).events.is_empty());
}

fn kinds(s: &Schedule, ctx: ChainContext) -> Vec<&'static str> {
    expected_chain(&s.events, ctx)
        .into_iter()
        .map(|e| e.kind)
        .collect()
}

#[test]
fn chain_order_matches_chrome() {
    let mut a = Actor::new(3, Environment::default(), Point::new(0.0, 0.0));
    let ctx = ChainContext {
        editable_focus: true,
        contextmenu_on_down: true,
        focus_target: true,
        blur_previous: true,
        platform: Platform::Windows,
    };
    let c = a
        .click_rect(
            Rect::new(100.0, 100.0, 80.0, 30.0),
            Button::Left,
            ClickKind::Double,
        )
        .unwrap();
    let k = kinds(&c, ctx);
    let tail: Vec<_> = k.iter().filter(|n| !n.ends_with("move")).copied().collect();
    assert_eq!(
        tail,
        [
            "pointerdown",
            "mousedown",
            "blur",
            "focusout",
            "focus",
            "focusin",
            "pointerup",
            "mouseup",
            "click",
            "pointerdown",
            "mousedown",
            "pointerup",
            "mouseup",
            "click",
            "dblclick"
        ]
    );
    let r = a
        .click_rect(
            Rect::new(100.0, 100.0, 80.0, 30.0),
            Button::Right,
            ClickKind::Single,
        )
        .unwrap();
    let on_down = kinds(&r, ctx);
    let md = on_down.iter().position(|n| *n == "mousedown").unwrap();
    // Правая кнопка тоже фокусирует (HandleMouseFocus не смотрит на кнопку).
    assert_eq!(
        &on_down[md + 1..md + 6],
        ["blur", "focusout", "focus", "focusin", "contextmenu"]
    );
    let win = kinds(
        &r,
        ChainContext {
            contextmenu_on_down: false,
            ..ctx
        },
    );
    let mu = win.iter().position(|n| *n == "mouseup").unwrap();
    assert_eq!(&win[mu + 1..], ["auxclick", "contextmenu"]);
    let t = kinds(&a.key("a").unwrap(), ctx);
    assert_eq!(t, ["keydown", "keypress", "beforeinput", "input", "keyup"]);
    assert_eq!(
        kinds(&a.key("Backspace").unwrap(), ctx),
        ["keydown", "beforeinput", "input", "keyup"]
    );
    assert_eq!(kinds(&a.key("Tab").unwrap(), ctx), ["keydown", "keyup"]);
    assert!(expected_chain(&c.events, ctx).iter().all(|e| e.is_trusted));
}

#[test]
fn trajectory_stays_inside_window() {
    for seed in 0..40u64 {
        let mut a = Actor::new(seed, Environment::default(), Point::new(2.0, 2.0));
        a.set_window(800, 600);
        let s = a
            .click_rect(
                Rect::new(0.0, 0.0, 6.0, 6.0),
                Button::Left,
                ClickKind::Single,
            )
            .unwrap();
        let far = a.move_to(Point::new(799.0, 599.0), 4.0);
        let back = a.move_to(Point::new(0.0, 0.0), 4.0);
        for (x, y) in [&s, &far, &back]
            .iter()
            .flat_map(|s| s.events.iter())
            .filter_map(|e| match e.kind {
                RawKind::MouseMove { x, y, .. } => Some((x, y)),
                _ => None,
            })
        {
            assert!(
                (0..800).contains(&x) && (0..600).contains(&y),
                "seed {seed}: ({x},{y})"
            );
        }
        monotone(&far);
        assert_eq!(far.last_pointer(), Some((799, 599)));
    }
}

#[test]
fn repeated_key_gap_is_not_constant() {
    for mode in [Mode::Human, Mode::Fast] {
        let mut gaps = Vec::new();
        for seed in 0..30u64 {
            let p = persona(seed, Device::Mouse);
            let mut rng = Rng::new(seed);
            let s = plan_typing(
                &p,
                &mut rng,
                "aaaaaaaaaa",
                TypingOptions { mode, typos: false },
            );
            let mut up: Option<f64> = None;
            for e in &s.events {
                match e.kind {
                    RawKind::KeyUp { .. } => up = Some(e.t_ms),
                    RawKind::KeyDown { .. } => {
                        if let Some(u) = up.take() {
                            gaps.push(e.t_ms - u);
                        }
                    }
                    _ => {}
                }
            }
        }
        let exact8 = gaps.iter().filter(|g| (**g - 8.0).abs() < 1e-6).count();
        assert!(
            exact8 * 10 < gaps.len(),
            "{mode:?}: {exact8} из {}",
            gaps.len()
        );
    }
}

#[test]
fn lognormal_has_no_boundary_peaks() {
    let mut r = Rng::new(7);
    let (lo, hi) = (30.0, 150.0);
    let n = 100_000;
    let edge = (0..n)
        .map(|_| r.lognormal(60.0, 0.9, lo, hi))
        .filter(|&v| v == lo || v == hi)
        .count();
    assert!(edge * 1000 < n, "на границах {edge}");
}

#[test]
fn long_moves_have_varied_durations() {
    let mut ds = Vec::new();
    for seed in 0..200 {
        let p = persona(seed, Device::Mouse);
        let mut rng = Rng::new(seed);
        let s = plan_move(
            &p,
            &mut rng,
            Point::new(0.0, 0.0),
            Point::new(5000.0, 0.0),
            40.0,
            Mode::Human,
        );
        ds.push(s.duration_ms().round());
    }
    ds.sort_by(f64::total_cmp);
    ds.dedup();
    assert!(ds.len() > 100, "разных длительностей {}", ds.len());
}

#[test]
fn nonfinite_inputs_give_empty_schedules() {
    let p = persona(1, Device::Mouse);
    let mut rng = Rng::new(1);
    let o = Point::new(0.0, 0.0);
    for bad in [f64::INFINITY, f64::NAN] {
        assert!(
            plan_move(&p, &mut rng, o, Point::new(bad, 0.0), 10.0, Mode::Human)
                .events
                .is_empty()
        );
        assert!(
            plan_scroll(&p, &mut rng, o, bad, Mode::Human)
                .events
                .is_empty()
        );
    }
    let big = plan_scroll(&p, &mut rng, o, 1e15, Mode::Human);
    assert!(big.events.len() <= 5000);
}

#[test]
fn trackpad_wheel_intervals_vary() {
    let p = persona(5, Device::Trackpad);
    let mut rng = Rng::new(5);
    let s = plan_scroll(&p, &mut rng, Point::new(10.0, 10.0), 900.0, Mode::Human);
    let ts: Vec<f64> = s.events.iter().map(|e| e.t_ms).collect();
    let d: Vec<f64> = ts.windows(2).map(|w| w[1] - w[0]).collect();
    let m = d.iter().sum::<f64>() / d.len() as f64;
    let var = d.iter().map(|x| (x - m) * (x - m)).sum::<f64>() / d.len() as f64;
    assert!(var > 0.0);
    assert_eq!(wheel_sum(&s), 900.0);
}

#[test]
fn blur_without_focus_target() {
    let ctx = ChainContext {
        editable_focus: false,
        contextmenu_on_down: true,
        focus_target: false,
        blur_previous: true,
        platform: Platform::Windows,
    };
    let mut a = Actor::new(3, Environment::default(), Point::new(0.0, 0.0));
    let c = a
        .click_rect(
            Rect::new(100.0, 100.0, 80.0, 30.0),
            Button::Left,
            ClickKind::Double,
        )
        .unwrap();
    let k: Vec<_> = kinds(&c, ctx)
        .into_iter()
        .filter(|n| !n.ends_with("move"))
        .collect();
    assert_eq!(k.iter().filter(|n| **n == "blur").count(), 1);
    assert!(!k.contains(&"focus") && !k.contains(&"focusin"));
    assert_eq!(&k[..4], ["pointerdown", "mousedown", "blur", "focusout"]);
}

#[test]
fn triple_click_counts_and_single_dblclick() {
    let ctx = ChainContext {
        editable_focus: false,
        contextmenu_on_down: true,
        focus_target: false,
        blur_previous: false,
        platform: Platform::Windows,
    };
    for seed in 0..30 {
        let mut a = Actor::new(seed, Environment::default(), Point::new(0.0, 0.0));
        let c = a
            .click_rect(
                Rect::new(100.0, 100.0, 80.0, 30.0),
                Button::Left,
                ClickKind::Triple,
            )
            .unwrap();
        let counts: Vec<u32> = c
            .events
            .iter()
            .filter_map(|e| match e.kind {
                RawKind::MouseDown { click_count, .. } => Some(click_count),
                _ => None,
            })
            .collect();
        assert_eq!(counts, [1, 2, 3]);
        let downs: Vec<f64> = c
            .events
            .iter()
            .filter(|e| matches!(e.kind, RawKind::MouseDown { .. }))
            .map(|e| e.t_ms)
            .collect();
        let lim = a.persona().env.double_click_interval_ms;
        assert!(downs.windows(2).all(|w| w[1] - w[0] < lim));
        assert_eq!(
            kinds(&c, ctx).iter().filter(|n| **n == "dblclick").count(),
            1
        );
    }
}

#[test]
fn shift_is_not_held_long_and_keyup_key_follows_shift_state() {
    let text = "HELLO WORLD, SLOW TYPING OF CAPITALS";
    for seed in 0..40 {
        let p = persona(seed, Device::Mouse);
        let mut rng = Rng::new(seed);
        let s = plan_typing(&p, &mut rng, text, TypingOptions::default());
        let mut sd = None;
        let mut shift = false;
        for e in &s.events {
            match &e.kind {
                RawKind::KeyDown { key, .. } if key == "Shift" => {
                    sd = Some(e.t_ms);
                    shift = true;
                }
                RawKind::KeyUp { key, .. } if key == "Shift" => {
                    let h = e.t_ms - sd.unwrap();
                    assert!(h < 700.0, "Shift держится {h}");
                    shift = false;
                }
                RawKind::KeyUp { key, .. } if key == " " => {}
                RawKind::KeyUp { key, code, .. } => {
                    let st = stroke_for(key.chars().next().unwrap());
                    assert_eq!(st.code, code.as_str());
                    assert_eq!(st.shift, shift, "key {key:?} при Shift={shift}");
                }
                _ => {}
            }
        }
        assert_eq!(typed_text(&s.events), text);
    }
}

fn actor(seed: u64, device: Device) -> Actor {
    let mut a = Actor::new(seed, env(device, 125.0), Point::new(100.0, 100.0));
    a.set_window(1280, 800);
    a
}

fn key_events(s: &Schedule) -> Vec<(bool, String, String, u8, u8, bool)> {
    s.events
        .iter()
        .filter_map(|e| match &e.kind {
            RawKind::KeyDown {
                key,
                code,
                location,
                modifiers,
                repeat,
            } => Some((
                true,
                key.clone(),
                code.clone(),
                *location,
                *modifiers,
                *repeat,
            )),
            RawKind::KeyUp {
                key,
                code,
                location,
                modifiers,
            } => Some((
                false,
                key.clone(),
                code.clone(),
                *location,
                *modifiers,
                false,
            )),
            _ => None,
        })
        .collect()
}

#[test]
fn drag_moves_between_down_and_up_with_button_held() {
    for seed in 0..20 {
        let mut a = actor(seed, Device::Mouse);
        let s = a.drag(
            Point::new(300.0, 300.0),
            Point::new(700.0, 450.0),
            Button::Left,
        );
        monotone(&s);
        let down = s
            .events
            .iter()
            .position(|e| matches!(e.kind, RawKind::MouseDown { .. }))
            .unwrap();
        let up = s
            .events
            .iter()
            .position(|e| matches!(e.kind, RawKind::MouseUp { .. }))
            .unwrap();
        assert_eq!(up, s.events.len() - 1);
        assert!(down < up);
        let mut held_moves = 0;
        for (i, e) in s.events.iter().enumerate() {
            if let RawKind::MouseMove { buttons, .. } = e.kind {
                if i < down {
                    assert_eq!(buttons, 0);
                } else {
                    assert!(i < up);
                    assert_eq!(buttons, 1, "движение с нажатой левой кнопкой");
                    held_moves += 1;
                }
            }
        }
        assert!(held_moves > 5);
        match (&s.events[down].kind, &s.events[up].kind) {
            (RawKind::MouseDown { x: dx, y: dy, .. }, RawKind::MouseUp { x: ux, y: uy, .. }) => {
                assert_eq!((*dx, *dy), (300, 300));
                assert_eq!((*ux, *uy), (700, 450));
            }
            _ => unreachable!(),
        }
        assert_eq!(a.pointer(), Point::new(700.0, 450.0));
        // Есть захват: пауза между нажатием и первым сдвигом.
        let first_move = s.events[down + 1].t_ms;
        assert!(first_move - s.events[down].t_ms >= 10.0);
    }
}

#[test]
fn drag_right_button_mask_and_determinism() {
    let run = |seed| {
        actor(seed, Device::Trackpad).drag(
            Point::new(50.0, 60.0),
            Point::new(400.0, 90.0),
            Button::Right,
        )
    };
    assert_eq!(run(3), run(3));
    assert_ne!(run(3), run(4));
    assert!(
        run(3)
            .events
            .iter()
            .any(|e| matches!(e.kind, RawKind::MouseMove { buttons: 2, .. }))
    );
}

#[test]
fn chord_ctrl_a_order_keys_and_modifiers() {
    for seed in 0..20 {
        let mut a = actor(seed, Device::Mouse);
        let s = a.chord(&["Control", "a"]).unwrap();
        monotone(&s);
        let k = key_events(&s);
        let want = [
            (true, "Control", "ControlLeft", 1, MOD_CTRL, false),
            (true, "a", "KeyA", 0, MOD_CTRL, false),
            (false, "a", "KeyA", 0, MOD_CTRL, false),
            (false, "Control", "ControlLeft", 1, 0, false),
        ];
        assert_eq!(k.len(), 4);
        for (g, w) in k.iter().zip(want) {
            assert_eq!(
                (g.0, g.1.as_str(), g.2.as_str(), g.3, g.4, g.5),
                w,
                "seed {seed}"
            );
        }
        // Модификатор нажат раньше, отпущен позже главной клавиши, с человеческими паузами.
        assert!(s.events[1].t_ms - s.events[0].t_ms >= 20.0);
        assert!(s.events[3].t_ms > s.events[2].t_ms);
        // Текст сочетанием не вводится.
        assert_eq!(typed_text(&s.events), "");
        let chain = expected_chain(
            &s.events,
            ChainContext {
                editable_focus: true,
                ..Default::default()
            },
        );
        assert!(
            !chain
                .iter()
                .any(|d| d.kind == "input" || d.kind == "beforeinput")
        );
    }
}

#[test]
fn chord_shift_and_nested_modifiers_release_in_reverse() {
    let mut a = actor(1, Device::Mouse);
    let s = a.chord(&["Control", "Shift", "z"]).unwrap();
    let k = key_events(&s);
    let names: Vec<_> = k.iter().map(|e| (e.0, e.1.as_str())).collect();
    assert_eq!(
        names,
        [
            (true, "Control"),
            (true, "Shift"),
            (true, "Z"),
            (false, "Z"),
            (false, "Shift"),
            (false, "Control")
        ]
    );
    assert_eq!(k[1].4, MOD_CTRL | MOD_SHIFT);
    assert_eq!(k[2].4, MOD_CTRL | MOD_SHIFT);
    assert_eq!(k[2].2, "KeyZ");
    assert_eq!(k[4].4, MOD_CTRL);
    // Заглавная без Shift добавляет его сама; Shift+1 даёт `!`.
    let k = key_events(&actor(2, Device::Mouse).chord(&["Control", "A"]).unwrap());
    assert!(k[0].1 == "Shift" && k[0].3 == 1);
    let k = key_events(&actor(2, Device::Mouse).chord(&["Shift", "1"]).unwrap());
    assert_eq!((k[1].1.as_str(), k[1].2.as_str()), ("!", "Digit1"));
    assert!(actor(2, Device::Mouse).chord(&["Foo", "a"]).is_err());
    assert!(actor(2, Device::Mouse).chord(&[]).is_err());
}

#[test]
fn typing_shift_events_carry_modifiers_and_location() {
    let mut a = actor(5, Device::Mouse);
    let s = a.type_text("Hi", false);
    let k = key_events(&s);
    for (down, key, _, loc, m, _) in &k {
        if key == "Shift" {
            assert!(*loc == 1 || *loc == 2);
            assert_eq!(*m & MOD_SHIFT != 0, *down);
        }
    }
    let h = k.iter().find(|e| e.0 && e.1 == "H").unwrap();
    assert_eq!(h.4, MOD_SHIFT);
    let i = k.iter().find(|e| e.0 && e.1 == "i").unwrap();
    assert_eq!(i.4 & MOD_SHIFT, 0);
}

#[test]
fn key_hold_repeats_after_os_delay() {
    let mut a = actor(8, Device::Mouse);
    let s = a.key_hold("ArrowRight", 1500.0).unwrap();
    let k = key_events(&s);
    assert!(k[0].0 && !k[0].5);
    let reps: Vec<f64> = s
        .events
        .iter()
        .filter(|e| matches!(e.kind, RawKind::KeyDown { repeat: true, .. }))
        .map(|e| e.t_ms)
        .collect();
    assert!(reps.len() > 20);
    assert!(reps[0] >= 400.0);
    assert!(
        reps.windows(2)
            .all(|w| (25.0..=45.0).contains(&(w[1] - w[0])))
    );
    assert!(!k.last().unwrap().0);
    assert_eq!(s.events.last().unwrap().t_ms, 1500.0);
    // Короткое удержание повторов не даёт.
    let s = actor(8, Device::Mouse).key_hold("a", 200.0).unwrap();
    assert_eq!(key_events(&s).len(), 2);
    // F-клавиши и Shift как отдельная клавиша.
    let k = key_events(&actor(8, Device::Mouse).key("F5").unwrap());
    assert_eq!(k[0].2, "F5");
    let k = key_events(&actor(8, Device::Mouse).key("Shift").unwrap());
    assert_eq!((k[0].3, k[0].4, k[1].4), (1, MOD_SHIFT, 0));
}

fn counts(s: &Schedule) -> Vec<u32> {
    s.events
        .iter()
        .filter_map(|e| match e.kind {
            RawKind::MouseDown { click_count, .. } => Some(click_count),
            _ => None,
        })
        .collect()
}

#[test]
fn click_count_carries_between_actions() {
    let mut carried = 0;
    for seed in 0..30 {
        let mut a = actor(seed, Device::Mouse);
        let first = a.click_at(400, 300, Button::Left, ClickKind::Single);
        assert_eq!(counts(&first), [1]);
        a.elapse(100.0);
        let second = a.click_at(401, 300, Button::Left, ClickKind::Single);
        // Продолжение зависит от фактической паузы в расписании, но оно же и проверяется.
        let gap = a_gap(&first, &second, 100.0);
        if gap <= 500.0 {
            assert_eq!(counts(&second), [2], "seed {seed}, gap {gap}");
            carried += 1;
        } else {
            assert_eq!(counts(&second), [1]);
        }
        // Другая кнопка, далёкая точка и долгая пауза счёт сбрасывают.
        let r = a.click_at(401, 300, Button::Right, ClickKind::Single);
        assert_eq!(counts(&r), [1]);
        let far = a.click_at(600, 300, Button::Right, ClickKind::Single);
        assert_eq!(counts(&far), [1]);
        a.elapse(2000.0);
        let late = a.click_at(600, 300, Button::Right, ClickKind::Single);
        assert_eq!(counts(&late), [1]);
        let up: Vec<u32> = late
            .events
            .iter()
            .filter_map(|e| match e.kind {
                RawKind::MouseUp { click_count, .. } => Some(click_count),
                _ => None,
            })
            .collect();
        assert_eq!(up, [1]);
    }
    assert!(carried > 0);
}

/// Пауза между первым и вторым нажатиями на часах сессии (`first` + `elapse` + начало `second`).
fn a_gap(first: &Schedule, second: &Schedule, elapsed: f64) -> f64 {
    let down = |s: &Schedule| {
        s.events
            .iter()
            .find(|e| matches!(e.kind, RawKind::MouseDown { .. }))
            .unwrap()
            .t_ms
    };
    first.duration_ms() - down(first) + elapsed + down(second)
}

#[test]
fn click_count_continues_double_after_single() {
    let mut a = actor(11, Device::Mouse);
    a.click_at(400, 300, Button::Left, ClickKind::Single);
    let s = a.click_at(400, 300, Button::Left, ClickKind::Double);
    // Либо 2,3 (в пределах интервала), либо 1,2; всегда на единицу растёт внутри действия.
    let c = counts(&s);
    assert_eq!(c[1], c[0] + 1);
}

#[test]
fn drag_down_continues_click_count() {
    let mut a = actor(12, Device::Mouse);
    a.click_at(300, 300, Button::Left, ClickKind::Single);
    let s = a.drag(
        Point::new(300.0, 300.0),
        Point::new(500.0, 350.0),
        Button::Left,
    );
    let c = counts(&s)[0];
    assert!(c == 1 || c == 2);
}

#[test]
fn idle_is_deterministic_bounded_and_device_dependent() {
    let run = |seed, dev| actor(seed, dev).idle(60_000.0);
    assert_eq!(run(1, Device::Trackpad), run(1, Device::Trackpad));
    let (mut tp, mut mouse) = (0, 0);
    for seed in 0..20 {
        let t = run(seed, Device::Trackpad);
        let m = run(seed, Device::Mouse);
        monotone(&t);
        monotone(&m);
        assert!(t.duration_ms() <= 60_000.0 && m.duration_ms() <= 60_000.0);
        tp += t.events.len();
        mouse += m.events.len();
        for (_, x, y) in moves(&t).into_iter().chain(moves(&m)) {
            assert!((0..1280).contains(&x) && (0..800).contains(&y));
        }
        // Дрейф малый: указатель остаётся рядом со стартом.
        let mut a = actor(seed, Device::Trackpad);
        a.idle(60_000.0);
        let p = a.pointer();
        assert!(p.dist(Point::new(100.0, 100.0)) < 60.0);
    }
    assert!(tp > mouse, "трекпад дрейфует чаще мыши");
    // Простой толкает часы: после долгой паузы счёт нажатий не продолжается.
    let mut a = actor(2, Device::Mouse);
    a.click_at(300, 300, Button::Left, ClickKind::Single);
    a.idle(5000.0);
    let s = a.click_at(
        a.pointer().x as i32,
        a.pointer().y as i32,
        Button::Left,
        ClickKind::Single,
    );
    assert_eq!(counts(&s), [1]);
    let mut f = actor(2, Device::Trackpad);
    f.mode = Mode::Fast;
    assert!(f.idle(10_000.0).events.is_empty());
}

fn chain_of(
    a: &mut Actor,
    keys: &[&str],
    platform: Platform,
) -> Vec<(&'static str, Option<&'static str>)> {
    let s = a.chord(keys).unwrap();
    let ctx = ChainContext {
        editable_focus: true,
        platform,
        ..ChainContext::default()
    };
    expected_chain(&s.events, ctx)
        .iter()
        .map(|e| (e.kind, e.input_type))
        .collect()
}

#[test]
fn ctrl_commands_have_no_keypress_but_word_delete_inputs() {
    let mut a = Actor::new(1, Environment::default(), Point::new(0.0, 0.0));
    let c = chain_of(&mut a, &["Control", "a"], Platform::Windows);
    assert!(!c.iter().any(|e| e.0 == "keypress" || e.0 == "beforeinput"));
    let c = chain_of(&mut a, &["Control", "Backspace"], Platform::Windows);
    assert!(c.contains(&("beforeinput", Some("deleteWordBackward"))));
    assert!(c.contains(&("input", Some("deleteWordBackward"))));
    let c = chain_of(&mut a, &["Control", "Delete"], Platform::Linux);
    assert!(c.contains(&("beforeinput", Some("deleteWordForward"))));
    let c = chain_of(&mut a, &["Meta", "c"], Platform::Windows);
    assert!(!c.iter().any(|e| e.0 == "keypress" || e.0 == "beforeinput"));
}

#[test]
fn alt_char_is_a_command_not_text() {
    let mut a = Actor::new(1, Environment::default(), Point::new(0.0, 0.0));
    for platform in [Platform::Windows, Platform::Linux] {
        let c = chain_of(&mut a, &["Alt", "å"], platform);
        assert!(!c.iter().any(|e| e.0 == "keypress" || e.0 == "beforeinput"));
        let s = a.chord(&["Alt", "å"]).unwrap();
        assert_eq!(typed_text_on(&s.events, platform), "");
    }
}

#[test]
fn ctrl_backspace_erases_word_in_typed_text() {
    let mut a = Actor::new(1, Environment::default(), Point::new(0.0, 0.0));
    let mut s = a.type_text("hello world", false);
    s.append(a.chord(&["Control", "Backspace"]).unwrap(), 10.0);
    assert_eq!(typed_text(&s.events), "hello ");
}

#[test]
fn meta_chord_has_main_keyup() {
    let mk = |p| {
        Actor::new(1, Environment::default(), Point::new(0.0, 0.0))
            .with_input_settings(InputSettings::for_platform(p))
    };
    let ups = |s: &Schedule| {
        s.events
            .iter()
            .filter(|e| matches!(&e.kind, RawKind::KeyUp { key, .. } if key == "c"))
            .count()
    };
    for platform in [Platform::Windows, Platform::Linux] {
        assert_eq!(ups(&mk(platform).chord(&["Meta", "c"]).unwrap()), 1);
        assert_eq!(ups(&mk(platform).chord(&["Control", "c"]).unwrap()), 1);
    }
}

#[test]
fn held_modifier_repeats() {
    let reps = |p| {
        let s = Actor::new(8, Environment::default(), Point::new(0.0, 0.0))
            .with_input_settings(InputSettings::for_platform(p))
            .key_hold("Shift", 1500.0)
            .unwrap();
        s.events
            .iter()
            .filter(|e| matches!(e.kind, RawKind::KeyDown { repeat: true, .. }))
            .count()
    };
    assert!(reps(Platform::Windows) > 20);
    assert!(reps(Platform::Linux) > 20);
}

#[test]
fn repeat_and_double_click_radius_come_from_settings() {
    let mut os = InputSettings::for_platform(Platform::Windows);
    os.repeat_delay_ms = 250.0;
    os.repeat_period_ms = 80.0;
    let s = Actor::new(8, Environment::default(), Point::new(0.0, 0.0))
        .with_input_settings(os)
        .key_hold("ArrowRight", 1500.0)
        .unwrap();
    let r: Vec<f64> = s
        .events
        .iter()
        .filter(|e| matches!(e.kind, RawKind::KeyDown { repeat: true, .. }))
        .map(|e| e.t_ms)
        .collect();
    assert!(r[0] < 350.0 && r.windows(2).all(|w| w[1] - w[0] > 55.0));
    let clicks = |radius: i32, dx: i32| {
        let os = InputSettings {
            double_click_radius_px: radius,
            ..InputSettings::default()
        };
        let mut a =
            Actor::new(3, Environment::default(), Point::new(100.0, 100.0)).with_input_settings(os);
        a.mode = Mode::Fast;
        let mut s = a.click_at(100, 100, Button::Left, ClickKind::Single);
        s.append(
            a.click_at(100 + dx, 100, Button::Left, ClickKind::Single),
            0.0,
        );
        s.events
            .iter()
            .filter_map(|e| match e.kind {
                RawKind::MouseDown { click_count, .. } => Some(click_count),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(clicks(2, 3)[1], 1);
    assert_eq!(clicks(5, 3)[1], 2);
}

#[test]
fn altgr_types_on_windows_only() {
    let mut a = Actor::new(1, Environment::default(), Point::new(0.0, 0.0));
    let c = chain_of(&mut a, &["Control", "Alt", "@"], Platform::Windows);
    assert!(c.contains(&("keypress", None)));
    assert!(c.contains(&("beforeinput", Some("insertText"))));
    let s = a.chord(&["Control", "Alt", "@"]).unwrap();
    assert_eq!(typed_text_on(&s.events, Platform::Windows), "@");
    let c = chain_of(&mut a, &["Control", "Alt", "@"], Platform::Linux);
    assert!(!c.iter().any(|e| e.0 == "keypress"));
}

#[test]
fn huge_coordinates_give_bounded_schedule() {
    let mut a = Actor::new(5, Environment::default(), Point::new(0.0, 0.0));
    let s = a.click_at(i32::MAX, 0, Button::Left, ClickKind::Single);
    assert!(s.events.len() < 20_000);
    assert!(s.duration_ms() < 120_000.0);
    let down = s
        .events
        .iter()
        .find_map(|e| match e.kind {
            RawKind::MouseDown { x, y, .. } => Some((x, y)),
            _ => None,
        })
        .unwrap();
    assert_eq!(s.last_pointer_before_down(), Some(down));
    assert_eq!(down.0, 16384);
}

#[test]
fn huge_drag_has_no_jump_before_down() {
    let mut a = Actor::new(6, Environment::default(), Point::new(0.0, 0.0));
    let s = a.drag(
        Point::new(f64::from(i32::MAX), 5.0),
        Point::new(0.0, 5.0),
        Button::Left,
    );
    assert!(s.events.len() < 40_000);
    assert_eq!(s.last_pointer_before_down(), s.first_down());
}

trait DownProbe {
    fn first_down(&self) -> Option<(i32, i32)>;
    fn last_pointer_before_down(&self) -> Option<(i32, i32)>;
}

impl DownProbe for Schedule {
    fn first_down(&self) -> Option<(i32, i32)> {
        self.events.iter().find_map(|e| match e.kind {
            RawKind::MouseDown { x, y, .. } => Some((x, y)),
            _ => None,
        })
    }
    fn last_pointer_before_down(&self) -> Option<(i32, i32)> {
        let mut last = None;
        for e in &self.events {
            match e.kind {
                RawKind::MouseMove { x, y, .. } => last = Some((x, y)),
                RawKind::MouseDown { .. } => break,
                _ => {}
            }
        }
        last
    }
}

#[test]
fn key_uppercase_wraps_in_shift_and_foreign_char_is_rejected() {
    let mut a = actor(21, Device::Mouse);
    let k = key_events(&a.key("A").unwrap());
    let names: Vec<(bool, &str)> = k.iter().map(|e| (e.0, e.1.as_str())).collect();
    assert_eq!(
        names,
        [(true, "Shift"), (true, "A"), (false, "A"), (false, "Shift")]
    );
    assert!(matches!(a.key("ж"), Err(ActionError::UnknownKey(_))));
}

#[test]
fn wheel_moves_pointer_to_target_first() {
    let mut a = actor(22, Device::Mouse);
    let at = Point::new(600.0, 400.0);
    let s = a.wheel(at, 300.0);
    let first_wheel = s
        .events
        .iter()
        .position(|e| matches!(e.kind, RawKind::Wheel { .. }))
        .unwrap();
    assert!(first_wheel > 0, "перед колесом нет подвода");
    assert!(matches!(s.events[0].kind, RawKind::MouseMove { .. }));
    assert_eq!(s.last_pointer(), Some((600, 400)));
    // Указатель уже там: подвода нет.
    let s2 = a.wheel(at, 300.0);
    assert!(matches!(s2.events[0].kind, RawKind::Wheel { .. }));
}

fn sample_profile() -> untra_profile::Profile {
    let text = include_str!("../../profile/examples/linux-chrome157-draft.json");
    untra_profile::load(text).expect("профиль")
}

#[test]
fn settings_come_from_profile() {
    let mut p = sample_profile();
    p.input.wheel_delta_px = 120;
    p.input.key_repeat_delay_ms = 400;
    p.input.key_repeat_interval_ms = 25;
    p.input.poll_hz = 240;
    p.input.pointer_device = untra_profile::types::PointerDevice::Trackpad;
    p.input.double_click_interval_ms = 350;
    p.input.double_click_radius_px = 6;
    let env = Environment::from_profile(&p);
    assert_eq!(env.device, Device::Trackpad);
    assert_eq!(env.poll_hz, 240.0);
    assert_eq!(env.wheel_step_px, 120.0);
    let os = InputSettings::from_profile(&p);
    assert_eq!(os.platform, Platform::Linux);
    assert_eq!((os.repeat_delay_ms, os.repeat_period_ms), (400.0, 25.0));
    assert_eq!(env.double_click_interval_ms, 350.0);
    assert_eq!(os.double_click_radius_px, 3);
    // Устройство и частота — только из профиля, без умолчаний по устройству.
    p.input.poll_hz = 1;
    p.input.pointer_device = untra_profile::types::PointerDevice::Mouse;
    let env = Environment::from_profile(&p);
    assert_eq!((env.device, env.poll_hz), (Device::Mouse, 60.0));
}

#[test]
fn trackpad_rate_follows_profile() {
    let mk = |hz: f64| {
        let e = Environment {
            device: Device::Trackpad,
            poll_hz: hz,
            ..Environment::default()
        };
        let mut a = Actor::new(5, e, Point::new(10.0, 10.0));
        a.set_window(1280, 800);
        let s = a.wheel(Point::new(10.0, 10.0), 900.0);
        s.events.len()
    };
    // Чем выше частота из профиля, тем больше отсчётов у той же прокрутки.
    assert!(mk(250.0) > mk(60.0));
}

/// Прерванные до нажатия расписания не оставляют ни нажатий, ни своей длины: счёт идёт от состоявшегося нажатия.
#[test]
fn interrupted_schedule_leaves_no_press() {
    let count = |s: &Schedule| {
        s.events.iter().find_map(|e| match e.kind {
            RawKind::MouseDown { click_count, .. } => Some(click_count),
            _ => None,
        })
    };
    let mut a = Actor::new(11, Environment::default(), Point::new(50.0, 50.0));
    a.mode = Mode::Fast;
    let broken = |a: &mut Actor, ms: f64| {
        a.click_at(50, 50, Button::Left, ClickKind::Single);
        a.interrupted(ms, &[]);
    };
    broken(&mut a, 1.0);
    assert_eq!(count(&a.click_at(50, 50, Button::Left, ClickKind::Single)), Some(1));
    // Длины ста расписаний вместе больше предела двойного щелчка, прошло же 100 мс.
    (0..100).for_each(|_| broken(&mut a, 1.0));
    assert_eq!(count(&a.click_at(50, 50, Button::Left, ClickKind::Single)), Some(2));
    broken(&mut a, 2000.0);
    assert_eq!(count(&a.click_at(50, 50, Button::Left, ClickKind::Single)), Some(1));
}

/// Кратный щелчок прерван после доставленных нажатий: счёт идёт от последнего из них, а предел
/// двойного щелчка — от его времени.
#[test]
fn interrupted_schedule_keeps_delivered_presses() {
    let downs = |s: &Schedule| -> Vec<(usize, u32)> {
        let down = |(i, e): (usize, &RawEvent)| match e.kind {
            RawKind::MouseDown { click_count, .. } => Some((i, click_count)),
            _ => None,
        };
        s.events.iter().enumerate().filter_map(down).collect()
    };
    for delivered in [1, 2] {
        for (late, want) in [(1.0, delivered as u32 + 1), (2000.0, 1)] {
            let mut a = Actor::new(11, Environment::default(), Point::new(50.0, 50.0));
            a.mode = Mode::Fast;
            let s = a.click_at(50, 50, Button::Left, ClickKind::Triple);
            let stop = downs(&s)[delivered].0;
            a.interrupted(s.events[stop].t_ms + late, &s.events[..stop]);
            let next = a.click_at(50, 50, Button::Left, ClickKind::Single);
            assert_eq!(downs(&next)[0].1, want, "доставлено {delivered}, пауза {late}");
        }
    }
}
