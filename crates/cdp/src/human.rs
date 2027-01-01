//! «Очеловечивание» сырого `Input.dispatchMouseEvent` (ADR 016 п. 7): по флагу сервера прыжок указателя
//! разворачивается в траекторию `input::plan_move`, нажатие получает паузу подвода и удержание из модели.
//! Без флага крейт этим не пользуется: ввод исполняется как у Chrome. Шум — только из зерна сессии.

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use untra_input::{Actor, Button, ClickKind, Point, RawKind, Rect, Schedule, button_mask};

/// Размер цели для закона Фиттса: CDP не знает цели под указателем.
const TARGET_SIZE_PX: f64 = 32.0;
/// Предел одной паузы, мс: страховка от зависшего расписания.
const MAX_DELAY_MS: f64 = 3000.0;
/// Наименьший путь перетаскивания, на котором сдвиг сходит на нет, px.
const DRAG_CONVERGE_PX: f64 = 100.0;

/// Сессия человекоподобного ввода: одна персона и один поток шума на сервер, позиция указателя — на цель.
pub struct HumanInput {
    actor: Mutex<Actor>,
    targets: Mutex<BTreeMap<String, TargetState>>,
    area: Option<PressAreaFn>,
}

/// `(цель, x, y, at) -> [x, y, ширина, высота]`: часть элемента под `(x, y)`, внутри которой нажатие
/// значит то же самое; `None` — сдвигать нельзя или (с `at`) в точке `at` другая цель — элемент управления
/// или узел вне такого (`Page::press_area`).
pub type PressAreaFn = Box<dyn Fn(&str, f64, f64, Option<(f64, f64)>) -> Option<[f64; 4]> + Send + Sync>;

/// Выбор точки: `from` — присланная клиентом, `to` — исполняемая (равна `from` — без сдвига).
#[derive(Clone, Copy)]
pub(crate) struct Choice {
    from: (f64, f64),
    to: (f64, f64),
}

impl Choice {
    fn shifted(self) -> bool {
        self.from != self.to
    }

    /// Точка движения при нажатой кнопке: сдвиг нажатия, плавно (smoothstep по удалению от точки
    /// нажатия) сходящийся к координатам клиента.
    fn drag(self, q: (f64, f64)) -> (f64, f64) {
        if !self.shifted() {
            return q;
        }
        let off = (self.to.0 - self.from.0, self.to.1 - self.from.1);
        let span = (4.0 * off.0.hypot(off.1)).max(DRAG_CONVERGE_PX);
        let t = ((q.0 - self.from.0).hypot(q.1 - self.from.1) / span).min(1.0);
        let k = 1.0 - t * t * (3.0 - 2.0 * t);
        if k <= 0.0 {
            return q;
        }
        ((q.0 + off.0 * k).round(), (q.1 + off.1 * k).round())
    }
}

#[derive(Default)]
struct TargetState {
    /// Выбор на подводе (или первом нажатии): держится, пока клиент присылает те же координаты.
    choice: Option<Choice>,
    /// Нажатие, пока кнопка не отпущена.
    held: Option<Choice>,
    pointer: Option<(i32, i32)>,
    buttons: u8,
    /// Удержание из модели; отсчёт — с момента, когда `mousePressed` ушёл в страницу (`done`).
    hold_ms: Option<f64>,
    /// Момент нажатия в странице: `mouseReleased` ждёт остаток удержания.
    pressed_at: Option<Instant>,
}

/// Что выполнить вокруг исходной команды: пары (пауза до, команда), затем паузу и сама команда.
#[derive(Default)]
pub(crate) struct Plan {
    pub pre: Vec<(f64, Value)>,
    pub delay_before_ms: f64,
    /// Параметры исходной команды вместо присланных (точка сдвинута внутри элемента).
    pub params: Option<Value>,
    /// Сдвиг, который перед исходной командой надо проверить ещё раз ([`HumanInput::recheck`]).
    pub check: Option<Choice>,
}

impl HumanInput {
    /// Персона и зерно шума — из зерна сессии и профиля (устройство, частота опроса, настройки ОС).
    pub fn from_profile(seed: u64, profile: &untra_profile::Profile) -> HumanInput {
        HumanInput::new(Actor::from_profile(seed, profile, Point::new(0.0, 0.0)))
    }

    pub fn new(actor: Actor) -> HumanInput {
        HumanInput { actor: Mutex::new(actor), targets: Mutex::new(BTreeMap::new()), area: None }
    }

