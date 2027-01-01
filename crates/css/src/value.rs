// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/):
//   core/css/css_primitive_value.cc (единицы, UnitTypeToString)
//   core/css/css_numeric_literal_value.cc (CustomCSSText)
//   core/css/css_value_list.cc (разделители списков)
//   core/css/css_identifier_value.cc
//
// Сериализация цвета `rgb()`/`rgba()` — по CSS Color 4 §15 (serialize a sRGB value), без
// переноса `platform/graphics/color.cc` (лицензия Apple).

//! Значения CSS (`CSSValue`) и их текст (`CSSValue::CssText`).

use crate::keywords::ValueId;

/// Единица числового значения (`CSSPrimitiveValue::UnitType`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Unit {
    Number,
    Integer,
    Percent,
    Length(&'static str),
    Angle(&'static str),
    Time(&'static str),
    Frequency(&'static str),
    Resolution(&'static str),
    Flex,
}

const LENGTH_UNITS: &[&str] = &[
    "px", "cm", "mm", "q", "in", "pt", "pc", "em", "ex", "ch", "rem", "rex", "rch", "ic", "ric",
    "lh", "rlh", "cap", "rcap", "vw", "vh", "vi", "vb", "vmin", "vmax", "svw", "svh", "svi", "svb",
    "svmin", "svmax", "lvw", "lvh", "lvi", "lvb", "lvmin", "lvmax", "dvw", "dvh", "dvi", "dvb",
    "dvmin", "dvmax", "cqw", "cqh", "cqi", "cqb", "cqmin", "cqmax",
];
const ANGLE_UNITS: &[&str] = &["deg", "rad", "grad", "turn"];
const TIME_UNITS: &[&str] = &["s", "ms"];
const FREQUENCY_UNITS: &[&str] = &["hz", "khz"];
const RESOLUTION_UNITS: &[&str] = &["dppx", "x", "dpi", "dpcm"];

impl Unit {
    /// `kQuirkyEms` (`__qem`): `em` листа UA, в режиме quirks у полей блока особый смысл
    /// (`Length::Quirk`). `from_dimension` его не даёт — разбирает только `ConsumeLength` в
    /// листе UA; `suffix()` — `em` (`UnitTypeToString`).
    pub const QUIRKY_EMS: Unit = Unit::Length("__qem");

    /// `kUserUnits`: длина числом без единицы в режиме `kSVGAttributeMode`. Равна `px`
    /// (css_primitive_value.cc, `ConversionToCanonicalUnitsScaleFactor`), но пишется числом;
    /// `from_dimension` её не даёт.
    pub const USER_UNITS: Unit = Unit::Length("__user");

    /// `CSSPrimitiveValue::StringToUnitType`: без учёта регистра ASCII.
    pub fn from_dimension(unit: &str) -> Option<Unit> {
        let find = |t: &[&'static str]| t.iter().copied().find(|u| u.eq_ignore_ascii_case(unit));
        if let Some(u) = find(LENGTH_UNITS) {
            Some(Unit::Length(u))
        } else if let Some(u) = find(ANGLE_UNITS) {
            Some(Unit::Angle(u))
        } else if let Some(u) = find(TIME_UNITS) {
            Some(Unit::Time(u))
        } else if let Some(u) = find(FREQUENCY_UNITS) {
            Some(Unit::Frequency(u))
        } else if let Some(u) = find(RESOLUTION_UNITS) {
            Some(Unit::Resolution(u))
        } else if unit.eq_ignore_ascii_case("fr") {
            Some(Unit::Flex)
        } else {
            None
        }
    }

    pub fn suffix(self) -> &'static str {
        match self {
            Unit::Number | Unit::Integer => "",
            Unit::Percent => "%",
            Unit::Flex => "fr",
            Unit::Length("__qem") => "em",
            Unit::Length("__user") => "",
            Unit::Length(u)
            | Unit::Angle(u)
            | Unit::Time(u)
            | Unit::Frequency(u)
            | Unit::Resolution(u) => u,
        }
    }
}

/// Цвет sRGB в устаревшей форме (`#rgb`, `rgb()`, `rgba()`, `hsl()`, `hsla()`): каналы 0–255,
/// альфа 0–1.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Rgba {
    pub r: f64,
    pub g: f64,
    pub b: f64,
    pub a: f64,
}

/// Разделитель списка (`CSSValueList::ValueListSeparator`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sep {
    Space,
    Comma,
    Slash,
}

/// Значение объявления.
#[derive(Clone, PartialEq, Debug)]
pub enum Value {
    Ident(ValueId),
    Numeric(f64, Unit),
    Color(Rgba),
    String(String),
    CustomIdent(String),
    List(Sep, Vec<Value>),
    /// Функция от ключевого слова с аргументами через запятую (`fit-content(10px)`).
    Function(ValueId, Vec<Value>),
    /// Значение с подстановкой или пользовательского свойства (`CSSUnparsedDeclarationValue`):
    /// исходный текст без крайних пробелов и комментариев.
    Unparsed(String),
    /// Longhand shorthand-а с `var()` (`CSSPendingSubstitutionValue`): shorthand и его текст.
    PendingSubstitution(crate::PropertyId, String),
    /// Longhand `font` с системным шрифтом (`CSSPendingSystemFontValue`): слово (`menu`,
    /// `-webkit-small-control`…); значения longhand-ов разрешает `style`.
    PendingSystemFont(ValueId),
    /// Математическая функция (`CSSMathFunctionValue`): `calc()`, `min()`, `round()`, …
    Math(Box<crate::calc::Math>),
    /// Имена линий сетки в скобках (`CSSBracketedValueList`): `[a b]`.
    Bracketed(Vec<Value>),
    /// Имя семейства шрифтов (`CSSFontFamilyValue`).
    FamilyName(String),
}

impl Value {
    /// `IsCSSWideKeyword`.
    pub fn is_css_wide(&self) -> bool {
        matches!(self, Value::Ident(id) if is_css_wide(*id) || *id == ValueId::RevertRule)
    }

    /// `CSSValue::CssText`.
    pub fn css_text(&self) -> String {
        let mut s = String::new();
        self.write(&mut s);
        s
    }

    fn write(&self, out: &mut String) {
        match self {
            Value::Ident(id) => out.push_str(id.name()),
            // `CSSNumericLiteralValue::CustomCSSText`.
            Value::Numeric(v, u) => crate::calc::literal_text(*v, *u, out),
            Value::Color(c) => write_rgba(*c, out),
            Value::String(s) => serialize_string(s, out),
            Value::CustomIdent(s) => serialize_identifier(s, out),
            Value::List(sep, items) => {
                let sep = match sep {
                    Sep::Space => " ",
                    Sep::Comma => ", ",
                    Sep::Slash => " / ",
                };
                for (i, v) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(sep);
                    }
                    v.write(out);
                }
            }
            Value::Function(f, args) => {
                out.push_str(f.name());
                out.push('(');
                for (i, v) in args.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    match v {
                        Value::String(path) if *f == ValueId::Path => {
                            serialize_string(&crate::parse::path_text(path), out);
                        }
                        v => v.write(out),
                    }
                }
                out.push(')');
            }
            Value::Unparsed(t) => crate::variable::serialize(t, out),
            Value::PendingSubstitution(..) | Value::PendingSystemFont(_) => {}
            Value::Math(m) => out.push_str(&m.css_text()),
            Value::Bracketed(names) => {
                out.push('[');
                for (i, v) in names.iter().enumerate() {
                    if i > 0 {
                        out.push(' ');
                    }
                    v.write(out);
                }
                out.push(']');
            }
            Value::FamilyName(name) => {
                if family_needs_quoting(name) {
                    serialize_string(name, out);
                } else {
                    out.push_str(name);
                }
            }
        }
    }
}

