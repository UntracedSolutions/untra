// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/):
//   core/css/parser/at_rule_descriptor_parser.cc (ParseFontFaceDescriptor, ConsumeFontFaceSrc,
//     ConsumeFontFaceSrcURI, ConsumeFontFaceSrcLocal, ConsumeFontFaceSrcSkipToComma,
//     ConsumeFontFaceUnicodeRange, ConsumeFontVariantList, ConsumeFontDisplay, ConsumeFontMetricOverride,
//     IsSupportedFontFormat)
//   core/css/properties/css_parsing_utils.cc (ConsumeFontStyle, ConsumeFontStretch,
//     ConsumeFontWeight, ConsumeFontSettings, ConsumeFontSettingsTagAndValue, ConsumeFamilyName,
//     ConcatenateFamilyName, ConsumeFontFormatIdent, ConsumeFontTechIdent, IsSupportedKeywordTech,
//     IsSupportedKeywordFormat)
//   core/css/parser/css_parser_impl.cc (ConsumeDeclaration для дескрипторов)
//   core/css/font_face.cc (FontFace::Create, GetFontSelectionCapabilities,
//     ConvertFontMetricOverrideValue, ConvertSizeAdjustValue)

//! `@font-face`: дескрипторы по `AtRuleDescriptorParser::ParseFontFaceDescriptor` и значения
//! грани по `FontFace::Create`. Правило хранится как `Unparsed`; разобранный вид даёт
//! `UnparsedRule::font_face`.

use cssparser::{Delimiter, ParseError, Parser, Token, UnicodeRange};

use crate::calc::{self, CalcCategory, Math, ValueRange};
use crate::keywords::ValueId;
use crate::parse::Context;
use crate::sheet::{UrlModifiers, url_modifiers};
use crate::value::{format_number, serialize_string};

type Pe = ParseError<()>;

/// `FontSelectionRange`: границы по возрастанию (`FontSelectionValue` с шагом 0.25) и признак
/// `auto` (`kSetFromAuto`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FontRange {
    pub min: f32,
    pub max: f32,
    pub auto: bool,
}

impl FontRange {
    fn single(v: f32) -> Self {
        Self::span(v, v)
    }
    fn span(a: f32, b: f32) -> Self {
        let (a, b) = (quantize(a), quantize(b));
        FontRange { min: a.min(b), max: a.max(b), auto: false }
    }
}

/// `FontSelectionValue(float)`: `ClampTo<int16_t>(x * 4)` — дробная часть отбрасывается к нулю,
/// значение зажато в [-8192, 8191.75].
fn quantize(v: f32) -> f32 {
    let b = v * 4.0;
    // `ClampTo` для NaN даёт 0; `as` насыщает и усекает так же.
    f32::from(if b.is_nan() { 0 } else { b as i16 }) / 4.0
}

/// `font-display`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FontDisplay {
    #[default]
    Auto,
    Block,
    Swap,
    Fallback,
    Optional,
}

/// Элемент `src`: `CSSFontFaceSrcValue`.
#[derive(Clone, Debug, PartialEq)]
pub enum FontSrc {
    /// `local(<family-name>)`.
    Local(String),
    Url {
        url: String,
        /// `format()` в нижнем регистре у идентификатора и как записано у строки; допустимые
        /// форматы уже проверены, неподдерживаемый отбрасывает элемент.
        format: Option<String>,
        /// `tech()`, строчными.
        tech: Vec<String>,
        modifiers: UrlModifiers,
    },
}

impl FontSrc {
    /// `CSSFontFaceSrcValue::CustomCSSText`: `local("…")` или `url("…" <модификаторы>)` как
    /// записан (`SerializeURI` неразрешённого адреса), затем `format("…")` и `tech(…)`.
    pub fn css_text(&self) -> String {
        let mut out = String::new();
        match self {
            FontSrc::Local(name) => {
                out.push_str("local(");
                serialize_string(name, &mut out);
                out.push(')');
            }
            FontSrc::Url { url, format, tech, modifiers } => {
                out.push_str("url(");
                serialize_string(url, &mut out);
                modifiers.append_css_text(&mut out);
                out.push(')');
                if let Some(f) = format {
                    out.push_str(" format(");
                    serialize_string(f, &mut out);
                    out.push(')');
                }
                if !tech.is_empty() {
                    out.push_str(" tech(");
                    out.push_str(&tech.join(", "));
                    out.push(')');
                }
            }
        }
        out
    }
}

/// Имя дескриптора `@font-face` (Blink `AtRuleDescriptorID` → свойство набора) по имени
/// строчными; `None` — не дескриптор.
pub fn descriptor_name(name: &str) -> Option<&'static str> {
    Some(match name {
        "font-family" => "font-family",
        "src" => "src",
        "unicode-range" => "unicode-range",
        "font-display" => "font-display",
        "font-stretch" | "font-width" => "font-stretch",
        "font-style" => "font-style",
        "font-weight" => "font-weight",
        "font-variant" => "font-variant",
        "font-feature-settings" | "-webkit-font-feature-settings" => "font-feature-settings",
        "font-variation-settings" => "font-variation-settings",
        "ascent-override" => "ascent-override",
        "descent-override" => "descent-override",
        "line-gap-override" => "line-gap-override",
        "size-adjust" => "size-adjust",
        _ => return None,
    })
}

/// `CSSPropertyValueSet::AsText` дескрипторов: `имя: значение;` через пробел.
pub fn descriptors_text(descs: &[(&str, String)]) -> String {
    descs.iter().map(|(n, v)| format!("{n}: {v};")).collect::<Vec<_>>().join(" ")
}

