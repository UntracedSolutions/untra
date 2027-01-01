// Copyright The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in third_party/chromium-data/LICENSE.
//
// Перенесено из Chromium 157.0.8103.78 (third_party/blink/renderer/core/css/properties/):
//   css_parsing_utils.cc (ConsumeShorthandGreedilyViaLonghands, ConsumePageBreakBetween…,
//     ConsumeRay, ConsumeOffsetPath, ConsumeOffsetRotate, ConsumeCoordBox, ConsumeCornerShape,
//     ConsumeIntrinsicSizeLonghand, ConsumeTextBoxEdge, ConsumePositionTryFallbacks,
//     ConsumeSingleTimelineInset, ConsumeTimelineTriggerShorthand,
//     ConsumeGapDecorationsRuleInset*Shorthand)
//   shorthands/shorthands_custom.cc, longhands/longhands_custom.cc (названные ниже свойства)

//! Сокращения без своего модуля и грамматика их longhands: `text-wrap`, `text-emphasis`,
//! `-webkit-text-stroke`, `text-box`, `overscroll-behavior`, `contain-intrinsic-size`,
//! `interest-delay`, `corner-*-shape`, `page-break-*`, `-webkit-column-break-*`, `offset`,
//! `position-try`, `scroll-timeline`, `view-timeline`, `timeline-trigger*`, `rule*`, `row-rule*`,
//! `column-rule-inset*`. Сборка в текст — `serialize`.

use super::animation_props::{
    self, axis, comma, comma_list, dashed_ident, drop_range_end, implied_range_end, inset_side, time,
};
use super::{
    Bound, Context, P, Parsed, R, RuleKind, anchor, background, border_width, font, four, function,
    gap_list, gap_rule_lists, generic, ident_value, keyword_of, length_percent, misc, number, slash,
    svg, two,
};
use crate::PropertyId as Id;
use crate::keywords::ValueId as K;
use crate::value::{Sep, Unit, Value};

const fn id(k: K) -> Value {
    Value::Ident(k)
}

pub(super) fn longhand(prop: Id, p: &mut P, ctx: &Context) -> R<Value> {
    use Id::*;
    match prop {
        TextEmphasisStyle => emphasis_style(p, ctx),
        WebkitTextStrokeWidth => border_width(p, ctx),
        TextBoxEdge => text_box_edge(p, ctx),
        ContainIntrinsicWidth | ContainIntrinsicHeight | ContainIntrinsicInlineSize
        | ContainIntrinsicBlockSize => intrinsic_size(p, ctx),
        InterestDelayStart | InterestDelayEnd => {
            ident_value(p, ctx, &[K::Normal]).or_else(|| time(p, Bound::NonNegative))
        }
        CornerTopLeftShape | CornerTopRightShape | CornerBottomRightShape | CornerBottomLeftShape
        | CornerStartStartShape | CornerStartEndShape | CornerEndStartShape
        | CornerEndEndShape => corner_shape(p, ctx),
        OffsetPosition => {
            ident_value(p, ctx, &[K::Auto, K::Normal]).or_else(|| position(p, ctx))
        }
        OffsetAnchor => ident_value(p, ctx, &[K::Auto]).or_else(|| position(p, ctx)),
        OffsetPath => offset_path(p, ctx),
        OffsetDistance => length_percent(p, ctx, Bound::All, true),
        OffsetRotate => offset_rotate(p, ctx),
        PositionTryFallbacks => ident_value(p, ctx, &[K::None]).or_else(|| {
            comma_list(p, |p| {
                anchor::dashed_ident_or_tactic(p, ctx)
                    .or_else(|| anchor::position_area(p, ctx, false))
            })
        }),
        ScrollTimelineName | ViewTimelineName | TimelineTriggerName => {
            comma_list(p, |p| none_or_dashed(p, ctx))
        }
        ScrollTimelineAxis | ViewTimelineAxis => comma_list(p, |p| axis(p, ctx).map(id)),
        ViewTimelineInset => comma_list(p, |p| timeline_inset(p, ctx)),
        TimelineTriggerSource => comma_list(p, |p| animation_props::timeline(p, ctx)),
        TimelineTriggerActivationRangeStart => comma_list(p, |p| range(p, ctx, 0.0, false)),
        TimelineTriggerActivationRangeEnd => comma_list(p, |p| range(p, ctx, 100.0, false)),
        TimelineTriggerActiveRangeStart => comma_list(p, |p| range(p, ctx, 0.0, true)),
        TimelineTriggerActiveRangeEnd => comma_list(p, |p| range(p, ctx, 100.0, true)),
        ColumnRuleInsetCapStart | ColumnRuleInsetCapEnd | ColumnRuleInsetJunctionStart
        | ColumnRuleInsetJunctionEnd | RowRuleInsetCapStart | RowRuleInsetCapEnd
        | RowRuleInsetJunctionStart | RowRuleInsetJunctionEnd => rule_inset(p, ctx),
        _ => generic(prop, p, ctx),
    }
}

