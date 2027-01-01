// Copyright 2014 The Chromium Authors
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions are
// met:
//
//    * Redistributions of source code must retain the above copyright
// notice, this list of conditions and the following disclaimer.
//    * Redistributions in binary form must reproduce the above
// copyright notice, this list of conditions and the following disclaimer
// in the documentation and/or other materials provided with the
// distribution.
//    * Neither the name of Google LLC nor the names of its
// contributors may be used to endorse or promote products derived from
// this software without specific prior written permission.
//
// THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
// "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
// LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
// A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
// OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
// SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
// LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
// DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
// THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
// (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
// OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
//
//
// Перенесено из Chromium: third_party/blink/renderer/core/css/css_gradient_value.cc
// (`AddStops`, `ReplaceColorHintsWithColorStops`, `NormalizeAndAddStops`, `ClampNegativeOffsets`,
// `EndPointsFromAngle`, `RadiusToSide`, `RadiusToCorner`, `CreateGradient`) и
// third_party/blink/renderer/platform/graphics/gradient.cc (`FillSkiaStops`,
// `ResolveStopColorWithMissingParams`).

//! Градиенты CSS (`linear-gradient()`, `radial-gradient()`, `conic-gradient()`, `repeating-*` и
//! формы с `-webkit-`) как картинка слоя: из вычисленного значения и размера плитки —
//! [`untra_gfx::GradientImage`].

use crate::background::css_length;
use untra_css::{Rgba, Sep, Unit, Value, ValueId as K};
use untra_gfx::{GradientHue, GradientImage, GradientShape, GradientSpace, Image};

type Size = (f32, f32);
type Point = (f32, f32);

/// Градиент слоя: вычисленное значение и цвет элемента (для `currentcolor`).
#[derive(Clone, PartialEq, Debug)]
pub struct Gradient {
    kind: Kind,
    repeating: bool,
    args: Vec<Value>,
    current: Value,
    current_paint: Rgba,
    /// Схема элемента — для системных слов.
    dark: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Linear,
    Radial,
    Conic,
    PrefixedLinear,
    PrefixedRadial,
    /// `-webkit-gradient()`.
    Deprecated,
}

/// `GradientStop`: у подсказки цвета нет.
#[derive(Clone, Debug)]
struct Stop {
    color: Option<Value>,
    offset: f32,
    specified: bool,
}

/// `GradientDesc`.
struct Desc {
    p0: Point,
    p1: Point,
    r0: f32,
    r1: f32,
    start: f32,
    end: f32,
    repeat: bool,
    stops: Vec<(f32, Value)>,
}

/// `Color()` — прозрачный чёрный.
const TRANSPARENT: Value = Value::Color(Rgba { r: 0.0, g: 0.0, b: 0.0, a: 0.0 });

/// `WebCoreFloatNearlyEqual` (`SkScalarNearlyEqual`).
fn nearly_equal(a: f32, b: f32) -> bool {
    (a - b).abs() <= 1.0 / 4096.0
}

fn word(v: &Value) -> &str {
    match v {
        Value::Ident(k) => k.name(),
        _ => "",
    }
}

fn items(v: &Value) -> &[Value] {
    match v {
        Value::List(Sep::Space, l) => l,
        v => std::slice::from_ref(v),
    }
}

fn is_number(v: &Value) -> bool {
    matches!(v, Value::Numeric(..) | Value::Math(_))
}

/// Угол в градусах в пределах `CSSValueClampingUtils::ClampAngle`, NaN — 0.
fn degrees(v: &Value) -> Option<f32> {
    const MAX: f64 = 2_867_080_569_122_160.0;
    let deg = match v {
        Value::Numeric(n, Unit::Angle(u)) => Some(match *u {
            "rad" => n.to_degrees(),
            "grad" => n * 0.9,
            "turn" => n * 360.0,
            _ => *n,
        }),
        Value::Numeric(n, Unit::Number) if *n == 0.0 => Some(0.0),
        Value::Math(m) => m.evaluate(&|_, _| None, None),
        _ => None,
    };
    deg.map(|v| if v.is_nan() { 0.0 } else { v.clamp(-MAX, MAX) as f32 })
}

/// Длина в px, проценты — от `basis`; числа — px (`PositionFromValue`, `ResolveRadius`).
fn length(v: &Value, basis: f32) -> Option<f32> {
    match v {
        Value::Numeric(n, Unit::Length("px") | Unit::Number | Unit::Integer) => Some(css_length(*n)),
        Value::Numeric(n, Unit::Percent) => Some(*n as f32 / 100.0 * basis),
        Value::Math(m) => m.evaluate(&|_, _| None, Some(f64::from(basis))).map(css_length),
        _ => None,
    }
}

