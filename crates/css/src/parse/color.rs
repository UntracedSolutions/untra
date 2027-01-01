// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/, файлы под BSD):
//   core/css/properties/css_color_function_parser.cc (ColorFunctionParser, разбор каналов,
//     MakePerColorSpaceAdjustments, ConsumeRelativeAlphaFunction)
//   core/css/properties/css_parsing_utils.cc (ConsumeColor, ConsumeColorMixFunction,
//     ConsumeColorInterpolationSpace)
//   core/css/css_color_mix_value.cc (CustomCSSText, PercentageValuesForSerialization)
//   core/css/css_relative_color_value.cc, css_alpha_color_value.cc (CustomCSSText)
//   core/css/css_unresolved_color_value.cc (ProcessChannelValue, AppendChannel, CustomCSSText)
//   core/css/color_function.h (процентные базы каналов)
// Сериализация цвета (`platform/graphics/color.cc`, LGPL/Apple) не переносится: вид строки
// следует CSS Color 4 §15 и наблюдаемому поведению Chrome (`rgb()` для устаревших пространств,
// `color(<space> …)` и `lab()`/`oklch()` для прочих, `%.6g` для чисел).

//! `<color>`: `#hex`, слова, `rgb()`/`hsl()`/`hwb()`/`lab()`/`lch()`/`oklab()`/`oklch()`/
//! `color()`, относительный синтаксис (`from`), `color-mix()`, `light-dark()`, `alpha(from …)`.
//! Относительные цвета и `color-mix()` не вычисляются при разборе, как в Blink: хранятся как
//! `Value::Function` со структурой исходной функции.

use cssparser::{ParseError, Token};

use super::{Bound, Context, P, R, ident, is_color_keyword, percent};
use crate::calc::CalcCategory;
use crate::keywords::ValueId as K;
use crate::value::{Rgba, Sep, Unit, Value};

/// Глубина вложенности цветов (`color-mix()` в `color-mix()`).
const MAX_DEPTH: u32 = 64;

type Names = &'static [&'static str];