pub(super) fn shorthand(prop: Id, p: &mut P, ctx: &Context) -> R<Parsed> {
    use Id::*;
    let lh = prop.longhands();
    let same = |v: Value| Some(lh.iter().map(|&l| (l, v.clone())).collect());
    match prop {
        TextWrap | TextEmphasis | WebkitTextStroke => greedy(lh, p, ctx),
        OverscrollBehavior | ContainIntrinsicSize | InterestDelay | CornerTopShape
        | CornerRightShape | CornerBottomShape | CornerLeftShape | CornerBlockStartShape
        | CornerBlockEndShape | CornerInlineStartShape | CornerInlineEndShape => two(lh, p, ctx),
        CornerShape => four(lh, p, |p| corner_shape(p, ctx)),
        PageBreakAfter | PageBreakBefore => {
            legacy_break(p, ctx, &[K::Auto, K::Avoid, K::Left, K::Right], Some(K::Page)).and_then(same)
        }
        WebkitColumnBreakAfter | WebkitColumnBreakBefore => {
            legacy_break(p, ctx, &[K::Auto, K::Avoid], Some(K::Column)).and_then(same)
        }
        PageBreakInside | WebkitColumnBreakInside => {
            legacy_break(p, ctx, &[K::Auto, K::Avoid], None).and_then(same)
        }
        TextBox => text_box(lh, p, ctx),
        Offset => offset(lh, p, ctx),
        // `ParsePositionTryShorthand` (shorthands_custom.cc:4857): порядок — по желанию.
        PositionTry => {
            let order = longhand(lh[0], p, ctx).unwrap_or(id(K::Normal));
            Some(vec![(lh[0], order), (lh[1], longhand(lh[1], p, ctx)?)])
        }
        ScrollTimeline | ViewTimeline => timelines(lh, p, ctx),
        TimelineTrigger => timeline_trigger(lh, p, ctx),
        TimelineTriggerActivationRange => {
            animation_props::range_shorthand(lh, p, |p, percent| range(p, ctx, percent, false), K::Normal)
        }
        TimelineTriggerActiveRange => {
            animation_props::range_shorthand(lh, p, |p, percent| range(p, ctx, percent, true), K::Auto)
        }
        RuleWidth => gap_list(p, ctx, RuleKind::Width).and_then(same),
        RuleStyle => gap_list(p, ctx, RuleKind::Style).and_then(same),
        RuleColor => gap_list(p, ctx, RuleKind::Color).and_then(same),
        RuleBreak | RuleVisibilityItems => keyword_of(lh[0], p, ctx).and_then(same),
        // `rule` пишет оба направления, `row-rule` — одно.
        Rule | RowRule => {
            let [w, s, c] = gap_rule_lists(p, ctx)?;
            Some(super::by_suffix(lh, w, s, c))
        }
        RuleInset | ColumnRuleInset | RowRuleInset | RuleInsetCap | ColumnRuleInsetCap
        | RowRuleInsetCap | RuleInsetJunction | ColumnRuleInsetJunction | RowRuleInsetJunction
        | RuleInsetStart | ColumnRuleInsetStart | RowRuleInsetStart | RuleInsetEnd
        | ColumnRuleInsetEnd | RowRuleInsetEnd => rule_insets(prop, p, ctx),
        _ => None,
    }
}