    /// Геометрия цели: без неё точка нажатия — та, что прислал клиент. С ней точка сдвигается внутри
    /// элемента под ней (ADR 016 п. 7): выбор — из модели `input` (персона и зерно сессии).
    pub fn with_press_area(
        mut self,
        f: impl Fn(&str, f64, f64, Option<(f64, f64)>) -> Option<[f64; 4]> + Send + Sync + 'static,
    ) -> HumanInput {
        self.area = Some(Box::new(f));
        self
    }

    /// Точка клиента → точка той же цели. Без сдвига: нет геометрии, элемент не годится или меньше
    /// пикселя, клиент выбрал не центр, ни одна выборка не попала в ту же цель.
    fn choose(&self, target: &str, from: (f64, f64)) -> Choice {
        let to = self.shifted_point(target, from).unwrap_or(from);
        Choice { from, to }
    }

    fn shifted_point(&self, target: &str, (x, y): (f64, f64)) -> Option<(f64, f64)> {
        let area = self.area.as_ref()?;
        let [l, t, w, h] = area(target, x, y, None)?;
        if !(w >= 1.0 && h >= 1.0) {
            return None;
        }
        let r = Rect::new(l, t, w, h);
        let c = r.center();
        // Центр — выбор автоматизации (Playwright кликает в центр видимой части): точку, выбранную клиентом
        // осмысленно (не центр), не переносим.
        if (x - c.x).abs() > 1.5 || (y - c.y).abs() > 1.5 {
            return None;
        }
        for _ in 0..8 {
            let p = self.actor.lock().unwrap_or_else(|e| e.into_inner()).pick_point(r);
            // Не центр (кроме элемента в пару пикселей) и та же цель под точкой.
            let central = w >= 3.0 && h >= 3.0 && (p.x - c.x).abs() <= 0.5 && (p.y - c.y).abs() <= 0.5;
            if !central && same_target(area(target, x, y, Some((p.x, p.y))), true) {
                return Some((p.x, p.y));
            }
        }
        None
    }

    pub(crate) fn plan(&self, target: &str, p: &Value) -> Plan {
        let ty = p.get("type").and_then(Value::as_str).unwrap_or("");
        // input_handler.cc GetPointerType: мышью считается всё, кроме "pen".
        if p.get("pointerType").and_then(Value::as_str) == Some("pen") {
            return Plan::default();
        }
        let Some(from) = point_of(p) else { return Plan::default() };
        match ty {
            "mouseMoved" | "mousePressed" | "mouseReleased" => {}
            "mouseWheel" => return self.wheel(target, p, from),
            _ => return Plan::default(),
        }
        let (held, known) = {
            let targets = self.targets.lock().unwrap_or_else(|e| e.into_inner());
            let st = targets.get(target);
            // Нажатие держится до отпускания; новое нажатие без зажатых кнопок (отпускание потеряно) — заново.
            let held = st.filter(|st| ty != "mousePressed" || st.buttons != 0).and_then(|st| st.held);
            (held, st.and_then(|st| st.choice).filter(|c| c.from == from))
        };
        // Кнопка нажата без нашего `mousePressed`: точка клиента.
        let foreign = held.is_none() && ty != "mousePressed" && p.get("buttons").and_then(Value::as_u64).is_some_and(|b| b != 0);
        // Выбор (вопросы странице) — до замков состояния.
        let choice = match (held, ty) {
            (None, "mouseMoved" | "mousePressed") if !foreign => Some(known.unwrap_or_else(|| self.choose(target, from))),
            _ => None,
        };
        let mut targets = self.targets.lock().unwrap_or_else(|e| e.into_inner());
        let st = targets.entry(target.to_string()).or_default();
        let (to, check) = match (held, choice) {
            // Отпускание в точке нажатия — туда же, куда нажатие; иначе — точно в точку клиента.
            (Some(h), _) if ty == "mouseReleased" => {
                let back = h.from == from;
                (if back { h.to } else { from }, (back && h.shifted()).then_some(h))
            }
            (Some(h), _) => (h.drag(from), None),
            (None, Some(c)) => {
                st.choice = Some(c);
                (c.to, c.shifted().then_some(c))
            }
            (None, None) => (from, None),
        };
        if ty == "mousePressed" && held.is_none() {
            st.held = choice;
        }
        let mut eff = p.clone();
        if to != from {
            eff["x"] = json!(to.0);
            eff["y"] = json!(to.1);
        }
        let mut plan = self.plan_at(st, ty, &eff, to);
        // Отпускание не в точке нажатия после сдвинутого перетаскивания: сначала движение туда.
        if ty == "mouseReleased" && held.is_some_and(|h| h.shifted() && h.from != from) {
            plan.pre = self.travel(st, &eff, to);
        }
        // Нажатие без подвода при неизвестной позиции указателя: движение к новой точке.
        if ty == "mousePressed" && st.pointer.is_none() && to != from {
            plan.pre = vec![(0.0, move_params(&eff, round(to), st.buttons))];
        }
        if to != from {
            plan.params = Some(eff);
        }
        plan.check = check;
        plan
    }

