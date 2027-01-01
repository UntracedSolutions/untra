// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/core/css/cssom/):
//   style_property_map.cc, style_property_map_read_only_main_thread.cc,
//   inline_style_property_map.cc, computed_style_property_map.cc

//! `StylePropertyMapReadOnly` и `StylePropertyMap`: `attributeStyleMap` (запись — путём
//! `element.style`) и `computedStyleMap()`.

use super::factory::{self, Enabled};
use super::{PropertyName, StyleValue};
use crate::Dom;
use crate::cssom::{self, CssStyleDeclaration};
use crate::node::Node;
use crate::style::{self, ComputedStyleView};
use untra_bindings::{CSSStyleValueOrString, CSSStyleValueOrUndefined, StylePropertyMapMethods, StylePropertyMapReadOnlyMethods};
use untra_css::{self as css, DeclarationBlock, Value};
use untra_js::{AnyGc, Error, Fallible, Gc, GcCell, Member, Scope, Trace, Wrappable, WrapperSlot};

/// `(CSSStyleValue or DOMString)` в `set()` и `append()`.
pub(super) type StyleValueArg<'s> = CSSStyleValueOrString<'s, Dom>;

/// Исход `get()`.
type Found<'s> = CSSStyleValueOrUndefined<'s, Dom>;

/// Значение свойства карты.
#[derive(Clone)]
enum Held {
    Value(Value),
    /// Сериализация вычисленного значения, которую разборщик свойства не принимает.
    Text(String),
}

#[derive(Trace)]
pub struct StylePropertyMap {
    wrapper: WrapperSlot,
    element: Member<Node>,
    /// Встроенный стиль элемента; пусто — карта вычисленного стиля.
    style: Member<CssStyleDeclaration>,
    /// Снимок пар для итерации (`CreateIterationSource`).
    #[no_trace]
    pairs: GcCell<Vec<(PropertyName, Held)>>,
    /// Вид карты: вычисленная (только чтение) или встроенного стиля.
    #[no_trace]
    computed: bool,
}

impl Wrappable for StylePropertyMap {
    fn wrapper_slot(&self) -> &WrapperSlot {
        &self.wrapper
    }
    fn interface_name(&self) -> &'static str {
        if self.computed { "StylePropertyMapReadOnly" } else { "StylePropertyMap" }
    }
}

fn invalid_type() -> Error {
    Error::Type("Invalid type for property".into())
}

/// `ComparePropertyNames`: обычные имена, затем `-префикс`, затем `--*`.
fn sort_key(name: &PropertyName) -> (u8, Vec<u16>) {
    let text = name.text();
    let group = match text {
        t if t.starts_with("--") => 2,
        t if t.starts_with('-') => 1,
        _ => 0,
    };
    (group, text.encode_utf16().collect())
}

impl PropertyName {
    fn text(&self) -> &str {
        match self {
            PropertyName::Standard(p) => p.name(),
            PropertyName::Custom(name) => name,
        }
    }
}

impl StylePropertyMap {
    fn new<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>, style: Option<Gc<'s, CssStyleDeclaration>>) -> Gc<'s, Self> {
        let map = Gc::new(
            cx,
            StylePropertyMap {
                wrapper: WrapperSlot::new(),
                element: Member::empty(),
                style: Member::empty(),
                pairs: GcCell::new(Vec::new()),
                computed: style.is_none(),
            },
        );
        map.element.set(cx, Some(el));
        map.style.set(cx, style);
        map
    }