/// Число дескриптора: литерал или `calc()`, считаемое позже (`FontFace::EnsureLengthResolver`
/// в `GetFontSelectionCapabilities`).
#[derive(Clone, Debug, PartialEq)]
pub enum Scalar {
    /// Число, процент (в процентах) или угол (в градусах) из токена.
    Lit(f64),
    Calc(Box<Math>),
}

impl Scalar {
    /// Значение в канонических единицах; процент — числом процентов, угол — градусами.
    pub fn resolve(&self, env: &FontFaceEnv) -> f64 {
        match self {
            Scalar::Lit(v) => *v,
            Scalar::Calc(m) => m
                .evaluate(&|v, u| env.length(v, u), (m.category() == CalcCategory::Percent).then_some(100.0))
                .unwrap_or(0.0),
        }
    }
}

/// Корневой шрифт и область просмотра документа для относительных единиц в `calc()`
/// (`MediaValuesDynamic`: `em`/`rem` — размер шрифта корня, `ex`, `ch`, `lh` — метрики корня).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FontFaceEnv {
    pub root_font_size: f64,
    pub ex: f64,
    pub ch: f64,
    pub line_height: f64,
    pub cap: f64,
    pub ic: f64,
    pub viewport_width: f64,
    pub viewport_height: f64,
}

impl FontFaceEnv {
    /// Относительная длина в пикселях; `None` — единица здесь не определена.
    fn length(&self, v: f64, unit: &str) -> Option<f64> {
        let (w, h) = (self.viewport_width, self.viewport_height);
        let px = match unit.to_ascii_lowercase().as_str() {
            "em" | "rem" => self.root_font_size,
            "ex" | "rex" => self.ex,
            "ch" | "rch" => self.ch,
            "lh" | "rlh" => self.line_height,
            "cap" | "rcap" => self.cap,
            "ic" | "ric" => self.ic,
            "vw" | "svw" | "lvw" | "dvw" => w / 100.0,
            "vh" | "svh" | "lvh" | "dvh" => h / 100.0,
            "vi" | "svi" | "lvi" | "dvi" => w / 100.0,
            "vb" | "svb" | "lvb" | "dvb" => h / 100.0,
            "vmin" | "svmin" | "lvmin" | "dvmin" => w.min(h) / 100.0,
            "vmax" | "svmax" | "lvmax" | "dvmax" => w.max(h) / 100.0,
            // Нет контейнера: `ContainerWidth()` и др. — малая область просмотра.
            "cqw" | "cqi" => w / 100.0,
            "cqh" | "cqb" => h / 100.0,
            "cqmin" => w.min(h) / 100.0,
            "cqmax" => w.max(h) / 100.0,
            _ => return None,
        };
        Some(v * px)
    }
}

/// Одно значение или диапазон (`font-weight`, `font-stretch`, `font-style`) с признаком `auto`.
#[derive(Clone, Debug, PartialEq)]
pub struct RangeSpec {
    pub from: Scalar,
    pub to: Option<Scalar>,
    pub auto: bool,
}

impl RangeSpec {
    fn lit(v: f64) -> Self {
        RangeSpec { from: Scalar::Lit(v), to: None, auto: false }
    }
    fn auto(v: f64) -> Self {
        RangeSpec { auto: true, ..Self::lit(v) }
    }
    fn span(from: Scalar, to: Option<Scalar>) -> Self {
        RangeSpec { from, to, auto: false }
    }
    fn resolve(&self, env: &FontFaceEnv) -> FontRange {
        let a = self.from.resolve(env) as f32;
        match &self.to {
            None => FontRange { auto: self.auto, ..FontRange::single(a) },
            Some(b) => FontRange::span(a, b.resolve(env) as f32),
        }
    }
}

/// Грань `@font-face` (`FontFace::Create` для правила): без `font-family` и `src` грани нет.
/// Значения с `calc()` не вычислены: их даёт `resolve`.
#[derive(Clone, Debug, PartialEq)]
pub struct FontFaceRule {
    pub family: String,
    pub src: Vec<FontSrc>,
    /// `font-weight`, по умолчанию 400.
    pub weight: RangeSpec,
    /// `font-stretch`, проценты, по умолчанию 100.
    pub stretch: RangeSpec,
    /// `font-style` как наклон в градусах: `normal` 0, `italic`/`oblique` 14.
    pub slope: RangeSpec,
    /// `unicode-range`; пусто — весь диапазон (`U+0-10FFFF`).
    pub unicode_range: Vec<(u32, u32)>,
    pub display: FontDisplay,
    /// В процентах; `normal` — `None`.
    pub ascent_override: Option<Scalar>,
    pub descent_override: Option<Scalar>,
    pub line_gap_override: Option<Scalar>,
    /// В процентах; 100% после вычисления — `None`.
    pub size_adjust: Option<Scalar>,
    /// `font-feature-settings`: (тег, значение); `normal` — пусто.
    pub feature_settings: Vec<(String, Scalar)>,
    /// `font-variation-settings`: (тег, значение); `normal` — пусто.
    pub variation_settings: Vec<(String, Scalar)>,
}

/// Грань с вычисленными значениями (`GetFontSelectionCapabilities`, `ConvertFontMetricOverrideValue`,
/// `ConvertSizeAdjustValue`, настройки признаков и осей).
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedFontFace {
    pub family: String,
    pub src: Vec<FontSrc>,
    pub weight: FontRange,
    pub stretch: FontRange,
    pub slope: FontRange,
    pub unicode_range: Vec<(u32, u32)>,
    pub display: FontDisplay,
    /// В процентах; `normal` — `None`.
    pub ascent_override: Option<f32>,
    pub descent_override: Option<f32>,
    pub line_gap_override: Option<f32>,
    /// В процентах; 100% — `None`.
    pub size_adjust: Option<f32>,
    pub feature_settings: Vec<(String, i32)>,
    pub variation_settings: Vec<(String, f64)>,
}

