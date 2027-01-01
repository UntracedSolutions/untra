// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/):
//   build/scripts/core/css/properties/templates/css_properties.cc.tmpl
//   core/css/properties/css_exposure.h
//   core/css/properties/css_property.cc
//   core/css/parser/css_property_parser.cc
//   core/css/css_style_declaration.cc (заголовок ниже)
//
// css_style_declaration.cc (NamedPropertyEnumerator):
//
// Copyright (C) 2007-2011 Google Inc. All rights reserved.
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions are
// met:
//
//     * Redistributions of source code must retain the above copyright
// notice, this list of conditions and the following disclaimer.
//     * Redistributions in binary form must reproduce the above
// copyright notice, this list of conditions and the following disclaimer
// in the documentation and/or other materials provided with the
// distribution.
//     * Neither the name of Google Inc. nor the names of its
// contributors may be used to endorse or promote products derived from
// this software without specific prior written permission.
//
// THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
// "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
// LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
// A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
// OWNER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
// SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
// LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
// DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
// THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
// (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
// OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

//! Таблица свойств: `PropertyId` и данные записи из `css_properties.json5` (генерирует `build.rs`).
//! Видимость — как `Exposure()` шаблона Blink `css_properties.cc.tmpl`; включённость признаков
//! (`runtime_flag`) — предикат вызывающего, имён признаков в логике нет.

/// Видимость свойства (`CSSExposure`).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Exposure {
    /// Выключено признаком или вытеснено включённой альтернативой.
    None,
    /// Только таблицы стилей агента (`-internal-*`).
    Ua,
    /// Видно странице.
    Web,
}

/// Начальное значение из `default_value` json5 — заготовка, не разобранное значение.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Initial {
    /// Ключевое слово CSS (шаблоны `keyword`, `keyword_custom`, `multi_keyword`, `bitset_keyword`).
    Keyword(&'static str),
    /// Выражение C++ из json5 (`StyleColor(Color::kBlack)`, `Length::Fixed()`, `1.0` …).
    Expr(&'static str),
}

/// Итог разбора имени свойства (`UnresolvedCSSPropertyID`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NameMatch {
    /// Свойство или алиас (не разрешённый до цели).
    Property(PropertyId),
    /// Пользовательское свойство `--*`.
    Variable,
}

/// Строка пула `STR`: смещение и длина (`l == u16::MAX` — нет строки).
#[derive(Clone, Copy)]
pub(crate) struct S {
    o: u32,
    l: u16,
}

impl S {
    fn get(self) -> &'static str {
        &STR[self.o as usize..self.o as usize + self.l as usize]
    }

    fn opt(self) -> Option<&'static str> {
        (self.l != u16::MAX).then(|| self.get())
    }
}

/// Список в общем пуле: смещение и число элементов.
#[derive(Clone, Copy)]
pub(crate) struct L {
    o: u32,
    n: u16,
}

impl L {
    fn range(self) -> core::ops::Range<usize> {
        self.o as usize..self.o as usize + self.n as usize
    }
}

/// Список строк свойства (`keywords`, `typedom_types`): элементы лежат в общем пуле без указателей.
#[derive(Clone, Copy)]
pub struct StrList(L);

impl StrList {
    pub fn len(self) -> usize {
        self.0.n as usize
    }

    pub fn is_empty(self) -> bool {
        self.0.n == 0
    }

    pub fn iter(self) -> impl ExactSizeIterator<Item = &'static str> + Clone {
        WORDS[self.0.range()].iter().map(|s| s.get())
    }
}

pub(crate) struct Data {
    source_name: S,
    name: S,
    js_name: S,
    shorthand: bool,
    alias_of: Option<PropertyId>,
    alternative: Option<PropertyId>,
    alternative_of: Option<PropertyId>,
    surrogate_for: Option<PropertyId>,
    runtime_flag: S,
    internal: bool,
    is_property: bool,
    is_descriptor: bool,
    inherited: bool,
    interpolable: bool,
    layout_dependent: bool,
    affected_by_all: bool,
    /// `valid_for_marker`, `valid_for_first_letter`, `valid_for_first_line`, `valid_for_highlight`,
    /// `highlight_style_comes_from_originating_element`, `valid_for_keyframe`.
    valid_for: [bool; 6],
    priority: i8,
    longhands: L,
    keywords: L,
    typedom_types: L,
    /// Слова `CSSKeywordValue` (`typedom_keywords`, без него — `keywords`).
    typedom_keywords: L,
    typedom_custom_ident: bool,
    /// 0 — свойство не повторяемое, иначе знак `separator`.
    separator: u8,
    /// 0 — нет, 1 — `Initial::Keyword`, 2 — `Initial::Expr`.
    initial_kind: u8,
    initial: S,
}