fn k(name: &str) -> K {
    K::from_name(name).unwrap_or_else(|| panic!("unknown keyword {name}"))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Space {
    /// `rgb()` — `kSRGBLegacy`.
    Rgb,
    Hsl,
    Hwb,
    Lab,
    Lch,
    Oklab,
    Oklch,
    /// `color(<predefined-rgb>)`: `srgb`, `srgb-linear`, `display-p3`, `display-p3-linear`,
    /// `a98-rgb`, `prophoto-rgb`, `rec2020`, `rec2100-linear`.
    Pre(&'static str),
    /// `color(xyz-d50|xyz-d65)`.
    Xyz(&'static str),
}

const PREDEFINED: &[&str] = &[
    "srgb",
    "srgb-linear",
    "display-p3",
    "display-p3-linear",
    "a98-rgb",
    "prophoto-rgb",
    "rec2020",
    "rec2100-linear",
];

impl Space {
    /// `ColorSpaceToString`.
    fn name(self) -> &'static str {
        match self {
            Space::Rgb => "rgb",
            Space::Hsl => "hsl",
            Space::Hwb => "hwb",
            Space::Lab => "lab",
            Space::Lch => "lch",
            Space::Oklab => "oklab",
            Space::Oklch => "oklch",
            Space::Pre(n) | Space::Xyz(n) => n,
        }
    }

    /// Пишется как `color(<space> …)` (`IsPredefinedColorSpace`).
    fn is_color_function(self) -> bool {
        matches!(self, Space::Pre(_) | Space::Xyz(_))
    }

    /// Имена каналов для относительного синтаксиса и процентные базы (`ColorFunction::Metadata`);
    /// `NaN` — процент не применим.
    fn channels(self) -> ([&'static str; 3], [f64; 3]) {
        match self {
            Space::Rgb => (["r", "g", "b"], [255.0; 3]),
            Space::Pre(_) => (["r", "g", "b"], [1.0; 3]),
            Space::Xyz(_) => (["x", "y", "z"], [1.0; 3]),
            Space::Lab => (["l", "a", "b"], [100.0, 125.0, 125.0]),
            Space::Oklab => (["l", "a", "b"], [1.0, 0.4, 0.4]),
            Space::Lch => (["l", "c", "h"], [100.0, 150.0, f64::NAN]),
            Space::Oklch => (["l", "c", "h"], [1.0, 0.4, f64::NAN]),
            Space::Hsl => (["h", "s", "l"], [f64::NAN, 100.0, 100.0]),
            Space::Hwb => (["h", "w", "b"], [f64::NAN, 100.0, 100.0]),
        }
    }

    /// Ключевые слова каналов вместе с `alpha`.
    fn channel_keywords(self) -> &'static [&'static str] {
        match self {
            Space::Rgb | Space::Pre(_) => &["r", "g", "b", "alpha"],
            Space::Xyz(_) => &["x", "y", "z", "alpha"],
            Space::Lab | Space::Oklab => &["l", "a", "b", "alpha"],
            Space::Lch | Space::Oklch => &["l", "c", "h", "alpha"],
            Space::Hsl => &["h", "s", "l", "alpha"],
            Space::Hwb => &["h", "w", "b", "alpha"],
        }
    }

    fn is_hue(self, i: usize) -> bool {
        match self {
            Space::Hsl | Space::Hwb => i == 0,
            Space::Lch | Space::Oklch => i == 2,
            _ => false,
        }
    }

    fn is_lab_family(self) -> bool {
        matches!(self, Space::Lab | Space::Lch | Space::Oklab | Space::Oklch)
    }
}

/// `ColorSpaceFromColorSpaceArgument`.
fn color_space_argument(id: K, ctx: &Context) -> Option<Space> {
    let name = match id.name() {
        "xyz" | "xyz-d65" => return Some(Space::Xyz("xyz-d65")),
        "xyz-d50" => return Some(Space::Xyz("xyz-d50")),
        "rec2100-linear" if !(ctx.enabled)("ColorSpaceRec2100Linear") => return None,
        "display-p3-linear" if !(ctx.enabled)("ColorSpaceDisplayP3Linear") => return None,
        n => n,
    };
    PREDEFINED.iter().copied().find(|p| *p == name).map(Space::Pre)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    None,
    Number,
    Percent,
    Relative,
}

/// Канал: тип, исходное значение (для текста) и число (число, градусы или проценты).
struct Chan {
    kind: Kind,
    val: Value,
    lit: Option<f64>,
}

fn angle_degrees(v: f64, unit: &str) -> Option<f64> {
    Some(match unit {
        "deg" => v,
        "rad" => v.to_degrees(),
        "grad" => v * 0.9,
        "turn" => v * 360.0,
        _ => return None,
    })
}

fn math_chan(p: &mut P, cats: &[CalcCategory], kind: Kind, names: Names) -> R<Chan> {
    let val = crate::calc::parse_with_channels(
        p,
        true,
        crate::calc::ValueRange::All,
        &|c| cats.contains(&c),
        names,
    )
    .map(|m| {
        // Ключевое слово канала в `Math` не должно попадать к странице (Typed OM): такое
        // выражение хранится текстом.
        if m.is_opaque() { Value::Unparsed(m.css_text()) } else { Value::Math(Box::new(m)) }
    })?;
    let lit = match &val {
        Value::Math(m) => m.literal().map(|(v, _)| v),
        _ => None,
    };
    Some(Chan { kind, val, lit })
}

fn number_chan(p: &mut P, names: Names) -> R<Chan> {
    // Число токена Blink — `double` (`CSSParserToken::NumericValue`), у `cssparser` — `f32`; точное
    // значение берётся из исходного текста токена (`0.9 * 255` → 229.5 → 230, а не 229).
    p.try_parse(|p| {
        let start = p.position();
        match *p.next().map_err(|_| ())? {
            Token::Number { value, .. } => {
                let v = p
                    .slice_from(start)
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|d| d.is_finite() && (*d as f32) == value)
                    .unwrap_or_else(|| f64::from(value));
                Ok(Chan { kind: Kind::Number, val: Value::Numeric(v, Unit::Number), lit: Some(v) })
            }
            _ => Err(()),
        }
    })
    .ok()
    .or_else(|| math_chan(p, &[CalcCategory::Number], Kind::Number, names))
}

fn percent_chan(p: &mut P, names: Names) -> R<Chan> {
    p.try_parse(|p| match *p.next().map_err(|_| ())? {
        Token::Percentage { unit_value, .. } => {
            let v = f64::from(unit_value) * 100.0;
            Ok(Chan { kind: Kind::Percent, val: Value::Numeric(v, Unit::Percent), lit: Some(v) })
        }
        _ => Err(()),
    })
    .ok()
    .or_else(|| math_chan(p, &[CalcCategory::Percent], Kind::Percent, names))
}

fn angle_chan(p: &mut P, names: Names) -> R<Chan> {
    p.try_parse(|p| match *p.next().map_err(|_| ())? {
        Token::Dimension { value, ref unit, .. } => {
            let u = Unit::from_dimension(unit).ok_or(())?;
            let Unit::Angle(name) = u else { return Err(()) };
            let v = f64::from(value);
            Ok(Chan {
                kind: Kind::Number,
                val: Value::Numeric(v, u),
                lit: Some(angle_degrees(v, name).ok_or(())?),
            })
        }
        _ => Err(()),
    })
    .ok()
    .or_else(|| math_chan(p, &[CalcCategory::Angle], Kind::Number, names))
}

/// Ключевое слово канала относительного цвета (`color_channel_map`).
fn relative_chan(p: &mut P, names: Names) -> R<Chan> {
    p.try_parse(|p| {
        let s = p.expect_ident().map_err(|_| ())?;
        let lower = s.to_ascii_lowercase();
        if !names.contains(&lower.as_str()) {
            return Err(());
        }
        Ok(Chan { kind: Kind::Relative, val: Value::Ident(k(&lower)), lit: None })
    })
    .ok()
}

fn none_chan(p: &mut P) -> R<Chan> {
    p.try_parse(|p| p.expect_ident_matching("none"))
        .ok()
        .map(|()| Chan { kind: Kind::None, val: Value::Ident(k("none")), lit: None })
}

/// `ConsumeChannel`.
fn channel(p: &mut P, sp: Space, i: usize, names: Names) -> R<Chan> {
    if let Some(c) = none_chan(p) {
        return Some(c);
    }
    if sp.is_hue(i) {
        return angle_chan(p, names).or_else(|| number_chan(p, names)).or_else(|| {
            if names.is_empty() { None } else { relative_chan(p, names) }
        });
    }
    number_chan(p, names)
        .or_else(|| percent_chan(p, names))
        .or_else(|| if names.is_empty() { None } else { relative_chan(p, names) })
}

/// `ConsumeAlpha`.
fn alpha_chan(p: &mut P, names: Names) -> R<Chan> {
    number_chan(p, names)
        .or_else(|| percent_chan(p, names))
        .or_else(|| none_chan(p))
        .or_else(|| if names.is_empty() { None } else { relative_chan(p, names) })
}

fn f32v(v: f64) -> f64 {
    f64::from(v as f32)
}

fn fmod(a: f64, b: f64) -> f64 {
    a % b
}

/// `MakePerColorSpaceAdjustments` для абсолютных цветов.
fn adjust(sp: Space, legacy: bool, ch: &mut [Option<f64>; 3], alpha: &mut Option<f64>) {
    for (i, c) in ch.iter_mut().enumerate() {
        if let Some(v) = c
            && sp.is_hue(i)
        {
            if !v.is_finite() {
                *v = 0.0;
            }
            *v = fmod(fmod(*v, 360.0) + 360.0, 360.0);
        }
    }
    if sp == Space::Rgb {
        for c in ch.iter_mut().flatten() {
            *c = if v_nonfinite(*c) {
                if *c > 0.0 { 255.0 } else { 0.0 }
            } else {
                c.clamp(0.0, 255.0)
            };
        }
        if legacy && let Some(a) = alpha {
            *a = (*a * 255.0).round() / 255.0;
        }
    }
    if matches!(sp, Space::Hsl | Space::Hwb) {
        for c in ch.iter_mut().skip(1).flatten() {
            let v = *c / 100.0;
            *c = if legacy { v.clamp(0.0, 1.0) } else { v.max(0.0) };
        }
    }
}

fn v_nonfinite(v: f64) -> bool {
    !v.is_finite()
}

/// CSS Color 4 §7.1 (`hslToRgb`), каналы 0–1.
pub(super) fn hsl_to_rgb(h: f64, s: f64, l: f64) -> (f64, f64, f64) {
    let h = h.rem_euclid(360.0);
    let s = s.clamp(0.0, 1.0);
    let l = l.clamp(0.0, 1.0);
    let f = |n: f64| {
        let kk = (n + h / 30.0) % 12.0;
        let a = s * l.min(1.0 - l);
        l - a * (kk - 3.0).min(9.0 - kk).clamp(-1.0, 1.0)
    };
    (f(0.0), f(8.0), f(4.0))
}

/// CSS Color 4 §7.2 (`hwbToRgb`).
fn hwb_to_rgb(h: f64, w: f64, b: f64) -> (f64, f64, f64) {
    if w + b >= 1.0 {
        let g = w / (w + b);
        return (g, g, g);
    }
    let (r, g, bl) = hsl_to_rgb(h, 1.0, 0.5);
    let f = |c: f64| c * (1.0 - w - b) + w;
    (f(r), f(g), f(bl))
}

fn num(v: Option<f64>) -> Value {
    match v {
        None => Value::Ident(k("none")),
        Some(v) => number_value(v),
    }
}

fn number_value(v: f64) -> Value {
    if v.is_nan() {
        Value::Unparsed("calc(NaN)".into())
    } else if v.is_infinite() {
        Value::Unparsed(if v < 0.0 { "calc(-infinity)" } else { "calc(infinity)" }.into())
    } else {
        Value::Numeric(v, Unit::Number)
    }
}

fn pct(v: Option<f64>) -> Value {
    match v {
        None => Value::Ident(k("none")),
        // `param *= 100` в `float`.
        Some(v) => Value::Numeric(f64::from((v as f32) * 100.0), Unit::Percent),
    }
}

/// Функция `name(<body> [/ alpha])`.
fn func(name: &str, body: Vec<Value>, alpha: Option<Value>) -> Value {
    let inner = Value::List(Sep::Space, body);
    let arg = match alpha {
        None => inner,
        Some(a) => Value::List(Sep::Slash, vec![inner, a]),
    };
    Value::Function(k(name), vec![arg])
}

/// Итог разбора абсолютного цвета: значение `Color` (`SerializeAsCSSColor`).
fn finish(sp: Space, ch: [Option<f64>; 3], alpha: Option<f64>) -> Value {
    // `FromColorSpace`: float, альфа в [0, 1], ограничения яркости и насыщенности.
    let mut ch = ch.map(|c| c.map(f32v));
    let alpha = alpha.map(|a| f32v(if a.is_nan() { 0.0 } else { a.clamp(0.0, 1.0) }));
    match sp {
        Space::Lab | Space::Lch => {
            ch[0] = ch[0].map(|v| if v.is_nan() { v } else { v.clamp(0.0, 100.0) });
        }
        Space::Oklab | Space::Oklch => {
            ch[0] = ch[0].map(|v| if v.is_nan() { v } else { v.clamp(0.0, 1.0) });
        }
        _ => {}
    }
    if matches!(sp, Space::Lch | Space::Oklch) {
        ch[1] = ch[1].map(|v| if v.is_nan() { v } else { v.max(0.0) });
    }
    let has_none = ch.iter().any(Option::is_none) || alpha.is_none();
    let a = alpha.unwrap_or(0.0);
    let alpha_out = if alpha.is_none() || a != 1.0 { Some(num(alpha)) } else { None };
    match sp {
        Space::Rgb | Space::Hsl | Space::Hwb if !has_none => {
            let [Some(x), Some(y), Some(z)] = ch else { unreachable!() };
            let (r, g, b) = match sp {
                Space::Rgb => (x, y, z),
                _ => {
                    // `Value::Color` хранит только sRGB (0–255), собственного пространства hsl/hwb
                    // в нём нет, поэтому перевод — при разборе; эпсилон `SerializeLegacyColorAs
                    // CSSColor` (против округления вниз 127.5) вносится здесь же.
                    let (r, g, b) = if sp == Space::Hsl {
                        hsl_to_rgb(x, y, z)
                    } else {
                        hwb_to_rgb(x, y, z)
                    };
                    let e = 1e-7;
                    ((r + e) * 255.0, (g + e) * 255.0, (b + e) * 255.0)
                }
            };
            Value::Color(Rgba { r, g, b, a })
        }
        Space::Rgb => {
            let s = |c: Option<f64>| c.map(|v| f32v(v / 255.0));
            func(
                "color",
                vec![Value::Ident(k("srgb")), num(s(ch[0])), num(s(ch[1])), num(s(ch[2]))],
                alpha_out,
            )
        }
        Space::Hsl | Space::Hwb => {
            func(sp.name(), vec![num(ch[0]), pct(ch[1]), pct(ch[2])], alpha_out)
        }
        Space::Lab | Space::Lch | Space::Oklab | Space::Oklch => {
            func(sp.name(), vec![num(ch[0]), num(ch[1]), num(ch[2])], alpha_out)
        }
        Space::Pre(_) | Space::Xyz(_) => func(
            "color",
            vec![Value::Ident(k(sp.name())), num(ch[0]), num(ch[1]), num(ch[2])],
            alpha_out,
        ),
    }
}

/// `ChannelIsResolvable`.
fn resolvable(c: &Chan, sp: Space) -> bool {
    match &c.val {
        Value::Ident(_) | Value::Numeric(..) => true,
        _ => !sp.is_lab_family() && c.lit.is_some(),
    }
}

/// `ProcessChannelValue` (`css_unresolved_color_value.cc`).
fn process(v: f64, is_pct: bool, sp: Space, i: usize) -> f64 {
    match sp {
        Space::Hsl => {
            if i == 1 {
                v.max(0.0)
            } else {
                v
            }
        }
        Space::Lab => {
            let v = if i == 0 { v.clamp(0.0, 100.0) } else { v };
            if is_pct && i > 0 { v * 125.0 / 100.0 } else { v }
        }
        Space::Oklab => {
            let v = if i == 0 { v.clamp(0.0, 1.0) } else { v };
            if is_pct {
                if i == 0 { v / 100.0 } else { v * 0.4 / 100.0 }
            } else {
                v
            }
        }
        Space::Lch | Space::Oklch => {
            let max = if sp == Space::Lch { 100.0 } else { 1.0 };
            let base = if sp == Space::Lch { 150.0 } else { 0.4 };
            let v = match i {
                0 => v.clamp(0.0, max),
                1 => v.max(0.0),
                _ => v,
            };
            match (is_pct, i) {
                (true, 0) if sp == Space::Oklch => v / 100.0,
                (true, 1) => v * base / 100.0,
                _ => v,
            }
        }
        Space::Rgb | Space::Pre("srgb") => {
            let v = if is_pct { v * 255.0 / 100.0 } else { v };
            v.clamp(0.0, 255.0)
        }
        _ => v,
    }
}

/// `CSSUnresolvedColorValue::CustomCSSText`.
fn unresolved(sp: Space, ch: &[Chan; 3], alpha: Option<&Chan>) -> Value {
    let one = |c: &Chan, i: usize| -> Value {
        match &c.val {
            Value::Numeric(v, u) => {
                Value::Numeric(process(*v, *u == Unit::Percent, sp, i), Unit::Number)
            }
            Value::Math(m) => match (m.literal(), sp) {
                (Some(_), Space::Rgb) => {
                    let v = m.value_if_known().unwrap_or(0.0);
                    Value::Numeric(v.clamp(0.0, 255.0), Unit::Number)
                }
                _ => c.val.clone(),
            },
            v => v.clone(),
        }
    };
    let body: Vec<Value> = ch.iter().enumerate().map(|(i, c)| one(c, i)).collect();
    let alpha_out = alpha.and_then(|a| {
        let known = match &a.val {
            Value::Numeric(v, u) => Some(if *u == Unit::Percent { v / 100.0 } else { *v }),
            Value::Math(m) if sp == Space::Rgb && m.literal().is_some() => {
                m.value_if_known().map(|v| if a.kind == Kind::Percent { v / 100.0 } else { v })
            }
            _ => None,
        };
        match known {
            Some(v) if v.is_finite() && v >= 1.0 => None,
            // `ClampTo<double>(alpha, 0, 1)`: NaN — 0.
            Some(v) => Some(number_value(if v.is_nan() { 0.0 } else { v.clamp(0.0, 1.0) })),
            None => Some(a.val.clone()),
        }
    });
    wrap(sp, body, alpha_out)
}

/// `rgb(…)`/`lab(…)`/`color(<space> …)` вокруг каналов.
fn wrap(sp: Space, mut body: Vec<Value>, alpha: Option<Value>) -> Value {
    if sp.is_color_function() {
        body.insert(0, Value::Ident(k(sp.name())));
        func("color", body, alpha)
    } else {
        func(sp.name(), body, alpha)
    }
}

fn resolve_chan(c: &Chan, base: f64) -> Option<f64> {
    match c.kind {
        Kind::None => None,
        Kind::Number => c.lit,
        Kind::Percent => c.lit.map(|v| (v / 100.0) * base),
        Kind::Relative => None,
    }
}

/// `ConsumeFunctionalSyntaxColor` (после имени функции: тело блока).
fn color_function(f: K, p: &mut P, ctx: &Context, depth: u32) -> R<Value> {
    let mut sp = match f.name() {
        "rgb" | "rgba" => Space::Rgb,
        "hsl" | "hsla" => Space::Hsl,
        "hwb" => Space::Hwb,
        "lab" => Space::Lab,
        "lch" => Space::Lch,
        "oklab" => Space::Oklab,
        "oklch" => Space::Oklch,
        "color" => Space::Rgb,
        _ => return None,
    };
    let origin = if p.try_parse(|p| p.expect_ident_matching("from")).is_ok() {
        Some(color_at(p, ctx, depth + 1)?)
    } else {
        None
    };
    if f.name() == "color" {
        let id = p.try_parse(|p| ident(p, ctx).ok_or(())).ok()?;
        sp = color_space_argument(id, ctx)?;
    }
    let relative = origin.is_some();
    let bases = sp.channels().1;
    let names: Names = if relative { sp.channel_keywords() } else { &[] };
    let mut chans = Vec::with_capacity(3);
    let mut comma = [false; 2];
    for i in 0..3 {
        chans.push(channel(p, sp, i, names)?);
        if let Some(c) = comma.get_mut(i) {
            *c = p.try_parse(|p| p.expect_comma()).is_ok();
        }
    }
    if comma[0] != comma[1] {
        return None;
    }
    let legacy = comma[0];
    let mut has_alpha = false;
    if legacy {
        if relative || !matches!(sp, Space::Rgb | Space::Hsl) || f.name() == "color" {
            return None;
        }
        has_alpha = p.try_parse(|p| p.expect_comma()).is_ok();
    } else if p.try_parse(|p| p.expect_delim('/')).is_ok() {
        has_alpha = true;
    }
    let alpha = if has_alpha { Some(alpha_chan(p, names)?) } else { None };
    if !p.is_exhausted() {
        return None;
    }
    let has_none = chans.iter().any(|c| c.kind == Kind::None)
        || alpha.as_ref().is_some_and(|a| a.kind == Kind::None);
    if legacy {
        if has_none {
            return None;
        }
        match sp {
            Space::Rgb => {
                let pcts = chans.iter().filter(|c| c.kind == Kind::Percent).count();
                if pcts != 0 && pcts != 3 {
                    return None;
                }
            }
            _ => {
                if chans[1..].iter().any(|c| c.kind == Kind::Number) {
                    return None;
                }
            }
        }
    }
    let ch: [Chan; 3] = chans.try_into().ok()?;
    if let Some(origin) = origin {
        let mut body = vec![Value::Ident(k("from")), origin];
        if sp.is_color_function() {
            body.push(Value::Ident(k(sp.name())));
        }
        body.extend(ch.iter().map(|c| c.val.clone()));
        return Some(wrap_relative(sp, body, alpha.map(|a| a.val)));
    }
    let all_resolvable = ch.iter().all(|c| resolvable(c, sp))
        && alpha.as_ref().is_none_or(|a| resolvable(a, sp));
    if !all_resolvable {
        let one = Chan { kind: Kind::Number, val: Value::Numeric(1.0, Unit::Number), lit: Some(1.0) };
        return Some(unresolved(sp, &ch, Some(alpha.as_ref().unwrap_or(&one))));
    }
    let mut vals: [Option<f64>; 3] = std::array::from_fn(|i| resolve_chan(&ch[i], bases[i]));
    let mut a = match &alpha {
        None => Some(1.0),
        Some(c) => match c.kind {
            Kind::None => None,
            Kind::Number => c.lit.map(|v| v.clamp(0.0, 1.0)),
            _ => c.lit.map(|v| (v / 100.0).clamp(0.0, 1.0)),
        },
    };
    adjust(sp, legacy, &mut vals, &mut a);
    Some(finish(sp, vals, a))
}

/// Относительный цвет: `rgb(from … r g b / a)`, `color(from … srgb …)`.
fn wrap_relative(sp: Space, mut body: Vec<Value>, alpha: Option<Value>) -> Value {
    // Имя пространства `color()` уже в теле (после origin).
    let name = if sp.is_color_function() { "color" } else { sp.name() };
    let inner = Value::List(Sep::Space, std::mem::take(&mut body));
    let arg = match alpha {
        None => inner,
        Some(a) => Value::List(Sep::Slash, vec![inner, a]),
    };
    Value::Function(k(name), vec![arg])
}

/// `alpha(from <color> / <alpha>)` (`ConsumeRelativeAlphaFunction`, `CSSAlphaColorFunctionRequiresAlpha`).
fn alpha_function(p: &mut P, ctx: &Context, depth: u32) -> R<Value> {
    p.try_parse(|p| p.expect_ident_matching("from")).ok()?;
    let origin = color_at(p, ctx, depth + 1)?;
    p.try_parse(|p| p.expect_delim('/')).ok()?;
    let a = alpha_chan(p, &["alpha"])?;
    if !p.is_exhausted() {
        return None;
    }
    let inner = Value::List(Sep::Space, vec![Value::Ident(k("from")), origin]);
    Some(Value::Function(k("alpha"), vec![Value::List(Sep::Slash, vec![inner, a.val])]))
}

const HUE_SPACES: &[&str] = &["hsl", "hwb", "lch", "oklch"];
const MIX_SPACES: &[&str] = &[
    "xyz", "xyz-d50", "xyz-d65", "srgb-linear", "display-p3", "display-p3-linear", "a98-rgb",
    "prophoto-rgb", "rec2020", "rec2100-linear", "lab", "oklab", "lch", "oklch", "srgb", "hsl",
    "hwb",
];

/// `ConsumeColorInterpolationSpace`: `(пространство, метод оттенка)` как слова для вывода;
/// `Some(None)` — слова `in` нет, `None` — ошибка.
pub(super) fn interpolation(p: &mut P, ctx: &Context) -> Option<Option<(&'static str, &'static str)>> {
    if p.try_parse(|p| p.expect_ident_matching("in")).is_err() {
        return Some(None);
    }
    let id = p.try_parse(|p| ident(p, ctx).ok_or(())).ok()?;
    let name = MIX_SPACES.iter().copied().find(|n| *n == id.name())?;
    if (name == "display-p3-linear" && !(ctx.enabled)("ColorSpaceDisplayP3Linear"))
        || (name == "rec2100-linear" && !(ctx.enabled)("ColorSpaceRec2100Linear"))
    {
        return None;
    }
    let out = if name == "xyz" { "xyz-d65" } else { name };
    let mut method = "shorter";
    if HUE_SPACES.contains(&name) {
        let m = p.try_parse(|p| {
            let s = p.expect_ident().map_err(|_| ())?.to_ascii_lowercase();
            ["shorter", "longer", "increasing", "decreasing"]
                .into_iter()
                .find(|m| *m == s)
                .ok_or(())
        });
        if let Ok(m) = m {
            method = m;
            p.try_parse(|p| p.expect_ident_matching("hue")).ok()?;
        }
    }
    Some(Some((out, method)))
}

/// `Color::SerializeInterpolationSpace`: `in <пространство>`; `shorter hue` не выводится.
pub(super) fn interpolation_words(space: &str, method: &str) -> Value {
    let mut words = vec![Value::Ident(k("in")), Value::Ident(k(space))];
    if HUE_SPACES.contains(&space) && method != "shorter" {
        words.push(Value::Ident(k(method)));
        words.push(Value::Ident(k("hue")));
    }
    Value::List(Sep::Space, words)
}

/// Цвет с необязательным процентом до или после (`ConsumeColorMixFunction`).
fn mix_item(p: &mut P, ctx: &Context, depth: u32) -> R<(Value, Option<Value>)> {
    let mut c = color_at(p, ctx, depth + 1);
    let pc = percent(p, Bound::All);
    if c.is_none() {
        // Без процента позиция не сдвинулась: второй разбор того же цвета даст то же «нет» —
        // он удваивал время на каждый уровень вложенности (2^d).
        pc.as_ref()?;
        c = Some(color_at(p, ctx, depth + 1)?);
    }
    if let Some(Value::Numeric(v, _)) = &pc
        && !(0.0..=100.0).contains(v)
    {
        return None;
    }
    Some((c?, pc))
}

fn color_mix(p: &mut P, ctx: &Context, depth: u32) -> R<Value> {
    let interp = interpolation(p, ctx)?;
    if interp.is_some() && p.try_parse(|p| p.expect_comma()).is_err() {
        return None;
    }
    let (c1, p1) = mix_item(p, ctx, depth)?;
    p.try_parse(|p| p.expect_comma()).ok()?;
    let (c2, p2) = mix_item(p, ctx, depth)?;
    if !p.is_exhausted() {
        return None;
    }
    let mut args = Vec::new();
    if let Some((space, method)) = interp
        && !(space == "oklab" && method == "shorter")
    {
        args.push(interpolation_words(space, method));
    }
    let (s1, s2) = serialized_percents(p1, p2);
    for (c, s) in [(c1, s1), (c2, s2)] {
        args.push(match s {
            Some(s) => Value::List(Sep::Space, vec![c, s]),
            None => c,
        });
    }
    Some(Value::Function(k("color-mix"), args))
}

/// `PercentageValuesForSerialization`.
pub(super) fn serialized_percents(p1: Option<Value>, p2: Option<Value>) -> (Option<Value>, Option<Value>) {
    let lit = |v: &Option<Value>| match v {
        Some(Value::Numeric(n, _)) => Some(*n),
        _ => None,
    };
    let rest = |v: f64| Some(Value::Numeric(100.0 - v, Unit::Percent));
    if let Some(a) = lit(&p1) {
        if a == 50.0 {
            if p2.is_none() || lit(&p2) == Some(50.0) {
                return (None, None);
            }
        } else if p2.is_none() {
            return (p1, rest(a));
        }
    } else if p1.is_none()
        && let Some(b) = lit(&p2)
    {
        if b == 50.0 {
            return (None, None);
        }
        return (rest(b), p2);
    }
    (p1, p2)
}

/// `ConsumeColor`.
pub(super) fn color(p: &mut P, ctx: &Context) -> R<Value> {
    color_at(p, ctx, 0)
}

fn color_at(p: &mut P, ctx: &Context, depth: u32) -> R<Value> {
    if depth > MAX_DEPTH {
        return None;
    }
    // `SystemAccentColorAllowed`: `accentcolor`/`accentcolortext` — только с флагом.
    let keyword = |i: K| {
        is_color_keyword(i)
            && (!matches!(i, K::Accentcolor | K::Accentcolortext)
                || (ctx.enabled)("CSSAccentColorKeyword"))
    };
    if let Ok(id) = p.try_parse(|p| ident(p, ctx).filter(|&i| keyword(i)).ok_or(())) {
        return Some(Value::Ident(id));
    }
    p.try_parse(|p| {
        let t = p.next().map_err(|_| ())?.clone();
        match t {
            Token::Hash(ref h) | Token::IDHash(ref h) => hex(h).map(Value::Color).ok_or(()),
            Token::Function(ref name) => {
                let f = K::from_name(name).ok_or(())?;
                p.parse_nested_block(|p| {
                    let v = match f.name() {
                        "color-mix" => color_mix(p, ctx, depth),
                        "alpha" => alpha_function(p, ctx, depth),
                        "light-dark" => light_dark(p, ctx, depth),
                        _ => color_function(f, p, ctx, depth),
                    };
                    v.ok_or_else(|| ParseError::<()>::custom(()))
                })
                .map_err(|_| ())
            }
            _ => Err(()),
        }
    })
    .ok()
}

/// Аргументы `light-dark(<color>, <color>)`.
fn light_dark(p: &mut P, ctx: &Context, depth: u32) -> R<Value> {
    light_dark_args(p, |p| color_at(p, ctx, depth + 1))
}

/// `ConsumeLightDark`: пара значений разбора `part` внутри функции.
fn light_dark_args(p: &mut P, mut part: impl FnMut(&mut P) -> R<Value>) -> R<Value> {
    let a = part(p)?;
    p.try_parse(|p| p.expect_comma()).ok()?;
    let b = part(p)?;
    if !p.is_exhausted() {
        return None;
    }
    Some(Value::Function(K::LightDark, vec![a, b]))
}

/// `light-dark()` со значениями разбора `part` (изображения).
pub(super) fn light_dark_of(p: &mut P, depth: u32, part: impl FnMut(&mut P) -> R<Value>) -> R<Value> {
    if depth > MAX_DEPTH || !super::peek_function(p, K::LightDark) {
        return None;
    }
    p.try_parse(|p| {
        p.expect_function().map_err(|_| ())?;
        p.parse_nested_block(|p| light_dark_args(p, part).ok_or_else(|| ParseError::<()>::custom(())))
            .map_err(|_| ())
    })
    .ok()
}

fn hex(h: &str) -> R<Rgba> {
    let d: Vec<f64> = h
        .chars()
        .map(|c| c.to_digit(16).map(f64::from))
        .collect::<Option<_>>()?;
    let (r, g, b, a) = match d.len() {
        3 | 4 => (d[0] * 17.0, d[1] * 17.0, d[2] * 17.0, d.get(3).map_or(255.0, |v| v * 17.0)),
        6 | 8 => (
            d[0] * 16.0 + d[1],
            d[2] * 16.0 + d[3],
            d[4] * 16.0 + d[5],
            if d.len() == 8 { d[6] * 16.0 + d[7] } else { 255.0 },
        ),
        _ => return None,
    };
    Some(Rgba { r, g, b, a: a / 255.0 })
}