/// `IsCSSWideKeyword`: `revert-rule` учитывается отдельно (`is_css_wide_in`, флаг `CSSRevertRule`).
pub(crate) fn is_css_wide(id: ValueId) -> bool {
    matches!(
        id,
        ValueId::Initial
            | ValueId::Inherit
            | ValueId::Unset
            | ValueId::Revert
            | ValueId::RevertLayer
    )
}

/// Имя семейства в кавычках, если без них оно читалось бы как другое значение: CSS-wide слово,
/// `default`, общее семейство (без учёта регистра ASCII) или не идентификатор CSS
/// (`-?` начало имени, затем символы имени). Поведение Chrome 157 (`FontFamilyNeedsQuoting`);
/// код `css_markup.cc` (LGPL) не переносится.
fn family_needs_quoting(name: &str) -> bool {
    const RESERVED: &[&str] = &[
        "initial",
        "inherit",
        "unset",
        "revert",
        "revert-layer",
        "default",
        "serif",
        "sans-serif",
        "cursive",
        "fantasy",
        "monospace",
        "system-ui",
        "math",
    ];
    if RESERVED.iter().any(|r| r.eq_ignore_ascii_case(name)) {
        return true;
    }
    let start = |c: char| c.is_ascii_alphabetic() || c == '_' || c >= '\u{80}';
    let rest = |c: char| start(c) || c.is_ascii_digit() || c == '-';
    let mut chars = name.chars().peekable();
    if chars.peek() == Some(&'-') {
        chars.next();
    }
    match chars.next() {
        Some(c) if start(c) => !chars.all(rest),
        _ => true,
    }
}