    /// `InlineStylePropertyMap` объявления `element.style`.
    pub(crate) fn inline<'s>(
        cx: &mut Scope<'s, '_>,
        el: Gc<'s, Node>,
        style: Gc<'s, CssStyleDeclaration>,
    ) -> Gc<'s, Self> {
        Self::new(cx, el, Some(style))
    }

    /// `Element::ComputedStyleMap`.
    pub(crate) fn computed<'s>(cx: &mut Scope<'s, '_>, el: Gc<'s, Node>) -> Gc<'s, Self> {
        Self::new(cx, el, None)
    }

    /// Имя свойства, видимое странице (`CSSPropertyName::From`).
    fn name(&self, cx: &mut Scope<'_, '_>, text: &str) -> Option<PropertyName> {
        let enabled = crate::css_namespace::enabled(cx);
        PropertyName::parse(text, &enabled)
    }

    /// `ComputedStylePropertyMap::UpdateStyle`.
    fn view(&self, cx: &mut Scope<'_, '_>) -> Option<ComputedStyleView> {
        let el = self.element.get(cx)?;
        if !cssom::active_document(cx, el) {
            return None;
        }
        style::computed_style(cx, el)
    }

    /// `GetProperty` и `GetCustomProperty`.
    fn held(&self, cx: &mut Scope<'_, '_>, name: &PropertyName, enabled: Enabled<'_>) -> Option<Held> {
        if let Some(style) = self.style.get(cx) {
            let block = style.block(cx);
            return match name {
                PropertyName::Standard(p) => block.property_value(*p),
                PropertyName::Custom(n) => block.custom_property_value(n),
            }
            .cloned()
            .map(Held::Value);
        }
        computed_value(&self.view(cx)?, name, enabled)
    }

    /// `GetShorthandProperty`.
    fn shorthand<'s>(
        &self,
        cx: &mut Scope<'s, '_>,
        name: &PropertyName,
        enabled: Enabled<'_>,
    ) -> Option<Gc<'s, StyleValue>> {
        let PropertyName::Standard(prop) = name else { return None };
        let text = match self.style.get(cx) {
            Some(style) => style.block(cx).value(*prop, enabled),
            None => self.view(cx)?.value(prop.name())?,
        };
        (!text.is_empty()).then(|| StyleValue::unsupported(cx, name.clone(), text))
    }

    fn all_values<'s>(&self, cx: &mut Scope<'s, '_>, property: &str) -> Fallible<Vec<AnyGc<'s>>> {
        let name = self.name(cx, property).ok_or_else(|| invalid_name(property))?;
        let enabled = crate::css_namespace::enabled(cx);
        if name.is_shorthand() {
            return Ok(self.shorthand(cx, &name, &enabled).map(AnyGc::from).into_iter().collect());
        }
        Ok(match self.held(cx, &name, &enabled) {
            Some(held) => style_values(cx, &name, &held, &enabled),
            None => Vec::new(),
        })
    }

    /// `StylePropertyMapReadOnlyMainThread::get`.
    fn first_value<'s>(&self, cx: &mut Scope<'s, '_>, property: &str) -> Fallible<Option<Gc<'s, StyleValue>>> {
        let name = self.name(cx, property).ok_or_else(|| invalid_name(property))?;
        let enabled = crate::css_namespace::enabled(cx);
        if name.is_shorthand() {
            return Ok(self.shorthand(cx, &name, &enabled));
        }
        let Some(held) = self.held(cx, &name, &enabled) else { return Ok(None) };
        let repeated = matches!(&name, PropertyName::Standard(p) if p.separator().is_some());
        Ok(match &held {
            Held::Value(v) if !repeated => Some(factory::to_style_value(cx, &name, v, &enabled)),
            held => {
                let first = style_values(cx, &name, held, &enabled).into_iter().next();
                first.and_then(|v| v.downcast::<StyleValue>())
            }
        })
    }

    /// `ForEachProperty`.
    fn collect(&self, cx: &mut Scope<'_, '_>) -> Vec<(PropertyName, Held)> {
        if let Some(style) = self.style.get(cx) {
            let held = |v: &Value| Held::Value(v.clone());
            return style
                .block(cx)
                .entries()
                .map(|e| match e {
                    css::Entry::Property(d) => (PropertyName::Standard(d.property), held(&d.value)),
                    css::Entry::Custom(d) => (PropertyName::Custom(d.name.clone()), held(&d.value)),
                })
                .collect();
        }
        let Some(view) = self.view(cx) else { return Vec::new() };
        let enabled = crate::css_namespace::enabled(cx);
        let mut pairs = Vec::with_capacity(view.name_count());
        for name in view.names() {
            if let Some(name) = PropertyName::parse(&name, &enabled)
                && let Some(held) = computed_value(&view, &name, &enabled)
            {
                pairs.push((name, held));
            }
        }
        pairs.sort_by_cached_key(|(name, _)| sort_key(name));
        pairs
    }

    /// Запись блока `attributeStyleMap`; у карты вычисленного стиля методов записи нет.
    fn write<R: Default>(
        &self,
        cx: &mut Scope<'_, '_>,
        always: bool,
        f: impl FnOnce(&mut DeclarationBlock, &css::Context) -> R,
    ) -> R {
        match self.style.get(cx) {
            Some(style) => style.mutate(cx, always, f),
            None => R::default(),
        }
    }
}

