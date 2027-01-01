// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/core/):
//   css/property_registry.cc (Registration, RegisterProperty, DeclareProperty)
//   css/resolver/style_builder_converter.cc (ComputeRegisteredPropertyValue,
//     ConvertRegisteredPropertyInitialValue, ConvertRegisteredPropertyVariableData)
//   css/resolver/style_cascade.cc (HasFontSizeDependency, HasLineHeightDependency)
//   css/css_variable_data.cc (ExtractFeatures)
//   style/style_initial_data.cc (StyleInitialData)

//! Зарегистрированные пользовательские свойства (CSS Properties and Values API 1): реестр
//! документа из `CSS.registerProperty` и правил `@property` и вычисление значений по синтаксису.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::sync::Arc;

use css::{Context, PropertyRule, Syntax, SyntaxType, SyntaxValue, Value, ValueId};
use cssparser::Token;

use crate::color_value::{Env, is_color_function, text};
use crate::cascade::resolve_urls;
use crate::computed::ComputedStyle;
use crate::link_colors::{ColorKeyword, DocumentColors, is_document_color};
use crate::values::{Bases, ContainerUnits, FontUnits, LineBase, Media, absolute};
use crate::vars::{Var, Vars, each_token, utf16_len};

/// Регистрация (`PropertyRegistration`): синтаксис, наследование и заданное начальное значение —
/// от `CSS.registerProperty` или правила `@property`.
#[derive(Clone, Debug, PartialEq)]
pub struct Registration {
    pub syntax: Syntax,
    pub inherits: bool,
    pub initial: Option<SyntaxValue>,
}

impl Registration {
    pub(crate) fn declared(rule: &PropertyRule) -> Self {
        Registration {
            syntax: rule.syntax().clone(),
            inherits: rule.inherits(),
            initial: rule.initial().cloned(),
        }
    }
}

/// `PropertyRegistry` с вычисленными начальными значениями (`StyleInitialData`).
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Registry {
    map: BTreeMap<String, Registration>,
    /// `baseURI` документа при последней смене регистраций: от него `url()` начальных значений.
    base: Option<Arc<str>>,
    initial: Arc<Vars>,
}

impl Registry {
    /// Объявленные правилами и поверх них зарегистрированные скриптом (`Registration`:
    /// `registered_properties_` раньше `declared_properties_`). `None` — регистраций нет. База
    /// `url()` начальных значений — документа, а не таблицы правила
    /// (`ConvertRegisteredPropertyInitialValue`); пока регистрации те же, что в `old`, — прежняя.
    pub fn new(
        declared: &BTreeMap<String, Registration>,
        registered: &BTreeMap<String, Registration>,
        media: &Media,
        base: Option<&Arc<str>>,
        old: Option<&Registry>,
        colors: &DocumentColors,
        ctx: &Context<'_>,
    ) -> Option<Registry> {
        if declared.is_empty() && registered.is_empty() {
            return None;
        }
        let mut map = declared.clone();
        map.extend(registered.iter().map(|(k, v)| (k.clone(), v.clone())));
        let kept = old.filter(|o| o.map == map).and_then(|o| o.base.as_ref());
        let base = kept.or(base).cloned();
        // Без элемента: шрифта, строки и контейнеров нет, схема светлая.
        let none = |_: bool| None;
        let keyword = |id, dark| colors.resolve(id, dark, || None);
        let style = ComputedStyle::initial();
        let bases = Bases {
            font: 0.0,
            root_font: 0.0,
            vw: media.viewport_width,
            vh: media.viewport_height,
            units: FontUnits::default(),
            root_units: FontUnits::default(),
            lh: LineBase::of_computed(&style, FontUnits::default),
            root_lh: LineBase::of_computed(&style, FontUnits::default),
            containers: ContainerUnits::new(&none, false),
        };
        let mut initial = Vars::default();
        for (name, r) in &map {
            if let Some(v) = &r.initial {
                let text = computed(v, base.as_deref(), &bases, Scheme { dark: false, keyword: &keyword }, ctx);
                let len = utf16_len(&text);
                initial.insert(name.clone(), Some(Var::new(text, len, false)));
            }
        }
        Some(Registry { map, base, initial: Arc::new(initial) })
    }

    pub fn get(&self, name: &str) -> Option<&Registration> {
        self.map.get(name)
    }

    pub fn initial(&self) -> &Arc<Vars> {
        &self.initial
    }
}

/// Используемая цветовая схема (`dark` — тёмная) и цвет слов документа в ней.
#[derive(Clone, Copy)]
pub(crate) struct Scheme<'s> {
    pub dark: bool,
    pub keyword: ColorKeyword<'s>,
}

/// Реестр и среда вычисления при каскаде одного элемента.
pub(crate) struct Typed<'s> {
    pub registry: &'s Registry,
    pub bases: &'s Bases<'s>,
    /// `baseURI` документа — для объявлений без своей базы.
    pub document_base: Option<&'s str>,
    pub scheme: Scheme<'s>,
    /// Элемент — корень: `rem` и прочие корневые единицы — от его же шрифта.
    pub root: bool,
    /// Вычислялось ли значение, зависящее от шрифта, строки или схемы самого элемента.
    pub used: Cell<bool>,
}