/// `PositionFromValue`: слово, смещение или пара «сторона смещение».
fn position(v: &Value, edge: f32) -> Option<f32> {
    let (origin, sign, v) = match items(v) {
        [side, off] => match word(side) {
            "right" | "bottom" => (edge, -1.0, off),
            _ => (0.0, 1.0, off),
        },
        _ => (0.0, 1.0, v),
    };
    Some(match word(v) {
        "left" | "top" => 0.0,
        "right" | "bottom" => edge,
        "center" => origin + sign * 0.5 * edge,
        _ => origin + sign * length(v, edge)?,
    })
}

/// `EndPointsFromAngle`: `deg` — от верха по часовой стрелке.
fn end_points(deg: f32, (w, h): Size) -> (Point, Point) {
    let mut deg = deg % 360.0;
    if deg < 0.0 {
        deg += 360.0;
    }
    if deg == 0.0 {
        return ((0.0, h), (0.0, 0.0));
    } else if deg == 90.0 {
        return ((0.0, 0.0), (w, 0.0));
    } else if deg == 180.0 {
        return ((0.0, 0.0), (0.0, h));
    } else if deg == 270.0 {
        return ((w, 0.0), (0.0, 0.0));
    }
    let slope = f64::from(90.0 - deg).to_radians().tan() as f32;
    let perpendicular = -1.0 / slope;
    let (hw, hh) = (w / 2.0, h / 2.0);
    let corner = if deg < 90.0 {
        (hw, hh)
    } else if deg < 180.0 {
        (hw, -hh)
    } else if deg < 270.0 {
        (-hw, -hh)
    } else {
        (-hw, hh)
    };
    let c = corner.1 - perpendicular * corner.0;
    let x = c / (slope - perpendicular);
    let y = perpendicular * x + c;
    ((hw - x, hh + y), (hw + x, hh - y))
}

/// `RadiusToSide`: до ближней (`far == false`) или дальней стороны.
fn radius_to_side(p: Point, (w, h): Size, circle: bool, far: bool) -> Size {
    let pick = |a: f32, b: f32| if far { a.max(b) } else { a.min(b) };
    let dx = pick(p.0.abs(), (p.0 - w).abs());
    let dy = pick(p.1.abs(), (p.1 - h).abs());
    if circle {
        let r = pick(dx, dy);
        return (r, r);
    }
    (dx, dy)
}

/// `RadiusToCorner`; эллипс — с соотношением сторон от `RadiusToSide` (`EllipseRadius`).
fn radius_to_corner(p: Point, size: Size, circle: bool, far: bool) -> Size {
    let (w, h) = size;
    let mut best = (0.0, 0.0);
    let mut distance = p.0.hypot(p.1);
    for c in [(w, 0.0), (w, h), (0.0, h)] {
        let d = (p.0 - c.0).hypot(p.1 - c.1);
        let better = if far { d > distance } else { d < distance };
        if better {
            best = c;
            distance = d;
        }
    }
    if circle {
        return (distance, distance);
    }
    let side = radius_to_side(p, size, false, far);
    let aspect = side.0 / side.1;
    if !aspect.is_finite() || aspect == 0.0 {
        return (0.0, 0.0);
    }
    let (dx, dy) = (best.0 - p.0, best.1 - p.1);
    let a = (dx * dx + dy * dy * aspect * aspect).sqrt();
    (a, a / aspect)
}

/// `in <пространство> [<способ> hue]` заголовка.
#[derive(Clone, Copy)]
struct Method<'a> {
    space: Option<&'a str>,
    hue: &'a str,
}

/// Заголовок и остановки: заголовок — первый аргумент, если он начинается не с цвета.
fn split_head(args: &[Value]) -> (&[Value], &[Value]) {
    let head = args.first().map_or(&[][..], items);
    let is_head = head.first().is_some_and(|v| {
        is_number(v)
            || matches!(
                word(v),
                "to" | "in" | "from" | "at" | "circle" | "ellipse" | "closest-side" | "closest-corner" | "farthest-side" | "farthest-corner"
            )
    });
    if is_head { (head, &args[1..]) } else { (&[], args) }
}

fn after<'a>(head: &'a [Value], name: &str) -> &'a [Value] {
    head.iter().position(|v| word(v) == name).map_or(&[][..], |i| &head[i + 1..])
}

fn method(head: &[Value]) -> Method<'_> {
    let l = after(head, "in");
    let space = l.first().map(word).map(|s| if s == "xyz" { "xyz-d65" } else { s });
    Method { space, hue: l.get(1).map_or("shorter", word) }
}

/// Устаревшая запись цвета (`Color::IsLegacyColorSpace`): вычисленная — `Value::Color`.
fn is_legacy(v: &Value) -> bool {
    matches!(v, Value::Color(_) | Value::Ident(_))
}

fn has_none(v: &Value) -> bool {
    match v {
        Value::Ident(K::None) => true,
        Value::Function(_, l) | Value::List(_, l) => l.iter().any(has_none),
        _ => false,
    }
}