impl PropertyName {
    fn is_shorthand(&self) -> bool {
        matches!(self, PropertyName::Standard(p) if p.is_shorthand())
    }
}

fn invalid_name(property: &str) -> Error {
    Error::Type(format!("Invalid propertyName: {property}"))
}

/// `CSSValueFromComputedStyle` в фазе `kComputedValue`.
fn computed_value(view: &ComputedStyleView, name: &PropertyName, enabled: Enabled<'_>) -> Option<Held> {
    use css::PropertyId::*;
    let text = view.value(name.text())?;
    let PropertyName::Standard(prop) = name else { return Some(Held::Value(Value::Unparsed(text))) };
    let stored = view.style().get(*prop);
    match prop {
        // Фазы расходятся: разрешённое значение отдаёт ноль рамки без стиля, длину строки,
        // `0px` и `0s` вместо `auto`.
        BorderTopWidth | BorderRightWidth | BorderBottomWidth | BorderLeftWidth | LineHeight | MinWidth
        | MinHeight | AnimationDuration
            if let Some(v) = stored =>
        {
            return Some(Held::Value(v.clone()));
        }
        // Вычисленное значение Blink собирает парой и списком, слово — только разобранное.
        ScrollSnapAlign | PositionVisibility => return Some(Held::Text(text)),
        _ => {}
    }
    if let Some(mut parsed) = css::parse_value(*prop, &text, &factory::context(enabled))
        && parsed.len() == 1
        && let Some((_, v)) = parsed.pop()
    {
        return Some(Held::Value(v));
    }
    // Свойство, которого разборщик не знает: значение стиля, если оно и сериализовано.
    if let Some(v) = stored.filter(|v| v.css_text() == text) {
        return Some(Held::Value(v.clone()));
    }
    Some(match css::ValueId::from_name(&text).filter(|_| factory::takes_keyword(*prop, &text)) {
        Some(id) => Held::Value(Value::Ident(id)),
        None => Held::Text(text),
    })
}

fn style_values<'s>(cx: &mut Scope<'s, '_>, name: &PropertyName, held: &Held, enabled: Enabled<'_>) -> Vec<AnyGc<'s>> {
    match held {
        Held::Value(v) => factory::to_style_values(cx, name, v, enabled),
        Held::Text(text) => vec![AnyGc::from(StyleValue::unsupported(cx, name.clone(), text.clone()))],
    }
}

impl StylePropertyMapReadOnlyMethods<Dom> for StylePropertyMap {
    fn get<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, property: String) -> Fallible<Found<'s>> {
        let value = this.first_value(cx, &property)?;
        Ok(value.map_or(Found::Undefined(()), Found::CSSStyleValue))
    }
    fn get_all<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, property: String) -> Fallible<Vec<AnyGc<'s>>> {
        this.all_values(cx, &property)
    }
    fn has<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, property: String) -> Fallible<bool> {
        Ok(!this.all_values(cx, &property)?.is_empty())
    }
    fn size<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) -> u32 {
        let n = match this.style.get(cx) {
            Some(style) => style.block(cx).entries().count(),
            None => this.view(cx).map_or(0, |v| v.name_count()),
        };
        n as u32
    }
    /// Пары снимаются на первом шаге итерации, объекты значений — на каждом.
    fn iter_pair<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, index: u32) -> Option<(String, Vec<AnyGc<'s>>)> {
        if index == 0 {
            let pairs = this.collect(cx);
            this.pairs.set(cx, pairs);
        }
        let pair = this.pairs.with(cx, |p| p.get(index as usize).cloned());
        let Some((name, held)) = pair else {
            this.pairs.set(cx, Vec::new());
            return None;
        };
        let enabled = crate::css_namespace::enabled(cx);
        let values = style_values(cx, &name, &held, &enabled);
        Some((name.text().to_string(), values))
    }
}

