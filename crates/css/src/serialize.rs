// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/):
//   core/css/cssom_utils.cc (IncludeDependentGridLineEndValue, IsAutoValue, IsNoneValue,
//     HasGridRepeatValue, ComputedValueForGridTemplateShorthand)
//
// Остальное — по поведению Chrome 157 (`font`, `font-variant`, `grid`, `grid-area`): код
// `style_property_serializer.cc` (LGPL) не переносится.

//! Значения shorthands шрифтов и сетки (`getPropertyValue`): пустая строка — shorthand не
//! представляет значения longhands.

use crate::PropertyId as Id;
use crate::keywords::ValueId as K;
use crate::value::{Sep, Value};

fn is(v: Option<&Value>, id: K) -> bool {
    v == Some(&Value::Ident(id))
}

/// Значение `font`: только если остальные сбрасываемые им longhands начальные.
pub(crate) fn font<'a>(get: impl Fn(Id) -> Option<&'a Value>) -> String {
    for p in [
        Id::FontVariantLigatures,
        Id::FontVariantNumeric,
        Id::FontVariantEastAsian,
        Id::FontVariantAlternates,
        Id::FontFeatureSettings,
        Id::FontVariationSettings,
        Id::FontVariantPosition,
        Id::FontVariantEmoji,
    ] {
        if !is(get(p), K::Normal) {
            return String::new();
        }
    }
    if !is(get(Id::FontKerning), K::Auto) || !is(get(Id::FontOpticalSizing), K::Auto) {
        return String::new();
    }
    // Longhands выключенных признаков отсутствуют.
    if get(Id::FontSizeAdjust).is_some_and(|v| *v != Value::Ident(K::None))
        || get(Id::FontLanguageOverride).is_some_and(|v| *v != Value::Ident(K::Normal))
    {
        return String::new();
    }
    let caps = get(Id::FontVariantCaps);
    if !is(caps, K::Normal) && !is(caps, K::SmallCaps) {
        return String::new();
    }
    let mut parts: Vec<String> = Vec::new();
    for p in [Id::FontStyle, Id::FontVariantCaps, Id::FontWeight] {
        if let Some(v) = get(p).filter(|v| **v != Value::Ident(K::Normal)) {
            parts.push(v.css_text());
        }
    }
    let stretch = match get(Id::FontStretch) {
        Some(Value::Ident(id)) => *id,
        Some(Value::Numeric(n, crate::Unit::Percent)) => {
            let keyword = [
                (50.0, K::UltraCondensed),
                (62.5, K::ExtraCondensed),
                (75.0, K::Condensed),
                (87.5, K::SemiCondensed),
                (100.0, K::Normal),
                (112.5, K::SemiExpanded),
                (125.0, K::Expanded),
                (150.0, K::ExtraExpanded),
                (200.0, K::UltraExpanded),
            ]
            .into_iter()
            .find(|(p, _)| p == n);
            match keyword {
                Some((_, k)) => k,
                None => return String::new(),
            }
        }
        _ => return String::new(),
    };
    if stretch != K::Normal {
        parts.push(stretch.name().to_string());
    }
    let (Some(size), Some(lh), Some(family)) =
        (get(Id::FontSize), get(Id::LineHeight), get(Id::FontFamily))
    else {
        return String::new();
    };
    let mut size = size.css_text();
    if *lh != Value::Ident(K::Normal) {
        size.push_str(" / ");
        size.push_str(&lh.css_text());
    }
    parts.push(size);
    parts.push(family.css_text());
    parts.join(" ")
}