    /// Колесо в точку, где клиент в последний раз был указателем, — туда, где указатель стоит
    /// (действующий выбор); в другую — как прислано.
    fn wheel(&self, target: &str, p: &Value, from: (f64, f64)) -> Plan {
        let targets = self.targets.lock().unwrap_or_else(|e| e.into_inner());
        let Some(st) = targets.get(target) else { return Plan::default() };
        let (to, check) = match st.held {
            Some(h) => (h.drag(from), None),
            None => match st.choice.filter(|c| c.from == from && c.shifted()) {
                Some(c) => (c.to, Some(c)),
                None => return Plan::default(),
            },
        };
        if to == from || st.pointer != Some(round(to)) {
            return Plan::default();
        }
        let mut eff = p.clone();
        eff["x"] = json!(to.0);
        eff["y"] = json!(to.1);
        Plan { params: Some(eff), check, ..Plan::default() }
    }

    /// Перед сдвинутой командой, после пути: в точке `to` всё ещё та же цель, что в `from`? Нет —
    /// выбор отменяется: движение назад и команда клиента без изменений. Перед нажатием и движением
    /// цель ещё и должна допускать сдвиг; отпусканию и колесу нужна только та же цель: указатель уже
    /// стоит в `to`.
    pub(crate) fn recheck(&self, target: &str, p: &Value, c: Choice) -> Option<Plan> {
        let area = self.area.as_ref()?;
        let strict = !matches!(p.get("type").and_then(Value::as_str), Some("mouseReleased" | "mouseWheel"));
        if same_target(area(target, c.from.0, c.from.1, Some(c.to)), strict) {
            return None;
        }
        let kept = Choice { from: c.from, to: c.from };
        let mut targets = self.targets.lock().unwrap_or_else(|e| e.into_inner());
        let st = targets.entry(target.to_string()).or_default();
        st.choice = Some(kept);
        if st.held.is_some() {
            st.held = Some(kept);
        }
        st.pointer = Some(round(c.to));
        let pre = self.travel(st, p, c.from);
        // Колесо позицию не двигает (`done`): запоминаем здесь.
        st.pointer = Some(round(c.from));
        Some(Plan { pre, ..Plan::default() })
    }

    /// Движения от позиции указателя до `to` включительно.
    fn travel(&self, st: &TargetState, p: &Value, to: (f64, f64)) -> Vec<(f64, Value)> {
        let Some(from) = st.pointer else { return vec![(0.0, move_params(p, round(to), st.buttons))] };
        let mut actor = self.actor.lock().unwrap_or_else(|e| e.into_inner());
        actor.set_pointer(Point::new(f64::from(from.0), f64::from(from.1)));
        let s = actor.move_to(Point::new(to.0, to.1), TARGET_SIZE_PX);
        moves(&s, st.buttons, p, None).pre
    }

    fn plan_at(&self, st: &mut TargetState, ty: &str, p: &Value, point: (f64, f64)) -> Plan {
        let to = round(point);
        let mut actor = self.actor.lock().unwrap_or_else(|e| e.into_inner());
        match ty {
            "mouseMoved" => {
                let Some(from) = st.pointer else { return Plan::default() };
                actor.set_pointer(Point::new(f64::from(from.0), f64::from(from.1)));
                let s = actor.move_to(Point::new(point.0, point.1), TARGET_SIZE_PX);
                moves(&s, st.buttons, p, Some(to))
            }
            "mousePressed" => {
                let Some(from) = st.pointer else { return Plan::default() };
                actor.set_pointer(Point::new(f64::from(from.0), f64::from(from.1)));
                let button = button_of(p);
                let s = actor.click_at(to.0, to.1, button, ClickKind::Single);
                let down = s.events.iter().find(|e| matches!(e.kind, RawKind::MouseDown { .. })).map(|e| e.t_ms);
                let up = s.events.iter().find(|e| matches!(e.kind, RawKind::MouseUp { .. })).map(|e| e.t_ms);
                let (Some(down), Some(up)) = (down, up) else { return Plan::default() };
                let mut pre = s.clone();
                pre.events.retain(|e| matches!(e.kind, RawKind::MouseMove { .. }));
                let mut plan = moves(&pre, st.buttons, p, None);
                let last = pre.events.last().map_or(0.0, |e| e.t_ms);
                plan.delay_before_ms = (down - last).max(0.0);
                st.hold_ms = Some((up - down).max(0.0));
                plan
            }
            "mouseReleased" => {
                let wait = match (st.hold_ms.take(), st.pressed_at.take()) {
                    (Some(hold), Some(at)) => (hold - at.elapsed().as_secs_f64() * 1000.0).max(0.0),
                    _ => 0.0,
                };
                Plan { delay_before_ms: wait, ..Plan::default() }
            }
            _ => Plan::default(),
        }
    }

