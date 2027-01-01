// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/core/css/):
//   css_syntax_string_parser.cc (Parse, ConsumeSyntaxComponent, ConsumeDataTypeName, ConsumeIdent,
//     ConsumeRepeatIfPresent, ParseSyntaxType)
//   css_syntax_definition.cc (ConsumeSingleType, ConsumeSyntaxComponent, Parse, ToString)
//   property_registration.cc (ConvertSyntax, ConvertInherits, ConvertInitial)
//   css_property_rule.cc (cssText, syntax, inherits, initialValue)
//   css_value.cc, css_numeric_literal_value.cc, css_math_expression_node.cc,
//     css_color_mix_value.cc, css_relative_color_value.cc (IsComputationallyIndependent)
//   parser/css_parser_impl.cc (ConsumePropertyRule)

//! Синтаксис зарегистрированных свойств (`CSSSyntaxDefinition`) и правило `@property`.

use cssparser::{Delimiter, ParseError, Parser, Token};

use super::{Bound, Context};
use crate::calc::{MathNode, MathNodeKind};
use crate::keywords::ValueId;
use crate::value::{Sep, Unit, Value, serialize_identifier, serialize_string};
use crate::variable;

/// `CSSSyntaxType`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyntaxType {
    /// `*` (`kTokenStream`): значение — исходный текст.
    Universal,
    /// Слово, с которым значение совпадает точно.
    Ident(String),
    Length,
    Number,
    Percentage,
    LengthPercentage,
    Color,
    Image,
    Url,
    Integer,
    Angle,
    Time,
    Resolution,
    TransformFunction,
    TransformList,
    CustomIdent,
    String,
}

impl SyntaxType {
    /// `ParseSyntaxType`: имя внутри `<…>`, с учётом регистра.
    fn from_name(name: &str) -> Option<SyntaxType> {
        Some(match name {
            "length" => SyntaxType::Length,
            "number" => SyntaxType::Number,
            "percentage" => SyntaxType::Percentage,
            "length-percentage" => SyntaxType::LengthPercentage,
            "color" => SyntaxType::Color,
            "image" => SyntaxType::Image,
            "url" => SyntaxType::Url,
            "integer" => SyntaxType::Integer,
            "angle" => SyntaxType::Angle,
            "time" => SyntaxType::Time,
            "resolution" => SyntaxType::Resolution,
            "transform-function" => SyntaxType::TransformFunction,
            "transform-list" => SyntaxType::TransformList,
            "custom-ident" => SyntaxType::CustomIdent,
            "string" => SyntaxType::String,
            _ => return None,
        })
    }
}

/// `CSSSyntaxComponent`: тип и множитель (`None`, `+` — через пробел, `#` — через запятую).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Component {
    ty: SyntaxType,
    repeat: Option<Sep>,
}

/// `CSSSyntaxDefinition`: разобранная строка `syntax`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Syntax {
    components: Vec<Component>,
}

/// Значение, разобранное по `Syntax`: какой компонент подошёл и само значение (при множителе —
/// список).
#[derive(Clone, Debug, PartialEq)]
pub struct SyntaxValue {
    pub ty: SyntaxType,
    pub value: Value,
}

/// `IsHTMLSpace`.
fn trim_space(s: &str) -> &str {
    s.trim_start_matches([' ', '\t', '\n', '\r', '\x0c'])
}

impl Syntax {
    /// `CSSSyntaxStringParser::Parse`.
    pub fn parse(text: &str) -> Option<Syntax> {
        let mut rest = trim_space(text);
        if let Some(tail) = rest.strip_prefix('*') {
            return trim_space(tail).is_empty().then(Syntax::universal);
        }
        let mut components = Vec::new();
        loop {
            let (component, tail) = component(trim_space(rest))?;
            components.push(component);
            rest = trim_space(tail);
            if rest.is_empty() {
                return Some(Syntax { components });
            }
            rest = rest.strip_prefix('|')?;
        }
    }

