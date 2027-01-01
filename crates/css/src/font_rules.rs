// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/):
//   core/css/parser/css_parser_impl.cc (ConsumeFontFeatureValuesRule, ConsumeFontFeatureRule,
//     ConsumeFontFeatureRuleBlock, ConsumeFontPaletteValuesRule)
//   core/css/css_font_feature_values_rule.cc (cssText, setFontFamily)

//! `@font-feature-values` и `@font-palette-values`: разбор и текст CSSOM.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::hash::Hash;

use cssparser::{Delimiter, Parser, Token};

use super::{Pe, Peek, Rule, UnparsedRule, block, end_with_block, erroneous, peek, skip_until};
use crate::parse::{Context, feature_index, named_families, palette_descriptor};
use crate::value::{Value, serialize_identifier};

/// Виды значений в порядке `cssText` и предел чисел в записи.
const KINDS: [(&str, usize); 6] = [
    ("annotation", 1),
    ("ornaments", 1),
    ("stylistic", 1),
    ("swash", 1),
    ("character-variant", 2),
    ("styleset", usize::MAX),
];

fn kind_index(kind: &str) -> Option<usize> {
    KINDS.iter().position(|(k, _)| kind.eq_ignore_ascii_case(k))
}

/// Имя и его числа (`FontFeatureAliases`).
pub type FeatureAlias = (String, Vec<u32>);

#[derive(Clone, Debug)]
pub(super) enum FontRule {
    Features(Box<FontFeatureValuesRule>),
    Palette(Box<FontPaletteValuesRule>),
}

/// `StyleRuleFontFeatureValues`. Записи хранятся в порядке появления.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FontFeatureValuesRule {
    families: Vec<String>,
    aliases: [Vec<FeatureAlias>; KINDS.len()],
}

/// Повтор имени заменяет числа на прежнем месте. `slots` — место имени в `list`: имён в таблице
/// страницы может быть сколько угодно, перебирать их на каждую запись нельзя.
fn put<K: Clone + Eq + Hash>(
    list: &mut Vec<(K, Vec<u32>)>,
    slots: &mut HashMap<K, usize>,
    name: K,
    values: Vec<u32>,
) {
    match slots.entry(name) {
        Entry::Occupied(slot) => list[*slot.get()].1 = values,
        Entry::Vacant(slot) => {
            list.push((slot.key().clone(), values));
            slot.insert(list.len() - 1);
        }
    }
}

impl FontFeatureValuesRule {
    pub fn families(&self) -> &[String] {
        &self.families
    }

    /// `CSSFontFeatureValuesRule::fontFamily`.
    pub fn font_family(&self) -> String {
        let names: Vec<String> =
            self.families.iter().map(|f| Value::FamilyName(f.clone()).css_text()).collect();
        names.join(", ")
    }

    /// `CSSFontFeatureValuesRule::setFontFamily`: строка делится по запятым без разбора CSS.
    pub fn set_font_family(&mut self, text: &str) {
        self.families = text
            .split(',')
            .map(|f| f.trim_matches([' ', '\t', '\n', '\r', '\x0c']))
            .filter(|f| !f.is_empty())
            .map(str::to_string)
            .collect();
    }

    /// Предел чисел в записи вида `kind` (`styleset`, `character-variant`, …); `None` — нет такого.
    pub fn max_values(&self, kind: &str) -> Option<usize> {
        kind_index(kind).map(|i| KINDS[i].1)
    }

    /// Записи вида `kind`.
    pub fn aliases(&self, kind: &str) -> &[FeatureAlias] {
        kind_index(kind).map_or(&[], |i| &self.aliases[i])
    }

    /// `CSSFontFeatureValuesMap::set`; число значений проверяет вызывающий (`max_values`).
    pub fn set_alias(&mut self, kind: &str, name: &str, values: Vec<u32>) {
        let Some(i) = kind_index(kind) else { return };
        match self.aliases[i].iter_mut().find(|(n, _)| n == name) {
            Some(entry) => entry.1 = values,
            None => self.aliases[i].push((name.to_string(), values)),
        }
    }

    /// `CSSFontFeatureValuesMap::delete`: была ли запись.
    pub fn delete_alias(&mut self, kind: &str, name: &str) -> bool {
        let Some(i) = kind_index(kind) else { return false };
        let before = self.aliases[i].len();
        self.aliases[i].retain(|(n, _)| n != name);
        self.aliases[i].len() != before
    }

    /// `CSSFontFeatureValuesMap::clear`.
    pub fn clear_aliases(&mut self, kind: &str) {
        if let Some(i) = kind_index(kind) {
            self.aliases[i].clear();
        }
    }

