// Copyright 2016 The Chromium Authors
//
// Use of this source code is governed by a BSD-style license that can be
// found in the Chromium LICENSE file (third_party/chromium-data/LICENSE).
//
// Перенесено из Chromium 157.0.8103.78, content/browser/devtools/protocol/input_handler.cc
// (CreateWebTouchEvents, GenerateTouchPoints, ValidatePointerEventProperties).

//! CDP `Input.dispatchTouchEvent`: разбор точек команды в сырые события касания. Нажатые точки
//! помнит сессия ([`Touched`]).

use std::collections::BTreeMap;

use serde_json::Value;
use untra_cdp::CdpError;
use untra_page::{MouseAction, Page};

/// Blink `WebTouchEvent::kTouchesLengthCap`.
const TOUCHES_CAP: usize = 16;

/// Вид сырого события касания (`WebInputEvent::Type::kTouch*`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TouchAction {
    Start,
    Move,
    End,
    Cancel,
}

/// Точка касания (`blink::WebTouchPoint`), CSS px окна.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TouchPoint {
    pub id: i32,
    pub x: f32,
    pub y: f32,
    pub radius_x: f32,
    pub radius_y: f32,
    pub rotation_angle: f32,
    pub force: f32,
    pub tangential_pressure: f32,
    pub tilt_x: i32,
    pub tilt_y: i32,
    pub twist: i32,
}

/// Сырое событие касания: `points` — только изменённые точки, `modifiers` — биты `MOD_*`.
#[derive(Clone, Debug, PartialEq)]
pub struct TouchInput {
    pub action: TouchAction,
    pub points: Vec<TouchPoint>,
    pub modifiers: u16,
}

impl TouchInput {
    /// Доставляет событие странице (`Page::dispatch_touch`).
    pub fn deliver(&self, page: &mut Page) {
        let action = match self.action {
            TouchAction::Start => Some(MouseAction::Down),
            TouchAction::Move => Some(MouseAction::Move),
            TouchAction::End => Some(MouseAction::Up),
            TouchAction::Cancel => None,
        };
        let points: Vec<_> = self
            .points
            .iter()
            .map(|p| {
                let floats = [p.x, p.y, p.radius_x, p.radius_y, p.rotation_angle, p.force, p.tangential_pressure];
                (p.id, floats, [p.tilt_x, p.tilt_y, p.twist])
            })
            .collect();
        page.dispatch_touch(action, &points, self.modifiers);
    }
}

/// Нажатые точки сессии по номеру (`InputHandler::touch_points_`).
pub type Touched = BTreeMap<i32, TouchPoint>;

fn de_error(k: &str, what: &str) -> CdpError {
    CdpError::invalid_params(format!("Failed to deserialize params.{k} - BINDINGS: {what}"))
}

fn invalid(message: &str) -> CdpError {
    CdpError::new(-32602, message)
}

/// Необязательное число точки.
fn number(p: &Value, k: &str) -> Result<Option<f64>, CdpError> {
    match p.get(k) {
        None => Ok(None),
        Some(v) => v.as_f64().map(Some).ok_or_else(|| de_error(&format!("touchPoints.{k}"), "double value expected")),
    }
}

/// Необязательное целое точки.
fn integer(p: &Value, k: &str) -> Result<Option<i32>, CdpError> {
    match p.get(k) {
        None => Ok(None),
        Some(v) => v
            .as_i64()
            .and_then(|n| i32::try_from(n).ok())
            .map(Some)
            .ok_or_else(|| de_error(&format!("touchPoints.{k}"), "int32 value expected")),
    }
}

/// Точка `i` команды, есть ли у неё `id`, и её числа для проверки диапазонов.
struct Given {
    point: TouchPoint,
    with_id: bool,
    tilt: (f64, f64),
}

fn parse(p: &Value, i: usize) -> Result<Given, CdpError> {
    let required = |k: &str| number(p, k)?.ok_or_else(|| de_error(&format!("touchPoints.{k}"), "mandatory field missing"));
    let (x, y) = (required("x")?, required("y")?);
    let float = |k: &str, default: f64| Ok::<f32, CdpError>(number(p, k)?.unwrap_or(default) as f32);
    let id = number(p, "id")?;
    let tilt = (number(p, "tiltX")?.unwrap_or(0.0), number(p, "tiltY")?.unwrap_or(0.0));
    Ok(Given {
        point: TouchPoint {
            // Без `id` — номер в команде.
            id: id.map_or(i32::try_from(i).unwrap_or(i32::MAX), |v| v as i32),
            x: x as f32,
            y: y as f32,
            radius_x: float("radiusX", 1.0)?,
            radius_y: float("radiusY", 1.0)?,
            rotation_angle: float("rotationAngle", 0.0)?,
            force: float("force", 1.0)?,
            tangential_pressure: float("tangentialPressure", 0.0)?,
            tilt_x: tilt.0 as i32,
            tilt_y: tilt.1 as i32,
            twist: integer(p, "twist")?.unwrap_or(0),
        },
        with_id: id.is_some(),
        tilt,
    })
}