    /// `CreateUniversal`: `*`.
    pub fn universal() -> Syntax {
        Syntax { components: vec![Component { ty: SyntaxType::Universal, repeat: None }] }
    }

    /// Компоненты по порядку: тип и разделитель списка (множитель).
    pub fn components(&self) -> impl Iterator<Item = (&SyntaxType, Option<Sep>)> {
        self.components.iter().map(|c| (&c.ty, c.repeat))
    }

    pub fn is_universal(&self) -> bool {
        self.components.first().is_some_and(|c| c.ty == SyntaxType::Universal)
    }

    /// `CSSSyntaxDefinition::Parse`: первый компонент, которому подходит весь `text`.
    /// `attr_tainted` — в тексте есть подстановка `attr()`: `<url>` тогда недопустим.
    pub fn parse_value(&self, text: &str, attr_tainted: bool, ctx: &Context) -> Option<SyntaxValue> {
        if self.is_universal() {
            // `ParseUniversalSyntaxValue`.
            return match super::custom_property_value(text, ctx)? {
                value @ Value::Unparsed(_) => Some(SyntaxValue { ty: SyntaxType::Universal, value }),
                _ => None,
            };
        }
        self.components.iter().find_map(|c| {
            let mut p = Parser::new(text);
            let value = consume_component(c, &mut p, attr_tainted, ctx)?;
            p.is_exhausted().then(|| SyntaxValue { ty: c.ty.clone(), value })
        })
    }
}

/// `ConsumeSyntaxComponent` строки синтаксиса: компонент с множителем и остаток.
fn component(text: &str) -> Option<(Component, &str)> {
    let (ty, rest) = if let Some(tail) = text.strip_prefix('<') {
        let (name, rest) = tail.split_once('>')?;
        (SyntaxType::from_name(name)?, rest)
    } else {
        // `IsNameStartCodePoint` или `\`: слово, начинающееся с дефиса, недопустимо.
        let first = text.chars().next()?;
        if !(first.is_ascii_alphabetic() || first == '_' || first == '\\' || !first.is_ascii()) {
            return None;
        }
        let mut p = Parser::new(text);
        let start = p.position();
        let name = match p.next_including_whitespace_and_comments() {
            Ok(Token::Ident(name)) => name.to_string(),
            _ => return None,
        };
        if ValueId::from_name(&name).is_some_and(crate::value::is_css_wide)
            || name.eq_ignore_ascii_case("default")
        {
            return None;
        }
        let len = p.slice_from(start).len();
        (SyntaxType::Ident(name), &text[len..])
    };
    // `IsPreMultiplied`.
    let (repeat, rest) = match rest.as_bytes().first() {
        Some(b'+') if ty != SyntaxType::TransformList => (Some(Sep::Space), &rest[1..]),
        Some(b'#') if ty != SyntaxType::TransformList => (Some(Sep::Comma), &rest[1..]),
        _ => (None, rest),
    };
    Some((Component { ty, repeat }, rest))
}

/// `ConsumeSyntaxComponent` значения.
fn consume_component(c: &Component, p: &mut Parser, attr_tainted: bool, ctx: &Context) -> Option<Value> {
    let Some(sep) = c.repeat else { return consume_single(&c.ty, p, attr_tainted, ctx) };
    let mut list = Vec::new();
    loop {
        list.push(consume_single(&c.ty, p, attr_tainted, ctx)?);
        let more = match sep {
            Sep::Comma => p.try_parse(|p| p.expect_comma()).is_ok(),
            _ => !p.is_exhausted(),
        };
        if !more {
            return Some(Value::List(sep, list));
        }
    }
}