/// `Color::InterpolateColors` — как значение `color-mix()`: доля `t` у `b`.
fn mix(space: &str, hue: &str, a: &Value, b: &Value, t: f32) -> Option<Value> {
    let ident = |s: &str| K::from_name(s).map(Value::Ident);
    let mut method = vec![ident("in")?, ident(space)?];
    if hue != "shorter" {
        method.extend([ident(hue)?, ident("hue")?]);
    }
    let t = f64::from(t) * 100.0;
    let part = |c: &Value, p: f64| Value::List(Sep::Space, vec![c.clone(), Value::Numeric(p, Unit::Percent)]);
    Some(Value::Function(K::from_name("color-mix")?, vec![Value::List(Sep::Space, method), part(a, 100.0 - t), part(b, t)]))
}

/// `ReplaceColorHintsWithColorStops`: подсказка — девять остановок по кривой
/// `t^(ln 0.5 / ln hint)`.
fn replace_hints(stops: Vec<Stop>, m: Method<'_>) -> Option<Vec<Stop>> {
    let space = m.space.unwrap_or("rgb");
    let mut out: Vec<Stop> = Vec::with_capacity(stops.len());
    for (i, s) in stops.iter().enumerate() {
        if s.color.is_some() {
            out.push(s.clone());
            continue;
        }
        let (l, r) = (stops.get(i.checked_sub(1)?)?, stops.get(i + 1)?);
        let (lc, rc) = (l.color.as_ref()?, r.color.as_ref()?);
        let (left, right, total) = (s.offset - l.offset, r.offset - s.offset, r.offset - l.offset);
        if nearly_equal(left, right) {
            continue;
        }
        if nearly_equal(left, 0.0) || nearly_equal(right, 0.0) {
            let c = if nearly_equal(left, 0.0) { rc } else { lc };
            out.push(Stop { color: Some(c.clone()), ..s.clone() });
            continue;
        }
        let mut at = [0.0f32; 9];
        if left > right {
            for (y, o) in at.iter_mut().take(7).enumerate() {
                *o = l.offset + left * ((7.0 + y as f32) / 13.0);
            }
            at[7] = s.offset + right * (1.0 / 3.0);
            at[8] = s.offset + right * (2.0 / 3.0);
        } else {
            at[0] = l.offset + left * (1.0 / 3.0);
            at[1] = l.offset + left * (2.0 / 3.0);
            for (y, o) in at.iter_mut().skip(2).enumerate() {
                *o = s.offset + right * (y as f32 / 13.0);
            }
        }
        let hint = left / total;
        for offset in at {
            let weight = ((offset - l.offset) / total).powf(0.5f32.ln() / hint.ln());
            let color = if weight.is_finite() { mix(space, m.hue, lc, rc, weight)? } else { TRANSPARENT };
            out.push(Stop { color: Some(color), offset, specified: true });
        }
    }
    Some(out)
}

/// `ClampNegativeOffsets`: отрицательные остановки — в 0 с цветом, посчитанным для 0.
fn clamp_negative(stops: &mut [Stop], m: Method<'_>) -> Option<()> {
    let mut last = 0.0;
    for i in 0..stops.len() {
        let offset = stops[i].offset;
        if offset >= 0.0 {
            if i > 0 {
                let t = -last / (offset - last);
                let c = mix(m.space.unwrap_or("rgb"), m.hue, stops[i - 1].color.as_ref()?, stops[i].color.as_ref()?, t)?;
                stops[i - 1].color = Some(c);
            }
            break;
        }
        stops[i].offset = 0.0;
        last = offset;
    }
    Some(())
}

/// `NormalizeAndAddStops`: остановки — на весь `[0, 1]`; `false` — все в одной точке.
fn normalize(stops: &[Stop], desc: &mut Desc) -> Option<bool> {
    let (first, last) = (stops.first()?, stops.last()?);
    let span = (last.offset - first.offset).clamp(0.0, f32::MAX);
    if span < f32::EPSILON {
        let at = first.offset.clamp(0.0, 1.0);
        if !desc.repeat {
            desc.stops.push((at, first.color.clone()?));
        }
        desc.stops.push((at, last.color.clone()?));
        return Some(false);
    }
    for s in stops {
        desc.stops.push(((s.offset - first.offset).min(f32::MAX) / span, s.color.clone()?));
    }
    Some(true)
}

/// `AdjustGradientRadiiForOffsetRange`.
fn adjust_radii(desc: &mut Desc, first: f32, last: f32) {
    let clamp = |v: f32| v.clamp(f32::MIN, f32::MAX);
    let (mut r0, mut r1) = (clamp(desc.r1 * first), clamp(desc.r1 * last));
    if r0 < 0.0 {
        let span = r1 - r0;
        let shift = span * (-r0 / span).ceil();
        r0 += shift;
        r1 += shift;
    }
    (desc.r0, desc.r1) = (r0, r1);
}

