// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/core/css/cssom/):
//   style_value_factory.cc, css_keyword_value.cc, style_property_map.cc
//   ../../build/scripts/core/css/templates/cssom_types.cc.tmpl, cssom_keywords.cc.tmpl

//! Переход между значениями CSS и объектами Typed OM: `StyleValueFactory`, проверка
//! `PropertyCanTake` и значение для записи (`StyleValueToCSSValue`).

use super::{Data, PropertyName, StyleValue};
use untra_css::{self as css, BaseType, Context, NameMatch, PropertyId, Sep, Value, ValueId};
use untra_js::{AnyGc, Gc, GcCell, Scope};

/// Включён ли признак платформы окна.
pub(super) type Enabled<'a> = &'a dyn Fn(&str) -> bool;

/// `CSSParserContext(ExecutionContext)`: разбор в стандартном режиме и в документе с quirks.
pub(super) fn context(enabled: Enabled<'_>) -> Context<'_> {
    Context { enabled, ua_sheet: false, quirks: false }
}

impl PropertyName {
    /// `CSSPropertyName::From`: алиас разрешается, неизвестное имя — `None`.
    pub(super) fn parse(name: &str, enabled: Enabled<'_>) -> Option<PropertyName> {
        Some(match PropertyId::parse_name(name, enabled, false)? {
            NameMatch::Variable => PropertyName::Custom(name.to_string()),
            NameMatch::Property(p) => PropertyName::Standard(p.resolve()),
        })
    }
}

/// `CreateStyleValue`.
fn create<'s>(cx: &mut Scope<'s, '_>, v: &Value) -> Option<Gc<'s, StyleValue>> {
    match v {
        Value::Ident(id) => Some(StyleValue::keyword(cx, id.name().to_string())),
        Value::CustomIdent(name) => Some(StyleValue::keyword(cx, name.clone())),
        Value::Numeric(..) | Value::Math(_) => StyleValue::number_from_value(cx, v),
        Value::Color(c) => {
            let data = Data::Unsupported { name: None, text: GcCell::new(v.css_text()), color: Some(*c) };
            Some(StyleValue::new(cx, data))
        }
        Value::Function(ValueId::Url, _) => Some(StyleValue::new(cx, Data::Image(v.clone()))),
        _ => None,
    }
}

/// `CreateStyleValueWithPropertyInternal`: свойства, чьё значение хранится не так, как его видит
/// Typed OM.
fn create_for_property<'s>(
    cx: &mut Scope<'s, '_>,
    prop: PropertyId,
    v: &Value,
) -> Option<Gc<'s, StyleValue>> {
    use PropertyId::*;
    match prop {
        BorderBottomLeftRadius | BorderBottomRightRadius | BorderTopLeftRadius | BorderTopRightRadius
        | BorderEndEndRadius | BorderEndStartRadius | BorderStartEndRadius | BorderStartStartRadius => match v {
            Value::List(Sep::Space, pair) if matches!(&pair[..], [a, b] if a == b) => create(cx, &pair[0]),
            _ => None,
        },
        BackgroundSize | MaskSize => match v {
            Value::List(Sep::Space, pair) if matches!(pair[..], [_, Value::Ident(ValueId::Auto)]) => {
                create(cx, &pair[0])
            }
            _ => None,
        },
        AccentColor
        | CaretColor
        | BackgroundColor
        | BorderBottomColor
        | BorderLeftColor
        | BorderRightColor
        | BorderTopColor
        | Color
        | ColumnRuleColor
        | FloodColor
        | LightingColor
        | OutlineColor
        | StopColor
        | TextDecorationColor
        | TextEmphasisColor => match v {
            Value::Ident(ValueId::Auto) if matches!(prop, AccentColor | CaretColor) => create(cx, v),
            Value::Ident(ValueId::Currentcolor) => create(cx, v),
            _ => Some(StyleValue::unsupported(cx, PropertyName::Standard(prop), v.css_text())),
        },
        ClipPath | Contain | ContainerType | ContainerName | FontVariantEastAsian | FontVariantLigatures
        | FontVariantNumeric | GridAutoFlow | OffsetRotate | AlignItems | TextDecorationLine | TextTransform
        | TextIndent | TransitionProperty | TouchAction => match v {
            Value::List(_, items) if items.len() == 1 => create(cx, &items[0]),
            _ => None,
        },
        Transform => StyleValue::transform_from_value(cx, v),
        OffsetAnchor | OffsetPosition | ObjectPosition | PerspectiveOrigin | TransformOrigin => {
            StyleValue::position_from_value(cx, v)
        }
        WillChange => match v {
            Value::List(_, items) if matches!(items[..], [Value::Ident(ValueId::Auto)]) => {
                create(cx, &items[0])
            }
            _ => None,
        },
        _ => None,
    }
}

