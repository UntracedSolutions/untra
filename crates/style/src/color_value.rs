// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/core/css/, файлы под BSD):
//   resolver/style_builder_converter.cc (ResolveColorValueImpl :2925, ResolveColorValue :3054),
//   style_color.cc (ResolveColorChannel :60, ToChannelValue :134, UnresolvedAlphaColor::Resolve
//     :244, UnresolvedColorMix::Resolve :325, UnresolvedRelativeColor::Resolve :392,
//     StyleColor::Resolve :480),
//   css_color_mix_value.cc (NormalizePercentages :14),
//   css_unresolved_color_value.cc (Resolve :257),
//   properties/css_color_function_parser.cc (MakePerColorSpaceAdjustments :333),
//   color_function.h (ColorFunction::Metadata).

//! Цветовые значения: что становится цветом при вычислении, а что — при использовании.
//!
//! При вычислении (`compute`, `ResolveColorValue`) цветом становится всё, что не зависит от
//! `currentcolor`: имена, слова документа, `light-dark()`, `color-mix()`, относительные цвета,
//! `alpha()`, каналы с `calc()`. Системное слово — цвет по схеме самого элемента, поэтому
//! наследник с другой схемой получает готовый цвет. Функция с `currentcolor` остаётся функцией с
//! вычисленными частями. При использовании (`used`,
//! `StyleColor::Resolve`) от них берётся цвет — по схеме элемента и его `color`.
//!
//! Без цвета (`None`) остаются только слова документа, чьё значение не задано (`link_colors`), и
//! каналы с `sibling-index()`/`sibling-count()`, которых `style` не считает ни у одного свойства.

use std::fmt::Write as _;

use css::{CalcCategory, Context, PropertyId, Rgba, Sep, Syntax, Unit, Value, ValueId};

use crate::ComputedStyle;
use crate::color::{Color, Hue, Space};
use crate::link_colors::{DocumentColors, LinkColors, SelectionColors, ThemeColors};
use crate::system_color::default_word;
use crate::values::{Bases, evaluate, factor};

/// Среда вычисления цвета элемента.
pub(crate) struct Env<'a> {
    /// Используемая цветовая схема — тёмная.
    pub dark: bool,
    /// Цвет слов документа (`-webkit-link`…) в этой схеме.
    pub keyword: &'a dyn Fn(ValueId) -> Option<Value>,
    /// Базы относительных длин в каналах; `None` — значение уже вычислено.
    pub bases: Option<&'a Bases<'a>>,
}

/// Почему значение — ещё не цвет.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Pending {
    /// Зависит от `currentcolor`.
    Current,
    /// Цвет слова или число в канале неизвестны; либо значение — не цвет.
    Unknown,
}

pub(crate) type Known<T> = Result<T, Pending>;

/// Цветовая функция CSS (кроме `light-dark()`).
pub(crate) fn is_color_function(f: ValueId) -> bool {
    matches!(
        f.name(),
        "color-mix" | "alpha" | "color" | "rgb" | "rgba" | "hsl" | "hsla" | "hwb" | "lab" | "oklab" | "lch" | "oklch"
    )
}

/// `ShouldConvertLegacyColorSpaceToSRGB`: `color-mix()`, `alpha()` и относительный цвет.
fn converts_legacy(v: &Value) -> bool {
    match v {
        Value::Function(f, args) => {
            matches!(f.name(), "color-mix" | "alpha") || is_color_function(*f) && origin(args).is_some()
        }
        _ => false,
    }
}

/// Тело функции `name(<тело> [/ альфа])`.
fn body(args: &[Value]) -> Option<(&[Value], Option<&Value>)> {
    match args {
        [Value::List(Sep::Space, l)] => Some((l, None)),
        [Value::List(Sep::Slash, l)] => match l.as_slice() {
            [Value::List(Sep::Space, l), alpha] => Some((l, Some(alpha))),
            _ => None,
        },
        _ => None,
    }
}

/// Исходный цвет относительного (`from <цвет>`).
fn origin(args: &[Value]) -> Option<&Value> {
    match body(args)?.0 {
        [Value::Ident(from), origin, ..] if from.name() == "from" => Some(origin),
        _ => None,
    }
}