/// Значение `font-variant`: значения не `normal` через пробел; `none` у лигатур — только одно.
pub(crate) fn font_variant<'a>(get: impl Fn(Id) -> Option<&'a Value>) -> String {
    let mut parts = Vec::new();
    for p in [
        Id::FontVariantLigatures,
        Id::FontVariantCaps,
        Id::FontVariantAlternates,
        Id::FontVariantNumeric,
        Id::FontVariantEastAsian,
        Id::FontVariantPosition,
        Id::FontVariantEmoji,
    ] {
        if let Some(v) = get(p).filter(|v| **v != Value::Ident(K::Normal)) {
            parts.push(v.css_text());
        }
    }
    // Значения системного шрифта (`font: menu`) сериализуются пусто.
    parts.retain(|v| !v.is_empty());
    if is(get(Id::FontVariantLigatures), K::None) && parts.len() > 1 {
        return String::new();
    }
    if parts.is_empty() {
        "normal".into()
    } else {
        parts.join(" ")
    }
}

/// Значение `font-synthesis`: имена разрешённых (`auto`) частей или `none`.
pub(crate) fn font_synthesis<'a>(get: impl Fn(Id) -> Option<&'a Value>) -> String {
    let parts: Vec<&str> = [
        (Id::FontSynthesisWeight, "weight"),
        (Id::FontSynthesisStyle, "style"),
        (Id::FontSynthesisSmallCaps, "small-caps"),
    ]
    .into_iter()
    .filter(|(id, _)| is(get(*id), K::Auto))
    .map(|(_, name)| name)
    .collect();
    if parts.is_empty() { "none".into() } else { parts.join(" ") }
}

/// `IncludeDependentGridLineEndValue`: конец не выводится, если он — значение по умолчанию.
fn include_end(start: &Value, end: &Value) -> bool {
    matches!(end, Value::List(..))
        || (end != start
            && (matches!(start, Value::CustomIdent(_)) || *end != Value::Ident(K::Auto)))
}

/// `grid-row`, `grid-column`.
pub(crate) fn grid_line(start: &Value, end: &Value) -> String {
    let mut out = start.css_text();
    if include_end(start, end) {
        out.push_str(" / ");
        out.push_str(&end.css_text());
    }
    out
}

/// `grid-area` из `grid-row-start`, `grid-column-start`, `grid-row-end`, `grid-column-end`.
pub(crate) fn grid_area(rs: &Value, cs: &Value, re: &Value, ce: &Value) -> String {
    let column_end = include_end(cs, ce);
    let row_end = include_end(rs, re) || column_end;
    let column_start = include_end(rs, cs) || row_end;
    let mut parts = vec![rs.css_text()];
    for (show, v) in [(column_start, cs), (row_end, re), (column_end, ce)] {
        if show {
            parts.push(v.css_text());
        }
    }
    parts.join(" / ")
}

fn is_none(v: &Value) -> bool {
    *v == Value::Ident(K::None)
}

fn has_repeat(v: &Value) -> bool {
    matches!(v, Value::List(_, items)
        if items.iter().any(|i| matches!(i, Value::Function(K::Repeat, _))))
}

/// `ComputedValueForGridTemplateShorthand`.
pub(crate) fn grid_template(rows: &Value, columns: &Value, areas: &Value) -> String {
    let (initial_rows, initial_columns, initial_areas) =
        (is_none(rows), is_none(columns), is_none(areas));
    if initial_rows && initial_columns && initial_areas {
        return rows.css_text();
    }
    if !initial_areas && initial_rows {
        return String::new();
    }
    let Value::List(_, row_items) = rows else {
        return format!("{} / {}", rows.css_text(), columns.css_text());
    };
    if initial_areas {
        return format!("{} / {}", rows.css_text(), columns.css_text());
    }
    if has_repeat(rows) || has_repeat(columns) {
        return String::new();
    }
    let Value::List(_, area_rows) = areas else {
        return String::new();
    };
    let mut parts = Vec::new();
    let mut row = 0;
    for v in row_items {
        if matches!(v, Value::Bracketed(_)) {
            parts.push(v.css_text());
            continue;
        }
        let Some(text) = area_rows.get(row) else {
            return String::new();
        };
        parts.push(text.css_text());
        row += 1;
        if *v != Value::Ident(K::Auto) {
            parts.push(v.css_text());
        }
    }
    if row != area_rows.len() {
        return String::new();
    }
    let mut out = parts.join(" ");
    if !initial_columns {
        out.push_str(" / ");
        out.push_str(&columns.css_text());
    }
    out
}

