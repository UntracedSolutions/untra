// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/):
//   core/css/properties/css_parsing_utils.cc (ParseGridTemplateAreasColumnNames,
//     ParseGridTemplateAreasRow, ConsumeGridBreadth, ConsumeFitContent, IsGridBreadth*Sized,
//     IsGridTrackFixedSized, IsGridTrackIntrinsicSized, IsGridTrackFixedOrIntrinsicSized,
//     ConsumeGridTrackSize, ConsumeCustomIdentForGridLine, ConsumeGridLineNames, AppendLineNames,
//     ConsumeGridTrackRepeatFunction, ConsumeGridTrackList, ConsumeGridTemplatesRowsOrColumns,
//     ConsumeGridTemplateRowsAndAreasAndColumns, ConsumeGridTemplateShorthand, ConsumeGridLine,
//     ConsumeGridItemPositionShorthand)
//   core/css/properties/longhands/longhands_custom.cc (ParseSingleValue: GridAutoFlow,
//     GridTemplateAreas)
//   core/css/properties/shorthands/shorthands_custom.cc (ConsumeImplicitAutoFlow, Grid, GridArea)

//! Грамматики сетки: дорожки, имена линий, области, позиции и shorthands `grid`,
//! `grid-template`, `grid-area`, `grid-row`, `grid-column`.

use std::collections::HashMap;

use cssparser::{ParseError, Token};

use super::{
    Bound, Context, P, Parsed, R, at_end_or_delim, custom_ident, function, ident_in, ident_value,
    integer, length_percent, peek_function, peek_id, positive_integer, slash, unitless_quirk,
};
use crate::PropertyId as Id;
use crate::keywords::ValueId as K;
use crate::value::{Sep, Unit, Value};

fn space(items: Vec<Value>) -> Value {
    Value::List(Sep::Space, items)
}

// --- Дорожки ---

/// `ConsumeGridBreadth`: `auto | min-content | max-content | <flex> | <length-percentage [0,∞]>`.
fn breadth(p: &mut P, ctx: &Context) -> R<Value> {
    ident_value(p, ctx, &[K::Auto, K::MinContent, K::MaxContent])
        .or_else(|| {
            super::with_start(p, |p, start| match *p.next().map_err(|_| ())? {
                Token::Dimension {
                    value, ref unit, ..
                } if unit.eq_ignore_ascii_case("fr") && value >= 0.0 => {
                    Ok(Value::Numeric(super::exact(p, start, value, 1.0), Unit::Flex))
                }
                _ => Err(()),
            })
            .ok()
        })
        .or_else(|| length_percent(p, ctx, Bound::NonNegative, true))
}

fn is_flex(v: &Value) -> bool {
    matches!(v, Value::Numeric(_, Unit::Flex))
}

fn is_intrinsic_breadth(v: &Value) -> bool {
    matches!(
        v,
        Value::Ident(K::Auto | K::MinContent | K::MaxContent) | Value::Function(K::FitContent, _)
    )
}

fn is_fixed_breadth(v: &Value) -> bool {
    !is_flex(v) && !is_intrinsic_breadth(v)
}

/// `IsGridTrackFixedSized`.
fn is_fixed_track(v: &Value) -> bool {
    match v {
        Value::Function(K::Minmax, args) => args.iter().any(is_fixed_breadth),
        v => is_fixed_breadth(v),
    }
}

/// `IsGridTrackFixedOrIntrinsicSized`.
fn is_fixed_or_intrinsic_track(v: &Value) -> bool {
    let intrinsic = match v {
        Value::Function(K::Minmax, args) => args.iter().all(is_intrinsic_breadth),
        v => is_intrinsic_breadth(v),
    };
    intrinsic || is_fixed_track(v)
}

