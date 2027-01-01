// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/core/css/, файлы под BSD):
//   resolver/style_builder_converter.cc (ExtractColorSchemes),
//   style_engine.cc (StyleEngine::SetPageColorSchemes, UpdateColorScheme).

//! Используемая цветовая схема (`color-scheme`, CSS Color Adjust 1 §2): слова свойства, схемы
//! страницы из `<meta name=color-scheme>` и предпочтение дают флаги стиля `DarkColorScheme` и
//! `ColorSchemeFlagsIsNormal`. Принудительно тёмной схемы (`ColorSchemeForced`) у профиля нет.

use css::{PropertyId, Rgba, Value, ValueId};

use crate::ComputedStyle;

/// `ColorSchemeFlags`: какие схемы названы; ни одной — `normal`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct ColorSchemeFlags {
    pub light: bool,
    pub dark: bool,
    pub only: bool,
}

impl ColorSchemeFlags {
    /// Флаги значения `color-scheme`: прочие имена не считаются, список из них одних — `normal`.
    pub fn of(v: &Value) -> Self {
        let Value::List(_, names) = v else { return Self::default() };
        let has = |id| names.contains(&Value::Ident(id));
        ColorSchemeFlags { light: has(ValueId::Light), dark: has(ValueId::Dark), only: has(ValueId::Only) }
    }

    /// `ColorSchemeFlag::kNormal`.
    pub fn is_normal(self) -> bool {
        self == Self::default()
    }

    /// Тёмная ли схема при предпочтении `prefers_dark`.
    pub fn used_dark(self, prefers_dark: bool) -> bool {
        self.dark && (prefers_dark || !self.light)
    }
}

/// Схемы документа.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) struct Schemes {
    /// Из `<meta name=color-scheme>`: действуют у `color-scheme: normal`.
    pub page: ColorSchemeFlags,
    /// Предпочтение документа (`prefers-color-scheme`) — тёмная.
    pub prefers_dark: bool,
}

impl Schemes {
    /// Ставит флаги стиля по его `color-scheme`.
    pub fn apply(self, style: &mut ComputedStyle) {
        let flags = match style.get(PropertyId::ColorScheme) {
            Some(v @ Value::List(..)) => ColorSchemeFlags::of(v),
            _ => self.page,
        };
        style.set_scheme(flags.used_dark(self.prefers_dark), flags.is_normal());
    }
}

/// Начальный `color` элемента (`InitialColorForColorScheme`) и цвет корня, которому его никто не
/// задал: у источника браузера корень объявлен с `CSSInitialColorValue`.
pub(crate) fn initial_color(dark: bool) -> Value {
    let v = if dark { 255.0 } else { 0.0 };
    Value::Color(Rgba { r: v, g: v, b: v, a: 1.0 })
}