/// `grid` из `grid-template-rows`, `grid-template-columns`, `grid-template-areas`,
/// `grid-auto-flow`, `grid-auto-rows`, `grid-auto-columns`.
pub(crate) fn grid(v: [&Value; 6]) -> String {
    let [rows, columns, areas, flow, auto_rows, auto_columns] = v;
    let is_list = |v: &Value| matches!(v, Value::List(..));
    let initial = |v: &Value, id: K| match v {
        Value::List(_, items) => items.len() == 1 && items[0] == Value::Ident(id),
        v => *v == Value::Ident(id),
    };
    let set_auto_rows = is_list(auto_rows) && !initial(auto_rows, K::Auto);
    let set_auto_columns = is_list(auto_columns) && !initial(auto_columns, K::Auto);
    if (is_list(flow) || is_list(auto_rows) || is_list(auto_columns)) && !is_none(areas) {
        return String::new();
    }
    let (set_rows, set_columns) = (!is_none(rows), !is_none(columns));
    if (set_rows && set_auto_rows)
        || (set_columns && set_auto_columns)
        || (set_auto_rows && set_auto_columns)
    {
        return String::new();
    }
    if !is_list(flow) || (initial(flow, K::Row) && !set_auto_rows && !set_auto_columns) {
        return grid_template(rows, columns, areas);
    }
    if set_rows && set_columns {
        return String::new();
    }
    let has = |id: K| matches!(flow, Value::List(_, items) if items.contains(&Value::Ident(id)));
    let mut auto_flow = String::from("auto-flow");
    if has(K::Dense) {
        auto_flow.push_str(" dense");
    }
    if has(K::Column) {
        let mut out = format!("{} / {}", rows.css_text(), auto_flow);
        if set_auto_columns {
            out.push(' ');
            out.push_str(&auto_columns.css_text());
        }
        out
    } else {
        let mut out = auto_flow;
        if set_auto_rows {
            out.push(' ');
            out.push_str(&auto_rows.css_text());
        }
        out.push_str(" / ");
        out.push_str(&columns.css_text());
        out
    }
}

/// `background` и `background-position` (`GetLayeredShorthandValue`): слои через запятую;
/// слово `initial` пропускается, `background-size` — после ` / `. Не-список — слой 0, цвет —
/// последний слой.
pub(crate) fn layered(sh: Id, vals: &[&Value]) -> String {
    let layers = vals
        .iter()
        .map(|v| match v {
            Value::List(Sep::Comma, l) => l.len(),
            _ => 1,
        })
        .max()
        .unwrap_or(1);
    let mut result = String::new();
    for layer in 0..layers {
        let mut out = String::new();
        let (mut x_done, mut y_done) = (false, false);
        for (&prop, &v) in sh.longhands().iter().zip(vals) {
            let color = prop == Id::BackgroundColor;
            let value = match v {
                Value::List(Sep::Comma, l) => l.get(layer),
                v => ((layer == 0 && !color) || (layer == layers - 1 && color)).then_some(v),
            };
            let Some(value) = value.filter(|v| **v != Value::Ident(K::Initial)) else {
                continue;
            };
            if prop == Id::BackgroundSize {
                out.push_str(if x_done || y_done { " / " } else { " 0% 0% / " });
            } else if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(&value.css_text());
            x_done |= prop == Id::BackgroundPositionX;
            y_done |= prop == Id::BackgroundPositionY;
        }
        if !out.is_empty() {
            if !result.is_empty() {
                result.push_str(", ");
            }
            result.push_str(&out);
        }
    }
    result
}