/// `ConsumeShorthandGreedilyViaLonghands` (css_parsing_utils.cc:4271) с
/// `use_initial_value_function = false`: части в любом порядке, пропущенная — слово `initial`.
fn greedy(lh: &[Id], p: &mut P, ctx: &Context) -> R<Parsed> {
    let mut slots: Vec<Option<Value>> = vec![None; lh.len()];
    loop {
        let mut found = false;
        for (slot, &l) in slots.iter_mut().zip(lh) {
            if slot.is_none() {
                *slot = super::longhand(l, p, ctx);
                found |= slot.is_some();
            }
        }
        if !found {
            break;
        }
    }
    if slots.iter().all(Option::is_none) {
        return None;
    }
    Some(lh.iter().copied().zip(slots.into_iter().map(|v| v.unwrap_or(id(K::Initial)))).collect())
}

/// `ConsumeFrom{Page,Column}BreakBetween`, `ConsumeFromColumnOrPageBreakInside`
/// (css_parsing_utils.cc:8280–8315): `always` — слово нового свойства.
fn legacy_break(p: &mut P, ctx: &Context, plain: &[K], always: Option<K>) -> R<Value> {
    ident_value(p, ctx, plain)
        .or_else(|| always.and_then(|k| ident_value(p, ctx, &[K::Always]).map(|_| id(k))))
}

/// `TextEmphasisStyle::ParseSingleValue` (longhands_custom.cc:12134).
fn emphasis_style(p: &mut P, ctx: &Context) -> R<Value> {
    if let Some(v) = ident_value(p, ctx, &[K::None]) {
        return Some(v);
    }
    if let Ok(s) = p.try_parse(|p| p.expect_string().map(|s| s.to_string())) {
        return Some(Value::String(s));
    }
    const FILL: &[K] = &[K::Filled, K::Open];
    let fill = ident_value(p, ctx, FILL);
    let shape =
        ident_value(p, ctx, &[K::Dot, K::Circle, K::DoubleCircle, K::Triangle, K::Sesame]);
    match (fill.or_else(|| ident_value(p, ctx, FILL)), shape) {
        (Some(f), Some(s)) => Some(Value::List(Sep::Space, vec![f, s])),
        (f, s) => f.or(s),
    }
}

/// `ConsumeTextBoxEdge` (css_parsing_utils.cc:9368): нижний край у `text` по умолчанию тоже
/// `text`, у `cap` и `ex` обязателен.
fn text_box_edge(p: &mut P, ctx: &Context) -> R<Value> {
    if let Some(v) = ident_value(p, ctx, &[K::Auto]) {
        return Some(v);
    }
    let start = p.state();
    let over = ident_value(p, ctx, &[K::Text, K::Cap, K::Ex])?;
    match ident_value(p, ctx, &[K::Text, K::Alphabetic]) {
        Some(under) if under == over => Some(over),
        Some(under) => Some(Value::List(Sep::Space, vec![over, under])),
        None if over == id(K::Text) => Some(over),
        None => {
            p.reset(&start);
            None
        }
    }
}

/// `TextBox::ParseShorthand` (shorthands_custom.cc:6256).
fn text_box(lh: &[Id], p: &mut P, ctx: &Context) -> R<Parsed> {
    let (mut trim, mut edge) = (None, None);
    if ident_value(p, ctx, &[K::Normal]).is_some() {
        trim = Some(id(K::None));
    } else {
        loop {
            if trim.is_none() && let Some(v) = keyword_of(lh[0], p, ctx) {
                trim = Some(v);
            } else if edge.is_none() && let Some(v) = text_box_edge(p, ctx) {
                edge = Some(v);
            } else {
                break;
            }
        }
        if trim.is_none() && edge.is_none() {
            return None;
        }
    }
    Some(vec![(lh[0], trim.unwrap_or(id(K::TrimBoth))), (lh[1], edge.unwrap_or(id(K::Auto)))])
}