/// `ColorFunction::Metadata`: слова каналов и базы процентов; у оттенка процента нет
/// (`ToChannelValue`: вместо `NaN` — предел `float`).
fn metadata(space: Space) -> ([&'static str; 3], [f32; 3]) {
    match space {
        Space::Legacy => (["r", "g", "b"], [255.0; 3]),
        Space::XyzD50 | Space::XyzD65 => (["x", "y", "z"], [1.0; 3]),
        Space::Lab => (["l", "a", "b"], [100.0, 125.0, 125.0]),
        Space::Oklab => (["l", "a", "b"], [1.0, 0.4, 0.4]),
        Space::Lch => (["l", "c", "h"], [100.0, 150.0, f32::MAX]),
        Space::Oklch => (["l", "c", "h"], [1.0, 0.4, f32::MAX]),
        Space::Hsl => (["h", "s", "l"], [f32::MAX, 100.0, 100.0]),
        Space::Hwb => (["h", "w", "b"], [f32::MAX, 100.0, 100.0]),
        _ => (["r", "g", "b"], [1.0; 3]),
    }
}

/// Слова каналов со значениями исходного цвета (`None` — `none`).
type Keywords<'a> = [(&'a str, Option<f32>)];

/// Разбор `Context` для каналов: выражение уже принято разбором свойства.
const CHANNEL: Context<'static> = Context { enabled: &|_| true, ua_sheet: false, quirks: false };