fn covers(ranges: &[(u32, u32)], c: char) -> bool {
    let c = c as u32;
    ranges.is_empty() || ranges.iter().any(|&(a, b)| (a..=b).contains(&c))
}

impl ResolvedFontFace {
    /// Покрывает ли `unicode-range` символ.
    pub fn covers(&self, c: char) -> bool {
        covers(&self.unicode_range, c)
    }

    /// Пересекает ли `unicode-range` непустое множество символов текста.
    pub fn intersects(&self, text: &str) -> bool {
        text.chars().any(|c| self.covers(c))
    }
}

impl FontFaceRule {
    /// Разбор тела `{…}`: неверное объявление пропускается, из повторов остаётся последнее
    /// верное, `!important` делает объявление неверным.
    pub fn parse(block: &str, ctx: &Context) -> Option<FontFaceRule> {
        let mut p = Parser::new(block);
        let mut d = Descriptors::default();
        while !p.is_exhausted() {
            let _ = p.parse_until_after(Delimiter::Semicolon, |p| declaration(p, ctx, &mut d));
        }
        d.finish()
    }

    /// Blink `FontFace::SetPropertyFromString` (`ParseCSSValue` одного дескриптора): дескриптор
    /// `name` из строки `value`, значение занимает её целиком; `false` — значение неверно (правило
    /// не меняется). `font-family` и `src` так не задаются.
    pub fn set_descriptor(&mut self, name: &str, value: &str, ctx: &Context) -> bool {
        let text = format!("{name}:{value}");
        let mut p = Parser::new(&text);
        let mut d = Descriptors::default();
        if declaration(&mut p, ctx, &mut d).is_err() || !p.is_exhausted() {
            return false;
        }
        let mut set = false;
        macro_rules! put {
            ($($slot:ident <- $v:ident),*) => {$(
                if let Some(v) = d.$v {
                    self.$slot = v;
                    set = true;
                }
            )*};
        }
        put!(weight <- weight, stretch <- stretch, slope <- slope, unicode_range <- unicode_range, display <- display);
        put!(ascent_override <- ascent, descent_override <- descent, line_gap_override <- line_gap, size_adjust <- size_adjust);
        put!(feature_settings <- features, variation_settings <- variations);
        // `font-variant` на выбор грани не влияет: `FontFace::variant_` нужен только геттеру.
        set || d.variant.is_some()
    }

    /// Грань без дескрипторов (`FontFace` конструктора до `SetPropertyFromString`).
    pub fn new(family: String, src: Vec<FontSrc>) -> FontFaceRule {
        FontFaceRule {
            family,
            src,
            weight: RangeSpec::lit(400.0),
            stretch: RangeSpec::lit(100.0),
            slope: RangeSpec::lit(0.0),
            unicode_range: Vec::new(),
            display: FontDisplay::default(),
            ascent_override: None,
            descent_override: None,
            line_gap_override: None,
            size_adjust: None,
            feature_settings: Vec::new(),
            variation_settings: Vec::new(),
        }
    }

    /// Список `src` из строки (`ParseCSSValue(.., AtRuleDescriptorID::Src)`); `None` — не разбирается.
    pub fn parse_src(value: &str, ctx: &Context) -> Option<Vec<FontSrc>> {
        let text = format!("src:{value}");
        let mut p = Parser::new(&text);
        let mut d = Descriptors::default();
        declaration(&mut p, ctx, &mut d).ok()?;
        if !p.is_exhausted() {
            return None;
        }
        d.src
    }