/// `ConsumeIntrinsicSizeLonghand` (css_parsing_utils.cc:3441): `auto? [ none | <length [0,∞]> ]`.
/// `auto` без пары позицию не возвращает: `contain-intrinsic-size: 10px auto` Blink принимает.
fn intrinsic_size(p: &mut P, ctx: &Context) -> R<Value> {
    let auto = ident_value(p, ctx, &[K::Auto]);
    let size = length_percent(p, ctx, Bound::NonNegative, false)
        .or_else(|| ident_value(p, ctx, &[K::None]))?;
    Some(match auto {
        Some(a) => Value::List(Sep::Space, vec![a, size]),
        None => size,
    })
}

/// `ConsumeCornerShape` (css_parsing_utils.cc:5780); бесконечность хранится словом.
fn corner_shape(p: &mut P, ctx: &Context) -> R<Value> {
    ident_value(p, ctx, &[K::Bevel, K::Notch, K::Round, K::Scoop, K::Squircle, K::Square]).or_else(|| {
        let param = function(p, K::Superellipse, |p| {
            ident_value(p, ctx, &[K::Infinity, K::NegativeInfinity]).or_else(|| number(p, Bound::All))
        })?;
        Some(Value::Function(K::Superellipse, vec![param]))
    })
}

fn position(p: &mut P, ctx: &Context) -> R<Value> {
    let (x, y) = background::position_with(p, ctx, false, false)?;
    Some(Value::List(Sep::Space, vec![x, y]))
}

/// `ConsumeCoordBox` (css_parsing_utils.cc:3925).
fn coord_box(p: &mut P, ctx: &Context) -> R<Value> {
    ident_value(
        p,
        ctx,
        &[K::ContentBox, K::PaddingBox, K::BorderBox, K::FillBox, K::StrokeBox, K::ViewBox],
    )
}

/// `ConsumeRay` (css_parsing_utils.cc:8849): части в любом порядке, угол обязателен; `closest-side`
/// не пишется (`CSSRayValue::CustomCSSText`).
fn ray(p: &mut P, ctx: &Context) -> R<Value> {
    function(p, K::Ray, |p| {
        let (mut angle, mut size, mut contain, mut at) = (None, None, None, None);
        while !p.is_exhausted() {
            if angle.is_none() && let Some(v) = font::angle(p) {
                angle = Some(v);
            } else if size.is_none()
                && let Some(v) = ident_value(
                    p,
                    ctx,
                    &[K::ClosestSide, K::ClosestCorner, K::FarthestSide, K::FarthestCorner, K::Sides],
                )
            {
                size = Some(v);
            } else if contain.is_none() && let Some(v) = ident_value(p, ctx, &[K::Contain]) {
                contain = Some(v);
            } else if at.is_none() && let Some(v) = ident_value(p, ctx, &[K::At]) {
                at = Some([v, position(p, ctx)?]);
            } else {
                return None;
            }
        }
        let mut items = vec![angle?];
        items.extend(size.filter(|v| *v != id(K::ClosestSide)));
        items.extend(contain);
        items.extend(at.into_iter().flatten());
        Some(Value::Function(K::Ray, vec![Value::List(Sep::Space, items)]))
    })
}

/// `ConsumeOffsetPath` (css_parsing_utils.cc:8972) без базовых фигур (`inset()`, `circle()`, …):
/// `border-box` рядом с путём не хранится, пустой `path("")` неверен.
fn offset_path(p: &mut P, ctx: &Context) -> R<Value> {
    if let Some(v) = ident_value(p, ctx, &[K::None]) {
        return Some(v);
    }
    let before = coord_box(p, ctx);
    let path = ray(p, ctx).or_else(|| misc::url(p)).or_else(|| {
        p.try_parse(|p| svg::d(p, ctx).filter(|v| matches!(v, Value::Function(..))).ok_or(())).ok()
    });
    let area = before.or_else(|| coord_box(p, ctx));
    let items: Vec<Value> = match path {
        Some(path) => {
            std::iter::once(path).chain(area.filter(|v| *v != id(K::BorderBox))).collect()
        }
        None => vec![area?],
    };
    Some(Value::List(Sep::Space, items))
}