impl Gradient {
    /// Градиент из значения картинки; `dark` — схема элемента, `current` — вычисленный `color`
    /// элемента и цвет его рисования. `None` — не градиент.
    pub(crate) fn of(v: &Value, dark: bool, current: impl FnOnce() -> (Value, Rgba)) -> Option<Gradient> {
        let Value::Function(f, args) = v else { return None };
        let name = f.name();
        let (repeating, base) = match name.strip_prefix("repeating-") {
            Some(n) => (true, n.to_owned()),
            None => match name.strip_prefix("-webkit-repeating-") {
                Some(n) => (true, format!("-webkit-{n}")),
                None => (false, name.to_owned()),
            },
        };
        let kind = match base.as_str() {
            // `image(<цвет>)` даёт только `none` в выбранной ветви `light-dark()`.
            "linear-gradient" | "image" => Kind::Linear,
            "radial-gradient" => Kind::Radial,
            "conic-gradient" => Kind::Conic,
            "-webkit-linear-gradient" => Kind::PrefixedLinear,
            "-webkit-radial-gradient" => Kind::PrefixedRadial,
            "-webkit-gradient" => Kind::Deprecated,
            _ => return None,
        };
        let (current, current_paint) = current();
        // `ConstantGradientValue::GetImage`: один цвет на обоих концах.
        let args = if base == "image" { args.iter().cycle().take(2).cloned().collect() } else { args.clone() };
        Some(Gradient { kind, repeating, args, current, current_paint, dark })
    }

    /// Картинка размером `size` CSS px (`CSSGradientValue::GetImage`). `None` — в значении есть
    /// цвет или единица, которых мы не знаем.
    pub fn image(&self, size: Size) -> Option<Image> {
        match self.kind {
            Kind::Linear => self.linear(size),
            Kind::Radial => self.radial(size),
            Kind::Conic => self.conic(size),
            Kind::PrefixedLinear => self.prefixed_linear(size),
            Kind::PrefixedRadial => self.prefixed_radial(size),
            Kind::Deprecated => self.deprecated(size),
        }
    }

    fn desc(&self, p0: Point, p1: Point, r1: f32) -> Desc {
        Desc { p0, p1, r0: 0.0, r1, start: 0.0, end: 360.0, repeat: self.repeating, stops: Vec::new() }
    }

    /// `CSSLinearGradientValue::CreateGradient`.
    fn linear(&self, size: Size) -> Option<Image> {
        let (w, h) = size;
        let (head, stops) = split_head(&self.args);
        let to = after(head, "to");
        let side = |names: [&str; 2]| to.iter().take(2).map(word).find(|n| names.contains(n));
        let (p0, p1) = if let Some(a) = head.first().filter(|v| is_number(v)) {
            end_points(degrees(a)?, size)
        } else {
            match (side(["left", "right"]), side(["top", "bottom"])) {
                (Some(x), Some(y)) => {
                    // «Волшебные» углы: линия 50 % проходит через два угла.
                    let rise = if y == "bottom" { -w } else { w };
                    let run = if x == "left" { -h } else { h };
                    end_points((90.0 - f64::from(rise).atan2(f64::from(run)).to_degrees()) as f32, size)
                }
                (Some("left"), None) => ((w, 0.0), (0.0, 0.0)),
                (Some(_), None) => ((0.0, 0.0), (w, 0.0)),
                (None, Some("top")) => ((0.0, h), (0.0, 0.0)),
                _ => ((0.0, 0.0), (0.0, h)),
            }
        };
        self.finish_linear(size, p0, p1, stops, method(head))
    }

    fn prefixed_linear(&self, size: Size) -> Option<Image> {
        let (w, h) = size;
        let (first, stops) = self.args.split_first()?;
        let (p0, p1) = if is_number(first) {
            end_points(90.0 - degrees(first)?, size)
        } else {
            let (mut p0, mut p1) = ((0.0, 0.0), (0.0, 0.0));
            for v in items(first) {
                match word(v) {
                    "left" => p1.0 = w,
                    "right" => p0.0 = w,
                    "top" => p1.1 = h,
                    "bottom" => p0.1 = h,
                    _ => return None,
                }
            }
            (p0, p1)
        };
        self.finish_linear(size, p0, p1, stops, method(&[]))
    }

    fn finish_linear(&self, size: Size, p0: Point, p1: Point, stops: &[Value], m: Method<'_>) -> Option<Image> {
        let mut d = self.desc(p0, p1, 0.0);
        self.add_stops(&mut d, stops, m)?;
        self.build(size, GradientShape::Linear { p0: d.p0, p1: d.p1 }, &d, m)
    }

    /// `CSSRadialGradientValue::CreateGradient`.
    fn radial(&self, size: Size) -> Option<Image> {
        let (head, stops) = split_head(&self.args);
        let center = match after(head, "at") {
            [x, y, ..] => (position(x, size.0)?, position(y, size.1)?),
            _ => (size.0 / 2.0, size.1 / 2.0),
        };
        let shape: Vec<&Value> = head.iter().take_while(|v| !matches!(word(v), "at" | "in")).collect();
        self.finish_radial(size, center, &shape, stops, method(head))
    }