impl Env<'_> {
    /// Число канала: `none` — `Ok(None)`. `base` — база процента.
    fn channel(&self, v: &Value, keywords: &Keywords<'_>, base: f32) -> Known<Option<f64>> {
        let percent = |p: f64| p / 100.0 * f64::from(base);
        let keyword = |name: &str| keywords.iter().find(|(k, _)| *k == name).map(|(_, v)| *v);
        Ok(Some(match v {
            Value::Ident(ValueId::None) => return Ok(None),
            Value::Ident(id) => return keyword(id.name()).map(|v| v.map(f64::from)).ok_or(Pending::Unknown),
            Value::Numeric(n, Unit::Number | Unit::Integer) => *n,
            Value::Numeric(p, Unit::Percent) => percent(*p),
            Value::Numeric(a, Unit::Angle(unit)) => match *unit {
                "rad" => a.to_degrees(),
                "grad" => a * 0.9,
                "turn" => a * 360.0,
                _ => *a,
            },
            Value::Math(m) => {
                let n = match self.bases {
                    Some(b) => evaluate(m, b, Some(100.0)),
                    None => m.evaluate(&|_, _| None, Some(100.0)),
                };
                let n = n.ok_or(Pending::Unknown)?;
                if m.category() == CalcCategory::Percent { percent(n) } else { n }
            }
            // Слово канала, `sibling-index()` и бесконечность `css` хранит текстом.
            Value::Unparsed(text) => {
                // `calc(<слово>)` — то же, что слово: `none` исходного цвета сохраняется.
                let bare = text.strip_prefix("calc(").and_then(|t| t.strip_suffix(')'));
                if let Some(v) = bare.and_then(|name| keyword(name.trim())) {
                    return Ok(v.map(f64::from));
                }
                let text = self.substitute_text(text, keywords);
                let parsed = Syntax::parse("<number> | <percentage> | <angle>")
                    .and_then(|s| s.parse_value(&text, false, &CHANNEL))
                    .ok_or(Pending::Unknown)?;
                return match parsed.value {
                    Value::Unparsed(_) => Err(Pending::Unknown),
                    v => self.channel(&v, &[], base),
                };
            }
            _ => return Err(Pending::Unknown),
        }))
    }

    /// Текст `calc()` канала, где слова каналов заменены числами (`none` — ноль), а относительные
    /// длины — пикселями.
    fn substitute_text(&self, text: &str, keywords: &Keywords<'_>) -> String {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(c) = rest.chars().next() {
            let word = |s: &str| s.len() - s.trim_start_matches(|c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_').len();
            if c.is_ascii_alphabetic() || c == '_' {
                let (name, tail) = rest.split_at(word(rest).max(1));
                match keywords.iter().find(|(k, _)| *k == name) {
                    Some((_, v)) if !tail.starts_with('(') => match f64::from(v.unwrap_or(0.0)) {
                        v if v.is_nan() => out.push_str("NaN"),
                        v if v.is_infinite() => out.push_str(if v > 0.0 { "infinity" } else { "-infinity" }),
                        v => _ = write!(out, "{v}"),
                    },
                    _ => out.push_str(name),
                }
                rest = tail;
            } else if c.is_ascii_digit() || c == '.' {
                let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.').len();
                // Показатель степени — часть числа, прочие буквы за ним — единица.
                let exponent = rest[digits..].strip_prefix(['e', 'E']).map_or(0, |t| {
                    let sign = usize::from(t.starts_with(['+', '-']));
                    let n = t[sign..].len() - t[sign..].trim_start_matches(|c: char| c.is_ascii_digit()).len();
                    if n == 0 { 0 } else { 1 + sign + n }
                });
                let (number, tail) = rest.split_at(digits + exponent);
                let (unit, tail) = tail.split_at(word(tail));
                let px = self.bases.and_then(|b| factor(unit, b)).zip(number.parse::<f64>().ok());
                match px {
                    Some((k, n)) => _ = write!(out, "{}px", n * k),
                    None => {
                        out.push_str(number);
                        out.push_str(unit);
                    }
                }
                rest = tail;
            } else {
                out.push(c);
                rest = &rest[c.len_utf8()..];
            }
        }
        out
    }

    /// `ResolveColorValueImpl` вместе с `Resolve(current)`; без `current` значение с
    /// `currentcolor` — `Pending::Current`.
    fn color(&self, v: &Value, current: Option<Color>) -> Known<Color> {
        match v {
            Value::Color(c) => Ok(from_rgba(*c)),
            Value::Ident(ValueId::Currentcolor) => current.ok_or(Pending::Current),
            Value::Ident(id) => {
                if let Some(c) = css::named_color(*id) {
                    return Ok(from_rgba(c));
                }
                match (self.keyword)(*id) {
                    Some(v) if v != Value::Ident(*id) => self.color(&v, current),
                    _ => crate::system_color::system_color(*id, self.dark).map(from_rgba).ok_or(Pending::Unknown),
                }
            }
            Value::Function(ValueId::LightDark, args) => {
                self.color(self.branch(args).ok_or(Pending::Unknown)?, current)
            }
            Value::Function(f, args) => match f.name() {
                "color-mix" => self.mix(args, current),
                "alpha" => {
                    let (_, alpha) = body(args).ok_or(Pending::Unknown)?;
                    let mut c = self.color(origin(args).ok_or(Pending::Unknown)?, current)?;
                    if let Some(alpha) = alpha {
                        let a = self.channel(alpha, &[("alpha", c.alpha())], 1.0)?;
                        c = Color::new(c.space, c.params(), a.map(|a| a as f32));
                    }
                    Ok(c)
                }
                _ if is_color_function(*f) => self.function(*f, args, current),
                _ => Err(Pending::Unknown),
            },
            _ => Err(Pending::Unknown),
        }
    }

    /// Ветвь `light-dark()` по схеме.
    pub fn branch<'v>(&self, args: &'v [Value]) -> Option<&'v Value> {
        match args {
            [light, dark] => Some(if self.dark { dark } else { light }),
            _ => None,
        }
    }

    fn mix(&self, args: &[Value], current: Option<Color>) -> Known<Color> {
        let (space, hue, items) = match args {
            [Value::List(Sep::Space, method), a, b] => {
                let word = |i: usize| match method.get(i) {
                    Some(Value::Ident(id)) => id.name(),
                    _ => "",
                };
                let hue = match word(2) {
                    "longer" => Hue::Longer,
                    "increasing" => Hue::Increasing,
                    "decreasing" => Hue::Decreasing,
                    _ => Hue::Shorter,
                };
                (Space::from_name(word(1)).ok_or(Pending::Unknown)?, hue, [a, b])
            }
            [a, b] => (Space::Oklab, Hue::Shorter, [a, b]),
            _ => return Err(Pending::Unknown),
        };
        let [(a, p), (b, q)] = items.map(mix_item);
        let percent = |v: Option<&Value>| match v {
            Some(v) => Ok(self.channel(v, &[], 1.0)?.map(|p| p.clamp(0.0, 1.0))),
            None => Ok(None),
        };
        let (p, q) = match (percent(p)?, percent(q)?) {
            (None, None) => (0.5, 0.5),
            (Some(p), None) => (p, 1.0 - p),
            (None, Some(q)) => (1.0 - q, q),
            (Some(p), Some(q)) => (p, q),
        };
        let sum = p + q;
        let (t, multiplier) = if sum == 0.0 { (0.5, 0.0) } else { (q / sum, sum.min(1.0)) };
        let mut c = Color::interpolate(space, hue, self.color(a, current)?, self.color(b, current)?, t as f32);
        c.scale_alpha(multiplier as f32);
        Ok(c)
    }

    /// `rgb()`, `hsl()`, `color()`… с каналами, в том числе относительные.
    fn function(&self, f: ValueId, args: &[Value], current: Option<Color>) -> Known<Color> {
        let (list, alpha) = body(args).ok_or(Pending::Unknown)?;
        let from = origin(args);
        let mut channels = if from.is_some() { &list[2..] } else { list };
        let space = match f.name() {
            "color" => match channels.split_first() {
                Some((Value::Ident(id), rest)) => {
                    channels = rest;
                    Space::from_name(id.name())
                }
                _ => None,
            },
            "rgba" => Some(Space::Legacy),
            "hsla" => Some(Space::Hsl),
            name => Space::from_name(name),
        };
        let (Some(space), [c0, c1, c2]) = (space, channels) else { return Err(Pending::Unknown) };
        let (names, bases) = metadata(space);
        let mut keywords = [("", None); 4];
        if let Some(from) = from {
            let mut c = self.color(from, current)?;
            c.convert_for_interpolation(space);
            let mut p = c.params();
            if matches!(space, Space::Hsl | Space::Hwb) {
                p[1] = p[1].map(|v| v * 100.0);
                p[2] = p[2].map(|v| v * 100.0);
            }
            keywords = [(names[0], p[0]), (names[1], p[1]), (names[2], p[2]), ("alpha", c.alpha())];
        }
        let relative = from.is_some();
        let keywords: &Keywords<'_> = if relative { &keywords } else { &[] };
        let one = |v: &Value, base: f32| -> Known<Option<f64>> {
            let v = self.channel(v, keywords, base)?;
            // `CalculationValue::Evaluate` относительного канала — конечный `float`.
            Ok(if relative { v.map(finite) } else { v })
        };
        let mut p = [one(c0, bases[0])?, one(c1, bases[1])?, one(c2, bases[2])?];
        let alpha = match alpha {
            Some(a) => one(a, 1.0)?,
            None if relative => keywords[3].1.map(f64::from),
            None => Some(1.0),
        };
        adjust(space, relative, &mut p);
        let mut c = Color::new(space, p.map(|v| v.map(|v| v as f32)), alpha.map(|a| a as f32));
        if !relative {
            c.resolve_non_finite();
        }
        Ok(c)
    }

    /// `ResolveColorValue`: цвет значения или причина, по которой его ещё нет.
    pub(crate) fn resolve(&self, v: &Value, current: Option<Color>) -> Known<Color> {
        if let Value::Function(ValueId::LightDark, args) = v {
            return self.resolve(self.branch(args).ok_or(Pending::Unknown)?, current);
        }
        let mut c = self.color(v, current)?;
        if converts_legacy(v) && c.is_legacy() {
            c.convert(Space::Srgb, true);
        }
        Ok(c)
    }

    /// [`Env::resolve`], где `current` считается, только если значение от него зависит.
    fn resolve_with(&self, v: &Value, current: impl FnOnce() -> Option<Color>) -> Known<Color> {
        match self.resolve(v, None) {
            Err(Pending::Current) => self.resolve(v, Some(current().ok_or(Pending::Current)?)),
            known => known,
        }
    }

    /// Вычисленное значение цвета или списка с цветами (тени, `scrollbar-color`); прочее — как
    /// есть. Слово документа без цвета остаётся словом; `initial` (у `color`) — начальный цвет схемы.
    pub fn compute(&self, v: Value) -> Value {
        match v {
            Value::Ident(ValueId::Currentcolor) => v,
            Value::Function(ValueId::LightDark, args) => match self.branch(&args) {
                Some(v) => self.compute(v.clone()),
                None => Value::Function(ValueId::LightDark, args),
            },
            Value::Ident(id) => match css::named_color(id) {
                Some(c) => Value::Color(c),
                None if id == ValueId::Initial => crate::color_scheme::initial_color(self.dark),
                None => (self.keyword)(id)
                    .or_else(|| crate::system_color::system_color(id, self.dark).map(Value::Color))
                    .unwrap_or(v),
            },
            Value::Function(f, _) if is_color_function(f) => match self.resolve(&v, None) {
                Ok(c) => to_value(c),
                Err(_) => self.substitute(v),
            },
            Value::List(sep, l) => Value::List(sep, l.into_iter().map(|v| self.compute(v)).collect()),
            v => v,
        }
    }

    /// Функция, цвет которой ещё неизвестен, с вычисленными частями: слова — по схеме элемента
    /// (`StyleColor` внутри `UnresolvedColorFunction` держит цвет, а не слово), длины — пиксели.
    fn substitute(&self, v: Value) -> Value {
        let absolute = |v: Value| match &v {
            Value::Math(_) => match self.channel(&v, &[], 1.0) {
                Ok(Some(n)) => match &v {
                    Value::Math(m) if m.category() == CalcCategory::Percent => Value::Numeric(n * 100.0, Unit::Percent),
                    _ => Value::Numeric(n, Unit::Number),
                },
                _ => v,
            },
            Value::Unparsed(text) => Value::Unparsed(self.substitute_text(text, &[])),
            _ => v,
        };
        match v {
            Value::Function(ValueId::LightDark, args) => match self.branch(&args) {
                Some(v) => self.substitute(v.clone()),
                None => Value::Function(ValueId::LightDark, args),
            },
            Value::Function(f, args) if is_color_function(f) => {
                if let Ok(c) = self.color(&Value::Function(f, args.clone()), None) {
                    return to_value(c);
                }
                Value::Function(f, args.into_iter().map(|a| self.substitute(a)).collect())
            }
            Value::List(sep, l) => Value::List(sep, l.into_iter().map(|v| self.substitute(v)).collect()),
            // Слова каналов, `from`, `in` и имена пространств — не цвета.
            Value::Ident(id) if id != ValueId::Currentcolor && id != ValueId::None => {
                self.color(&Value::Ident(id), None).map_or(v, to_value)
            }
            v => absolute(v),
        }
    }
}