/// `ConsumeOffsetRotate` (css_parsing_utils.cc:9027): слово пишется перед углом.
fn offset_rotate(p: &mut P, ctx: &Context) -> R<Value> {
    let angle = font::angle(p);
    let word = ident_value(p, ctx, &[K::Auto, K::Reverse]);
    let angle = angle.or_else(|| font::angle(p));
    let items: Vec<Value> = word.into_iter().chain(angle).collect();
    (!items.is_empty()).then_some(Value::List(Sep::Space, items))
}

/// `Offset::ParseShorthand` (shorthands_custom.cc:4394).
fn offset(lh: &[Id], p: &mut P, ctx: &Context) -> R<Parsed> {
    let position = longhand(Id::OffsetPosition, p, ctx);
    let path = offset_path(p, ctx);
    let (mut distance, mut rotate) = (None, None);
    if path.is_some() {
        distance = length_percent(p, ctx, Bound::All, true);
        rotate = offset_rotate(p, ctx);
        if rotate.is_some() && distance.is_none() {
            distance = length_percent(p, ctx, Bound::All, true);
        }
    }
    let anchor = if slash(p) { Some(longhand(Id::OffsetAnchor, p, ctx)?) } else { None };
    if position.is_none() && path.is_none() {
        return None;
    }
    let vals = [
        position.unwrap_or(id(K::Normal)),
        path.unwrap_or(id(K::None)),
        distance.unwrap_or(Value::Numeric(0.0, Unit::Length("px"))),
        rotate.unwrap_or(id(K::Auto)),
        anchor.unwrap_or(id(K::Auto)),
    ];
    Some(lh.iter().copied().zip(vals).collect())
}

/// `ConsumeNoneOrDashIdent`.
fn none_or_dashed(p: &mut P, ctx: &Context) -> R<Value> {
    ident_value(p, ctx, &[K::None]).or_else(|| dashed_ident(p))
}

/// `ConsumeSingleTimelineInset` (css_parsing_utils.cc:4980): совпавшая пара — одно значение.
fn timeline_inset(p: &mut P, ctx: &Context) -> R<Value> {
    let start = inset_side(p, ctx)?;
    Some(match inset_side(p, ctx) {
        Some(end) if end != start => Value::List(Sep::Space, vec![start, end]),
        _ => start,
    })
}

/// `ConsumeAnimationRange` с `allow_auto`.
fn range(p: &mut P, ctx: &Context, percent: f64, allow_auto: bool) -> R<Value> {
    allow_auto
        .then(|| ident_value(p, ctx, &[K::Auto]))
        .flatten()
        .or_else(|| animation_props::range(p, ctx, percent))
}

/// Столбцы значений по longhands: каждый — список через запятую.
fn columns(lh: &[Id], cols: Vec<Vec<Value>>) -> Parsed {
    lh.iter().copied().zip(cols.into_iter().map(|c| Value::List(Sep::Comma, c))).collect()
}

/// `ParseTimelineShorthand` (shorthands_custom.cc:5127): имя, затем ось и отступ в любом порядке.
fn timelines(lh: &[Id], p: &mut P, ctx: &Context) -> R<Parsed> {
    let mut cols = vec![Vec::new(); lh.len()];
    loop {
        cols[0].push(none_or_dashed(p, ctx)?);
        let (mut ax, mut inset) = (None, None);
        loop {
            if ax.is_none() && let Some(k) = axis(p, ctx) {
                ax = Some(k);
            } else if lh.len() == 3 && inset.is_none() && let Some(v) = timeline_inset(p, ctx) {
                inset = Some(v);
            } else {
                break;
            }
        }
        cols[1].push(id(ax.unwrap_or(K::Block)));
        if let Some(col) = cols.get_mut(2) {
            col.push(inset.unwrap_or(id(K::Auto)));
        }
        if !comma(p) {
            return Some(columns(lh, cols));
        }
    }
}