    fn prefixed_radial(&self, size: Size) -> Option<Image> {
        let mut stops = self.args.as_slice();
        let mut center = (size.0 / 2.0, size.1 / 2.0);
        let is_side = |v: &Value| is_number(v) || matches!(word(v), "left" | "right" | "top" | "bottom" | "center");
        if let Some((first, rest)) = stops.split_first()
            && items(first).iter().all(is_side)
        {
            match items(first) {
                [x, y] => center = (position(x, size.0)?, position(y, size.1)?),
                [v] => match word(v) {
                    "top" | "bottom" => center.1 = position(v, size.1)?,
                    _ => center.0 = position(v, size.0)?,
                },
                _ => return None,
            }
            stops = rest;
        }
        let is_shape = |v: &Value| {
            is_number(v)
                || matches!(
                    word(v),
                    "circle" | "ellipse" | "contain" | "cover" | "closest-side" | "closest-corner" | "farthest-side" | "farthest-corner"
                )
        };
        let mut shape = Vec::new();
        if let Some((first, rest)) = stops.split_first()
            && items(first).iter().all(is_shape)
        {
            shape = items(first).iter().collect();
            stops = rest;
        }
        self.finish_radial(size, center, &shape, stops, method(&[]))
    }

    /// `shape` — форма, слово размера или радиусы.
    fn finish_radial(&self, size: Size, center: Point, shape: &[&Value], stops: &[Value], m: Method<'_>) -> Option<Image> {
        let radii: Vec<&Value> = shape.iter().copied().filter(|v| is_number(v)).collect();
        let radius = if let Some(rx) = radii.first() {
            let x = length(rx, size.0)?.max(0.0);
            (x, radii.get(1).map_or(Some(x), |ry| length(ry, size.1).map(|v| v.max(0.0)))?)
        } else {
            let circle = shape.iter().any(|v| word(v) == "circle");
            match shape.iter().map(|v| word(v)).find(|w| !matches!(*w, "circle" | "ellipse")) {
                Some("contain" | "closest-side") => radius_to_side(center, size, circle, false),
                Some("farthest-side") => radius_to_side(center, size, circle, true),
                Some("closest-corner") => radius_to_corner(center, size, circle, false),
                _ => radius_to_corner(center, size, circle, true),
            }
        };
        let degenerate = radius.0 == 0.0 || radius.1 == 0.0;
        let mut d = self.desc(center, center, if degenerate { 0.0 } else { radius.0 });
        self.add_stops(&mut d, stops, m)?;
        let aspect = if degenerate { 1.0 } else { radius.0 / radius.1 };
        self.build(size, GradientShape::Radial { p0: d.p0, r0: d.r0, p1: d.p1, r1: d.r1, aspect }, &d, m)
    }

    /// `CSSConicGradientValue::CreateGradient`.
    fn conic(&self, size: Size) -> Option<Image> {
        let (head, stops) = split_head(&self.args);
        let rotation = after(head, "from").first().map_or(Some(0.0), degrees)?;
        let center = match after(head, "at") {
            [x, y, ..] => (position(x, size.0)?, position(y, size.1)?),
            _ => (size.0 / 2.0, size.1 / 2.0),
        };
        let m = method(head);
        let mut d = self.desc(center, center, 0.0);
        self.add_stops(&mut d, stops, m)?;
        self.build(size, GradientShape::Conic { center, rotation, start: d.start, end: d.end }, &d, m)
    }

    /// `-webkit-gradient()`: вид, точки (у `radial` — с радиусами), затем `from()`, `to()`,
    /// `color-stop()` (`AddDeprecatedStops`).
    fn deprecated(&self, size: Size) -> Option<Image> {
        let point = |v: &Value| match items(v) {
            [x, y] => Some((position(x, size.0)?, position(y, size.1)?)),
            _ => None,
        };
        let radial = word(self.args.first()?) == "radial";
        let (shape, stops) = match self.args.get(1..)? {
            [p0, r0, p1, r1, rest @ ..] if radial => {
                let radius = |v: &Value| length(v, 0.0).map(|v| v.max(0.0));
                let r1 = radius(r1)?;
                (GradientShape::Radial { p0: point(p0)?, r0: radius(r0)?, p1: point(p1)?, r1, aspect: 1.0 }, rest)
            }
            [p0, p1, rest @ ..] if !radial => (GradientShape::Linear { p0: point(p0)?, p1: point(p1)? }, rest),
            _ => return None,
        };
        let mut d = self.desc((0.0, 0.0), (0.0, 0.0), 0.0);
        for s in stops {
            let Value::Function(f, args) = s else { return None };
            let (offset, color) = match (f.name(), args.as_slice()) {
                ("from", [c]) => (0.0, c),
                ("to", [c]) => (1.0, c),
                ("color-stop", [o, c]) => (length(o, 1.0)?, c),
                _ => return None,
            };
            d.stops.push((offset, self.stop_color(color)));
        }
        d.stops.sort_by(|a, b| a.0.total_cmp(&b.0));
        self.build(size, shape, &d, method(&[]))
    }