impl StylePropertyMapMethods<Dom> for StylePropertyMap {
    fn set<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        property: String,
        values: Vec<StyleValueArg<'s>>,
    ) -> Fallible<()> {
        let name = this.name(cx, &property).ok_or_else(|| invalid_name(&property))?;
        let enabled = crate::css_namespace::enabled(cx);
        if let PropertyName::Standard(prop) = &name
            && prop.is_shorthand()
        {
            let [only] = &values[..] else { return Err(invalid_type()) };
            let text = match only {
                StyleValueArg::String(text) => text.clone(),
                StyleValueArg::CSSStyleValue(v) if factory::property_can_take(cx, &name, v, &enabled) => v.text(cx),
                StyleValueArg::CSSStyleValue(_) => String::new(),
            };
            // Ошибка разбора не трогает атрибут: значение проверяется до записи.
            if text.is_empty() || css::parse_value(*prop, &text, &factory::context(&enabled)).is_none() {
                return Err(invalid_type());
            }
            this.write(cx, true, |b, ctx| b.set(*prop, &text, false, ctx));
            return Ok(());
        }
        let value = factory::coerce(cx, &name, &values, &enabled).ok_or_else(invalid_type)?;
        this.put(cx, &name, value, &enabled);
        Ok(())
    }

    fn append<'s>(
        this: Gc<'s, Self>,
        cx: &mut Scope<'s, '_>,
        property: String,
        values: Vec<StyleValueArg<'s>>,
    ) -> Fallible<()> {
        if values.is_empty() {
            return Ok(());
        }
        let error = |text: &str| Err(Error::Type(text.into()));
        let name = this.name(cx, &property).ok_or_else(|| invalid_name(&property))?;
        let PropertyName::Standard(prop) = &name else {
            return error("Appending to custom properties is not supported");
        };
        let Some(separator) = prop.separator() else {
            return error("Property does not support multiple values");
        };
        let enabled = crate::css_namespace::enabled(cx);
        let mut items = match this.held(cx, &name, &enabled) {
            None => Vec::new(),
            Some(Held::Value(Value::Unparsed(_) | Value::PendingSubstitution(..))) => {
                return error("Cannot append to a list containing a variable reference");
            }
            Some(Held::Value(Value::List(_, items))) => items,
            Some(_) => return error("Cannot append to something that is not a list"),
        };
        match factory::coerce(cx, &name, &values, &enabled) {
            Some(Value::List(_, added)) => items.extend(added),
            _ => return Err(invalid_type()),
        }
        this.put(cx, &name, Value::List(separator, items), &enabled);
        Ok(())
    }

    fn delete<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>, property: String) -> Fallible<()> {
        let Some(name) = this.name(cx, &property) else {
            return Err(Error::Type(format!("Invalid property name: {property}")));
        };
        this.write(cx, false, |b, _| match &name {
            PropertyName::Standard(p) => b.remove(*p),
            PropertyName::Custom(n) => b.remove_custom(n),
        });
        Ok(())
    }

    fn clear<'s>(this: Gc<'s, Self>, cx: &mut Scope<'s, '_>) {
        // `RemoveAllProperties` без встроенного стиля ничего не меняет; опустевший блок Blink
        // отбрасывает (`ClearMutableInlineStyleIfEmpty`), атрибут остаётся пустым.
        if this.element.get(cx).is_some_and(|el| el.attribute(cx, "style").is_some_and(|s| !s.is_empty())) {
            this.write(cx, true, |b, _| b.clear());
        }
    }
}

impl StylePropertyMap {
    /// `SetProperty` и `SetCustomProperty`: готовое значение, атрибут обновляется всегда.
    fn put(&self, cx: &mut Scope<'_, '_>, name: &PropertyName, value: Value, enabled: Enabled<'_>) {
        match name {
            PropertyName::Standard(prop) => {
                let value = css::declared(*prop, value, &factory::context(enabled));
                self.write(cx, true, |b, _| b.set_value(*prop, value));
            }
            PropertyName::Custom(name) => self.write(cx, true, |b, _| b.set_custom_value(name, value)),
        }
    }
}