/// `CreateStyleValueWithProperty`.
fn create_with_property<'s>(
    cx: &mut Scope<'s, '_>,
    name: &PropertyName,
    v: &Value,
    enabled: Enabled<'_>,
) -> Option<Gc<'s, StyleValue>> {
    let PropertyName::Standard(prop) = name else {
        let Value::Unparsed(text) = v else { return None };
        return Some(StyleValue::unparsed_from_text(cx, text));
    };
    match v {
        Value::PendingSubstitution(..) => return None,
        v if v.is_css_wide() => return create(cx, v),
        // Текстом хранятся и значения с `anchor()`: подстановки в них нет.
        Value::Unparsed(text) if css::unparsed_declaration(text, true, &context(enabled)).is_some() => {
            return Some(StyleValue::unparsed_from_text(cx, text));
        }
        _ => {}
    }
    // Имя известного свойства Blink хранит номером, ключевым словом оно не становится
    // (`CSSKeywordValue::FromCSSValue`).
    if let (PropertyId::TransitionProperty | PropertyId::WillChange, Value::CustomIdent(ident)) = (*prop, v)
        && PropertyName::parse(ident, enabled).is_some()
    {
        return None;
    }
    // `CSSOMTypes::IsPropertySupported`.
    if prop.typedom_types().is_empty() {
        return Some(StyleValue::unsupported(cx, name.clone(), v.css_text()));
    }
    match create_for_property(cx, *prop, v) {
        Some(out) => Some(out),
        None => create(cx, v),
    }
}

/// `StyleValueFactory::CssValueToStyleValue` (неповторяемое свойство).
pub(super) fn to_style_value<'s>(
    cx: &mut Scope<'s, '_>,
    name: &PropertyName,
    v: &Value,
    enabled: Enabled<'_>,
) -> Gc<'s, StyleValue> {
    match create_with_property(cx, name, v, enabled) {
        Some(out) => out,
        None => StyleValue::unsupported(cx, name.clone(), v.css_text()),
    }
}

/// `StyleValueFactory::CssValueToStyleValueVector`: у повторяемого свойства — по элементам списка.
pub(super) fn to_style_values<'s>(
    cx: &mut Scope<'s, '_>,
    name: &PropertyName,
    v: &Value,
    enabled: Enabled<'_>,
) -> Vec<AnyGc<'s>> {
    if let Some(out) = create_with_property(cx, name, v, enabled) {
        return vec![AnyGc::from(out)];
    }
    // Разделитель таблицы Blink не сверяет: у `background-image` там пробел, а слои через запятую.
    let repeated = matches!(name, PropertyName::Standard(prop) if prop.separator().is_some());
    if let Value::List(_, items) = v
        && repeated
    {
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            match create_with_property(cx, name, item, enabled) {
                Some(v) => out.push(AnyGc::from(v)),
                None => return vec![AnyGc::from(StyleValue::unsupported(cx, name.clone(), v.css_text()))],
            }
        }
        return out;
    }
    vec![AnyGc::from(StyleValue::unsupported(cx, name.clone(), v.css_text()))]
}

/// `StyleValueFactory::FromString`; пустой список — текст не разобрался.
pub(super) fn from_string<'s>(
    cx: &mut Scope<'s, '_>,
    name: &PropertyName,
    text: &str,
    enabled: Enabled<'_>,
) -> Vec<AnyGc<'s>> {
    let ctx = context(enabled);
    let PropertyName::Standard(prop) = name else {
        return match css::unparsed_declaration(text, false, &ctx).filter(|t| !t.is_empty()) {
            Some(text) => vec![AnyGc::from(StyleValue::unparsed_from_text(cx, &text))],
            None => Vec::new(),
        };
    };
    let Some(parsed) = css::parse_value(*prop, text, &ctx) else { return Vec::new() };
    match &parsed[..] {
        [(prop, v)] => {
            let out = to_style_values(cx, &PropertyName::Standard(*prop), v, enabled);
            // `SetCSSText(css_text)`: неподдержанное значение помнит исходный текст.
            if let [only] = &out[..]
                && let Some(only) = only.downcast::<StyleValue>()
                && let Data::Unsupported { text: held, .. } = &only.data
            {
                held.set(cx, text.to_string());
            }
            out
        }
        // Сокращённое свойство, в том числе с подстановкой.
        _ => vec![AnyGc::from(StyleValue::unsupported(cx, name.clone(), text.to_string()))],
    }
}