/// `ValidatePointerEventProperties`.
fn check(g: &Given) -> Result<(), CdpError> {
    let p = &g.point;
    let message = if !(0.0..=1.0).contains(&p.force) {
        "'force' should be in the range of [0,1]"
    } else if !(-1.0..=1.0).contains(&p.tangential_pressure) {
        "'tangential_pressure' should be in the range of [-1,1]"
    } else if !(-90.0..=90.0).contains(&g.tilt.0) {
        "'tilt_x' should be in the range of [-90,90]"
    } else if !(-90.0..=90.0).contains(&g.tilt.1) {
        "'tilt_y' should be in the range of [-90,90]"
    } else if !(0..=359).contains(&p.twist) {
        "'twist' should be in the range of [0,359]"
    } else {
        return Ok(());
    };
    Err(invalid(message))
}

/// `CreateWebTouchEvents`: события команды с параметрами `p`; `modifiers` — биты `MOD_*`.
pub fn events(p: &Value, modifiers: u16, touched: &mut Touched) -> Result<Vec<TouchInput>, CdpError> {
    let ty = p.get("type").and_then(Value::as_str).ok_or_else(|| de_error("type", "string value expected"))?;
    let list = match p.get("touchPoints") {
        None => return Err(de_error("touchPoints", "mandatory field missing")),
        Some(v) => v.as_array().ok_or_else(|| de_error("touchPoints", "array expected"))?,
    };
    let given = list.iter().enumerate().map(|(i, p)| parse(p, i)).collect::<Result<Vec<_>, _>>()?;
    let action = match ty {
        "touchStart" => TouchAction::Start,
        "touchMove" => TouchAction::Move,
        "touchEnd" => TouchAction::End,
        "touchCancel" => TouchAction::Cancel,
        _ => return Err(invalid(&format!("Unexpected event type '{ty}'"))),
    };
    let pressing = matches!(action, TouchAction::Start | TouchAction::Move);
    if pressing && given.is_empty() {
        return Err(invalid("TouchStart and TouchMove must have at least one touch point."));
    }
    if action == TouchAction::Cancel && !given.is_empty() {
        return Err(invalid("TouchCancel must not have any touch points."));
    }
    if action != TouchAction::Start && touched.is_empty() {
        return Err(invalid("Must send a TouchStart first to start a new touch."));
    }
    let mut points = Touched::new();
    for g in &given {
        check(g)?;
        points.insert(g.point.id, g.point);
    }
    let with_id = given.iter().filter(|g| g.with_id).count();
    if with_id > 0 && with_id < given.len() {
        return Err(invalid("All or none of the provided TouchPoints must supply ids."));
    }

    let mut out = Vec::new();
    let mut fits = true;
    // `GenerateTouchPoints`: в событии — изменённая точка и остальные нажатые.
    let room = |touched: &Touched, id: i32| touched.keys().filter(|&&k| k != id).count() < TOUCHES_CAP;
    for (id, point) in points {
        let known = touched.get(&id).copied();
        if action == TouchAction::Move && known.is_some_and(|k| (k.x, k.y) == (point.x, point.y)) {
            continue;
        }
        fits &= room(touched, id);
        // Нажатие это или движение, решает не команда, а то, нажата ли точка.
        let action = match (pressing, known) {
            (false, _) => action,
            (true, None) => TouchAction::Start,
            (true, Some(_)) => TouchAction::Move,
        };
        // Движения подряд очередь событий страницы склеивает в одно (`WebTouchEvent::Coalesce`):
        // первая — точка последнего, за ней остальные по номерам.
        match out.last_mut() {
            Some(TouchInput { action: TouchAction::Move, points, .. }) if action == TouchAction::Move => {
                points.insert(0, point);
                points[1..].sort_by_key(|p| p.id);
            }
            _ => out.push(TouchInput { action, points: vec![point], modifiers }),
        }
        if pressing {
            touched.insert(id, point);
        } else {
            touched.remove(&id);
        }
    }
    if given.is_empty() {
        fits &= touched.len() <= TOUCHES_CAP;
        let rest = std::mem::take(touched).into_values();
        if action == TouchAction::Cancel {
            out.push(TouchInput { action, points: rest.collect(), modifiers });
        } else {
            out.extend(rest.map(|p| TouchInput { action, points: vec![p], modifiers }));
        }
    }
    if !fits {
        return Err(CdpError::server(format!("Exceeded maximum touch points limit of {TOUCHES_CAP}")));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn run(touched: &mut Touched, ty: &str, points: Value) -> Result<Vec<(TouchAction, Vec<i32>)>, String> {
        events(&json!({"type": ty, "touchPoints": points}), 0, touched)
            .map(|v| v.into_iter().map(|e| (e.action, e.points.iter().map(|p| p.id).collect())).collect())
            .map_err(|e| e.message)
    }

    #[test]
    fn errors_in_chrome_order() {
        let t = &mut Touched::new();
        let one = json!([{"x": 1, "y": 1}]);
        let err = |r: Result<Vec<(TouchAction, Vec<i32>)>, String>| r.expect_err("ошибка");
        assert_eq!(err(run(t, "tap", json!([]))), "Unexpected event type 'tap'");
        assert_eq!(err(run(t, "touchMove", json!([]))), "TouchStart and TouchMove must have at least one touch point.");
        assert_eq!(err(run(t, "touchCancel", one.clone())), "TouchCancel must not have any touch points.");
        assert_eq!(err(run(t, "touchEnd", json!([]))), "Must send a TouchStart first to start a new touch.");
        assert_eq!(err(run(t, "touchMove", one)), "Must send a TouchStart first to start a new touch.");
        let bad = json!([{"x": 1, "y": 1, "id": 1, "force": 2}, {"x": 1, "y": 1}]);
        assert_eq!(err(run(t, "touchStart", bad)), "'force' should be in the range of [0,1]");
        let mixed = json!([{"x": 1, "y": 1, "id": 1}, {"x": 1, "y": 1}]);
        assert_eq!(err(run(t, "touchStart", mixed)), "All or none of the provided TouchPoints must supply ids.");
        assert!(t.is_empty());
    }

    #[test]
    fn points_become_events_one_by_one() {
        use TouchAction::{Cancel, End, Move, Start};
        let t = &mut Touched::new();
        let two = json!([{"x": 5, "y": 5, "id": 7}, {"x": 1, "y": 1, "id": 3}]);
        assert_eq!(run(t, "touchStart", two).unwrap(), [(Start, vec![3]), (Start, vec![7])]);
        // Несдвинутая точка пропускается, незнакомая — нажатие.
        let next = json!([{"x": 5, "y": 5, "id": 7}, {"x": 2, "y": 1, "id": 3}, {"x": 9, "y": 9, "id": 9}]);
        assert_eq!(run(t, "touchMove", next).unwrap(), [(Move, vec![3]), (Start, vec![9])]);
        // Движения одной команды приходят вместе, последнее — первым.
        let both = json!([{"x": 3, "y": 1, "id": 3}, {"x": 6, "y": 5, "id": 7}, {"x": 8, "y": 9, "id": 9}]);
        assert_eq!(run(t, "touchMove", both).unwrap(), [(Move, vec![9, 3, 7])]);
        assert_eq!(run(t, "touchEnd", json!([{"x": 5, "y": 5, "id": 7}])).unwrap(), [(End, vec![7])]);
        assert_eq!(run(t, "touchEnd", json!([])).unwrap(), [(End, vec![3]), (End, vec![9])]);
        assert!(t.is_empty());
        run(t, "touchStart", json!([{"x": 1, "y": 1}, {"x": 2, "y": 2}])).unwrap();
        assert_eq!(run(t, "touchCancel", json!([])).unwrap(), [(Cancel, vec![0, 1])]);
        assert!(t.is_empty());
    }

    #[test]
    fn too_many_points() {
        let t = &mut Touched::new();
        let many: Vec<Value> = (0..17).map(|i| json!({"x": i, "y": 0})).collect();
        assert_eq!(run(t, "touchStart", json!(many)).expect_err("предел"), "Exceeded maximum touch points limit of 16");
    }

    /// Кадр связи с движком (`--engine process`) сохраняет все поля.
    #[cfg(unix)]
    #[test]
    fn inputs_round_trip() {
        use crate::frame::{Dec, Enc};
        use crate::pageop::{Call, DispatchTouch};
        let point = json!({"x": 1.5, "y": 2.5, "id": 4, "radiusX": 3, "radiusY": 5, "rotationAngle": 6, "force": 0.5,
            "tangentialPressure": -0.25, "tiltX": 7, "tiltY": -8, "twist": 9});
        let t = &mut Touched::new();
        let mut inputs = events(&json!({"type": "touchStart", "touchPoints": [point]}), 8, t).expect("нажатие");
        inputs.extend(events(&json!({"type": "touchMove", "touchPoints": [{"x": 9, "y": 9, "id": 4}]}), 0, t).expect("сдвиг"));
        inputs.extend(events(&json!({"type": "touchEnd", "touchPoints": []}), 0, t).expect("отпускание"));
        inputs.push(TouchInput { action: TouchAction::Cancel, points: Vec::new(), modifiers: 1 });
        let bytes = DispatchTouch { inputs: inputs.clone() }.put(Enc::new()).done();
        let mut d = Dec::new(&bytes);
        assert_eq!(DispatchTouch::get(&mut d).expect("разбор").inputs, inputs);
        d.end().expect("лишние байты");
    }
}