/// Цвет и процент слагаемого `color-mix()`.
fn mix_item(v: &Value) -> (&Value, Option<&Value>) {
    match v {
        Value::List(Sep::Space, l) if l.len() == 2 => (&l[0], Some(&l[1])),
        v => (v, None),
    }
}

/// Конечное значение `float`: `NaN` — ноль.
fn finite(v: f64) -> f64 {
    if v.is_nan() { 0.0 } else { v.clamp(f64::from(f32::MIN), f64::from(f32::MAX)) }
}

/// `MakePerColorSpaceAdjustments` современной записи.
fn adjust(space: Space, relative: bool, p: &mut [Option<f64>; 3]) {
    for (i, v) in p.iter_mut().enumerate() {
        let Some(v) = v else { continue };
        if space.is_hue(i) {
            *v = if v.is_finite() { (*v % 360.0 + 360.0) % 360.0 } else { 0.0 };
        } else if space == Space::Legacy {
            if !v.is_finite() {
                *v = if *v > 0.0 { 255.0 } else { 0.0 };
            } else if !relative {
                *v = v.clamp(0.0, 255.0);
            }
        } else if matches!(space, Space::Hsl | Space::Hwb) {
            *v /= 100.0;
            if !relative {
                *v = v.max(0.0);
            }
        }
    }
}