/// Единицы шрифта в токенах значения (`CSSVariableData::ExtractFeatures`).
#[derive(Clone, Copy, Default)]
pub(crate) struct Units {
    font: bool,
    root: bool,
    line: bool,
    /// `cqi`/`cqb`: ось — по режиму письма самого элемента.
    axis: bool,
}

impl Units {
    pub fn of(text: &str) -> Units {
        let mut out = Units::default();
        // Текст — после подстановки, и вложенность его блоков не ограничена, а `parse_nested_block`
        // глубже 75 не входит.
        each_token(text, |t| {
            if let Token::Dimension { unit, .. } = t {
                match unit.to_ascii_lowercase().as_str() {
                    "em" | "ex" | "ch" | "ic" | "cap" => out.font = true,
                    "rem" | "rex" | "rch" | "ric" | "rcap" | "rlh" => out.root = true,
                    "lh" => out.line = true,
                    "cqi" | "cqb" => out.axis = true,
                    _ => {}
                }
            }
        });
        out
    }

    /// `HasFontSizeDependency` у синтаксиса `syntax`.
    pub fn font_size(self, syntax: &Syntax, root: bool) -> bool {
        !syntax.is_universal() && (self.font || self.line || (self.root && root))
    }

    /// `HasLineHeightDependency`.
    pub fn line_height(self) -> bool {
        self.line
    }
}

impl Typed<'_> {
    /// Вычисленное значение текста `text` свойства `r`; `None` — не подходит синтаксису.
    pub fn value(
        &self,
        r: &Registration,
        text: &str,
        base: Option<&str>,
        ctx: &Context<'_>,
    ) -> Option<String> {
        let v = r.syntax.parse_value(text, false, ctx)?;
        let units = Units::of(text);
        if units.font_size(&r.syntax, self.root)
            || (units.axis && !r.syntax.is_universal())
            || (matches!(v.ty, SyntaxType::Color | SyntaxType::Image) && scheme_dependent(&v.value))
        {
            self.used.set(true);
        }
        Some(computed(&v, base.or(self.document_base), self.bases, self.scheme, ctx))
    }
}

/// Зависит ли цвет от используемой схемы: `light-dark()` и слова (среди них — системные цвета).
fn scheme_dependent(v: &Value) -> bool {
    match v {
        Value::Ident(id) => {
            crate::system_color::system_color(*id, false).is_some() || is_document_color(*id)
        }
        Value::Function(ValueId::LightDark, _) => true,
        Value::List(_, l) | Value::Function(_, l) => l.iter().any(scheme_dependent),
        _ => false,
    }
}

/// Текст вычисленного значения (`ConvertRegisteredPropertyVariableData`).
fn computed(v: &SyntaxValue, base: Option<&str>, b: &Bases<'_>, scheme: Scheme<'_>, ctx: &Context<'_>) -> String {
    match (&v.ty, &v.value) {
        (SyntaxType::Universal, Value::Unparsed(text)) => text.clone(),
        (SyntaxType::Universal, v) => v.css_text(),
        // Изображения вычисление не меняет, адрес в них остаётся как записан; у `light-dark()` —
        // ветвь схемы.
        (SyntaxType::Image, Value::Function(ValueId::LightDark, args)) if args.len() == 2 => {
            let branch = SyntaxValue { value: args[usize::from(scheme.dark)].clone(), ..v.clone() };
            computed(&branch, base, b, scheme, ctx)
        }
        (SyntaxType::Image, v) => v.css_text(),
        (SyntaxType::Url, v) => resolve_urls(v, base).css_text(),
        (_, v) => compute(v, b, scheme, ctx).css_text(),
    }
}

/// `ComputeRegisteredPropertyValue`.
fn compute(v: &Value, b: &Bases<'_>, scheme: Scheme<'_>, ctx: &Context<'_>) -> Value {
    let each = |l: &[Value]| l.iter().map(|v| compute(v, b, scheme, ctx)).collect();
    let keyword = |id| (scheme.keyword)(id, scheme.dark);
    let colors = Env { dark: scheme.dark, keyword: &keyword, bases: Some(b) };
    match v {
        Value::Function(ValueId::LightDark, args) => match args.as_slice() {
            [light, night] => compute(if scheme.dark { night } else { light }, b, scheme, ctx),
            _ => v.clone(),
        },
        Value::Function(f, _) if is_color_function(*f) => colors.resolve(v, None).map_or_else(|_| colors.compute(v.clone()), text),
        Value::List(sep, l) => Value::List(*sep, each(l)),
        Value::Function(f, l) => Value::Function(*f, each(l)),
        Value::Ident(_) => colors.compute(v.clone()),
        Value::Numeric(..) | Value::Math(_) => absolute(v, b, ctx),
        _ => v.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Единицы видны на любой глубине подставленного текста.
    #[test]
    fn units_at_any_depth() {
        let units = |t: &str| {
            let u = Units::of(t);
            (u.font, u.root, u.line, u.axis)
        };
        assert_eq!(units("1px f([2EM] a) 3px"), (true, false, false, false));
        assert_eq!(units("{(1rem)} (1lh) x"), (false, true, true, false));
        assert_eq!(units("f(1px) 1cqi"), (false, false, false, true));
        assert_eq!(units("em \"1em\" url(1em) /* 1em */ 1vw"), (false, false, false, false));
        let deep = |tail: &str| format!("{}1em{}{tail}", "(".repeat(100_000), ")".repeat(100_000));
        assert_eq!(units(&deep(" 1lh")), (true, false, true, false));
    }
}