/// `ConsumeTimelineTriggerShorthand` (css_parsing_utils.cc:5006): каждая часть необязательна,
/// конец диапазона без своего значения выводится из начала.
fn timeline_trigger(lh: &[Id], p: &mut P, ctx: &Context) -> R<Parsed> {
    let mut cols = vec![Vec::new(); lh.len()];
    loop {
        let name = none_or_dashed(p, ctx);
        let source = animation_props::timeline(p, ctx);
        let start = range(p, ctx, 0.0, false);
        let end = range(p, ctx, 100.0, false);
        let (mut active_start, mut active_end) = (None, None);
        if slash(p) {
            active_start = Some(range(p, ctx, 0.0, true)?);
            active_end = range(p, ctx, 100.0, true);
        }
        let implied = |end: Option<Value>, start: &Option<Value>, initial| {
            end.or_else(|| start.as_ref().and_then(implied_range_end)).unwrap_or(id(initial))
        };
        let item = [
            name.unwrap_or(id(K::None)),
            source.unwrap_or(id(K::Auto)),
            start.clone().unwrap_or(id(K::Normal)),
            implied(end, &start, K::Normal),
            active_start.clone().unwrap_or(id(K::Auto)),
            implied(active_end, &active_start, K::Auto),
        ];
        for (col, v) in cols.iter_mut().zip(item) {
            col.push(v);
        }
        if !comma(p) {
            return Some(columns(lh, cols));
        }
    }
}

/// `ConsumeGapDecorationsRuleInsetStartEndShorthand` (css_parsing_utils.cc:8089).
fn rule_inset(p: &mut P, ctx: &Context) -> R<Value> {
    ident_value(p, ctx, &[K::OverlapJoin]).or_else(|| length_percent(p, ctx, Bound::All, true))
}

/// `ConsumeGapDecorationsRuleInset{,CapJunction,StartEnd}Shorthand` (css_parsing_utils.cc:8059–8193):
/// `*-start` и `*-end` — одно значение, `*-cap` и `*-junction` — до двух, `*-inset` —
/// `<cap>{1,2} [ / <junction>{1,2} ]?`.
fn rule_insets(prop: Id, p: &mut P, ctx: &Context) -> R<Parsed> {
    let name = prop.name();
    let single = name.ends_with("-start") || name.ends_with("-end");
    let pair = |p: &mut P| {
        let start = rule_inset(p, ctx)?;
        let end = if single { None } else { rule_inset(p, ctx) };
        Some([start.clone(), end.unwrap_or(start)])
    };
    let cap = pair(p)?;
    let junction =
        if name.ends_with("-inset") && slash(p) { pair(p)? } else { cap.clone() };
    let vals = [cap, junction];
    let part = |l: Id| {
        let n = l.name();
        vals[usize::from(n.contains("-junction-"))][usize::from(n.ends_with("-end"))].clone()
    };
    let mut out: Parsed = prop.longhands().iter().map(|&l| (l, part(l))).collect();
    // `RuleInset::ParseShorthand` (shorthands_custom.cc:1382) кладёт сперва `column-*`, хотя в
    // таблице longhands первыми стоят `row-*`.
    if prop == Id::RuleInset {
        out.rotate_left(4);
    }
    Some(out)
}

// --- Сборка в текст (`getPropertyValue`, `cssText`) ---

fn items(v: &Value) -> &[Value] {
    match v {
        Value::List(_, items) => items,
        one => std::slice::from_ref(one),
    }
}

fn is_zero(v: &Value) -> bool {
    matches!(v, Value::Numeric(n, _) if *n == 0.0)
}