fn from_rgba(c: Rgba) -> Color {
    Color::new(Space::Legacy, [c.r, c.g, c.b].map(|v| Some(v as f32)), Some(c.a as f32))
}

/// Цвет как значение свойства: устаревший — `Value::Color`, прочие — своей функцией.
fn to_value(mut c: Color) -> Value {
    if c.is_legacy() {
        let alpha = f64::from(c.alpha().unwrap_or(0.0));
        c.convert(Space::Legacy, true);
        let [r, g, b] = c.params().map(|v| f64::from(v.unwrap_or(0.0)));
        return Value::Color(Rgba { r, g, b, a: alpha });
    }
    // `rgb()` с `none` пишется как `color(srgb …)`.
    if c.space == Space::Legacy {
        c.convert(Space::Srgb, false);
    }
    let number = |v: Option<f32>, unit: Unit| match v.map(f64::from) {
        None => Value::Ident(ValueId::None),
        Some(v) if v.is_nan() => Value::Unparsed("calc(NaN)".into()),
        Some(v) if v.is_infinite() => Value::Unparsed(if v < 0.0 { "calc(-infinity)" } else { "calc(infinity)" }.into()),
        Some(v) if unit == Unit::Percent => Value::Numeric(v * 100.0, unit),
        Some(v) => Value::Numeric(v, unit),
    };
    let word = |name: &str| ValueId::from_name(name).map(Value::Ident);
    let percent = |i: usize| i > 0 && matches!(c.space, Space::Hsl | Space::Hwb);
    let channels = c.params().into_iter().enumerate().map(|(i, v)| number(v, if percent(i) { Unit::Percent } else { Unit::Number }));
    let function = if c.space.is_color_function() { "color" } else { c.space.name() };
    let list = c.space.is_color_function().then(|| word(c.space.name())).flatten().into_iter().chain(channels).collect();
    let list = Value::List(Sep::Space, list);
    let arg = match c.alpha() {
        Some(1.0) => list,
        a => Value::List(Sep::Slash, vec![list, number(a, Unit::Number)]),
    };
    match ValueId::from_name(function) {
        Some(f) => Value::Function(f, vec![arg]),
        None => Value::Unparsed(c.modern_text()),
    }
}