/// `CSSOMKeywords::ValidKeywordForProperty`.
pub(super) fn takes_keyword(prop: PropertyId, text: &str) -> bool {
    let id = ValueId::from_name(text);
    if id.is_some_and(|id| Value::Ident(id).is_css_wide()) {
        return true;
    }
    if prop.takes_custom_ident() {
        return id != Some(ValueId::Default);
    }
    // Слова таблицы — в нижнем регистре, как имена `CSSValueID`.
    id.is_some_and(|id| {
        prop.typedom_types().iter().any(|t| t == "Keyword") && prop.typedom_keywords().iter().any(|k| k == id.name())
    })
}

/// `CSSOMTypes::PropertyCanTake`.
pub(super) fn property_can_take(
    cx: &mut Scope<'_, '_>,
    name: &PropertyName,
    v: &StyleValue,
    enabled: Enabled<'_>,
) -> bool {
    if let Some(text) = v.keyword_text(cx) {
        return matches!(name, PropertyName::Standard(prop) if takes_keyword(*prop, &text));
    }
    match &v.data {
        Data::Unsupported { name: own, .. } => return own.as_ref() == Some(name),
        Data::Unparsed(_) => {
            let text = v.unparsed_text(cx).unwrap_or_default();
            return css::is_valid_declaration_value(&text, &context(enabled));
        }
        _ => {}
    }
    let PropertyName::Standard(prop) = name else { return false };
    let number = v.numeric_type(cx);
    let of = |b: BaseType| number.is_some_and(|t| t.matches_base(b));
    prop.typedom_types().iter().any(|t| match t {
        "Length" => of(BaseType::Length),
        "Angle" => of(BaseType::Angle),
        "Time" => of(BaseType::Time),
        "Resolution" => of(BaseType::Resolution),
        "Flex" => of(BaseType::Flex),
        "Number" => number.is_some_and(|t| t.matches_number()),
        "Percentage" => number.is_some_and(|t| t.matches_percentage()),
        "Image" => matches!(v.data, Data::Image(_)),
        "Transform" => matches!(v.data, Data::Transform(_)),
        "Position" => matches!(v.data, Data::Position { .. }),
        _ => false,
    })
}

/// `StyleValueToCSSValue`: значение для записи в свойство; `None` — свойство его не принимает.
fn to_css_value(cx: &mut Scope<'_, '_>, name: &PropertyName, v: &StyleValue, enabled: Enabled<'_>) -> Option<Value> {
    if !property_can_take(cx, name, v, enabled) {
        return None;
    }
    let PropertyName::Standard(prop) = name else { return v.to_value(cx) };
    let ctx = context(enabled);
    if matches!(v.data, Data::Unsupported { .. }) {
        return css::parse_single(*prop, &v.text(cx), &ctx);
    }
    if let Some(text) = v.keyword_text(cx)
        && prop.takes_custom_ident()
        && !ValueId::from_name(&text).is_some_and(|id| Value::Ident(id).is_css_wide())
    {
        return css::parse_single(*prop, &v.text(cx), &ctx);
    }
    if v.numeric_type(cx).is_some() {
        return css::declared_number(*prop, &v.snapshot(cx)?);
    }
    v.to_value(cx)
}

/// `CoerceStyleValueOrString` и `CoerceStyleValuesOrStrings`: аргументы `set()` и `append()` →
/// значение объявления; `None` — `Invalid type for property`.
pub(super) fn coerce<'s>(
    cx: &mut Scope<'s, '_>,
    name: &PropertyName,
    args: &[super::map::StyleValueArg<'s>],
    enabled: Enabled<'_>,
) -> Option<Value> {
    use super::map::StyleValueArg;
    let separator = match name {
        PropertyName::Standard(prop) => prop.separator(),
        PropertyName::Custom(_) => None,
    };
    if separator.is_none() && args.len() != 1 {
        return None;
    }
    let mut values: Vec<AnyGc<'s>> = Vec::with_capacity(args.len());
    for arg in args {
        match arg {
            StyleValueArg::CSSStyleValue(v) => values.push(AnyGc::from(*v)),
            StyleValueArg::String(text) => {
                let parsed = from_string(cx, name, text, enabled);
                if parsed.is_empty() {
                    return None;
                }
                values.extend(parsed);
            }
        }
    }
    let Some(separator) = separator else {
        let [only] = &values[..] else { return None };
        let only = only.downcast::<StyleValue>()?;
        return to_css_value(cx, name, &only, enabled);
    };
    let mut items = Vec::with_capacity(values.len());
    for v in &values {
        let v = v.downcast::<StyleValue>()?;
        match to_css_value(cx, name, &v, enabled)? {
            v if v.is_css_wide() || matches!(v, Value::Unparsed(_)) => {
                return (values.len() == 1).then_some(v);
            }
            Value::List(sep, inner) if sep == separator => items.extend(inner),
            v => items.push(v),
        }
    }
    (!items.is_empty()).then_some(Value::List(separator, items))
}
