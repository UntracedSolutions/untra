// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/core/css/):
//   properties/css_parsing_utils.cc (ConsumeGeneratedImage, ConsumeLinearGradient,
//     ConsumeRadialGradient, ConsumeConicGradient, ConsumeGradientColorStops,
//     ConsumeGradientAngleOrPercent, ConsumeColorInterpolationSpace, ConsumePosition,
//     ConsumePositionComponent, PositionFrom*Value, ConsumeAngle)
//   css_gradient_value.cc (CustomCSSText, ShouldSerializeColorSpace, AppendPosition, AppendAngle)
//   platform/graphics/color.cc (SerializeInterpolationSpace: по поведению)

//! `<gradient>`: `linear-`, `radial-`, `conic-gradient()` и `repeating-*`. Значение хранится
//! уже в форме `CustomCSSText`: умолчания (`to bottom`, `180deg`, `at center`, `from 0deg`,
//! `in srgb`) опущены при разборе. Префиксные `-webkit-*-gradient()` и
//! `-webkit-gradient()` разбираются по их старой грамматике.

use cssparser::Token;

use super::{Bound, Context, P, R, color, length_percent, math, number, percent};
use crate::calc::{CalcCategory, ValueRange};
use crate::keywords::ValueId as K;
use crate::value::{Sep, Unit, Value};

fn kw(name: &str) -> Value {
    K::from_name(name).map_or_else(|| Value::CustomIdent(name.to_string()), Value::Ident)
}

fn space_list(mut parts: Vec<Value>) -> Value {
    if parts.len() == 1 { parts.remove(0) } else { Value::List(Sep::Space, parts) }
}

fn peek_ident(p: &mut P) -> Option<String> {
    let state = p.state();
    let r = match p.next() {
        Ok(Token::Ident(s)) => Some(s.to_ascii_lowercase()),
        _ => None,
    };
    p.reset(&state);
    r
}

fn eat_ident(p: &mut P, name: &str) -> bool {
    p.try_parse(|p| p.expect_ident_matching(name).map(|_| ())).is_ok()
}