/// `ConsumeGridTrackSize`: `minmax(<breadth без fr>, <breadth>)`, `fit-content(<lp>)` или
/// `<breadth>`.
fn track_size(p: &mut P, ctx: &Context) -> R<Value> {
    if peek_function(p, K::Minmax) {
        return function(p, K::Minmax, |p| {
            let min = breadth(p, ctx).filter(|v| !is_flex(v))?;
            p.expect_comma().ok()?;
            let max = breadth(p, ctx)?;
            Some(Value::Function(K::Minmax, vec![min, max]))
        });
    }
    if peek_function(p, K::FitContent) {
        return function(p, K::FitContent, |p| {
            let v = length_percent(p, ctx, Bound::NonNegative, true)
                .or_else(|| unitless_quirk(p, ctx, true, Bound::NonNegative))?;
            Some(Value::Function(K::FitContent, vec![v]))
        });
    }
    breadth(p, ctx)
}

// --- Имена линий ---

/// `ConsumeCustomIdentForGridLine`: `<custom-ident>`, кроме `auto` и `span`.
fn line_ident(p: &mut P, ctx: &Context) -> R<Value> {
    if matches!(peek_id(p), Some(K::Auto | K::Span)) {
        return None;
    }
    custom_ident(p, ctx)
}

/// Блок `[…]` из имён линий (возможно пустой); `None` — блока нет или в нём не только имена
/// (позиция тогда не меняется).
fn bracket(p: &mut P, ctx: &Context) -> R<Vec<Value>> {
    p.try_parse(|p| {
        if !matches!(p.next(), Ok(Token::SquareBracketBlock)) {
            return Err(());
        }
        p.parse_nested_block(|p| {
            let mut names = Vec::new();
            while let Some(n) = line_ident(p, ctx) {
                names.push(n);
            }
            if p.is_exhausted() {
                Ok(names)
            } else {
                Err(ParseError::<()>::custom(()))
            }
        })
        .map_err(|_| ())
    })
    .ok()
}

/// `ConsumeGridLineNames`: пустой `[]` вне subgrid поглощается, но имён не даёт.
fn line_names(p: &mut P, ctx: &Context, subgrid: bool) -> R<Value> {
    let names = bracket(p, ctx)?;
    (subgrid || !names.is_empty()).then_some(Value::Bracketed(names))
}

fn next_is_bracket(p: &mut P) -> bool {
    let state = p.state();
    let found = matches!(p.next(), Ok(Token::SquareBracketBlock));
    p.reset(&state);
    found
}

// --- Списки дорожек ---

/// `TrackListType`.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum TrackList {
    /// `grid-auto-rows`, `grid-auto-columns`: без имён и `repeat()`.
    Auto,
    Template,
    /// Столбцы после областей в `grid-template`: без `repeat()`.
    TemplateNoRepeat,
    Subgrid,
}

/// `ConsumeGridTrackRepeatFunction`: `repeat(N | auto-fill | auto-fit, …)` как
/// `Function(repeat, [N, List(Space, имена и дорожки)])`; второе — повтор автоматический.
fn repeat(p: &mut P, ctx: &Context, subgrid: bool, all_fixed: &mut bool) -> R<(Value, bool)> {
    function(p, K::Repeat, |p| {
        if subgrid && peek_id(p) == Some(K::AutoFit) {
            return None;
        }
        let count = match ident_in(p, ctx, &[K::AutoFill, K::AutoFit]) {
            Some(id) => Value::Ident(id),
            None => positive_integer(p)?,
        };
        let auto = matches!(count, Value::Ident(_));
        p.expect_comma().ok()?;
        let mut items = Vec::new();
        let mut name_sets = 0;
        if let Some(n) = line_names(p, ctx, subgrid) {
            items.push(n);
            name_sets += 1;
        }
        let mut tracks = 0;
        while !p.is_exhausted() {
            if subgrid {
                if name_sets == 0 {
                    return None;
                }
                items.push(line_names(p, ctx, true)?);
                name_sets += 1;
            } else {
                let t = track_size(p, ctx)?;
                if *all_fixed {
                    *all_fixed = if auto && (ctx.enabled)("CSSGridLanesLayout") {
                        is_fixed_or_intrinsic_track(&t)
                    } else {
                        is_fixed_track(&t)
                    };
                }
                items.push(t);
                tracks += 1;
                if let Some(n) = line_names(p, ctx, false) {
                    items.push(n);
                }
            }
        }
        if (subgrid && name_sets == 0) || (!subgrid && tracks == 0) {
            return None;
        }
        Some((Value::Function(K::Repeat, vec![count, space(items)]), auto))
    })
}

