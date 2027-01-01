// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/core/css/cssom/):
//   css_style_value.cc, css_keyword_value.cc

//! `CSSStyleValue` (текст, `parse`, `parseAll`), `CSSKeywordValue`, `CSSImageValue`.

use super::{Data, PropertyName, StyleValue, factory};
use crate::Dom;
use untra_bindings::{CSSImageValueMethods, CSSKeywordValueMethods, CSSStyleValueMethods};
use untra_css::{Value, ValueId};
use untra_js::{AnyGc, Error, Fallible, Gc, GcCell, Scope};

fn check_keyword(text: &str) -> Fallible<()> {
    if text.is_empty() {
        return Err(Error::Type("CSSKeywordValue does not support empty strings".into()));
    }
    Ok(())
}

impl StyleValue {
    /// `CSSKeywordValue::ToCSSValue`.
    pub(super) fn keyword_to_value(&self, cx: &mut Scope<'_, '_>) -> Option<Value> {
        let text = self.keyword_text(cx)?;
        Some(match ValueId::from_name(&text) {
            Some(id) => Value::Ident(id),
            None => Value::CustomIdent(text),
        })
    }

    /// `ToCSSValue`; `None` — значение в CSS не выражается (неподдержанное — только текст).
    pub(super) fn to_value(&self, cx: &mut Scope<'_, '_>) -> Option<Value> {
        match &self.data {
            Data::Keyword(_) => self.keyword_to_value(cx),
            Data::Unit { .. } | Data::Math { .. } => self.snapshot(cx)?.to_value(),
            Data::Position { .. } => self.position_to_value(cx),
            Data::Transform(_) => self.transform_to_value(cx),
            Data::Unparsed(_) => self.unparsed_to_value(cx),
            Data::Image(v) => Some(v.clone()),
            Data::Unsupported { color, .. } => color.map(Value::Color),
        }
    }

    /// `CSSStyleValue::toString`.
    pub(super) fn text(&self, cx: &mut Scope<'_, '_>) -> String {
        match &self.data {
            Data::Unit { .. } | Data::Math { .. } => self.snapshot(cx).map(|n| n.css_text()),
            Data::Unparsed(_) => self.unparsed_text(cx),
            Data::Unsupported { text, .. } => Some(text.with(cx, |t| t.clone())),
            _ => self.to_value(cx).map(|v| v.css_text()),
        }
        .unwrap_or_default()
    }

    pub(super) fn unsupported<'s>(cx: &mut Scope<'s, '_>, name: PropertyName, text: String) -> Gc<'s, StyleValue> {
        StyleValue::new(cx, Data::Unsupported { name: Some(name), text: GcCell::new(text), color: None })
    }
}

/// `ParseCSSStyleValue`.
fn parse<'s>(cx: &mut Scope<'s, '_>, property: &str, text: &str) -> Fallible<Vec<AnyGc<'s>>> {
    let enabled = crate::css_namespace::enabled(cx);
    let name = PropertyName::parse(property, &enabled).ok_or_else(|| Error::Type("Invalid property name".into()))?;
    let values = factory::from_string(cx, &name, text, &enabled);
    if values.is_empty() {
        let message = format!("The value provided ('{text}') could not be parsed as a '{property}'.");
        return Err(Error::Type(message));
    }
    Ok(values)
}

impl CSSStyleValueMethods<Dom> for StyleValue {
    fn to_string<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.text(cx)
    }
    fn static_parse<'s>(cx: &mut Scope<'s, '_>, property: String, css_text: String) -> Fallible<Gc<'s, Self>> {
        let first = parse(cx, &property, &css_text)?.into_iter().next();
        first.and_then(|v| v.downcast::<StyleValue>()).ok_or_else(|| Error::Type("Invalid property name".into()))
    }
    fn static_parse_all<'s>(cx: &mut Scope<'s, '_>, property: String, css_text: String) -> Fallible<Vec<AnyGc<'s>>> {
        parse(cx, &property, &css_text)
    }
}

impl CSSKeywordValueMethods<Dom> for StyleValue {
    fn constructor<'s>(cx: &mut Scope<'s, '_>, keyword: String) -> Fallible<Gc<'s, Self>> {
        check_keyword(&keyword)?;
        Ok(StyleValue::keyword(cx, keyword))
    }
    fn value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> String {
        this.keyword_text(cx).unwrap_or_default()
    }
    fn set_value<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, value: String) -> Fallible<()> {
        check_keyword(&value)?;
        if let Data::Keyword(text) = &this.data {
            GcCell::set(text, cx, value);
        }
        Ok(())
    }
}

impl CSSImageValueMethods<Dom> for StyleValue {}