    /// Содержимое `{…}` в `cssText`.
    pub(super) fn body_text(&self) -> String {
        let mut out = String::from(" ");
        for ((kind, _), list) in KINDS.iter().zip(&self.aliases) {
            if list.is_empty() {
                continue;
            }
            out.push('@');
            out.push_str(kind);
            out.push_str(" { ");
            for (name, values) in list {
                serialize_identifier(name, &mut out);
                out.push(':');
                for v in values {
                    out.push(' ');
                    out.push_str(&v.to_string());
                }
                out.push_str("; ");
            }
            out.push_str("} ");
        }
        out
    }

    /// `CSSFontFeatureValuesRule::cssText`.
    pub fn css_text(&self) -> String {
        format!("@font-feature-values {} {{{}}}", self.font_family(), self.body_text())
    }

    /// Тело правила: одинаковые блоки объединяются, неверный внутренний блок отбрасывается целиком.
    fn parse_body(&mut self, p: &mut Parser) {
        let mut slots: [HashMap<String, usize>; KINDS.len()] = Default::default();
        loop {
            p.skip_whitespace();
            let state = p.state();
            let at = match p.next() {
                Err(_) => return,
                Ok(Token::AtKeyword(name)) => Some(kind_index(name)),
                Ok(_) => None,
            };
            match at {
                Some(None) => erroneous(p),
                Some(Some(i)) => {
                    p.skip_whitespace();
                    // Без `{` ничего не съедается: остаток разбирается как обычное правило.
                    if matches!(peek(p), Peek::Brace)
                        && let Some(Some(list)) = block(p, |p| feature_block(p, KINDS[i].1))
                    {
                        for (name, values) in list {
                            put(&mut self.aliases[i], &mut slots[i], name, values);
                        }
                    }
                }
                // Обычные правила здесь недопустимы: prelude до `{` (`;` его не кончает) и блок.
                None => {
                    p.reset(&state);
                    skip_until(p, true, false);
                    let _ = p.next();
                }
            }
        }
    }
}

/// `ConsumeFontFeatureRuleBlock`: `<ident>: <integer [0,∞]>+` через `;`, после которой допустима
/// ещё одна; `None` — любая ошибка. Повторы имён остаются: их сводит `put`.
fn feature_block(p: &mut Parser, max: usize) -> Option<Vec<FeatureAlias>> {
    let mut out = Vec::new();
    while !p.is_exhausted() {
        let name = p.expect_ident().ok()?.to_string();
        p.expect_colon().ok()?;
        let mut values = Vec::new();
        loop {
            if values.len() == max {
                return None;
            }
            values.push(feature_index(p)?);
            if p.is_exhausted() || p.try_parse(|p| p.expect_semicolon()).is_ok() {
                break;
            }
        }
        let _ = p.try_parse(|p| p.expect_semicolon());
        out.push((name, values));
    }
    Some(out)
}

/// `StyleRuleFontPaletteValues`: имя и верные дескрипторы.
#[derive(Clone, Debug, PartialEq)]
pub struct FontPaletteValuesRule {
    name: String,
    font_family: Option<Value>,
    base_palette: Option<Value>,
    override_colors: Option<Value>,
}

impl FontPaletteValuesRule {
    pub fn name(&self) -> &str {
        &self.name
    }

    /// `font-family`: список `Value::FamilyName`. Текст CSSOM — `css_text()`, без значения — "".
    pub fn font_family(&self) -> Option<&Value> {
        self.font_family.as_ref()
    }

    /// `base-palette`: `light`, `dark` или номер палитры.
    pub fn base_palette(&self) -> Option<&Value> {
        self.base_palette.as_ref()
    }

    /// `override-colors`: список пар «номер цвета, цвет».
    pub fn override_colors(&self) -> Option<&Value> {
        self.override_colors.as_ref()
    }

    /// `CSSFontPaletteValuesRule::cssText`.
    pub fn css_text(&self) -> String {
        let mut out = String::from("@font-palette-values ");
        serialize_identifier(&self.name, &mut out);
        out.push_str(" {");
        for (name, value) in [
            ("font-family", &self.font_family),
            ("base-palette", &self.base_palette),
            ("override-colors", &self.override_colors),
        ] {
            if let Some(v) = value {
                out.push_str(&format!(" {name}: {};", v.css_text()));
            }
        }
        out.push_str(" }");
        out
    }