    fn stop_color(&self, v: &Value) -> Value {
        if word(v) == "currentcolor" { self.current.clone() } else { v.clone() }
    }

    /// `CSSGradientValue::AddStops`.
    fn add_stops(&self, d: &mut Desc, args: &[Value], m: Method<'_>) -> Option<()> {
        let conic = self.kind == Kind::Conic;
        let radial = matches!(self.kind, Kind::Radial | Kind::PrefixedRadial);
        let line = if conic {
            1.0
        } else if radial {
            d.r1
        } else {
            (d.p1.0 - d.p0.0).hypot(d.p1.1 - d.p0.1)
        };
        let offset = |v: &Value| -> Option<f32> {
            match v {
                Value::Numeric(n, Unit::Percent) => Some(*n as f32 / 100.0),
                v if conic => match v {
                    Value::Math(m) => m.evaluate(&|_, _| None, Some(360.0)).map(|v| v as f32 / 360.0),
                    v => degrees(v).map(|a| a / 360.0),
                },
                v => length(v, line).map(|l| if line > 0.0 { l / line } else { 0.0 }),
            }
        };
        let mut stops: Vec<Stop> = Vec::new();
        for a in args {
            let (color, at) = match items(a) {
                [p] if is_number(p) => (None, Some(p)),
                [c] => (Some(c), None),
                [c, p] => (Some(c), Some(p)),
                _ => return None,
            };
            let at = at.map_or(Some(None), |v| offset(v).map(Some))?;
            stops.push(Stop { color: color.map(|c| self.stop_color(c)), offset: at.unwrap_or(0.0), specified: at.is_some() });
        }
        // Первая без позиции — 0 %, последняя — 100 %.
        stops.first_mut()?.specified = true;
        let n = stops.len();
        if let Some(l) = stops.last_mut().filter(|l| !l.specified) {
            (l.offset, l.specified) = (1.0, true);
        }
        // Позиция не меньше заданных до неё; без позиции — равномерно между соседними.
        let mut prev = 0;
        for i in 1..n {
            if !stops[i].specified {
                continue;
            }
            stops[i].offset = stops[i].offset.max(stops[prev].offset);
            let (a, b) = (stops[prev].offset, stops[i].offset);
            let delta = (b - a) / (i - prev) as f32;
            for (k, s) in stops[prev + 1..i].iter_mut().enumerate() {
                s.offset = a + (k + 1) as f32 * delta;
            }
            prev = i;
        }
        let mut stops = replace_hints(stops, m)?;
        let (first, last) = (stops.first()?.offset, stops.last()?.offset);
        // `RequiresStopsNormalization`.
        if !d.repeat && first >= 0.0 && last <= 1.0 {
            for s in stops {
                d.stops.push((s.offset, s.color?));
            }
            return Some(());
        }
        let lerp = |a: f32, b: f32, t: f32| a + (b - a) * t;
        if conic {
            if normalize(&stops, d)? {
                (d.start, d.end) = (lerp(d.start, d.end, first), lerp(d.start, d.end, last));
            }
        } else if radial {
            if !d.repeat {
                clamp_negative(&mut stops, m)?;
            }
            let (first, last) = (stops.first()?.offset, stops.last()?.offset);
            if normalize(&stops, d)? || !d.repeat {
                adjust_radii(d, first, last);
            }
        } else if normalize(&stops, d)? {
            let at = |t: f32| (lerp(d.p0.0, d.p1.0, t), lerp(d.p0.1, d.p1.1, t));
            (d.p0, d.p1) = (at(first), at(last));
        }
        Some(())
    }

    /// Каналы sRGB 0–1 без зажима в охват и альфа (`Color::ToGradientStopSkColor4f`).
    fn paint(&self, v: &Value) -> Option<[f32; 4]> {
        let color = |v: &Value| untra_style::part_color(v, Some(self.current_paint), self.dark);
        let c = color(v)?;
        let out = |c: Rgba| [c.r / 255.0, c.g / 255.0, c.b / 255.0, c.a];
        let direct = out(c);
        let clamped = direct[..3].iter().any(|v| *v <= 0.0 || *v >= 1.0);
        if matches!(v, Value::Color(_)) || !clamped || c.a <= 0.0 {
            return Some(direct.map(|v| v as f32));
        }
        // `part_color` зажимает каналы в [0, 1]: цвет вне охвата восстанавливается из смеси с
        // серым, где он в охвате.
        const PART: f64 = 1.0 / 16.0;
        let gray = Value::Color(Rgba { r: 127.5, g: 127.5, b: 127.5, a: 1.0 });
        let mixed = out(color(&mix("srgb", "shorter", &gray, v, PART as f32)?)?);
        let channel = |i: usize| ((mixed[i] * mixed[3] - 0.5 * (1.0 - PART)) / (PART * c.a)) as f32;
        Some([channel(0), channel(1), channel(2), c.a as f32])
    }