    /// Исходная команда выполнена: позиция и кнопки цели.
    pub(crate) fn done(&self, target: &str, p: &Value) {
        let ty = p.get("type").and_then(Value::as_str).unwrap_or("");
        let Some(at) = point_of(p) else { return };
        let mut targets = self.targets.lock().unwrap_or_else(|e| e.into_inner());
        let st = targets.entry(target.to_string()).or_default();
        if matches!(ty, "mouseMoved" | "mousePressed" | "mouseReleased") {
            st.pointer = Some(round(at));
        }
        let mask = button_mask(button_of(p));
        match ty {
            "mousePressed" => {
                st.buttons |= mask;
                st.pressed_at = Some(Instant::now());
            }
            "mouseReleased" => st.buttons &= !mask,
            _ => {}
        }
        if let Some(b) = p.get("buttons").and_then(Value::as_u64) {
            st.buttons = b as u8;
        }
        if ty == "mouseReleased" && st.buttons == 0 {
            st.held = None;
        }
    }
}

/// Ответ геометрии на вопрос с `at`: тот же узел (`strict` — и внутри него есть куда сдвигать).
fn same_target(area: Option<[f64; 4]>, strict: bool) -> bool {
    area.is_some_and(|[_, _, w, h]| !strict || (w > 0.0 && h > 0.0))
}

fn point_of(p: &Value) -> Option<(f64, f64)> {
    Some((p.get("x").and_then(Value::as_f64)?, p.get("y").and_then(Value::as_f64)?))
}

fn round((x, y): (f64, f64)) -> (i32, i32) {
    (x.round() as i32, y.round() as i32)
}

/// Промежуточный `mouseMoved` по образцу исходной команды.
fn move_params(orig: &Value, (x, y): (i32, i32), buttons: u8) -> Value {
    let mut params = orig.clone();
    params["type"] = json!("mouseMoved");
    params["x"] = json!(x);
    params["y"] = json!(y);
    params["button"] = json!("none");
    params["buttons"] = json!(buttons);
    if let Some(o) = params.as_object_mut() {
        for k in ["clickCount", "deltaX", "deltaY"] {
            o.remove(k);
        }
    }
    params
}

fn button_of(p: &Value) -> Button {
    match p.get("button").and_then(Value::as_str) {
        Some("right") => Button::Right,
        Some("middle") => Button::Middle,
        _ => Button::Left,
    }
}

/// Промежуточные `mouseMoved` расписания. `stop_at` — точка исходной команды: её дубль в конце опускается,
/// а пауза до исходной команды — остаток расписания.
fn moves(s: &Schedule, buttons: u8, orig: &Value, stop_at: Option<(i32, i32)>) -> Plan {
    let mut evs: Vec<(f64, i32, i32)> = s
        .events
        .iter()
        .filter_map(|e| match e.kind {
            RawKind::MouseMove { x, y, .. } => Some((e.t_ms, x, y)),
            _ => None,
        })
        .collect();
    let end = evs.last().map_or(0.0, |e| e.0);
    if let Some(to) = stop_at
        && evs.last().is_some_and(|e| (e.1, e.2) == to)
    {
        evs.pop();
    }
    let mut plan = Plan::default();
    let mut prev = 0.0;
    for (t, x, y) in evs {
        let params = move_params(orig, (x, y), buttons);
        plan.pre.push((t - prev, params));
        prev = t;
    }
    plan.delay_before_ms = if stop_at.is_some() { (end - prev).max(0.0) } else { 0.0 };
    plan
}

pub(crate) fn pause(ms: f64) {
    if ms.is_finite() && ms > 0.0 {
        std::thread::sleep(Duration::from_secs_f64(ms.min(MAX_DELAY_MS) / 1000.0));
    }
}