    /// Blink `ParseCSSValue(descriptor)` → `CSSValue::CssText()` (геттеры `FontFace`): текст
    /// разобранного значения дескриптора `name` (`font-style`, `font-weight`, `font-stretch`,
    /// `font-variant`, `unicode-range`, `font-feature-settings`, `font-variation-settings`, `font-display`,
    /// `ascent-override`, `descent-override`, `line-gap-override`, `size-adjust`); `None` —
    /// значение неверно. `ConvertFontMetricOverrideValue`: `normal` переопределения — `normal`.
    pub fn descriptor_text(name: &str, value: &str, ctx: &Context) -> Option<String> {
        let text = format!("{name}:{value}");
        let mut p = Parser::new(&text);
        let mut d = Descriptors::default();
        if declaration(&mut p, ctx, &mut d).is_err() || !p.is_exhausted() {
            return None;
        }
        let pct = |s: &Option<Scalar>| match s {
            None => "normal".to_owned(),
            Some(Scalar::Lit(v)) => format!("{}%", format_number(*v)),
            Some(Scalar::Calc(m)) => m.css_text(),
        };
        if let Some(v) = &d.variant {
            return Some(v.join(", "));
        }
        if d.zero_oblique {
            return Some("normal".to_owned());
        }
        if let Some(r) = &d.unicode_range {
            // `CSSUnicodeRangeValue::CustomCSSText`, список через запятую.
            let items: Vec<String> = r.iter().map(|&(a, b)| if a == b { format!("U+{a:X}") } else { format!("U+{a:X}-{b:X}") }).collect();
            return Some(items.join(", "));
        }
        if let Some(f) = &d.features {
            // `CSSFontFeatureValue::CustomCSSText`: литерал 1 не пишется, `calc()` — как есть.
            if f.is_empty() {
                return Some("normal".to_owned());
            }
            let items: Vec<String> = f
                .iter()
                .map(|(tag, v)| {
                    let mut s = String::new();
                    serialize_string(tag, &mut s);
                    match v {
                        Scalar::Lit(v) if *v == 1.0 => {}
                        Scalar::Lit(v) => s.push_str(&format!(" {}", *v as i32)),
                        Scalar::Calc(m) => s.push_str(&format!(" {}", m.css_text())),
                    }
                    s
                })
                .collect();
            return Some(items.join(", "));
        }
        if let Some(f) = &d.variations {
            // `CSSFontVariationValue::CustomCSSText`.
            if f.is_empty() {
                return Some("normal".to_owned());
            }
            let items: Vec<String> = f
                .iter()
                .map(|(tag, v)| {
                    let mut s = String::new();
                    serialize_string(tag, &mut s);
                    s.push(' ');
                    s.push_str(&match v {
                        Scalar::Lit(v) => format_number(f64::from(*v as f32)),
                        Scalar::Calc(m) => m.css_text(),
                    });
                    s
                })
                .collect();
            return Some(items.join(", "));
        }
        if let Some(m) = d.ascent.as_ref().or(d.descent.as_ref()).or(d.line_gap.as_ref()).or(d.size_adjust.as_ref()) {
            return Some(pct(m));
        }
        if d.weight.is_none() && d.stretch.is_none() && d.slope.is_none() && d.display.is_none() {
            return None;
        }
        // Слова, числа, проценты, углы и `calc()` (`CSSIdentifierValue`, `CSSNumericLiteralValue`,
        // `CSSMathFunctionValue`) через пробел (`CSSValueList`, `CSSFontStyleRangeValue`).
        let mut p = Parser::new(value);
        let mut out: Vec<String> = Vec::new();
        while !p.is_exhausted() {
            let start = p.state();
            let lit = |p: &mut Parser| -> Result<String, Pe> {
                let at = p.position();
                Ok(match p.next()?.clone() {
                    Token::Ident(s) => s.to_ascii_lowercase(),
                    Token::Number { value, .. } => format_number(p.slice_from(at).trim().parse::<f64>().unwrap_or(f64::from(value))),
                    Token::Percentage { unit_value, .. } => {
                        let t = p.slice_from(at).trim();
                        let n = t.strip_suffix('%').and_then(|n| n.parse::<f64>().ok()).unwrap_or(f64::from(unit_value) * 100.0);
                        format!("{}%", format_number(n))
                    }
                    Token::Dimension { value, unit, .. } => format!("{}{}", format_number(f64::from(value)), unit.to_ascii_lowercase()),
                    _ => return Err(Pe::custom(())),
                })
            };
            if let Ok(s) = p.try_parse(lit) {
                out.push(s);
                continue;
            }
            p.reset(&start);
            out.push(calc::parse(&mut p, true, ValueRange::All, &|_| true)?.css_text());
        }
        Some(out.join(" "))
    }