    /// `Gradient::FillSkiaStops`: каналы `none` — от соседа с каждой стороны
    /// (`ResolveStopColorWithMissingParams`); пространство без `in` — sRGB, при современной
    /// записи цвета — Oklab (`GetColorInterpolationSpace`).
    fn build(&self, size: Size, shape: GradientShape, d: &Desc, m: Method<'_>) -> Option<Image> {
        let legacy = d.stops.iter().all(|(_, c)| is_legacy(c) || matches!(c, Value::Function(f, l) if f.name() == "color-mix" && l.first().is_some_and(|m| items(m).get(1).is_some_and(|s| word(s) == "rgb"))));
        let name = m.space.unwrap_or(if legacy { "srgb" } else { "oklab" });
        let space = match name {
            "srgb" => GradientSpace::Srgb,
            "srgb-linear" | "xyz-d50" | "xyz-d65" | "display-p3-linear" | "rec2100-linear" => GradientSpace::SrgbLinear,
            "lab" => GradientSpace::Lab,
            "oklab" => GradientSpace::Oklab,
            "lch" => GradientSpace::Lch,
            "oklch" => GradientSpace::Oklch,
            "hsl" => GradientSpace::Hsl,
            "hwb" => GradientSpace::Hwb,
            "display-p3" => GradientSpace::DisplayP3,
            "a98-rgb" => GradientSpace::A98Rgb,
            "prophoto-rgb" => GradientSpace::ProphotoRgb,
            "rec2020" => GradientSpace::Rec2020,
            _ => return None,
        };
        let hue = match m.hue {
            "longer" => GradientHue::Longer,
            "increasing" => GradientHue::Increasing,
            "decreasing" => GradientHue::Decreasing,
            _ => GradientHue::Shorter,
        };
        let polar = matches!(space, GradientSpace::Lch | GradientSpace::Oklch | GradientSpace::Hsl | GradientSpace::Hwb);
        let mut stops = Vec::with_capacity(d.stops.len());
        for (i, (at, c)) in d.stops.iter().enumerate() {
            if !(polar || has_none(c)) {
                stops.push((*at, self.paint(c)?));
                continue;
            }
            let near = [i.checked_sub(1), Some(i + 1)].map(|n| n.and_then(|n| d.stops.get(n)));
            let mut sides = Vec::with_capacity(2);
            for (_, n) in near.into_iter().flatten() {
                sides.push(self.paint(&mix(name, "shorter", c, n, 0.0)?)?);
            }
            if sides.is_empty() {
                sides.push(self.paint(c)?);
            }
            sides.dedup();
            stops.extend(sides.into_iter().map(|c| (*at, c)));
        }
        Some(Image::from_gradient(GradientImage { size, shape, stops, space, hue, repeat: d.repeat }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: Rgba = Rgba { r: 255.0, g: 0.0, b: 0.0, a: 1.0 };
    const BLUE: Rgba = Rgba { r: 0.0, g: 0.0, b: 255.0, a: 1.0 };

    fn stop(c: Rgba, at: Option<f64>) -> Value {
        match at {
            Some(p) => Value::List(Sep::Space, vec![Value::Color(c), Value::Numeric(p, Unit::Percent)]),
            None => Value::Color(c),
        }
    }

    fn gradient(name: &str, args: Vec<Value>) -> Gradient {
        let f = Value::Function(K::from_name(name).unwrap(), args);
        Gradient::of(&f, false, || (Value::Color(RED), RED)).unwrap()
    }

    /// Системные слова остановок — по схеме элемента.
    #[test]
    fn system_words_follow_the_scheme() {
        let f = Value::Function(K::LinearGradient, Vec::new());
        let paint = |dark| {
            let g = Gradient::of(&f, dark, || (Value::Color(RED), RED)).unwrap();
            [K::Canvastext, K::Currentcolor].map(|w| g.paint(&Value::Ident(w)).unwrap())
        };
        let red = [1.0, 0.0, 0.0, 1.0];
        assert_eq!(paint(false), [[0.0, 0.0, 0.0, 1.0], red]);
        assert_eq!(paint(true), [[1.0; 4], red]);
    }

    fn stops(g: &Gradient, mut d: Desc) -> (Vec<f32>, Desc) {
        g.add_stops(&mut d, &g.args, method(&[])).unwrap();
        (d.stops.iter().map(|s| s.0).collect(), d)
    }

    fn near(a: Point, b: Point) -> bool {
        (a.0 - b.0).abs() < 1e-3 && (a.1 - b.1).abs() < 1e-3
    }

    /// css_gradient_value.cc `EndPointsFromAngle`: при 45° линия 100×100 — от угла до угла.
    #[test]
    fn angle_end_points() {
        let (a, b) = end_points(45.0, (100.0, 100.0));
        assert!(near(a, (0.0, 100.0)) && near(b, (100.0, 0.0)), "{a:?} {b:?}");
        assert_eq!(end_points(-90.0, (80.0, 20.0)), ((80.0, 0.0), (0.0, 0.0)));
        assert_eq!(end_points(360.0, (80.0, 20.0)), ((0.0, 20.0), (0.0, 0.0)));
    }

    /// `AddStops`: позиция не меньше предыдущих, без позиции — равномерно.
    #[test]
    fn offsets_are_fixed_up() {
        let g = gradient("linear-gradient", vec![stop(RED, None), stop(BLUE, None), stop(RED, Some(60.0)), stop(BLUE, Some(20.0)), stop(RED, None)]);
        let (at, _) = stops(&g, g.desc((0.0, 0.0), (100.0, 0.0), 0.0));
        assert_eq!(at, [0.0, 0.3, 0.6, 0.6, 1.0]);
    }

    /// `ReplaceColorHintsWithColorStops`: девять остановок; подсказка посередине исчезает.
    #[test]
    fn hints_become_stops() {
        let hint = |p| Value::Numeric(p, Unit::Percent);
        let g = gradient("linear-gradient", vec![stop(RED, None), hint(20.0), stop(BLUE, None)]);
        let (at, d) = stops(&g, g.desc((0.0, 0.0), (100.0, 0.0), 0.0));
        assert_eq!(at.len(), 11);
        assert!(at.is_sorted() && (at[3] - 0.2).abs() < 1e-6, "{at:?}");
        let half = g.paint(&d.stops[3].1).unwrap();
        assert!((half[0] - 0.5).abs() < 0.01 && (half[2] - 0.5).abs() < 0.01, "{half:?}");
        let g = gradient("linear-gradient", vec![stop(RED, None), hint(50.0), stop(BLUE, None)]);
        assert_eq!(stops(&g, g.desc((0.0, 0.0), (100.0, 0.0), 0.0)).0, [0.0, 1.0]);
    }

    /// Повтор: остановки — на `[0, 1]`, концы — по крайним; все в одной точке — последний цвет.
    #[test]
    fn repeating_moves_ends() {
        let g = gradient("repeating-linear-gradient", vec![stop(RED, Some(-10.0)), stop(BLUE, Some(15.0))]);
        let (at, d) = stops(&g, g.desc((0.0, 0.0), (100.0, 0.0), 0.0));
        assert_eq!(at, [0.0, 1.0]);
        assert!(near(d.p0, (-10.0, 0.0)) && near(d.p1, (15.0, 0.0)));
        let g = gradient("repeating-linear-gradient", vec![stop(RED, Some(20.0)), stop(BLUE, Some(20.0))]);
        let (_, d) = stops(&g, g.desc((0.0, 0.0), (100.0, 0.0), 0.0));
        assert_eq!(d.stops, [(0.2, Value::Color(BLUE))]);
    }

    /// `AdjustGradientRadiiForOffsetRange`: радиусы повтора сдвигаются на период вверх.
    #[test]
    fn repeating_radii_stay_positive() {
        let g = gradient("repeating-radial-gradient", vec![stop(RED, Some(-5.0)), stop(BLUE, Some(15.0))]);
        let (_, d) = stops(&g, g.desc((50.0, 50.0), (50.0, 50.0), 100.0));
        assert!(near((d.r0, d.r1), (15.0, 35.0)), "{} {}", d.r0, d.r1);
    }

    /// `RadiusToCorner`: эллипс через дальний угол с соотношением дальних сторон.
    #[test]
    fn radii() {
        let size = (120.0, 80.0);
        let c = (60.0, 40.0);
        let k = 2f32.sqrt();
        assert!(near(radius_to_corner(c, size, false, true), (60.0 * k, 40.0 * k)));
        assert!(near(radius_to_side((30.0, 20.0), size, true, false), (20.0, 20.0)));
        assert!(near(radius_to_side((30.0, 20.0), size, false, true), (90.0, 60.0)));
        assert_eq!(radius_to_corner((0.0, 0.0), size, false, false), (0.0, 0.0));
    }

    /// Цвет вне охвата sRGB не зажимается (`Color::ToGradientStopSkColor4f`).
    #[test]
    fn out_of_gamut_color_is_kept() {
        let g = gradient("linear-gradient", vec![stop(RED, None)]);
        let n = |v| Value::Numeric(v, Unit::Number);
        // `color(srgb 1.2 -0.1 0.5)`.
        let srgb = Value::Ident(K::from_name("srgb").unwrap());
        let v = Value::Function(K::from_name("color").unwrap(), vec![Value::List(Sep::Space, vec![srgb, n(1.2), n(-0.1), n(0.5)])]);
        let c = g.paint(&v).unwrap();
        assert!([1.2, -0.1, 0.5].iter().zip(c).all(|(a, b): (&f32, f32)| (a - b).abs() < 1e-3), "{c:?}");
    }
}