fn eat_ident_in(p: &mut P, set: &[&'static str]) -> Option<&'static str> {
    let id = peek_ident(p)?;
    let hit = set.iter().copied().find(|s| *s == id)?;
    p.next().ok()?;
    Some(hit)
}

/// `ConsumeAngle`: числовой литерал (`0` без единицы допустим) или математическая функция угла.
pub(super) fn angle(p: &mut P) -> R<Value> {
    super::with_start(p, |p, start| match *p.next().map_err(|_| ())? {
        Token::Dimension { value, ref unit, .. } => match Unit::from_dimension(unit) {
            Some(u @ Unit::Angle(_)) => Ok(Value::Numeric(super::exact(p, start, value, 1.0), u)),
            _ => Err(()),
        },
        Token::Number { value: 0.0, .. } => Ok(Value::Numeric(0.0, Unit::Angle("deg"))),
        _ => Err(()),
    })
    .ok()
    .or_else(|| math(p, false, ValueRange::All, &[CalcCategory::Angle]))
}

/// `ComputeDegrees` числового литерала угла.
fn degrees(v: &Value) -> Option<f64> {
    match v {
        Value::Numeric(n, Unit::Angle(u)) => Some(match *u {
            "rad" => n.to_degrees(),
            "grad" => n * 9.0 / 10.0,
            "turn" => n * 360.0,
            _ => *n,
        }),
        _ => None,
    }
}

/// `ConsumeGradientAngleOrPercent`.
fn angle_or_percent(p: &mut P, _: &Context) -> R<Value> {
    let state = p.state();
    let kind = match p.next() {
        Ok(Token::Dimension { .. } | Token::Number { .. }) => 0,
        Ok(Token::Percentage { .. }) => 1,
        _ => 2,
    };
    p.reset(&state);
    match kind {
        0 => angle(p),
        1 => percent(p, Bound::All),
        _ => math(
            p,
            true,
            ValueRange::All,
            &[CalcCategory::Angle, CalcCategory::Percent, CalcCategory::PercentAngle],
        ),
    }
}

fn length_or_percent(p: &mut P, ctx: &Context) -> R<Value> {
    length_percent(p, ctx, Bound::All, true)
}

struct Space {
    name: &'static str,
    hue: Option<&'static str>,
}

/// `ConsumeColorInterpolationSpace`: `Err` — недопустимо, `Ok(None)` — слова `in` нет.
fn interpolation_space(p: &mut P, ctx: &Context) -> Result<Option<Space>, ()> {
    if !eat_ident(p, "in") {
        return Ok(None);
    }
    let mut names: Vec<&'static str> = vec![
        "xyz", "xyz-d50", "xyz-d65", "srgb-linear", "display-p3", "a98-rgb", "prophoto-rgb",
        "rec2020", "lab", "oklab", "lch", "oklch", "srgb", "hsl", "hwb",
    ];
    if (ctx.enabled)("ColorSpaceDisplayP3Linear") {
        names.push("display-p3-linear");
    }
    if (ctx.enabled)("ColorSpaceRec2100Linear") {
        names.push("rec2100-linear");
    }
    let name = eat_ident_in(p, &names).ok_or(())?;
    let mut hue = None;
    if matches!(name, "hsl" | "hwb" | "lch" | "oklch")
        && let Some(m) = eat_ident_in(p, &["shorter", "longer", "decreasing", "increasing"])
    {
        if !eat_ident(p, "hue") {
            return Err(());
        }
        hue = Some(m);
    }
    Ok(Some(Space { name: if name == "xyz" { "xyz-d65" } else { name }, hue }))
}

/// `Color::IsLegacyColorSpace` для цвета остановки: только разобранный `CSSColor` в `color()`,
/// `lab()`, `lch()`, `oklab()`, `oklch()` нелегаков; `color-mix()`, `var()`, относительные
/// и неразрешённые цвета — не `CSSColor`, то есть считаются легаковыми.
fn is_legacy(v: &Value) -> bool {
    let Value::Function(id, args) = v else { return true };
    if !matches!(id.name(), "color" | "lab" | "lch" | "oklab" | "oklch") {
        return true;
    }
    fn resolved(v: &Value) -> bool {
        match v {
            Value::Numeric(..) | Value::Ident(_) => true,
            Value::List(_, items) => items.iter().all(resolved),
            _ => false,
        }
    }
    let first_from = match args.first() {
        Some(Value::List(_, items)) => {
            matches!(items.first(), Some(Value::Ident(i)) if i.name() == "from")
        }
        Some(Value::Ident(i)) => i.name() == "from",
        _ => false,
    };
    first_from || !args.iter().all(resolved)
}

/// `ShouldSerializeColorSpace` + `SerializeInterpolationSpace`: без `in` не выводится; `oklab`
/// опускается при нелегаковых цветах, `srgb` — при одних легаковых.
fn space_parts(space: &Option<Space>, stops: &[Value], out: &mut Vec<Value>) {
    let Some(s) = space else { return };
    let only_legacy = stops.iter().all(|st| match st {
        Value::List(_, items) => items.iter().all(is_legacy),
        v => is_legacy(v),
    });
    if (!only_legacy && s.name == "oklab") || (only_legacy && s.name == "srgb") {
        return;
    }
    out.push(kw("in"));
    out.push(kw(s.name));
    if let Some(h) = s.hue.filter(|h| *h != "shorter") {
        out.push(kw(h));
        out.push(kw("hue"));
    }
}

/// `ConsumeGradientColorStops`; повторная позиция даёт вторую остановку с тем же цветом.
fn stops(
    p: &mut P,
    ctx: &Context,
    pos: fn(&mut P, &Context) -> R<Value>,
    hints: bool,
) -> R<Vec<Value>> {
    let mut out = Vec::new();
    let mut prev_hint = true;
    loop {
        let c = color(p, ctx);
        if c.is_none() && (prev_hint || !hints) {
            return None;
        }
        prev_hint = c.is_none();
        let off = pos(p, ctx);
        if c.is_none() && off.is_none() {
            return None;
        }
        let mk = |off: Option<Value>| space_list(c.iter().cloned().chain(off).collect());
        out.push(mk(off.clone()));
        if c.is_some()
            && off.is_some()
            && let Some(second) = pos(p, ctx)
        {
            out.push(mk(Some(second)));
        }
        if p.try_parse(|p| p.expect_comma()).is_err() {
            break;
        }
    }
    if prev_hint { None } else { Some(out) }
}

fn finish(
    name: &str,
    mut head: Vec<Value>,
    space: &Option<Space>,
    stops: Vec<Value>,
) -> R<Value> {
    space_parts(space, &stops, &mut head);
    let mut args = Vec::new();
    if !head.is_empty() {
        args.push(space_list(head));
    }
    args.extend(stops);
    Some(Value::Function(K::from_name(name)?, args))
}

fn comma(p: &mut P) -> bool {
    p.try_parse(|p| p.expect_comma()).is_ok()
}

fn linear(p: &mut P, ctx: &Context, repeating: bool) -> R<Value> {
    let mut space = interpolation_space(p, ctx).ok()?;
    let mut expect_comma = true;
    let ang = angle(p);
    let (mut x, mut y) = (None, None);
    if ang.is_none() {
        if eat_ident(p, "to") {
            x = eat_ident_in(p, &["left", "right"]);
            y = eat_ident_in(p, &["bottom", "top"]);
            if x.is_none() && y.is_none() {
                return None;
            } else if x.is_none() {
                x = eat_ident_in(p, &["left", "right"]);
            }
        } else {
            expect_comma = false;
        }
    }
    if space.is_none() {
        space = interpolation_space(p, ctx).ok()?;
    }
    if space.is_some() {
        expect_comma = true;
    }
    if expect_comma && !comma(p) {
        return None;
    }
    let mut head = Vec::new();
    if let Some(a) = ang.filter(|a| !matches!(degrees(a), Some(d) if d == 180.0)) {
        head.push(a);
    } else if (x.is_some() || y.is_some()) && !(x.is_none() && y == Some("bottom")) {
        head.push(kw("to"));
        head.extend(x.into_iter().chain(y).map(kw));
    }
    let st = stops(p, ctx, length_or_percent, true)?;
    finish(if repeating { "repeating-linear-gradient" } else { "linear-gradient" }, head, &space, st)
}

fn is_kw(v: &Value, names: &[&str]) -> bool {
    matches!(v, Value::Ident(id) if names.contains(&id.name()))
}

/// `ConsumePositionComponent`.
fn pos_component(p: &mut P, ctx: &Context, h: &mut bool, v: &mut bool) -> R<Value> {
    let Some(id) = peek_ident(p) else { return length_or_percent(p, ctx) };
    match id.as_str() {
        "left" | "right" => {
            if *h {
                return None;
            }
            *h = true;
        }
        "top" | "bottom" => {
            if *v {
                return None;
            }
            *v = true;
        }
        "center" => {}
        _ => return None,
    }
    p.next().ok()?;
    Some(kw(&id))
}

fn from_one(v: Value) -> (Value, Value) {
    if is_kw(&v, &["top", "bottom"]) { (kw("center"), v) } else { (v, kw("center")) }
}

fn from_two(a: Value, b: Value) -> (Value, Value) {
    let xy = is_kw(&a, &["left", "right"])
        || is_kw(&b, &["top", "bottom"])
        || !matches!(a, Value::Ident(_))
        || !matches!(b, Value::Ident(_));
    if !xy && (is_kw(&a, &["top", "bottom"]) || is_kw(&b, &["left", "right"])) {
        (b, a)
    } else {
        (a, b)
    }
}

/// `ConsumePosition` без трёхзначной формы (`three_value_position` пуст).
pub(super) fn position(p: &mut P, ctx: &Context) -> R<(Value, Value)> {
    let (mut h, mut v) = (false, false);
    let v1 = pos_component(p, ctx, &mut h, &mut v)?;
    if !matches!(v1, Value::Ident(_)) {
        h = true;
    }
    let after_first = p.state();
    let Some(v2) = pos_component(p, ctx, &mut h, &mut v) else { return Some(from_one(v1)) };
    let after_second = p.state();
    let peek_is_ident = peek_ident(p).is_some();
    let mut v3 = None;
    if let Value::Ident(_) = v1 {
        let v2_ident = matches!(v2, Value::Ident(_));
        let deciding = if v2_ident { &v2 } else { &v1 };
        if v2_ident != peek_is_ident && !is_kw(deciding, &["center"]) {
            v3 = pos_component(p, ctx, &mut h, &mut v);
        }
    }
    let Some(v3) = v3 else {
        if v && !matches!(v2, Value::Ident(_)) {
            p.reset(&after_first);
            return Some(from_one(v1));
        }
        return Some(from_two(v1, v2));
    };
    let mut v4 = None;
    if is_kw(&v3, &["left", "right", "top", "bottom"]) && peek_ident(p).is_none() {
        v4 = pos_component(p, ctx, &mut h, &mut v);
    }
    let Some(v4) = v4 else {
        if v && !matches!(v2, Value::Ident(_)) {
            p.reset(&after_first);
            return Some(from_one(v1));
        }
        p.reset(&after_second);
        return Some(from_two(v1, v2));
    };
    let vals = [v1, v2, v3, v4];
    let (mut x, mut y, mut center) = (None, None, None);
    let mut i = 0;
    while i < vals.len() {
        let cur = vals[i].clone();
        if is_kw(&cur, &["center"]) {
            center = Some(cur);
            i += 1;
            continue;
        }
        let res = match vals.get(i + 1) {
            Some(n) if !matches!(n, Value::Ident(_)) => {
                i += 1;
                Value::List(Sep::Space, vec![cur.clone(), n.clone()])
            }
            _ => cur.clone(),
        };
        i += 1;
        if is_kw(&cur, &["left", "right"]) {
            x = Some(res);
        } else {
            y = Some(res);
        }
    }
    match (x, y, center) {
        (Some(x), Some(y), _) => Some((x, y)),
        (None, Some(y), Some(c)) => Some((c, y)),
        (Some(x), None, Some(c)) => Some((x, c)),
        _ => None,
    }
}

fn is_default_pos(v: &Value) -> bool {
    match v {
        Value::Numeric(n, Unit::Percent) => *n == 50.0,
        v => is_kw(v, &["center"]),
    }
}

/// `AppendPosition`.
fn position_parts(pos: &Option<(Value, Value)>, out: &mut Vec<Value>) {
    let Some((x, y)) = pos else { return };
    if is_default_pos(x) && is_default_pos(y) {
        return;
    }
    out.push(kw("at"));
    out.push(x.clone());
    out.push(y.clone());
}

fn is_percent(v: &Value) -> bool {
    match v {
        Value::Numeric(_, Unit::Percent) => true,
        Value::Math(m) => m.category() == CalcCategory::Percent,
        _ => false,
    }
}

fn is_length_function(v: &Value) -> bool {
    matches!(v, Value::Math(m) if m.category() == CalcCategory::LengthFunction)
}

fn radial(p: &mut P, ctx: &Context, repeating: bool) -> R<Value> {
    let mut space = interpolation_space(p, ctx).ok()?;
    let (mut shape, mut size): (Option<&'static str>, Option<&'static str>) = (None, None);
    let (mut hs, mut vs): (Option<Value>, Option<Value>) = (None, None);
    let mut i = 0;
    while i < 3 {
        if let Some(id) = peek_ident(p) {
            let id = id.as_str();
            if id == "circle" || id == "ellipse" {
                if shape.is_some() {
                    return None;
                }
                shape = eat_ident_in(p, &["circle", "ellipse"]);
            } else if ["closest-side", "closest-corner", "farthest-side", "farthest-corner"]
                .contains(&id)
            {
                if size.is_some() {
                    return None;
                }
                size = eat_ident_in(
                    p,
                    &["closest-side", "closest-corner", "farthest-side", "farthest-corner"],
                );
            } else {
                break;
            }
        } else {
            let Some(c) = length_percent(p, ctx, Bound::NonNegative, true) else { break };
            if hs.is_some() {
                return None;
            }
            hs = Some(c);
            if let Some(c) = length_percent(p, ctx, Bound::NonNegative, true) {
                vs = Some(c);
                i += 1;
            }
        }
        i += 1;
    }
    if size.is_some() && hs.is_some() {
        return None;
    }
    if shape == Some("circle") && vs.is_some() {
        return None;
    }
    if shape == Some("ellipse") && hs.is_some() && vs.is_none() {
        return None;
    }
    if vs.is_none() && hs.as_ref().is_some_and(is_percent) {
        return None;
    }
    if hs.iter().chain(vs.iter()).any(is_length_function) {
        return None;
    }
    let mut pos = None;
    if eat_ident(p, "at") {
        pos = Some(position(p, ctx)?);
    }
    if space.is_none() {
        space = interpolation_space(p, ctx).ok()?;
    }
    if (shape.is_some() || size.is_some() || hs.is_some() || pos.is_some() || space.is_some())
        && !comma(p)
    {
        return None;
    }
    let mut head = Vec::new();
    if shape.is_some_and(|s| s != "ellipse") && (size.is_some() || hs.is_none()) {
        head.push(kw("circle"));
    }
    if let Some(s) = size.filter(|s| *s != "farthest-corner") {
        head.push(kw(s));
    } else if let Some(h) = hs {
        head.push(h);
        head.extend(vs);
    }
    position_parts(&pos, &mut head);
    let st = stops(p, ctx, length_or_percent, true)?;
    finish(if repeating { "repeating-radial-gradient" } else { "radial-gradient" }, head, &space, st)
}

fn conic(p: &mut P, ctx: &Context, repeating: bool) -> R<Value> {
    let mut space = interpolation_space(p, ctx).ok()?;
    let from = if eat_ident(p, "from") { Some(angle(p)?) } else { None };
    let mut pos = None;
    if eat_ident(p, "at") {
        pos = Some(position(p, ctx)?);
    }
    if space.is_none() {
        space = interpolation_space(p, ctx).ok()?;
    }
    if (from.is_some() || pos.is_some() || space.is_some()) && !comma(p) {
        return None;
    }
    let mut head = Vec::new();
    if let Some(a) = from.filter(|a| !matches!(degrees(a), Some(d) if d == 0.0)) {
        head.push(kw("from"));
        head.push(a);
    }
    position_parts(&pos, &mut head);
    let st = stops(p, ctx, angle_or_percent, true)?;
    finish(if repeating { "repeating-conic-gradient" } else { "conic-gradient" }, head, &space, st)
}

fn fk(name: &str) -> Option<K> {
    K::from_name(name)
}

/// `ConsumeLinearGradient` для `-webkit-linear-gradient()` (`kCSSPrefixedLinearGradient`):
/// без `to`, умолчание — `top`; пространство разбирается, но не сериализуется.
fn prefixed_linear(p: &mut P, ctx: &Context, repeating: bool) -> R<Value> {
    let mut space = interpolation_space(p, ctx).ok()?;
    let mut expect_comma = true;
    let ang = angle(p);
    let (mut x, mut y) = (None, None);
    if ang.is_none() {
        x = eat_ident_in(p, &["left", "right"]);
        y = eat_ident_in(p, &["bottom", "top"]);
        if x.is_none() && y.is_none() {
            y = Some("top");
            expect_comma = false;
        } else if x.is_none() {
            x = eat_ident_in(p, &["left", "right"]);
        }
    }
    if space.is_none() {
        space = interpolation_space(p, ctx).ok()?;
    }
    if space.is_some() {
        expect_comma = true;
    }
    if expect_comma && !comma(p) {
        return None;
    }
    let head = match ang {
        Some(a) => vec![a],
        None => x.into_iter().chain(y).map(kw).collect(),
    };
    let st = stops(p, ctx, length_or_percent, false)?;
    let name = if repeating { "-webkit-repeating-linear-gradient" } else { "-webkit-linear-gradient" };
    finish(name, head, &None, st)
}

/// `ConsumeOneOrTwoValuedPosition`; `Err` — недопустимо, `Ok(None)` — позиции нет.
pub(super) fn one_or_two_position(p: &mut P, ctx: &Context) -> Option<(Value, Value)> {
    let (mut h, mut v) = (false, false);
    let v1 = pos_component(p, ctx, &mut h, &mut v)?;
    if !matches!(v1, Value::Ident(_)) {
        h = true;
    }
    if v && length_or_percent(p, ctx).is_some() {
        return None;
    }
    match pos_component(p, ctx, &mut h, &mut v) {
        None => Some(from_one(v1)),
        Some(v2) => Some(from_two(v1, v2)),
    }
}

/// `ConsumeDeprecatedRadialGradient` (`-webkit-radial-gradient()`).
fn prefixed_radial(p: &mut P, ctx: &Context, repeating: bool) -> R<Value> {
    let pos = one_or_two_position(p, ctx);
    if pos.is_some() && !comma(p) {
        return None;
    }
    const SHAPES: &[&str] = &["circle", "ellipse"];
    let mut shape = eat_ident_in(p, SHAPES);
    let size = eat_ident_in(
        p,
        &["closest-side", "closest-corner", "farthest-side", "farthest-corner", "contain", "cover"],
    );
    if shape.is_none() {
        shape = eat_ident_in(p, SHAPES);
    }
    let mut sizes = None;
    if shape.is_none() && size.is_none() {
        if let Some(h) = length_percent(p, ctx, Bound::NonNegative, true) {
            let v = length_percent(p, ctx, Bound::NonNegative, true)?;
            comma(p);
            sizes = Some((h, v));
        }
    } else {
        comma(p);
    }
    let mut head = Vec::new();
    match pos {
        Some((x, y)) => head.push(Value::List(Sep::Space, vec![x, y])),
        None => head.push(kw("center")),
    }
    let mut extra = None;
    if shape.is_some() || size.is_some() {
        extra = Some(Value::List(
            Sep::Space,
            vec![kw(shape.unwrap_or("ellipse")), kw(size.unwrap_or("cover"))],
        ));
    } else if let Some((h, v)) = sizes {
        extra = Some(Value::List(Sep::Space, vec![h, v]));
    }
    let mut st = stops(p, ctx, length_or_percent, false)?;
    if let Some(e) = extra {
        st.insert(0, e);
    }
    let name = if repeating { "-webkit-repeating-radial-gradient" } else { "-webkit-radial-gradient" };
    finish(name, head, &None, st)
}

/// `ConsumeDeprecatedGradientPoint`.
fn deprecated_point(p: &mut P, horizontal: bool) -> R<Value> {
    if peek_ident(p).is_some() {
        let pct = |n: f64| Some(Value::Numeric(n, Unit::Percent));
        let (lo, hi) = if horizontal { ("left", "right") } else { ("top", "bottom") };
        return match eat_ident_in(p, &[lo, hi, "center"])? {
            s if s == lo => pct(0.0),
            s if s == hi => pct(100.0),
            _ => pct(50.0),
        };
    }
    percent(p, Bound::All).or_else(|| number(p, Bound::All))
}

fn point_pair(p: &mut P) -> R<Value> {
    let x = deprecated_point(p, true)?;
    let y = deprecated_point(p, false)?;
    Some(Value::List(Sep::Space, vec![x, y]))
}

/// `ConsumeDeprecatedGradientColorStop` + `AppendCSSTextForDeprecatedColorStops`.
fn deprecated_stop(p: &mut P, ctx: &Context) -> R<Value> {
    p.try_parse(|p| {
        let name = match p.next().map_err(|_| ())? {
            Token::Function(f) => f.to_ascii_lowercase(),
            _ => return Err(()),
        };
        if !matches!(name.as_str(), "from" | "to" | "color-stop") {
            return Err(());
        }
        p.parse_nested_block(|p| {
            let offset = match name.as_str() {
                "from" => 0.0,
                "to" => 1.0,
                _ => {
                    let o = number_or_percent(p).ok_or_else(|| cssparser::ParseError::<()>::custom(()))?;
                    if !comma(p) {
                        return Err(cssparser::ParseError::<()>::custom(()));
                    }
                    let c = deprecated_color(p, ctx).ok_or_else(|| cssparser::ParseError::<()>::custom(()))?;
                    if !p.is_exhausted() {
                        return Err(cssparser::ParseError::<()>::custom(()));
                    }
                    let known = match o.clone() {
                        Value::Numeric(n, _) => Some(n),
                        Value::Math(m) => m.value_if_known(),
                        _ => None,
                    };
                    return Ok(match known {
                        Some(0.0) => Value::Function(fk("from").unwrap(), vec![c]),
                        Some(1.0) => Value::Function(fk("to").unwrap(), vec![c]),
                        _ => Value::Function(fk("color-stop").unwrap(), vec![o, c]),
                    });
                }
            };
            let c = deprecated_color(p, ctx).ok_or_else(|| cssparser::ParseError::<()>::custom(()))?;
            if !p.is_exhausted() {
                return Err(cssparser::ParseError::<()>::custom(()));
            }
            let id = if offset == 0.0 { "from" } else { "to" };
            Ok(Value::Function(fk(id).unwrap(), vec![c]))
        })
        .map_err(|_: cssparser::ParseError<()>| ())
    })
    .ok()
}

fn deprecated_color(p: &mut P, ctx: &Context) -> R<Value> {
    if peek_ident(p).as_deref() == Some("currentcolor") {
        return None;
    }
    color(p, ctx)
}

fn number_or_percent(p: &mut P) -> R<Value> {
    number(p, Bound::All).or_else(|| percent(p, Bound::All))
}

/// `ConsumeDeprecatedGradient` (`-webkit-gradient()`); `repeating` не используется.
fn deprecated(p: &mut P, ctx: &Context, _repeating: bool) -> R<Value> {
    let radial = eat_ident_in(p, &["radial", "linear"])? == "radial";
    if !comma(p) {
        return None;
    }
    let mut args = vec![kw(if radial { "radial" } else { "linear" })];
    args.push(point_pair(p)?);
    if !comma(p) {
        return None;
    }
    if radial {
        args.push(number(p, Bound::NonNegative)?);
        if !comma(p) {
            return None;
        }
    }
    args.push(point_pair(p)?);
    if radial {
        if !comma(p) {
            return None;
        }
        args.push(number(p, Bound::NonNegative)?);
    }
    while comma(p) {
        args.push(deprecated_stop(p, ctx)?);
    }
    Some(Value::Function(fk("-webkit-gradient")?, args))
}

/// `ConsumeGeneratedImage` для градиентов; иначе позиция не меняется.
pub(super) fn gradient(p: &mut P, ctx: &Context) -> R<Value> {
    p.try_parse(|p| {
        let name = match p.next().map_err(|_| ())? {
            Token::Function(f) => f.to_ascii_lowercase(),
            _ => return Err(()),
        };
        let f: fn(&mut P, &Context, bool) -> R<Value> = match name.as_str() {
            "-webkit-linear-gradient" | "-webkit-repeating-linear-gradient" => prefixed_linear,
            "-webkit-radial-gradient" | "-webkit-repeating-radial-gradient" => prefixed_radial,
            "-webkit-gradient" => deprecated,
            "linear-gradient" | "repeating-linear-gradient" => linear,
            "radial-gradient" | "repeating-radial-gradient" => radial,
            "conic-gradient" | "repeating-conic-gradient" => conic,
            _ => return Err(()),
        };
        let repeating = name.starts_with("repeating-") || name.starts_with("-webkit-repeating-");
        p.parse_nested_block(|p| {
            f(p, ctx, repeating)
                .filter(|_| p.is_exhausted())
                .ok_or_else(|| cssparser::ParseError::<()>::custom(()))
        })
        .map_err(|_| ())
    })
    .ok()
}