/// `ConsumeGridTrackList`: список до конца значения или до разделителя (`/`).
pub(super) fn track_list(p: &mut P, ctx: &Context, ty: TrackList) -> R<Value> {
    let allow_names = ty != TrackList::Auto;
    if !allow_names && next_is_bracket(p) {
        return None;
    }
    let subgrid = ty == TrackList::Subgrid;
    let mut values = Vec::new();
    if subgrid {
        values.push(ident_value(p, ctx, &[K::Subgrid])?);
    }
    if let Some(n) = line_names(p, ctx, subgrid) {
        values.push(n);
    }
    let allow_repeat = subgrid || ty == TrackList::Template;
    let (mut seen_auto, mut all_fixed) = (false, true);
    loop {
        if peek_function(p, K::Repeat) {
            if !allow_repeat {
                return None;
            }
            let (v, auto) = repeat(p, ctx, subgrid, &mut all_fixed)?;
            if auto && seen_auto {
                return None;
            }
            seen_auto |= auto;
            values.push(v);
        } else if let Some(v) = track_size(p, ctx) {
            if subgrid {
                return None;
            }
            if all_fixed {
                all_fixed = is_fixed_track(&v);
            }
            values.push(v);
        } else if !subgrid {
            return None;
        }
        if seen_auto && !all_fixed {
            return None;
        }
        if !allow_names && next_is_bracket(p) {
            return None;
        }
        let names = line_names(p, ctx, subgrid);
        let appended = names.is_some();
        values.extend(names);
        if subgrid && !appended && !peek_function(p, K::Repeat) {
            return at_end_or_delim(p).then(|| space(values));
        }
        if at_end_or_delim(p) {
            return Some(space(values));
        }
    }
}

/// `ConsumeGridTemplatesRowsOrColumns`: `none | subgrid … | <track-list>`.
pub(super) fn rows_or_columns(p: &mut P, ctx: &Context) -> R<Value> {
    match peek_id(p) {
        Some(K::None) => ident_value(p, ctx, &[K::None]),
        Some(K::Subgrid) => track_list(p, ctx, TrackList::Subgrid),
        _ => track_list(p, ctx, TrackList::Template),
    }
}

// --- Области ---

/// Карта областей (`NamedGridAreaMap`) и нормализованные строки.
#[derive(Default)]
struct Areas {
    /// Имя → (первая строка, строка за последней, первый столбец, столбец за последним).
    map: HashMap<String, (usize, usize, usize, usize)>,
    columns: usize,
    rows: Vec<String>,
}

/// `IsNameCodePoint`.
fn is_name_code_point(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-' || c >= '\u{80}'
}

/// `ParseGridTemplateAreasColumnNames`: подряд идущие точки — одна ячейка `.`; недопустимый
/// символ — пустой результат.
fn column_names(row: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut name = String::new();
    for c in row.chars() {
        if matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{c}') {
            if !name.is_empty() {
                names.push(std::mem::take(&mut name));
            }
            continue;
        }
        if c == '.' {
            if name == "." {
                continue;
            }
            if !name.is_empty() {
                names.push(std::mem::take(&mut name));
            }
        } else {
            if !is_name_code_point(c) {
                return Vec::new();
            }
            if name == "." {
                names.push(std::mem::take(&mut name));
            }
        }
        name.push(c);
    }
    if !name.is_empty() {
        names.push(name);
    }
    names
}