/// `%.6g` (`FormatNumber` в `css_numeric_literal_value.cc`): шесть значащих цифр без хвостовых
/// нулей; показатель при порядке вне [-4, 6).
pub fn format_number(v: f64) -> String {
    if v == 0.0 || !v.is_finite() {
        return "0".into();
    }
    let sci = format!("{:.5e}", v);
    let (mant, exp) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    let trim = |s: &str| -> String {
        if s.contains('.') {
            s.trim_end_matches('0').trim_end_matches('.').to_string()
        } else {
            s.to_string()
        }
    };
    if !(-4..6).contains(&exp) {
        let sign = if exp < 0 { '-' } else { '+' };
        return format!("{}e{}{:02}", trim(mant), sign, exp.abs());
    }
    let decimals = (5 - exp).max(0) as usize;
    trim(&format!("{:.*}", decimals, v))
}

fn write_rgba(c: Rgba, out: &mut String) {
    let ch = |v: f64| format_number(v.clamp(0.0, 255.0).round());
    let opaque = c.a >= 1.0;
    out.push_str(if opaque { "rgb(" } else { "rgba(" });
    out.push_str(&format!("{}, {}, {}", ch(c.r), ch(c.g), ch(c.b)));
    if !opaque {
        // CSS Color 4 §15.2: альфа как байт; два знака, если обратимо, иначе три.
        let byte = ((c.a + 1e-7) * 255.0).round().clamp(0.0, 255.0);
        let two = (byte * 100.0 / 255.0).round() / 100.0;
        let a = if (two * 255.0).round() == byte {
            two
        } else {
            (byte * 1000.0 / 255.0).round() / 1000.0
        };
        out.push_str(", ");
        out.push_str(&format_number(a));
    }
    out.push(')');
}

/// CSSOM «serialize a string».
pub fn serialize_string(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '\0' => out.push('\u{FFFD}'),
            '\u{1}'..='\u{1f}' | '\u{7f}' => out.push_str(&format!("\\{:x} ", c as u32)),
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out.push('"');
}

/// CSSOM «serialize an identifier».
pub fn serialize_identifier(s: &str, out: &mut String) {
    let chars: Vec<char> = s.chars().collect();
    if chars == ['-'] {
        out.push_str("\\-");
        return;
    }
    for (i, &c) in chars.iter().enumerate() {
        let digit_at_start = c.is_ascii_digit() && (i == 0 || (i == 1 && chars[0] == '-'));
        match c {
            '\0' => out.push('\u{FFFD}'),
            '\u{1}'..='\u{1f}' | '\u{7f}' => out.push_str(&format!("\\{:x} ", c as u32)),
            _ if digit_at_start => out.push_str(&format!("\\{:x} ", c as u32)),
            _ if c >= '\u{80}' || c == '-' || c == '_' || c.is_ascii_alphanumeric() => out.push(c),
            _ => {
                out.push('\\');
                out.push(c);
            }
        }
    }
}