/// `ConsumeSingleType`.
fn consume_single(ty: &SyntaxType, p: &mut Parser, attr_tainted: bool, ctx: &Context) -> Option<Value> {
    // `ParserModeOverridingScope(kHTMLStandardMode)`.
    let standard = &Context { ua_sheet: false, quirks: false, ..*ctx };
    match ty {
        SyntaxType::Universal => None,
        SyntaxType::Ident(name) => p
            .try_parse(|p| match p.next() {
                Ok(Token::Ident(s)) if **s == **name => Ok(Value::CustomIdent(name.clone())),
                _ => Err(()),
            })
            .ok(),
        SyntaxType::Length => super::length_percent(p, standard, Bound::All, false),
        SyntaxType::Number => super::number(p, Bound::All),
        SyntaxType::Percentage => super::percent(p, Bound::All),
        SyntaxType::LengthPercentage => super::length_percent(p, standard, Bound::All, true),
        SyntaxType::Color => super::color(p, standard),
        SyntaxType::Image => super::misc::image(p, ctx),
        SyntaxType::Url if attr_tainted => None,
        SyntaxType::Url => super::misc::url(p),
        SyntaxType::Integer => super::integer(p),
        SyntaxType::Angle => {
            // `ConsumeAngle` без признака `unitless_zero_feature`: `0` без единицы недопустим.
            let state = p.state();
            let unitless = matches!(p.next(), Ok(Token::Number { .. }));
            p.reset(&state);
            if unitless { None } else { super::gradient::angle(p) }
        }
        SyntaxType::Time => super::animation_props::time(p, Bound::All),
        SyntaxType::Resolution => super::misc::resolution(p),
        SyntaxType::TransformFunction => super::transform::transform_function(p, ctx, false),
        SyntaxType::TransformList => super::transform::transform(p, ctx, false),
        SyntaxType::CustomIdent => super::custom_ident(p, ctx),
        SyntaxType::String => p
            .try_parse(|p| p.expect_string().map(|s| Value::String(s.to_string())))
            .ok(),
    }
}

/// Длина, зависящая от шрифта, строки или контейнера (`IsRelativeUnit` без единиц окна).
fn depends_on_element(u: Unit) -> bool {
    matches!(
        u,
        Unit::Length(
            "__qem" | "em" | "ex" | "ch" | "rem" | "rex" | "rch" | "ic" | "ric" | "lh" | "rlh" | "cap" | "rcap"
                | "cqw" | "cqh" | "cqi" | "cqb" | "cqmin" | "cqmax"
        )
    )
}

fn independent_node(n: &MathNode) -> bool {
    match n.kind() {
        MathNodeKind::Literal(_, u) => !depends_on_element(u),
        MathNodeKind::ClampNone => true,
        MathNodeKind::Operation(_) => n.operands().all(|n| independent_node(&n)),
    }
}

/// `CSSValue::IsComputationallyIndependent`.
fn independent(v: &Value) -> bool {
    match v {
        Value::Numeric(_, u) => !depends_on_element(*u),
        Value::Math(m) => independent_node(&m.root()),
        // `kLightDarkValuePairClass` — ветка `default`.
        Value::Function(ValueId::LightDark, _) => true,
        Value::List(_, items) | Value::Function(_, items) => items.iter().all(independent),
        _ => true,
    }
}

impl SyntaxValue {
    /// `CSSValue::CssText`.
    pub fn css_text(&self) -> String {
        self.value.css_text()
    }

    /// `CSSValue::IsComputationallyIndependent`: значение не зависит от элемента.
    pub fn is_computationally_independent(&self, ctx: &Context) -> bool {
        match (&self.ty, &self.value) {
            (SyntaxType::Universal, Value::Unparsed(text)) => {
                variable::unparsed(&mut Parser::new(text), false, true, ctx).is_none()
            }
            // Изображения — ветка `default` (`TODO(timloh): Image values can also contain lengths`).
            (SyntaxType::Image, _) => true,
            (_, value) => independent(value),
        }
    }
}

/// `StyleRuleProperty`: верное правило `@property` (неверное отбрасывается при разборе).
#[derive(Clone, Debug, PartialEq)]
pub struct PropertyRule {
    name: String,
    syntax_text: String,
    syntax: Syntax,
    inherits: bool,
    initial: Option<(String, SyntaxValue)>,
}