fn join(parts: impl IntoIterator<Item = Option<String>>) -> String {
    parts.into_iter().flatten().collect::<Vec<_>>().join(" ")
}

/// Текст сокращения; `vals` — по порядку longhands, общие проверки уже сделаны. `None` —
/// сокращением не записать.
pub(crate) fn serialize(sh: Id, vals: &[&Value]) -> Option<String> {
    use Id::*;
    let equal = |v: &[&Value]| v.iter().all(|x| *x == v[0]);
    let pair = |a: &Value, b: &Value| {
        join([Some(a.css_text()), (a != b).then(|| b.css_text())])
    };
    match sh {
        TextEmphasis | WebkitTextStroke => {
            Some(join(vals.iter().map(|v| (**v != id(K::Initial)).then(|| v.css_text()))))
        }
        // Начальный стиль не пишется, начальный перенос — только без стиля.
        TextWrap => {
            let plain = |v: &Value, k| *v == id(K::Initial) || *v == id(k);
            Some(match (plain(vals[0], K::Wrap), plain(vals[1], K::Auto)) {
                (true, true) => K::Wrap.name().to_string(),
                (mode, style) => join([
                    (!mode).then(|| vals[0].css_text()),
                    (!style).then(|| vals[1].css_text()),
                ]),
            })
        }
        OverscrollBehavior | ContainIntrinsicSize | InterestDelay | CornerTopShape
        | CornerRightShape | CornerBottomShape | CornerLeftShape | CornerBlockStartShape
        | CornerBlockEndShape | CornerInlineStartShape | CornerInlineEndShape | ColumnRuleInsetCap
        | ColumnRuleInsetJunction | RowRuleInsetCap | RowRuleInsetJunction => {
            Some(pair(vals[0], vals[1]))
        }
        PageBreakAfter | PageBreakBefore | PageBreakInside => match vals[0] {
            Value::Ident(K::Page) => Some(K::Always.name().to_string()),
            Value::Ident(k @ (K::Auto | K::Avoid | K::Left | K::Right)) => Some(k.name().to_string()),
            _ => None,
        },
        TextBox => Some(match (vals[0], vals[1]) {
            (Value::Ident(K::None), Value::Ident(K::Auto)) => K::Normal.name().to_string(),
            (trim, Value::Ident(K::Auto)) => trim.css_text(),
            (Value::Ident(K::TrimBoth), edge) => edge.css_text(),
            (trim, edge) => format!("{} {}", trim.css_text(), edge.css_text()),
        }),
        Offset => Some(offset_text(vals)),
        PositionTry => Some(join([
            (*vals[0] != id(K::Normal)).then(|| vals[0].css_text()),
            Some(vals[1].css_text()),
        ])),
        ScrollTimeline | ViewTimeline => timelines_text(vals),
        TimelineTrigger => timeline_trigger_text(vals),
        TimelineTriggerActivationRange => animation_props::serialize_range(vals[0], vals[1]),
        TimelineTriggerActiveRange => active_range_text(vals[0], vals[1]),
        // Одно значение на все части — иначе не записать.
        RuleWidth | RuleStyle | RuleColor | RuleBreak | RuleVisibilityItems | RuleInsetStart
        | RuleInsetEnd | ColumnRuleInsetStart | ColumnRuleInsetEnd | RowRuleInsetStart
        | RowRuleInsetEnd => equal(vals).then(|| vals[0].css_text()),
        // Направления должны совпасть; порядок longhands — сначала одно, затем другое.
        RuleInset | RuleInsetCap | RuleInsetJunction => {
            let (one, other) = vals.split_at(vals.len() / 2);
            if one != other {
                return None;
            }
            Some(if one.len() == 2 { pair(one[0], one[1]) } else { insets_text(one) })
        }
        ColumnRuleInset | RowRuleInset => Some(insets_text(vals)),
        _ => None,
    }
}