    /// Неверный дескриптор пропускается и не сбрасывает прежний верный.
    fn descriptor(&mut self, p: &mut Parser, ctx: &Context) -> Option<()> {
        let name = p.expect_ident().ok()?.to_ascii_lowercase();
        p.expect_colon().ok()?;
        let value = palette_descriptor(&name, p, ctx).filter(|_| p.is_exhausted())?;
        match name.as_str() {
            "font-family" => self.font_family = Some(value),
            "base-palette" => self.base_palette = Some(value),
            _ => self.override_colors = Some(value),
        }
        Some(())
    }

    fn parse_body(&mut self, p: &mut Parser, ctx: &Context) {
        loop {
            let state = p.state();
            match p.next() {
                Err(_) => return,
                Ok(Token::Semicolon) => {}
                Ok(Token::AtKeyword(_)) => erroneous(p),
                Ok(_) => {
                    p.reset(&state);
                    let _ = p.parse_until_after(Delimiter::Semicolon, |p| {
                        if self.descriptor(p, ctx).is_none() {
                            while p.next().is_ok() {}
                        }
                        Ok::<_, Pe>(())
                    });
                }
            }
        }
    }
}

/// Блок правила: его текст и разбор тела `f`.
fn body(p: &mut Parser, f: impl FnOnce(&mut Parser)) -> Option<String> {
    block(p, |p| {
        let state = p.state();
        let start = p.position();
        while p.next_including_whitespace_and_comments().is_ok() {}
        let text = p.slice_from(start).to_string();
        p.reset(&state);
        f(p);
        text
    })
}

fn unparsed(name: &str, prelude: String, block: String, font: FontRule) -> Rule {
    Rule::Unparsed(UnparsedRule {
        name: name.into(),
        prelude,
        block: Some(block),
        container: None,
        scope: None,
        keyframes: None,
        property: None,
        font: Some(font),
    })
}

/// `ConsumeFontFeatureValuesRule`: недопустимый список семейств отбрасывает правило с блоком.
pub(super) fn feature_values_rule(p: &mut Parser, ctx: &Context) -> Option<Rule> {
    p.skip_whitespace();
    let start = p.position();
    let Some(families) = named_families(p, ctx) else {
        erroneous(p);
        return None;
    };
    let prelude = p.slice_from(start).trim_end().to_string();
    if !end_with_block(p) {
        return None;
    }
    let mut rule = FontFeatureValuesRule { families, ..Default::default() };
    let text = body(p, |p| rule.parse_body(p))?;
    Some(unparsed("font-feature-values", prelude, text, FontRule::Features(Box::new(rule))))
}

/// `ConsumeFontPaletteValuesRule`: имя — один `<dashed-ident>`, иначе правило отбрасывается.
pub(super) fn palette_values_rule(p: &mut Parser, ctx: &Context) -> Option<Rule> {
    p.skip_whitespace();
    let state = p.state();
    let name = match p.next() {
        Ok(Token::Ident(n)) if n.starts_with("--") => n.to_string(),
        _ => {
            p.reset(&state);
            erroneous(p);
            return None;
        }
    };
    let prelude = p.slice_from(state.position()).trim_end().to_string();
    if !end_with_block(p) {
        return None;
    }
    let mut rule =
        FontPaletteValuesRule { name, font_family: None, base_palette: None, override_colors: None };
    let text = body(p, |p| rule.parse_body(p, ctx))?;
    Some(unparsed("font-palette-values", prelude, text, FontRule::Palette(Box::new(rule))))
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::hash::Hasher;

    use super::*;

    thread_local!(static COMPARED: Cell<usize> = const { Cell::new(0) });

    /// Имя, считающее сравнения.
    #[derive(Clone, Debug)]
    struct Name(usize);

    impl PartialEq for Name {
        fn eq(&self, other: &Self) -> bool {
            COMPARED.set(COMPARED.get() + 1);
            self.0 == other.0
        }
    }

    impl Eq for Name {}

    impl Hash for Name {
        fn hash<H: Hasher>(&self, state: &mut H) {
            self.0.hash(state);
        }
    }

    /// Сравнений имён — линейно от числа записей, а не от его квадрата.
    #[test]
    fn repeated_names_are_found_without_scan() {
        const N: usize = 10_000;
        let (mut list, mut slots) = (Vec::new(), HashMap::new());
        COMPARED.set(0);
        for i in (0..N).chain(0..N) {
            put(&mut list, &mut slots, Name(i), vec![i as u32]);
        }
        let compared = COMPARED.get();
        assert_eq!(list.len(), N);
        assert!(compared <= 4 * N, "{compared}");
    }
}