    /// Дескрипторы тела `block` как Blink `StyleRuleFontFace::Properties()` (`ConsumeBlockContents`
    /// в режиме `kCSSFontFaceRuleMode`, затем `FilterProperties`): верные объявления, из повторов —
    /// последнее, порядок — по последнему вхождению; значение — `CSSValue::CssText()`. Имя —
    /// дескриптора Blink (`font-width` → `font-stretch`, `-webkit-font-feature-settings` →
    /// `font-feature-settings`).
    pub fn block_descriptors(block: &str, ctx: &Context) -> Vec<(&'static str, String)> {
        let mut out: Vec<(&'static str, String)> = Vec::new();
        let mut p = Parser::new(block);
        while !p.is_exhausted() {
            let _ = p.parse_until_after(Delimiter::Semicolon, |p| {
                let start = p.position();
                let n = p.expect_ident()?.to_ascii_lowercase();
                p.expect_colon()?;
                let at = p.position();
                while p.next().is_ok() {}
                let Some(name) = descriptor_name(&n) else { return Ok(()) };
                let decl = p.slice_from(start);
                if let Some(t) = Self::value_text(name, decl, p.slice_from(at), ctx) {
                    out.retain(|(k, _)| *k != name);
                    out.push((name, t));
                }
                Ok::<_, Pe>(())
            });
        }
        out
    }

    /// Blink `CSSFontFaceRule::cssText`: `@font-face { <дескрипторы> }`
    /// (`MutableCSSPropertyValueSet::AsText`: `имя: значение;` через пробел).
    pub fn rule_css_text(block: &str, ctx: &Context) -> String {
        let descs = descriptors_text(&Self::block_descriptors(block, ctx));
        if descs.is_empty() { "@font-face { }".to_owned() } else { format!("@font-face {{ {descs} }}") }
    }

    /// Текст значения дескриптора `name` из объявления `decl` (`имя: значение`), `value` —
    /// значение; `None` — объявление неверно.
    fn value_text(name: &str, decl: &str, value: &str, ctx: &Context) -> Option<String> {
        if !matches!(name, "font-family" | "src") {
            return Self::descriptor_text(name, value, ctx);
        }
        let mut p = Parser::new(decl);
        let mut d = Descriptors::default();
        if declaration(&mut p, ctx, &mut d).is_err() || !p.is_exhausted() {
            return None;
        }
        if let Some(f) = d.family {
            // `CSSFontFamilyValue::CustomCSSText` → `SerializeFontFamily`.
            return Some(crate::value::Value::FamilyName(f).css_text());
        }
        let src = d.src?;
        Some(src.iter().map(FontSrc::css_text).collect::<Vec<_>>().join(", "))
    }

    /// [`FontFaceRule::descriptor_text`] дескриптора `name` правила с телом `block` (Blink
    /// `SetPropertyFromStyle`): последнее верное объявление; `None` — дескриптора нет.
    pub fn block_descriptor_text(block: &str, name: &str, ctx: &Context) -> Option<String> {
        let mut p = Parser::new(block);
        let mut found = None;
        while !p.is_exhausted() {
            let _ = p.parse_until_after(Delimiter::Semicolon, |p| {
                let n = p.expect_ident()?.to_ascii_lowercase();
                p.expect_colon()?;
                let n = match n.as_str() {
                    "font-width" => "font-stretch",
                    "-webkit-font-feature-settings" => "font-feature-settings",
                    n => n,
                };
                let at = p.position();
                while p.next().is_ok() {}
                if n == name
                    && let Some(t) = FontFaceRule::descriptor_text(name, p.slice_from(at), ctx)
                {
                    found = Some(t);
                }
                Ok::<_, Pe>(())
            });
        }
        found
    }

    /// Покрывает ли `unicode-range` символ.
    pub fn covers(&self, c: char) -> bool {
        covers(&self.unicode_range, c)
    }

    /// Пересекает ли `unicode-range` непустое множество символов текста.
    pub fn intersects(&self, text: &str) -> bool {
        text.chars().any(|c| self.covers(c))
    }

    /// Вычисление `calc()` по корневому шрифту и области просмотра документа.
    /// `GetFontSelectionCapabilities`: вес вне [1, 1000] (диапазон — `from < 1 || to > 1000` до
    /// перестановки концов) возвращает обычные вес, ширину и наклон.
    pub fn resolve(&self, env: &FontFaceEnv) -> ResolvedFontFace {
        let (mut weight, mut stretch, mut slope) =
            (self.weight.resolve(env), self.stretch.resolve(env), self.slope.resolve(env));
        let from = self.weight.from.resolve(env);
        let reset = match &self.weight.to {
            None => !(1.0..=1000.0).contains(&from),
            Some(to) => from < 1.0 || to.resolve(env) > 1000.0,
        };
        if reset {
            (weight, stretch, slope) =
                (FontRange::single(400.0), FontRange::single(100.0), FontRange::single(0.0));
        }
        let metric = |m: &Option<Scalar>| m.as_ref().map(|v| v.resolve(env) as f32);
        ResolvedFontFace {
            family: self.family.clone(),
            src: self.src.clone(),
            weight,
            stretch,
            slope,
            unicode_range: self.unicode_range.clone(),
            display: self.display,
            ascent_override: metric(&self.ascent_override),
            descent_override: metric(&self.descent_override),
            line_gap_override: metric(&self.line_gap_override),
            size_adjust: metric(&self.size_adjust).filter(|&v| v != 100.0),
            feature_settings: self.feature_settings.iter().map(|(t, v)| (t.clone(), v.resolve(env) as i32)).collect(),
            variation_settings: self.variation_settings.iter().map(|(t, v)| (t.clone(), v.resolve(env))).collect(),
        }
    }
}

#[derive(Default)]
struct Descriptors {
    family: Option<String>,
    src: Option<Vec<FontSrc>>,
    weight: Option<RangeSpec>,
    stretch: Option<RangeSpec>,
    slope: Option<RangeSpec>,
    /// `oblique 0deg` (`FontStyleObliqueZeroDegreeAsNormal`): значение — слово `normal`.
    zero_oblique: bool,
    variant: Option<Vec<&'static str>>,
    unicode_range: Option<Vec<(u32, u32)>>,
    display: Option<FontDisplay>,
    ascent: Option<Option<Scalar>>,
    descent: Option<Option<Scalar>>,
    line_gap: Option<Option<Scalar>>,
    size_adjust: Option<Option<Scalar>>,
    features: Option<Vec<(String, Scalar)>>,
    variations: Option<Vec<(String, Scalar)>>,
}

impl Descriptors {
    fn finish(self) -> Option<FontFaceRule> {
        Some(FontFaceRule {
            family: self.family?,
            src: self.src?,
            weight: self.weight.unwrap_or(RangeSpec::lit(400.0)),
            stretch: self.stretch.unwrap_or(RangeSpec::lit(100.0)),
            slope: self.slope.unwrap_or(RangeSpec::lit(0.0)),
            unicode_range: self.unicode_range.unwrap_or_default(),
            display: self.display.unwrap_or_default(),
            ascent_override: self.ascent.flatten(),
            descent_override: self.descent.flatten(),
            line_gap_override: self.line_gap.flatten(),
            size_adjust: self.size_adjust.flatten(),
            feature_settings: self.features.unwrap_or_default(),
            variation_settings: self.variations.unwrap_or_default(),
        })
    }
}

/// `ConsumeDeclaration` для `@font-face`; значение должно занять всё объявление.
fn declaration(p: &mut Parser, ctx: &Context, d: &mut Descriptors) -> Result<(), Pe> {
    let name = p.expect_ident()?.to_ascii_lowercase();
    p.expect_colon()?;
    let bad = |_: &Parser| Pe::custom(());
    macro_rules! set {
        ($slot:expr, $v:expr) => {{
            let v = $v.ok_or_else(|| bad(p))?;
            p.expect_exhausted()?;
            $slot = Some(v);
        }};
    }
    match name.as_str() {
        "font-family" => set!(d.family, family(p, ctx)),
        "src" => set!(d.src, src(p, ctx)),
        "unicode-range" => set!(d.unicode_range, unicode_range(p)),
        "font-display" => set!(d.display, display(p)),
        "font-stretch" | "font-width" => set!(d.stretch, stretch(p)),
        "font-style" => {
            let (slope, zero) = style(p, ctx).ok_or_else(|| bad(p))?;
            set!(d.slope, Some(slope));
            d.zero_oblique = zero;
        }
        "font-weight" => set!(d.weight, weight(p)),
        "font-variant" => set!(d.variant, variant(p)),
        "font-feature-settings" | "-webkit-font-feature-settings" => {
            set!(d.features, settings(p, integer))
        }
        "font-variation-settings" if (ctx.enabled)("FontVariationSettingsDescriptor") => {
            set!(d.variations, settings(p, |p| number(p, ValueRange::All)))
        }
        "ascent-override" => set!(d.ascent, metric(p)),
        "descent-override" => set!(d.descent, metric(p)),
        "line-gap-override" => set!(d.line_gap, metric(p)),
        "size-adjust" => set!(d.size_adjust, size_adjust(p)),
        _ => {}
    }
    Ok(())
}

/// `IsCSSWideKeyword` + `default`; `revert-rule` — по `CSSRevertRule`.
fn css_wide(w: &str, ctx: &Context) -> bool {
    ident_is(w, &["inherit", "initial", "unset", "revert", "revert-layer", "default"])
        || (w.eq_ignore_ascii_case("revert-rule") && (ctx.enabled)("CSSRevertRule"))
}

fn ident_is(t: &str, names: &[&str]) -> bool {
    names.iter().any(|n| t.eq_ignore_ascii_case(n))
}

/// `ConsumeIdent<…>`: слово из набора.
fn keyword(p: &mut Parser, set: &[&str]) -> Option<String> {
    p.try_parse(|p| {
        let s = p.expect_ident()?.to_ascii_lowercase();
        if ident_is(&s, set) { Ok(s) } else { Err(Pe::custom(())) }
    })
    .ok()
}

/// Число: литерал или `calc()` категории числа (`ConsumeNumber`).
fn number(p: &mut Parser, range: ValueRange) -> Option<Scalar> {
    if let Ok(v) = p.try_parse(|p| p.expect_number()) {
        return Some(Scalar::Lit(f64::from(v)));
    }
    calc_scalar(p, true, range, CalcCategory::Number)
}

/// Целое: литерал или `calc()` (`ConsumeInteger`).
fn integer(p: &mut Parser) -> Option<Scalar> {
    if let Ok(v) = p.try_parse(|p| p.expect_integer()) {
        return Some(Scalar::Lit(f64::from(v)));
    }
    calc_scalar(p, false, ValueRange::Integer, CalcCategory::Number)
}

/// `ConsumePercent` с неотрицательным диапазоном: литерал или `calc()`.
fn percent(p: &mut Parser) -> Option<Scalar> {
    p.skip_whitespace();
    let lit = p.try_parse(|p| {
        let start = p.position();
        match *p.next()? {
            Token::Percentage { unit_value, .. } if unit_value >= 0.0 => {
                // Blink хранит `double`; `cssparser` отдаёт `f32` с зажимом целого, число берём из текста.
                let text = p.slice_from(start);
                let n = text.find('%').map_or("", |i| &text[..i]);
                Ok(n.parse::<f64>().unwrap_or(f64::from(unit_value) * 100.0))
            }
            _ => Err(Pe::custom(())),
        }
    });
    match lit {
        Ok(v) => Some(Scalar::Lit(v)),
        Err(_) => calc_scalar(p, true, ValueRange::NonNegative, CalcCategory::Percent),
    }
}

/// Математическая функция заданной категории; вычисляется позже (`FontFaceRule::resolve`).
fn calc_scalar(p: &mut Parser, percent: bool, range: ValueRange, cat: CalcCategory) -> Option<Scalar> {
    p.try_parse(|p| calc::parse(p, percent, range, &|c| c == cat).ok_or(()))
        .ok()
        .map(|m| Scalar::Calc(Box::new(m)))
}

/// `ConsumeFontFamily` для дескриптора: родовое слово и CSS-wide/`default` недопустимы.
fn family(p: &mut Parser, ctx: &Context) -> Option<String> {
    if let Ok(s) = p.try_parse(|p| p.expect_string().map(|s| s.to_string())) {
        return Some(s);
    }
    family_idents(p, ctx)
}

/// `ConcatenateFamilyName` с проверкой родового слова (`ConsumeGenericFamily`).
fn family_idents(p: &mut Parser, ctx: &Context) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    while let Ok(s) = p.try_parse(|p| p.expect_ident().map(|s| s.to_string())) {
        parts.push(s);
    }
    if parts.is_empty() {
        return None;
    }
    if parts.len() == 1 {
        let id = ValueId::from_name(&parts[0]);
        if id.is_some_and(|id| id.between(ValueId::Serif, ValueId::Math)) {
            return None;
        }
        let w = &parts[0];
        if css_wide(w, ctx) {
            return None;
        }
    } else if ValueId::from_name(&parts[0]).is_some_and(|id| id.between(ValueId::Serif, ValueId::Math)) {
        // `ConsumeGenericFamily` смотрит только первое слово.
        return None;
    }
    Some(parts.join(" "))
}