type Pe = ParseError<()>;

#[derive(Default)]
struct Descriptors {
    syntax: Option<(String, Syntax)>,
    inherits: Option<bool>,
    initial: Option<String>,
}

/// `AtRuleDescriptorParser::ParseAtPropertyDescriptor`: неверный дескриптор пропускается.
fn descriptor(p: &mut Parser, d: &mut Descriptors, ctx: &Context) -> Option<()> {
    let name = p.expect_ident().ok()?.to_ascii_lowercase();
    p.expect_colon().ok()?;
    match name.as_str() {
        "syntax" => {
            let text = p.expect_string().ok()?.to_string();
            let syntax = Syntax::parse(&text).filter(|_| p.is_exhausted())?;
            d.syntax = Some((text, syntax));
        }
        "inherits" => {
            let value = p.expect_ident().ok()?.to_ascii_lowercase();
            let value = match value.as_str() {
                "true" => true,
                "false" => false,
                _ => return None,
            };
            if p.is_exhausted() {
                d.inherits = Some(value);
            }
        }
        "initial-value" => d.initial = Some(variable::unparsed(p, false, false, ctx)?),
        _ => {}
    }
    Some(())
}

impl PropertyRule {
    /// Тело правила `{…}`; `None` — правило неверно: нет верного `syntax` или `inherits`, либо
    /// `initial-value` не подходит (`ConvertInitial`).
    pub(crate) fn parse_block(name: String, p: &mut Parser, ctx: &Context) -> Option<PropertyRule> {
        let mut d = Descriptors::default();
        loop {
            let state = p.state();
            match p.next() {
                Err(_) => break,
                Ok(Token::Semicolon) => {}
                Ok(Token::AtKeyword(_)) => {
                    while let Ok(t) = p.next() {
                        if matches!(t, Token::Semicolon | Token::CurlyBracketBlock) {
                            break;
                        }
                    }
                }
                Ok(_) => {
                    p.reset(&state);
                    let _ = p.parse_until_after(Delimiter::Semicolon, |p| {
                        if descriptor(p, &mut d, ctx).is_none() {
                            while p.next().is_ok() {}
                        }
                        Ok::<_, Pe>(())
                    });
                }
            }
        }
        let (syntax_text, syntax) = d.syntax?;
        let initial = match d.initial {
            Some(text) => {
                let value = syntax
                    .parse_value(&text, false, ctx)
                    .filter(|v| v.is_computationally_independent(ctx))?;
                Some((text, value))
            }
            None if syntax.is_universal() => None,
            None => return None,
        };
        Some(PropertyRule { name, syntax_text, syntax, inherits: d.inherits?, initial })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Строка дескриптора `syntax`, как записана.
    pub fn syntax_text(&self) -> &str {
        &self.syntax_text
    }

    pub fn syntax(&self) -> &Syntax {
        &self.syntax
    }

    pub fn inherits(&self) -> bool {
        self.inherits
    }

    /// Текст дескриптора `initial-value`.
    pub fn initial_text(&self) -> Option<&str> {
        self.initial.as_ref().map(|(text, _)| text.as_str())
    }

    /// Разобранное по `syntax` начальное значение.
    pub fn initial(&self) -> Option<&SyntaxValue> {
        self.initial.as_ref().map(|(_, value)| value)
    }

    /// `CSSPropertyRule::cssText`.
    pub fn css_text(&self) -> String {
        let mut out = String::from("@property ");
        serialize_identifier(&self.name, &mut out);
        out.push_str(" { syntax: ");
        serialize_string(&self.syntax_text, &mut out);
        out.push_str(if self.inherits { "; inherits: true;" } else { "; inherits: false;" });
        let initial = self.initial_text().map(|t| Value::Unparsed(t.to_owned()).css_text());
        if let Some(text) = initial.filter(|t| !t.is_empty()) {
            out.push_str(" initial-value: ");
            out.push_str(&text);
            out.push(';');
        }
        out.push_str(" }");
        out
    }
}