/// `<cap> <cap> / <junction> <junction>`: сокращается только четвёрка равных.
fn insets_text(v: &[&Value]) -> String {
    if v.iter().all(|x| *x == v[0]) {
        return v[0].css_text();
    }
    let [a, b, c, d] = [0, 1, 2, 3].map(|i| v[i].css_text());
    format!("{a} {b} / {c} {d}")
}

fn offset_text(vals: &[&Value]) -> String {
    let [position, path, distance, rotate, anchor] = [0, 1, 2, 3, 4].map(|i| vals[i]);
    let use_distance = !is_zero(distance);
    let default_rotate = match rotate {
        Value::List(_, v) => match v.as_slice() {
            [w] => *w == id(K::Auto),
            [w, a] => *w == id(K::Auto) && is_zero(a),
            _ => false,
        },
        v => *v == id(K::Auto),
    };
    // Нулевой угол после расстояния.
    let zero_rotate = matches!(rotate, Value::List(_, v) if v.len() == 1 && is_zero(&v[0]));
    let use_rotate = !default_rotate || (use_distance && zero_rotate);
    let use_path = use_rotate || use_distance || *path != id(K::None);
    let use_position = !use_path || *position != id(K::Normal);
    let mut out = join([
        use_position.then(|| position.css_text()),
        use_path.then(|| path.css_text()),
        use_distance.then(|| distance.css_text()),
        use_rotate.then(|| rotate.css_text()),
    ]);
    if *anchor != id(K::Auto) {
        out.push_str(" / ");
        out.push_str(&anchor.css_text());
    }
    out
}

/// Ось `block` и отступ `auto` не пишутся; списки иной длины, чем имена, допустимы только начальные.
fn timelines_text(vals: &[&Value]) -> Option<String> {
    let initial = [K::None, K::Block, K::Auto];
    let names = items(vals[0]);
    for (v, k) in vals.iter().zip(initial).skip(1) {
        if items(v).len() != names.len() && *items(v) != [id(k)] {
            return None;
        }
    }
    let layer = |i: usize| {
        let rest = vals.iter().zip(initial).skip(1);
        join(std::iter::once(Some(names[i].css_text())).chain(
            rest.map(|(v, k)| items(v).get(i).filter(|v| **v != id(k)).map(Value::css_text)),
        ))
    };
    Some((0..names.len()).map(layer).collect::<Vec<_>>().join(", "))
}

/// Диапазон с концом `auto` пишется без него, `normal` — явно.
fn active_range_text(start: &Value, end: &Value) -> Option<String> {
    let (start, end) = (items(start), items(end));
    if start.len() != end.len() {
        return None;
    }
    let item = |(s, e): (&Value, &Value)| {
        let drop = *e == id(K::Auto) || (*e != id(K::Normal) && drop_range_end(s, e));
        join([Some(s.css_text()), (!drop).then(|| e.css_text())])
    };
    Some(start.iter().zip(end).map(item).collect::<Vec<_>>().join(", "))
}

/// Начальные части слоя не пишутся, перед началом второго диапазона — ` / ` (и в пустом слое);
/// слой без частей — `none`.
fn timeline_trigger_text(vals: &[&Value]) -> Option<String> {
    let cols: Vec<&[Value]> = vals.iter().map(|v| items(v)).collect();
    if cols.iter().any(|c| c.len() != cols[0].len()) {
        return None;
    }
    let initial = [K::None, K::Auto, K::Normal, K::Normal, K::Auto, K::Auto];
    let layer = |i: usize| {
        let mut out = String::new();
        for (n, col) in cols.iter().enumerate() {
            let v = &col[i];
            let end = n == 3 || n == 5;
            let word = matches!(v, Value::Ident(_));
            if *v == id(initial[n]) || (end && !word && drop_range_end(&cols[n - 1][i], v)) {
                continue;
            }
            if n == 4 {
                out.push_str(" / ");
            } else if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(&v.css_text());
        }
        if out.is_empty() { K::None.name().to_string() } else { out }
    };
    Some((0..cols[0].len()).map(layer).collect::<Vec<_>>().join(", "))
}