include!(concat!(env!("OUT_DIR"), "/properties.rs"));

impl PropertyId {
    /// Число свойств вместе с алиасами.
    pub const COUNT: usize = COUNT;
    /// Индекс первого алиаса (`alias_offset` Blink без `kInvalid`, `kVariable`).
    pub const FIRST_ALIAS: usize = ALIAS_OFFSET;

    /// Все свойства в порядке `CSSPropertyID`, алиасы — в конце.
    pub fn all() -> impl ExactSizeIterator<Item = PropertyId> {
        ALL.iter().copied()
    }

    /// Плотный индекс (`CSSPropertyID` − 2).
    pub fn index(self) -> usize {
        self as usize
    }

    pub fn from_index(i: usize) -> Option<PropertyId> {
        ALL.get(i).copied()
    }

    fn data(self) -> &'static Data {
        &DATA[self as usize]
    }

    /// Запись по точному имени (как таблица gperf: альтернативы не входят), без учёта видимости.
    pub fn from_name(name: &str) -> Option<PropertyId> {
        BY_NAME
            .binary_search_by(|(n, _)| n.get().cmp(name))
            .ok()
            .map(|i| BY_NAME[i].1)
    }

    /// Имя записи в json5 (`-alternative-*` у альтернатив).
    pub fn source_name(self) -> &'static str {
        self.data().source_name.get()
    }

    /// Имя для страницы (`GetPropertyName`): имя конечного свойства цепочки `alternative_of`.
    pub fn name(self) -> &'static str {
        self.data().name.get()
    }

    /// `GetJSPropertyName`: `to_lower_camel_case` имени для страницы.
    pub fn js_name(self) -> &'static str {
        self.data().js_name.get()
    }

    pub fn is_alias(self) -> bool {
        self.data().alias_of.is_some()
    }

    /// Цель алиаса; для остальных — само свойство (`ResolveCSSPropertyID`).
    pub fn resolve(self) -> PropertyId {
        self.data().alias_of.unwrap_or(self)
    }

    /// Shorthand (у алиаса — по цели).
    pub fn is_shorthand(self) -> bool {
        self.data().shorthand
    }

    /// Longhand: свойство без longhands (у алиаса — по цели); дескрипторы без `is_property` — нет.
    pub fn is_longhand(self) -> bool {
        self.data().is_property && !self.data().shorthand
    }

    /// Longhands shorthand в порядке json5; у longhand пусто.
    pub fn longhands(self) -> &'static [PropertyId] {
        &LONGHANDS[self.data().longhands.range()]
    }

    /// Свойство, которое вытесняет это при включённом признаке (`GetAlternative`).
    pub fn alternative(self) -> Option<PropertyId> {
        self.data().alternative
    }

    pub fn alternative_of(self) -> Option<PropertyId> {
        self.data().alternative_of
    }

    pub fn surrogate_for(self) -> Option<PropertyId> {
        self.data().surrogate_for
    }

    /// Имя признака `runtime_enabled_features.json5`, от которого зависит видимость.
    pub fn runtime_flag(self) -> Option<&'static str> {
        self.data().runtime_flag.opt()
    }

    pub fn is_internal(self) -> bool {
        self.data().internal
    }

    pub fn is_property(self) -> bool {
        self.data().is_property
    }

    pub fn is_descriptor(self) -> bool {
        self.data().is_descriptor
    }

    pub fn inherited(self) -> bool {
        self.data().inherited
    }

    pub fn interpolable(self) -> bool {
        self.data().interpolable
    }

    /// Вычисленное значение для `getComputedStyle` зависит от раскладки.
    pub fn layout_dependent(self) -> bool {
        self.data().layout_dependent
    }

    pub fn affected_by_all(self) -> bool {
        self.data().affected_by_all
    }

    /// Действует ли в правилах `::marker`.
    pub fn valid_for_marker(self) -> bool {
        self.data().valid_for[0]
    }

    /// Действует ли в правилах `::first-letter`.
    pub fn valid_for_first_letter(self) -> bool {
        self.data().valid_for[1]
    }

    /// Действует ли в правилах `::first-line`.
    pub fn valid_for_first_line(self) -> bool {
        self.data().valid_for[2]
    }

    /// Действует ли в правилах `::selection` и прочих псевдоэлементов подсветки.
    pub fn valid_for_highlight(self) -> bool {
        self.data().valid_for[3]
    }

    /// Значение подсветки берётся от стиля хозяина, а не родителя подсветки
    /// (`highlight_style_comes_from_originating_element`, `CopyHighlightPropertiesFrom`).
    pub fn highlight_from_originating(self) -> bool {
        self.data().valid_for[4]
    }

    /// Допустимо ли в блоке кадра `@keyframes` (`valid_for_keyframe`, `IsValidForKeyframe`).
    pub fn valid_for_keyframe(self) -> bool {
        self.data().valid_for[5]
    }

    pub fn priority(self) -> i8 {
        self.data().priority
    }

    pub fn keywords(self) -> StrList {
        StrList(self.data().keywords)
    }

    pub fn typedom_types(self) -> StrList {
        StrList(self.data().typedom_types)
    }

    /// Слова, допустимые в `StylePropertyMap` (`CSSOMKeywords::ValidKeywordForProperty`).
    pub fn typedom_keywords(self) -> StrList {
        StrList(self.data().typedom_keywords)
    }

    /// `CSSOMKeywords::PropertyTakesCustomIdent`.
    pub fn takes_custom_ident(self) -> bool {
        self.data().typedom_custom_ident
    }

    /// Разделитель повторяемого свойства (`IsRepeated`, `RepetitionSeparator`).
    pub fn separator(self) -> Option<crate::Sep> {
        match self.data().separator {
            b',' => Some(crate::Sep::Comma),
            b' ' => Some(crate::Sep::Space),
            b'/' => Some(crate::Sep::Slash),
            _ => None,
        }
    }

    pub fn initial(self) -> Option<Initial> {
        let d = self.data();
        match d.initial_kind {
            0 => None,
            1 => Some(Initial::Keyword(d.initial.get())),
            _ => Some(Initial::Expr(d.initial.get())),
        }
    }

    /// `Exposure(execution_context)`: включённая альтернатива (по всей цепочке) вытесняет
    /// свойство, затем `runtime_flag`, затем `-internal-*` — только агенту.
    pub fn exposure(self, enabled: &dyn Fn(&str) -> bool) -> Exposure {
        let mut alt = self.alternative();
        while let Some(a) = alt {
            if a.runtime_flag().is_some_and(enabled) {
                return Exposure::None;
            }
            alt = a.alternative();
        }
        if let Some(f) = self.runtime_flag()
            && !enabled(f)
        {
            return Exposure::None;
        }
        if self.is_internal() {
            Exposure::Ua
        } else {
            Exposure::Web
        }
    }

    pub fn is_web_exposed(self, enabled: &dyn Fn(&str) -> bool) -> bool {
        self.exposure(enabled) == Exposure::Web
    }

    /// `ExposedProperty`: включённая альтернатива вместо свойства, иначе само свойство, если
    /// видно в режиме разбора (`ua_sheet` — таблица агента).
    pub fn exposed(self, enabled: &dyn Fn(&str) -> bool, ua_sheet: bool) -> Option<PropertyId> {
        if let Some(a) = self.alternative()
            && let Some(x) = a.exposed(enabled, ua_sheet)
        {
            return Some(x);
        }
        let need = if ua_sheet {
            Exposure::Ua
        } else {
            Exposure::Web
        };
        (self.exposure(enabled) >= need).then_some(self)
    }

    /// `UnresolvedCSSPropertyID`: `--*` — пользовательское свойство; иначе имя без учёта
    /// регистра ASCII (не-ASCII не совпадает ни с чем) и видимость в режиме разбора.
    pub fn parse_name(
        name: &str,
        enabled: &dyn Fn(&str) -> bool,
        ua_sheet: bool,
    ) -> Option<NameMatch> {
        if name.len() >= 3 && name.starts_with("--") {
            return Some(NameMatch::Variable);
        }
        if !name.is_ascii() {
            return None;
        }
        let id = PropertyId::from_name(&name.to_ascii_lowercase())?;
        id.exposed(enabled, ua_sheet).map(NameMatch::Property)
    }
}

/// `kCSSComputableProperties`: список `computable` генератора до фильтра видимости.
pub fn computable_candidates() -> &'static [PropertyId] {
    &COMPUTABLE
}

/// Порядок `getComputedStyle` (без пользовательских свойств): `kCSSComputableProperties`,
/// отфильтрованный по видимости (`FilterWebExposedCSSPropertiesIntoVector`, css_property.cc).
pub fn computable(enabled: &dyn Fn(&str) -> bool) -> Vec<PropertyId> {
    COMPUTABLE
        .iter()
        .copied()
        .filter(|p| p.is_web_exposed(enabled))
        .collect()
}

/// `CSSStyleDeclaration::NamedPropertyEnumerator`: JS-имена видимых свойств (все до алиасов,
/// включая дескрипторы) и видимых алиасов, по возрастанию кодовых единиц.
pub fn named_properties(enabled: &dyn Fn(&str) -> bool) -> Vec<&'static str> {
    let mut v: Vec<&'static str> = PropertyId::all()
        .filter(|p| p.is_web_exposed(enabled))
        .map(PropertyId::js_name)
        .collect();
    // Имена — ASCII: порядок байтов совпадает с порядком кодовых единиц UTF-16.
    v.sort_unstable();
    v
}