/// `ConsumeFontFaceSrc`: элементы через запятую; неверный пропускается до запятой.
fn src(p: &mut Parser, ctx: &Context) -> Option<Vec<FontSrc>> {
    let mut out = Vec::new();
    loop {
        if let Ok(v) = p.parse_until_before(Delimiter::Comma, |p| src_entry(p, ctx)) {
            out.push(v);
        }
        if p.next().is_err() {
            break;
        }
    }
    (!out.is_empty()).then_some(out)
}

fn src_entry(p: &mut Parser, ctx: &Context) -> Result<FontSrc, Pe> {
    let err = |_: &Parser| Pe::custom(());
    let state = p.state();
    if let Token::Function(f) = p.next()?.clone()
        && f.eq_ignore_ascii_case("local")
    {
        let name = p.parse_nested_block(|p| {
            let n = match p.try_parse(|p| p.expect_string().map(|s| s.to_string())) {
                Ok(s) => s,
                Err(_) => family_idents_local(p, ctx).ok_or_else(|| Pe::custom(()))?,
            };
            p.expect_exhausted()?;
            Ok::<_, Pe>(n)
        })?;
        p.expect_exhausted()?;
        return Ok(FontSrc::Local(name));
    }
    p.reset(&state);
    let (url, modifiers) = url(p, ctx).ok_or_else(|| err(p))?;
    let mut format = None;
    let mut tech = Vec::new();
    if !p.is_exhausted() {
        let state = p.state();
        if matches!(p.next()?, Token::Function(f) if f.eq_ignore_ascii_case("format")) {
            format = Some(p.parse_nested_block(format_arg)?);
        } else {
            p.reset(&state);
        }
    }
    if !p.is_exhausted() {
        let state = p.state();
        if matches!(p.next()?, Token::Function(f) if f.eq_ignore_ascii_case("tech")) {
            tech = p.parse_nested_block(|p| tech_args(p, ctx))?;
        } else {
            p.reset(&state);
        }
    }
    p.expect_exhausted()?;
    Ok(FontSrc::Url { url, format, tech, modifiers })
}