impl Areas {
    /// `ParseGridTemplateAreasRow`: та же ширина у всех строк, области — прямоугольники.
    fn add(&mut self, row: &str) -> R<()> {
        if row
            .chars()
            .all(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{c}'))
        {
            return None;
        }
        let names = column_names(row);
        let r = self.rows.len();
        if r == 0 {
            self.columns = names.len();
            if self.columns == 0 {
                return None;
            }
        } else if self.columns != names.len() {
            return None;
        }
        let mut c = 0;
        while c < names.len() {
            let name = &names[c];
            if name == "." {
                c += 1;
                continue;
            }
            let mut end = c + 1;
            while end < names.len() && names[end] == *name {
                end += 1;
            }
            match self.map.get_mut(name) {
                None => {
                    self.map.insert(name.clone(), (r, r + 1, c, end));
                }
                Some(area) => {
                    if area.1 != r || area.2 != c || area.3 != end {
                        return None;
                    }
                    area.1 += 1;
                }
            }
            c = end;
        }
        self.rows.push(names.join(" "));
        Some(())
    }

    /// `CSSGridTemplateAreasValue`: строки в кавычках через пробел.
    fn value(self) -> Value {
        space(self.rows.into_iter().map(Value::String).collect())
    }
}

fn string(p: &mut P) -> R<String> {
    p.try_parse(|p| p.expect_string().map(|s| s.to_string()))
        .ok()
}

/// `GridTemplateAreas::ParseSingleValue`: `none | <string>+`.
pub(super) fn areas(p: &mut P, ctx: &Context) -> R<Value> {
    if let Some(v) = ident_value(p, ctx, &[K::None]) {
        return Some(v);
    }
    let mut areas = Areas::default();
    while let Some(row) = string(p) {
        areas.add(&row)?;
    }
    (!areas.rows.is_empty()).then(|| areas.value())
}

// --- Автоматическое размещение ---

/// `GridAutoFlow::ParseSingleValue`: `[row | column] || dense`; `row` с `dense` опускается.
pub(super) fn auto_flow(p: &mut P, ctx: &Context) -> R<Value> {
    let mut dir = ident_in(p, ctx, &[K::Row, K::Column]);
    let dense = ident_in(p, ctx, &[K::Dense]);
    if dir.is_none() {
        dir = ident_in(p, ctx, &[K::Row, K::Column]);
        if dense.is_none() && dir.is_none() {
            return None;
        }
    }
    let mut items = Vec::new();
    if let Some(d) = dir
        && (d == K::Column || dense.is_none())
    {
        items.push(Value::Ident(d));
    }
    items.extend(dense.map(Value::Ident));
    Some(space(items))
}

/// `ConsumeImplicitAutoFlow`: `auto-flow && dense?` с направлением `dir`.
fn implicit_auto_flow(p: &mut P, ctx: &Context, dir: K) -> R<Value> {
    let dense = if ident_in(p, ctx, &[K::AutoFlow]).is_some() {
        ident_in(p, ctx, &[K::Dense])
    } else {
        let d = ident_in(p, ctx, &[K::Dense])?;
        ident_in(p, ctx, &[K::AutoFlow])?;
        Some(d)
    };
    let mut items = Vec::new();
    if dir == K::Column || dense.is_none() {
        items.push(Value::Ident(dir));
    }
    items.extend(dense.map(Value::Ident));
    Some(space(items))
}

// --- Shorthands `grid-template` и `grid` ---

/// `ConsumeGridTemplateRowsAndAreasAndColumns`.
fn rows_areas_columns(p: &mut P, ctx: &Context) -> R<(Value, Value, Value)> {
    let mut areas = Areas::default();
    let mut rows: Vec<Value> = Vec::new();
    // Хвостовые имена предыдущей строки: ведущие имена следующей сливаются с ними.
    let mut trailing: Option<usize> = None;
    loop {
        if let Some(names) = bracket(p, ctx) {
            match trailing.and_then(|i| rows.get_mut(i)) {
                Some(Value::Bracketed(prev)) => prev.extend(names),
                _ if !names.is_empty() => rows.push(Value::Bracketed(names)),
                _ => {}
            }
        }
        areas.add(&string(p)?)?;
        rows.push(track_size(p, ctx).unwrap_or(Value::Ident(K::Auto)));
        trailing = line_names(p, ctx, false).map(|n| {
            rows.push(n);
            rows.len() - 1
        });
        if at_end_or_delim(p) {
            break;
        }
    }
    let columns = if p.is_exhausted() {
        Value::Ident(K::None)
    } else {
        if !slash(p) {
            return None;
        }
        let c = track_list(p, ctx, TrackList::TemplateNoRepeat)?;
        if !p.is_exhausted() {
            return None;
        }
        c
    };
    Some((space(rows), columns, areas.value()))
}

/// `ConsumeGridTemplateShorthand`: `none | <rows> / <columns> | [<names>? <string> <size>?
/// <names>?]+ [/ <columns>]?`.
pub(super) fn template(p: &mut P, ctx: &Context) -> R<(Value, Value, Value)> {
    if let Ok(v) = p.try_parse(|p| {
        let rows = rows_or_columns(p, ctx).ok_or(())?;
        if !slash(p) {
            return Err(());
        }
        let columns = rows_or_columns(p, ctx).ok_or(())?;
        Ok((rows, columns, Value::Ident(K::None)))
    }) {
        return Some(v);
    }
    if let Ok(v) = p.try_parse(|p| rows_areas_columns(p, ctx).ok_or(())) {
        return Some(v);
    }
    let none = ident_value(p, ctx, &[K::None])?;
    Some((none.clone(), none.clone(), none))
}

/// `Grid::ParseShorthand`.
pub(super) fn grid(p: &mut P, ctx: &Context) -> R<Parsed> {
    let auto = || Value::Ident(K::Auto);
    let none = || Value::Ident(K::None);
    if let Ok((rows, columns, areas)) = p.try_parse(|p| {
        let t = template(p, ctx).ok_or(())?;
        if p.is_exhausted() { Ok(t) } else { Err(()) }
    }) {
        return Some(vec![
            (Id::GridTemplateRows, rows),
            (Id::GridTemplateColumns, columns),
            (Id::GridTemplateAreas, areas),
            (Id::GridAutoFlow, Value::Ident(K::Row)),
            (Id::GridAutoColumns, auto()),
            (Id::GridAutoRows, auto()),
        ]);
    }
    let (rows, columns, flow, auto_rows, auto_columns);
    if matches!(peek_id(p), Some(K::Dense | K::AutoFlow)) {
        flow = implicit_auto_flow(p, ctx, K::Row)?;
        auto_rows = if slash(p) {
            auto()
        } else {
            let v = track_list(p, ctx, TrackList::Auto)?;
            if !slash(p) {
                return None;
            }
            v
        };
        columns = rows_or_columns(p, ctx)?;
        rows = none();
        auto_columns = auto();
    } else {
        rows = rows_or_columns(p, ctx)?;
        if !slash(p) {
            return None;
        }
        flow = implicit_auto_flow(p, ctx, K::Column)?;
        auto_columns = track_list(p, ctx, TrackList::Auto).unwrap_or_else(auto);
        columns = none();
        auto_rows = auto();
    }
    Some(vec![
        (Id::GridTemplateColumns, columns),
        (Id::GridTemplateRows, rows),
        (Id::GridTemplateAreas, none()),
        (Id::GridAutoFlow, flow),
        (Id::GridAutoColumns, auto_columns),
        (Id::GridAutoRows, auto_rows),
    ])
}

// --- Позиции ---

/// `ConsumeGridLine`: `auto | <custom-ident> | [<integer> && <custom-ident>?] |
/// [span && [<integer [1,∞]> || <custom-ident>]]`. Числовые формы — всегда список.
pub(super) fn line(p: &mut P, ctx: &Context) -> R<Value> {
    if let Some(v) = ident_value(p, ctx, &[K::Auto]) {
        return Some(v);
    }
    // `Err(true)` — значение недопустимо, `Err(false)` — это не форма со `span`.
    let span_form = p.try_parse(|p| -> Result<Value, bool> {
        let mut span = ident_in(p, ctx, &[K::Span]).is_some();
        let (mut count, mut name) = (None, None);
        loop {
            if count.is_none()
                && let Some(c) = positive_integer(p)
            {
                count = Some(c);
            } else if name.is_none()
                && let Some(n) = line_ident(p, ctx)
            {
                name = Some(n);
            } else {
                break;
            }
            if p.is_exhausted() {
                break;
            }
        }
        if !span {
            span = ident_in(p, ctx, &[K::Span]).is_some();
        }
        if !span {
            return Err(false);
        }
        let mut items = vec![Value::Ident(K::Span)];
        match (count, name) {
            (None, None) => return Err(true),
            (Some(c), name) => {
                if c != Value::Numeric(1.0, Unit::Integer) || name.is_none() {
                    items.push(c);
                }
                items.extend(name);
            }
            (None, Some(n)) => items.push(n),
        }
        Ok(space(items))
    });
    match span_form {
        Ok(v) => return Some(v),
        Err(true) => return None,
        Err(false) => {}
    }
    p.try_parse(|p| {
        let (mut count, mut name) = (None, None);
        loop {
            if count.is_none()
                && let Some(c) = integer(p)
            {
                count = Some(c);
            } else if name.is_none()
                && let Some(n) = line_ident(p, ctx)
            {
                name = Some(n);
            } else {
                break;
            }
            if p.is_exhausted() {
                break;
            }
        }
        match (count, name) {
            (Some(Value::Numeric(0.0, _)), _) => Err(()),
            (Some(c), name) => Ok(space([c].into_iter().chain(name).collect())),
            (None, Some(n)) => Ok(n),
            (None, None) => Err(()),
        }
    })
    .ok()
}

/// По умолчанию конец — начало, если оно `<custom-ident>`, иначе `auto`.
fn default_end(start: &Value) -> Value {
    if matches!(start, Value::CustomIdent(_)) {
        start.clone()
    } else {
        Value::Ident(K::Auto)
    }
}

/// `ConsumeGridItemPositionShorthand` (`grid-row`, `grid-column`).
pub(super) fn position(lh: &[Id], p: &mut P, ctx: &Context) -> R<Parsed> {
    let start = line(p, ctx)?;
    let end = if slash(p) {
        line(p, ctx)?
    } else {
        default_end(&start)
    };
    Some(vec![(lh[0], start), (lh[1], end)])
}

/// `GridArea::ParseShorthand`: до четырёх линий через `/`.
pub(super) fn area(p: &mut P, ctx: &Context) -> R<Parsed> {
    let row_start = line(p, ctx)?;
    let mut rest: [Option<Value>; 3] = [None, None, None];
    for slot in &mut rest {
        if !slash(p) {
            break;
        }
        *slot = Some(line(p, ctx)?);
    }
    let [column_start, row_end, column_end] = rest;
    let column_start = column_start.unwrap_or_else(|| default_end(&row_start));
    let row_end = row_end.unwrap_or_else(|| default_end(&row_start));
    let column_end = column_end.unwrap_or_else(|| default_end(&column_start));
    Some(vec![
        (Id::GridRowStart, row_start),
        (Id::GridColumnStart, column_start),
        (Id::GridRowEnd, row_end),
        (Id::GridColumnEnd, column_end),
    ])
}