/// Среда вычисленного значения: слова документа и длины уже разрешены.
fn computed_env(dark: bool) -> Env<'static> {
    Env { dark, keyword: &|_| None, bases: None }
}

/// Вычисленное значение — цвет, а не `auto`/`none` (`OptionalStyleColor`).
pub(crate) fn is_color(v: &Value) -> bool {
    computed_env(false).resolve(v, Some(Color::BLACK)).is_ok()
}

/// `InterpolableColor::Create`: каналы, умноженные на альфу, доля `currentcolor` и признак sRGB
/// (иначе — Oklab).
pub(crate) fn interpolable(v: &Value) -> Option<([f64; 5], bool)> {
    match v {
        Value::Ident(ValueId::Currentcolor) => Some(([0.0, 0.0, 0.0, 0.0, 1.0], true)),
        Value::Color(c) => Some((premultiplied(from_rgba(*c), true), true)),
        Value::Function(..) => {
            let c = computed_env(false).resolve(v, None).ok()?;
            Some((premultiplied(c, false), false))
        }
        _ => None,
    }
}

/// Каналы sRGB (в долях) или Oklab, умноженные на альфу, альфа и нулевая доля `currentcolor`.
fn premultiplied(mut c: Color, legacy: bool) -> [f64; 5] {
    let unit = if legacy { 255.0 } else { 1.0 };
    c.convert(if legacy { Space::Legacy } else { Space::Oklab }, true);
    let alpha = f64::from(c.alpha().unwrap_or(0.0));
    let [l, a, b] = c.params().map(|v| f64::from(v.unwrap_or(0.0)) / unit * alpha);
    [l, a, b, alpha, 0.0]
}

/// `InterpolableColor::ConvertToColorSpace` в Oklab (interpolable_color.cc:157-172): прозрачный —
/// нули (`Color::kTransparent`), доля `currentcolor` остаётся.
pub(crate) fn to_oklab(nums: &[f64]) -> [f64; 5] {
    let mut out = [0.0; 5];
    if nums[3] != 0.0 {
        out = premultiplied(unpremultiplied(nums, true), false);
    }
    out[4] = nums[4];
    out
}

/// Цвет из умноженных каналов: `float`, альфа в [0, 1]; при нулевой альфе каналы не делятся.
/// Каналы не зажимаются (`Color::FromColorSpace`, color.cc:241-270) — зажим при записи.
fn unpremultiplied(nums: &[f64], legacy: bool) -> Color {
    let alpha = if nums[3].is_nan() { 0.0 } else { nums[3].clamp(0.0, 1.0) };
    let k = if alpha == 0.0 { 1.0 } else { alpha };
    let unit = if legacy { 255.0 } else { 1.0 };
    let p = [nums[0], nums[1], nums[2]].map(|v| Some((v / k) as f32 * unit));
    Color::new(if legacy { Space::Legacy } else { Space::Oklab }, p, Some(alpha as f32))
}