/// `ConcatenateFamilyName` в `local()`: без проверки родовых слов.
fn family_idents_local(p: &mut Parser, ctx: &Context) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    while let Ok(s) = p.try_parse(|p| p.expect_ident().map(|s| s.to_string())) {
        parts.push(s);
    }
    if parts.len() == 1 && css_wide(&parts[0], ctx) {
        return None;
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// `ConsumeUrl`: `url(…)` без кавычек или `url("…" <модификаторы>)`.
fn url(p: &mut Parser, ctx: &Context) -> Option<(String, UrlModifiers)> {
    match p.next().ok()?.clone() {
        Token::UnquotedUrl(s) => Some((s.to_string(), UrlModifiers::default())),
        Token::Function(f) if f.eq_ignore_ascii_case("url") => {
            let with_modifiers = (ctx.enabled)("CSSURLRequestModifiers");
            p.parse_nested_block(|p| {
                let s = p.expect_string()?.to_string();
                p.skip_whitespace();
                let mut m = UrlModifiers::default();
                if with_modifiers {
                    m = url_modifiers(p).ok_or_else(|| Pe::custom(()))?;
                }
                p.expect_exhausted()?;
                Ok::<_, Pe>((s, m))
            })
            .ok()
        }
        _ => None,
    }
}

/// Аргумент `format()`: слово или строка; поддерживаемые форматы (`IsSupportedFontFormat`).
fn format_arg(p: &mut Parser) -> Result<String, Pe> {
    const IDENTS: &[&str] = &["collection", "opentype", "truetype", "woff", "woff2"];
    const STRINGS: &[&str] = &[
        "collection", "opentype", "truetype", "woff", "woff2", "woff-variations",
        "truetype-variations", "opentype-variations", "woff2-variations",
    ];
    let bad = |_: &Parser| Pe::custom(());
    let f = match p.next()?.clone() {
        Token::Ident(s) => {
            let s = s.to_ascii_lowercase();
            // `embedded-opentype`, `svg` и неизвестные слова отвергаются.
            if !IDENTS.contains(&s.as_str()) {
                return Err(bad(p));
            }
            s
        }
        Token::QuotedString(s) => {
            if !ident_is(&s, STRINGS) {
                return Err(bad(p));
            }
            s.to_string()
        }
        _ => return Err(bad(p)),
    };
    p.expect_exhausted()?;
    Ok(f)
}

/// Аргументы `tech()`: одно слово или несколько через запятую.
fn tech_args(p: &mut Parser, ctx: &Context) -> Result<Vec<String>, Pe> {
    let mut out = Vec::new();
    loop {
        let s = p.expect_ident()?.to_ascii_lowercase();
        // `ConsumeFontTechIdent` + `IsSupportedKeywordTech`: `avar2` слову не известно.
        let ok = match s.as_str() {
            "features-opentype" | "features-aat" | "color-colrv0" | "color-colrv1" | "color-sbix"
            | "color-cbdt" | "variations" | "palettes" => true,
            "incremental" => (ctx.enabled)("IncrementalFontTransfer"),
            _ => false,
        };
        if !ok {
            return Err(Pe::custom(()));
        }
        // `CSSFontFaceSrcValue::AppendTechnology`: повтор не добавляется.
        if !out.contains(&s) {
            out.push(s);
        }
        if p.is_exhausted() {
            return Ok(out);
        }
        p.expect_comma()?;
    }
}

fn unicode_range(p: &mut Parser) -> Option<Vec<(u32, u32)>> {
    let mut out = Vec::new();
    loop {
        let r = UnicodeRange::parse(p).ok()?;
        out.push((r.start, r.end));
        if p.try_parse(|p| p.expect_comma()).is_err() {
            return Some(out);
        }
    }
}

/// `ConsumeFontVariantList`: `all` — только первым и единственным, иначе `normal | small-caps`
/// через запятую; пустые места между запятыми пропускаются.
fn variant(p: &mut Parser) -> Option<Vec<&'static str>> {
    let mut out = Vec::new();
    loop {
        if keyword(p, &["all"]).is_some() {
            return out.is_empty().then(|| vec!["all"]);
        }
        if let Some(k) = keyword(p, &["normal", "small-caps"]) {
            out.push(if k == "normal" { "normal" } else { "small-caps" });
        }
        if p.try_parse(|p| p.expect_comma()).is_err() {
            return (!out.is_empty()).then_some(out);
        }
    }
}

fn display(p: &mut Parser) -> Option<FontDisplay> {
    Some(match keyword(p, &["auto", "block", "swap", "fallback", "optional"])?.as_str() {
        "auto" => FontDisplay::Auto,
        "block" => FontDisplay::Block,
        "swap" => FontDisplay::Swap,
        "fallback" => FontDisplay::Fallback,
        _ => FontDisplay::Optional,
    })
}

/// `ConsumeFontMetricOverride` + `ConvertFontMetricOverrideValue`: `normal` — `None`.
fn metric(p: &mut Parser) -> Option<Option<Scalar>> {
    if keyword(p, &["normal"]).is_some() {
        return Some(None);
    }
    percent(p).map(Some)
}