/// `InterpolableColor::Resolve` (interpolable_color.cc:264-314): доля `currentcolor` добавляется
/// в пространстве итога; без доли `current` не считается.
pub(crate) fn interpolated(nums: &[f64], legacy: bool, current: &dyn Fn() -> Color) -> Value {
    let mut out = [nums[0], nums[1], nums[2], nums[3]];
    if nums[4] != 0.0 {
        for (o, c) in out.iter_mut().zip(premultiplied(current(), legacy)) {
            *o += nums[4] * c;
        }
    }
    to_value(unpremultiplied(&out, legacy))
}

/// Цвет кадра анимации (`CSSColorInterpolationType::MaybeConvertValue`): слова — устаревшие цвета,
/// функция от `currentcolor` — цвет от `color` стиля; само `currentcolor` подставляется в итог
/// (`interpolated`).
pub(crate) fn frame_color(style: &ComputedStyle, v: Value) -> Value {
    if v == Value::Ident(ValueId::Currentcolor) {
        return v;
    }
    let env = computed_env(style.dark_scheme());
    match env.resolve_with(&v, || current_color(style)) {
        Ok(mut c) => {
            if matches!(v, Value::Ident(_)) {
                c.convert(Space::Legacy, true);
            }
            to_value(c)
        }
        Err(_) => v,
    }
}

/// Цвет `color` элемента (`ComputedStyle::GetCurrentColor`).
fn current_color(style: &ComputedStyle) -> Option<Color> {
    let v = style.get(PropertyId::Color)?;
    computed_env(style.dark_scheme()).resolve(v, None).ok()
}

/// Цвет текста: используемое `color`, неизвестное — `canvastext` схемы.
pub(crate) fn text_color(style: &ComputedStyle) -> Color {
    let text = || crate::system_color::system_color(ValueId::Canvastext, style.dark_scheme());
    current_color(style).or_else(|| text().map(from_rgba)).unwrap_or(Color::BLACK)
}

/// Известный цвет в записи `Color::SerializeAsCSSColor`.
pub(crate) fn text(c: Color) -> Value {
    if c.is_legacy() { to_value(c) } else { Value::Unparsed(c.modern_text()) }
}

/// Значение с цветами в записи `getComputedStyle`: каждый цвет, в том числе в списках и
/// остановках градиента, — от `color` и схемы элемента `style`; неизвестный остаётся как есть.
pub(crate) fn serialized(style: &ComputedStyle, v: &Value) -> Value {
    fn walk(env: &Env<'_>, v: &Value, current: Option<Color>) -> Value {
        let all = |l: &[Value]| -> Vec<Value> { l.iter().map(|v| walk(env, v, current)).collect() };
        match v {
            Value::Ident(_) => env.resolve(v, current).map_or_else(|_| v.clone(), text),
            Value::Function(f, _) if *f == ValueId::LightDark || is_color_function(*f) => {
                env.resolve(v, current).map_or_else(|_| v.clone(), text)
            }
            Value::Function(f, l) if f.name().ends_with("-gradient") => {
                // `ShouldSerializeColorSpace` (css_gradient_value.cc:1166): `in oklab` при
                // современной остановке — умолчание.
                let modern = |v: &Value| env.resolve(v, current).is_ok_and(|c| !c.is_legacy());
                let modern = l.iter().any(|v| match v {
                    Value::List(_, l) => l.iter().any(modern),
                    v => modern(v),
                });
                let mut args = all(l);
                if modern && let Some(Value::List(_, head)) = args.first_mut() {
                    let word = |v: Option<&Value>, name| matches!(v, Some(Value::Ident(id)) if id.name() == name);
                    if let Some(i) = (0..head.len()).find(|&i| word(head.get(i), "in") && word(head.get(i + 1), "oklab")) {
                        head.drain(i..i + 2);
                    }
                    if head.is_empty() {
                        args.remove(0);
                    }
                }
                Value::Function(*f, args)
            }
            Value::Function(f, l) if *f == ValueId::DropShadow || f.name().ends_with("image-set") => Value::Function(*f, all(l)),
            Value::List(sep, l) => Value::List(*sep, all(l)),
            v => v.clone(),
        }
    }
    walk(&computed_env(style.dark_scheme()), v, current_color(style))
}