/// `ConsumePercent` для `size-adjust` (100% отбрасывается при вычислении).
fn size_adjust(p: &mut Parser) -> Option<Option<Scalar>> {
    percent(p).map(Some)
}

/// `ConsumeFontWeight` (режим `@font-face`). Числовой литерал вне [1, 1000] недопустим;
/// границы значений из `calc()` проверяет `FontFaceRule::resolve`.
fn weight(p: &mut Parser) -> Option<RangeSpec> {
    if let Some(k) = keyword(p, &["normal", "bold", "auto"]) {
        return Some(match k.as_str() {
            "normal" => RangeSpec::lit(400.0),
            "bold" => RangeSpec::lit(700.0),
            _ => RangeSpec::auto(400.0),
        });
    }
    let w = |p: &mut Parser| {
        let v = number(p, ValueRange::NonNegative)?;
        match v {
            Scalar::Lit(n) if !(1.0..=1000.0).contains(&n) => None,
            v => Some(v),
        }
    };
    let a = w(p)?;
    if p.is_exhausted() {
        return Some(RangeSpec::span(a, None));
    }
    Some(RangeSpec::span(a, Some(w(p)?)))
}

/// `ConsumeFontStretch` (режим `@font-face`).
fn stretch(p: &mut Parser) -> Option<RangeSpec> {
    const NAMED: [(&str, f64); 9] = [
        ("ultra-condensed", 50.0),
        ("extra-condensed", 62.5),
        ("condensed", 75.0),
        ("semi-condensed", 87.5),
        ("normal", 100.0),
        ("semi-expanded", 112.5),
        ("expanded", 125.0),
        ("extra-expanded", 150.0),
        ("ultra-expanded", 200.0),
    ];
    let names: Vec<&str> = NAMED.iter().map(|n| n.0).chain(["auto"]).collect();
    if let Some(k) = keyword(p, &names) {
        return Some(match NAMED.iter().find(|n| n.0 == k) {
            Some(n) => RangeSpec::lit(n.1),
            None => RangeSpec::auto(100.0),
        });
    }
    let a = percent(p)?;
    if p.is_exhausted() {
        return Some(RangeSpec::span(a, None));
    }
    Some(RangeSpec::span(a, Some(percent(p)?)))
}

/// Угол (`ConsumeAngle`): значение в градусах и сырое число литерала в единице записи
/// (для `IsAngleWithinLimits`); у `calc()` сырого числа нет.
fn angle(p: &mut Parser) -> Option<(Scalar, Option<f32>)> {
    let lit = p.try_parse(|p| match *p.next()? {
        Token::Dimension { value, ref unit, .. } => match &*unit.to_ascii_lowercase() {
            "deg" => Ok((value, value)),
            "grad" => Ok((value * 0.9, value)),
            "rad" => Ok((value.to_degrees(), value)),
            "turn" => Ok((value * 360.0, value)),
            _ => Err(Pe::custom(())),
        },
        _ => Err(Pe::custom(())),
    });
    match lit {
        Ok((deg, raw)) => Some((Scalar::Lit(f64::from(deg)), Some(raw))),
        Err(_) => calc_scalar(p, false, ValueRange::All, CalcCategory::Angle).map(|c| (c, None)),
    }
}

/// `ConsumeFontStyle` (режим `@font-face`). Второе значение — `IsAngleZero` всех углов при
/// `FontStyleObliqueZeroDegreeAsNormal`: дескриптор становится словом `normal`.
fn style(p: &mut Parser, ctx: &Context) -> Option<(RangeSpec, bool)> {
    if let Some(k) = keyword(p, &["normal", "italic", "auto"]) {
        let slope = match k.as_str() {
            "normal" => RangeSpec::lit(0.0),
            "italic" => RangeSpec::lit(14.0),
            _ => RangeSpec::auto(0.0),
        };
        return Some((slope, false));
    }
    keyword(p, &["oblique"])?;
    let Some(a) = angle(p) else {
        return Some((RangeSpec::lit(14.0), false));
    };
    // `IsAngleWithinLimits`: сырое число литерала в единице записи, у `calc()` границ нет.
    let ok = |v: &(Scalar, Option<f32>)| v.1.is_none_or(|n| (-90.0..=90.0).contains(&n));
    if !ok(&a) {
        return None;
    }
    // У `calc()` (числа литерала нет) ноль не распознаётся.
    let zero = |v: &(Scalar, Option<f32>)| v.1 == Some(0.0) && (ctx.enabled)("FontStyleObliqueZeroDegreeAsNormal");
    if p.is_exhausted() {
        let z = zero(&a);
        return Some((RangeSpec::span(a.0, None), z));
    }
    let b = angle(p).filter(ok)?;
    let z = zero(&a) && zero(&b);
    Some((RangeSpec::span(a.0, Some(b.0)), z))
}

/// `ConsumeFontSettings`: `normal` или `"тег" [значение | on | off]` через запятую.
fn settings(p: &mut Parser, mut value: impl FnMut(&mut Parser) -> Option<Scalar>) -> Option<Vec<(String, Scalar)>> {
    if keyword(p, &["normal"]).is_some() {
        return Some(Vec::new());
    }
    let mut out = Vec::new();
    loop {
        let tag = p.try_parse(|p| p.expect_string().map(|s| s.to_string())).ok()?;
        if tag.chars().count() != 4 || tag.chars().any(|c| !(' '..='~').contains(&c)) {
            return None;
        }
        let v = match value(p) {
            Some(v) => v,
            None => match keyword(p, &["on", "off"]) {
                Some(k) => Scalar::Lit(f64::from(k == "on")),
                None => Scalar::Lit(1.0),
            },
        };
        out.push((tag, v));
        if p.try_parse(|p| p.expect_comma()).is_err() {
            return Some(out);
        }
    }
}