/// Вычисленное `color` функции с `currentcolor`: от цвета родителя (`Color::ApplyValue`,
/// longhands_custom.cc:2483).
pub(crate) fn from_parent(v: Value, parent: &ComputedStyle, dark: bool) -> Value {
    match v {
        Value::Function(..) => match computed_env(dark).resolve(&v, current_color(parent)) {
            Ok(c) => to_value(c),
            Err(_) => v,
        },
        v => v,
    }
}

/// Цвет рисования значения: каналы sRGB 0–255 в охвате (`Color::toSkColor4f`, зажим — Skia).
fn paint(c: Color) -> Rgba {
    let [r, g, b, a] = c.to_paint().map(|v| if v.is_nan() { 0.0 } else { f64::from(v).clamp(0.0, 1.0) });
    Rgba { r: r * 255.0, g: g * 255.0, b: b * 255.0, a }
}

/// Цвет, которым рисуется цветовое свойство `prop` (`ComputedStyle::VisitedDependentColor`):
/// `currentcolor`, системные слова и цветовые функции — уже цвет. `None` — рисовать нечего: свойства
/// в стиле нет или оно не цвет (`auto`, `none`).
///
/// Цвет, которого мы не знаем (см. начало модуля), прозрачным не становится: `color` — `canvastext`
/// схемы, прочее — цвет текста. Только неизвестный фон не рисуется: любой другой цвет скрыл бы текст.
pub fn used_color(style: &ComputedStyle, prop: PropertyId) -> Option<Rgba> {
    let env = computed_env(style.dark_scheme());
    let v = style.get(prop)?;
    let current = || current_color(style).filter(|_| prop != PropertyId::Color);
    if let Ok(c) = env.resolve_with(v, current) {
        return Some(paint(c));
    }
    let color = match v {
        Value::Ident(id) => css::is_color_keyword(*id),
        Value::Function(f, _) => *f == ValueId::LightDark || is_color_function(*f),
        _ => false,
    };
    (color && prop != PropertyId::BackgroundColor).then(|| paint(text_color(style)))
}

/// Цвет рисования цвета `v` из составного значения стиля (тень, остановка градиента): слова — схемы
/// элемента (`StyleColor::Resolve`, `ComputedStyle::UsedColorScheme`), `dark` —
/// [`ComputedStyle::dark_scheme`], `current` — вместо `currentcolor`. `None` — не цвет, цвет неизвестен
/// или нужен `current`.
pub fn part_color(v: &Value, current: Option<Rgba>, dark: bool) -> Option<Rgba> {
    computed_env(dark).resolve(v, current.map(from_rgba)).ok().map(paint)
}

/// Цвет системного слова `id` в светлой схеме на странице (холст 2D); `None` — слово не системное
/// (`AccentColor` холст не знает) или его цвет неизвестен.
pub fn page_word(id: ValueId, selection: Option<SelectionColors>, theme: Option<ThemeColors>) -> Option<Rgba> {
    default_word(id)?;
    paint_color(&Value::Ident(id), None, Default::default(), selection, theme)
}

/// Цвет рисования заданного значения `v` вне каскада (атрибуты SVG-изображения): слова — светлой
/// схемы, цвета ссылок — `links` документа, выделения — `selection`, темы ОС — `theme`, `current` —
/// вместо `currentcolor`. `None` — не цвет, цвет неизвестен или нужен `current`.
pub fn paint_color(v: &Value, current: Option<Rgba>, links: LinkColors, selection: Option<SelectionColors>, theme: Option<ThemeColors>) -> Option<Rgba> {
    let words = DocumentColors {
        links,
        selection: selection.map(|s| (s, s)),
        theme: theme.map(|t| (t, t)),
        ..Default::default()
    };
    let env = Env { dark: false, keyword: &|id| words.resolve(id, false, || None), bases: None };
    env.resolve(v, current.map(from_rgba)).ok().map(paint)
}
