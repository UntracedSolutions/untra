// Copyright 2020 The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file of Chromium.
//
// Перенесено из Chromium 157.0.8103.78, third_party/blink/renderer/core/layout/table/:
//   table_layout_algorithm.cc, table_layout_algorithm_types.cc, table_layout_utils.cc,
//   table_section_layout_algorithm.cc, table_row_layout_algorithm.cc, table_borders.cc,
//   layout_table.cc (`AddChild`), layout_table_cell.h (`ComputedRowSpan`).

//! Таблицы (CSS 2.2 §17, CSS Tables 3) по LayoutNG Blink: анонимные обёртки, сетка ячеек,
//! ширины колонок (auto и fixed), высоты строк, `border-spacing`, `border-collapse`, `caption`,
//! выравнивание ячеек. Без фрагментации (печать, колонки).

use selectors::context::QuirksMode;
use taffy::{
    AlignContent, AvailableSpace, Baselines, BoxSizing, CacheTree, CollapsibleMarginSet, Dimension,
    Direction, Display, Layout, LayoutInput, LayoutOutput, LayoutPartialTree, LengthPercentage,
    LengthPercentageAuto, Line, MaybeResolve, NodeId, OofCandidates, OofPositioningArea, Overflow,
    Point, Rect, RequestedAxis, ResolveOrZero, RunMode, Size, SizingMode, Style,
    compute_oof_layout,
};
use untra_style::ComputedStyle;

use crate::LayoutTree;
use crate::LayoutUnit as L;
use crate::boxes::{BoxTree, Kind, VIEW};
use crate::calc::resolve;
use crate::convert;
use crate::inline::{overflow_contribution, unite};

/// `kIndefiniteSize`.
const INDEFINITE: L = L::from_raw(-64);
/// `TableTypes::kTableMaxInlineSize`.
const TABLE_MAX_INLINE_SIZE: L = L::from_int(1_000_000);

/// `LayoutUnit(float)`: к нулю.
fn lf(v: f32) -> L {
    L::from_f32(v)
}

/// `LayoutUnit / unsigned`: деление сырого значения, приведённого к беззнаковому (как в C++).
fn div_u(a: L, b: usize) -> L {
    L::from_raw(((a.raw() as u32 as u64) / b as u64) as u32 as i32)
}

/// `LayoutUnit * integral`.
fn mul_n(a: L, n: usize) -> L {
    let r = i64::from(a.raw()) * n as i64;
    L::from_raw(r.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32)
}

/// `float * LayoutUnit` и подобное: `LayoutUnit` в `float`.
fn f(v: L) -> f32 {
    v.to_f32()
}

/// `std::optional<float> > std::optional<float>`: пустое меньше любого.
fn opt_gt(a: Option<f32>, b: Option<f32>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a > b,
        (Some(_), None) => true,
        _ => false,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) struct MinMax {
    pub min: L,
    pub max: L,
}

impl MinMax {
    fn add(self, v: L) -> MinMax {
        MinMax {
            min: self.min + v,
            max: self.max + v,
        }
    }
}

/// `TableTypes::CellInlineConstraint`.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct CellInline {
    pub min: L,
    pub max: L,
    pub percent: Option<f32>,
    pub percent_border_padding: L,
    pub is_constrained: bool,
}

impl CellInline {
    fn encompass(&mut self, o: &CellInline) {
        if o.min > self.min {
            self.min = o.min;
        }
        if self.is_constrained == o.is_constrained {
            self.max = self.max.max(o.max);
        } else if self.is_constrained {
            self.max = self.max.max(o.min);
        } else {
            self.max = self.min.max(o.max);
        }
        self.is_constrained |= o.is_constrained;
        if opt_gt(o.percent, self.percent) {
            self.percent = o.percent;
            self.percent_border_padding = o.percent_border_padding;
        }
    }
}

/// `TableTypes::ColspanCell`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ColspanCell {
    pub c: CellInline,
    pub start: usize,
    pub span: usize,
}

/// `TableTypes::Column`.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Column {
    pub min: Option<L>,
    pub max: Option<L>,
    pub percent: Option<f32>,
    pub percent_border_padding: L,
    pub is_constrained: bool,
    pub is_collapsed: bool,
    pub is_table_fixed: bool,
    pub is_mergeable: bool,
}

impl Column {
    fn resolve_percent(&self, size: L) -> L {
        self.min
            .unwrap_or_default()
            .max(lf(self.percent.unwrap_or(0.0) * f(size) / 100.0) + self.percent_border_padding)
    }

    fn is_fixed(&self) -> bool {
        self.is_constrained && self.percent.is_none() && self.max.is_some()
    }

    fn encompass(&mut self, cell: Option<&CellInline>) {
        let Some(cell) = cell else { return };
        if self.is_constrained && self.is_table_fixed {
            return;
        }
        if !self.is_table_fixed {
            self.is_mergeable = false;
        }
        if let Some(min) = self.min {
            if min < cell.min {
                self.min = Some(cell.min);
            }
            if self.is_constrained {
                let m = self.max.unwrap_or_default();
                self.max = Some(if cell.is_constrained {
                    m.max(cell.max)
                } else {
                    m.max(cell.min)
                });
            } else {
                self.max = Some(self.max.unwrap_or_default().max(cell.max));
            }
        } else {
            self.min = Some(cell.min);
            self.max = Some(cell.max);
        }
        if let (Some(min), Some(max)) = (self.min, self.max) {
            self.max = Some(min.max(max));
        }
        if opt_gt(cell.percent, self.percent) {
            self.percent = cell.percent;
            self.percent_border_padding = cell.percent_border_padding;
        }
        self.is_constrained |= cell.is_constrained;
    }
}

/// Длина свойства размера в нужном для таблиц виде (Blink `Length`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Len {
    Auto,
    Fixed(f32),
    /// Проценты (100% — 100.0).
    Percent(f32),
    /// Прочее (`min-content`, `calc()` и др.): не `IsFixed`, не `IsPercent`.
    Other,
}

impl Len {
    fn fixed(self) -> Option<f32> {
        match self {
            Len::Fixed(v) => Some(v),
            _ => None,
        }
    }
    fn percent(self) -> Option<f32> {
        match self {
            Len::Percent(v) => Some(v),
            _ => None,
        }
    }
}

/// Свойства размера по одной оси.
#[derive(Clone, Copy, Debug)]
pub(crate) struct AxisLens {
    pub size: Len,
    pub min: Len,
    pub max: Len,
}

/// `InlineSizesFromStyle`: размер, min, max и процент.
fn sizes_from_style(
    a: AxisLens,
    content_box: bool,
    border_padding: L,
) -> (Option<L>, Option<L>, Option<L>, Option<f32>) {
    let adj = |v: f32| {
        let v = lf(v);
        if content_box {
            v + border_padding
        } else {
            v.max(border_padding)
        }
    };
    let size = a.size.fixed().map(adj);
    let min = a.min.fixed().map(adj);
    let mut max = a.max.fixed().map(adj);
    if let (Some(m), Some(x)) = (min, max) {
        max = Some(m.max(x));
    }
    let mut percent = a.size.percent();
    if let (Some(p), Some(mp)) = (percent, a.max.percent()) {
        percent = Some(p.min(mp));
    }
    (size, min, max, percent)
}

/// `TableTypes::CreateColumn`.
pub(crate) fn create_column(
    a: AxisLens,
    collapsed: bool,
    default_size: Option<L>,
    is_table_fixed: bool,
) -> Column {
    // Максимум колонки из стиля Blink не использует.
    let (size, min, _, mut percent) = sizes_from_style(a, true, L::ZERO);
    let mut size = size.or(default_size);
    if let (Some(m), Some(s)) = (min, size) {
        size = Some(s.max(m));
    }
    let is_constrained = size.is_some();
    if percent == Some(0.0) {
        percent = None;
    }
    let is_mergeable =
        !is_table_fixed && size.unwrap_or_default() == L::ZERO && percent.unwrap_or(0.0) == 0.0;
    Column {
        min: Some(min.unwrap_or_default()),
        max: size,
        percent,
        percent_border_padding: L::ZERO,
        is_constrained,
        is_collapsed: collapsed,
        is_table_fixed,
        is_mergeable,
    }
}

/// `TableTypes::CreateCellInlineConstraint`; `min_max` — внутренние размеры ячейки (с рамкой и
/// отступами), считаются лениво; `nowrap_quirk` — quirks и атрибут `nowrap` у ячейки.
pub(crate) fn cell_inline_constraint(
    a: AxisLens,
    content_box: bool,
    border_padding: L,
    is_fixed_layout: bool,
    nowrap_quirk: bool,
    min_max: &mut dyn FnMut() -> MinMax,
) -> CellInline {
    let (css_size, css_min, css_max, css_percent) =
        sizes_from_style(a, content_box, border_padding);
    let mut cached: Option<MinMax> = None;
    let mut mm = || *cached.get_or_insert_with(&mut *min_max);
    let mut resolved_min = L::ZERO;
    if !is_fixed_layout {
        resolved_min = mm().min.max(css_min.unwrap_or_default());
        if let (Some(s), true) = (css_size, nowrap_quirk) {
            resolved_min = resolved_min.max(s);
        }
    }
    let mut content_max = match css_size {
        Some(s) => s,
        None => mm().max,
    };
    if let Some(m) = css_max {
        content_max = content_max.min(m);
        resolved_min = resolved_min.min(m);
    }
    let resolved_max = resolved_min.max(content_max);
    let percent_border_padding = if is_fixed_layout && css_percent.is_some() && content_box {
        border_padding
    } else {
        L::ZERO
    };
    CellInline {
        min: resolved_min,
        max: resolved_max,
        percent: css_percent,
        percent_border_padding,
        is_constrained: css_size.is_some(),
    }
}

/// `DistributeInlineSizeToComputedInlineSizeAuto`.
fn distribute_auto(target: L, cols: &[Column], treat_target_as_constrained: bool) -> Vec<L> {
    const MIN: usize = 0;
    const PCT: usize = 1;
    const SPEC: usize = 2;
    const MAX: usize = 3;
    const ABOVE: usize = 4;
    let (mut n_pct, mut n_fixed, mut n_auto) = (0usize, 0usize, 0usize);
    let mut guess = [L::ZERO; 4];
    let mut inc = [L::ZERO; 4];
    let mut total_percent = 0.0f32;
    let mut total_auto_max = L::ZERO;
    let mut total_fixed_max = L::ZERO;
    let min_of = |c: &Column| c.min.unwrap_or_default();
    let max_of = |c: &Column| c.max.unwrap_or_default();
    for c in cols {
        if c.is_mergeable {
            continue;
        }
        if let Some(p) = c.percent {
            n_pct += 1;
            total_percent += p;
            let ps = c.resolve_percent(target);
            guess[MIN] += min_of(c);
            guess[PCT] += ps;
            guess[SPEC] += ps;
            guess[MAX] += ps;
            inc[PCT] += ps - min_of(c);
        } else if c.is_constrained {
            n_fixed += 1;
            total_fixed_max += max_of(c);
            guess[MIN] += min_of(c);
            guess[PCT] += min_of(c);
            guess[SPEC] += max_of(c);
            guess[MAX] += max_of(c);
            inc[SPEC] += max_of(c) - min_of(c);
        } else {
            n_auto += 1;
            total_auto_max += max_of(c);
            guess[MIN] += min_of(c);
            guess[PCT] += min_of(c);
            guess[SPEC] += min_of(c);
            guess[MAX] += max_of(c);
            inc[MAX] += max_of(c) - min_of(c);
        }
    }
    let mut sizes = vec![L::ZERO; cols.len()];
    let target = target.max(guess[MIN]);
    let start = (MIN..ABOVE).find(|&i| guess[i] >= target).unwrap_or(ABOVE);
    // Остаток округления — последней выросшей колонке (`kNotFound` при отсутствии: не бывает,
    // иначе догадка остановилась бы раньше).
    let fix_last = |sizes: &mut Vec<L>, last: Option<usize>, rem: L| {
        if rem != L::ZERO
            && let Some(i) = last
        {
            sizes[i] += rem;
        }
    };
    match start {
        MIN => {
            for (i, c) in cols.iter().enumerate() {
                if !c.is_mergeable {
                    sizes[i] = min_of(c);
                }
            }
        }
        PCT => {
            let total_inc = inc[PCT];
            let dist = target - guess[MIN];
            let mut rem = dist;
            let mut last = None;
            for (i, c) in cols.iter().enumerate() {
                if c.is_mergeable {
                    continue;
                }
                if c.percent.is_some() {
                    last = Some(i);
                    let ps = c.resolve_percent(target);
                    let col_inc = ps - min_of(c);
                    let delta = if total_inc > L::ZERO {
                        dist.mul_div(col_inc, total_inc)
                    } else {
                        div_u(dist, n_pct)
                    };
                    rem -= delta;
                    sizes[i] = min_of(c) + delta;
                } else {
                    sizes[i] = min_of(c);
                }
            }
            fix_last(&mut sizes, last, rem);
        }
        SPEC => {
            let total_inc = inc[SPEC];
            let dist = target - guess[PCT];
            let mut rem = dist;
            let mut last = None;
            for (i, c) in cols.iter().enumerate() {
                if c.is_mergeable {
                    continue;
                }
                if c.percent.is_some() {
                    sizes[i] = c.resolve_percent(target);
                } else if c.is_constrained {
                    last = Some(i);
                    let col_inc = max_of(c) - min_of(c);
                    let delta = if total_inc > L::ZERO {
                        dist.mul_div(col_inc, total_inc)
                    } else {
                        div_u(dist, n_fixed)
                    };
                    rem -= delta;
                    sizes[i] = min_of(c) + delta;
                } else {
                    sizes[i] = min_of(c);
                }
            }
            fix_last(&mut sizes, last, rem);
        }
        MAX => {
            let total_inc = inc[MAX];
            let dist = target - guess[SPEC];
            let exact = target == guess[MAX];
            let mut rem = if exact { L::ZERO } else { dist };
            let mut last = None;
            for (i, c) in cols.iter().enumerate() {
                if c.is_mergeable {
                    continue;
                }
                if c.percent.is_some() {
                    sizes[i] = c.resolve_percent(target);
                } else if c.is_constrained || exact {
                    sizes[i] = max_of(c);
                } else {
                    last = Some(i);
                    let col_inc = max_of(c) - min_of(c);
                    let delta = if total_inc > L::ZERO {
                        dist.mul_div(col_inc, total_inc)
                    } else {
                        div_u(dist, n_auto)
                    };
                    rem -= delta;
                    sizes[i] = min_of(c) + delta;
                }
            }
            fix_last(&mut sizes, last, rem);
        }
        _ => {
            let dist = target - guess[MAX];
            if n_auto > 0 {
                let mut rem = dist;
                let mut last = None;
                for (i, c) in cols.iter().enumerate() {
                    if c.is_mergeable {
                        continue;
                    }
                    if c.percent.is_some() {
                        sizes[i] = c.resolve_percent(target);
                    } else if c.is_constrained {
                        sizes[i] = max_of(c);
                    } else {
                        last = Some(i);
                        let delta = if total_auto_max > L::ZERO {
                            dist.mul_div(max_of(c), total_auto_max)
                        } else {
                            div_u(dist, n_auto)
                        };
                        rem -= delta;
                        sizes[i] = max_of(c) + delta;
                    }
                }
                fix_last(&mut sizes, last, rem);
            } else if n_fixed > 0 && treat_target_as_constrained {
                let mut rem = dist;
                let mut last = None;
                for (i, c) in cols.iter().enumerate() {
                    if c.is_mergeable {
                        continue;
                    }
                    if c.percent.is_some() {
                        sizes[i] = c.resolve_percent(target);
                    } else if c.is_constrained {
                        last = Some(i);
                        let delta = if total_fixed_max > L::ZERO {
                            dist.mul_div(max_of(c), total_fixed_max)
                        } else {
                            div_u(dist, n_fixed)
                        };
                        rem -= delta;
                        sizes[i] = max_of(c) + delta;
                    }
                }
                fix_last(&mut sizes, last, rem);
            } else if n_pct > 0 {
                let mut rem = dist;
                let mut last = None;
                for (i, c) in cols.iter().enumerate() {
                    let Some(p) = c.percent.filter(|_| !c.is_mergeable) else {
                        continue;
                    };
                    last = Some(i);
                    let ps = c.resolve_percent(target);
                    let delta = if total_percent != 0.0 {
                        lf(f(dist) * p / total_percent)
                    } else {
                        div_u(dist, n_pct)
                    };
                    rem -= delta;
                    sizes[i] = ps + delta;
                }
                // `last_computed_size` как условие: нулевой номер не получает остаток.
                if rem != L::ZERO
                    && let Some(i) = last.filter(|&i| i != 0)
                {
                    sizes[i] += rem;
                }
            }
        }
    }
    sizes
}

/// `SynchronizeAssignableTableInlineSizeAndColumnsFixed`.
fn sync_fixed(target: L, cols: &[Column]) -> Vec<L> {
    let treat_as_fixed = |c: &Column| c.is_fixed() && c.max != Some(L::ZERO);
    let zero_constrained = |c: &Column| c.is_constrained && c.max == Some(L::ZERO);
    let (mut n_pct, mut n_auto, mut n_fixed, mut n_zero) = (0usize, 0usize, 0usize, 0usize);
    let mut total_pct = L::ZERO;
    let mut total_fixed = L::ZERO;
    let mut assigned = L::ZERO;
    let mut sizes = vec![L::ZERO; cols.len()];
    for c in cols {
        if c.percent.is_some() {
            n_pct += 1;
            total_pct += c.resolve_percent(target);
        } else if treat_as_fixed(c) {
            n_fixed += 1;
            total_fixed += c.max.unwrap_or_default();
        } else if zero_constrained(c) {
            n_zero += 1;
        } else {
            n_auto += 1;
        }
    }
    let mut last = None;
    if n_fixed > 0 {
        let mut scale = 1.0f32;
        let mut scale_available = true;
        let target_fixed = (target - total_pct).clamp_negative_to_zero();
        let up = total_fixed < target_fixed && n_auto == 0;
        let down = total_fixed > target;
        if up || down {
            if total_fixed != L::ZERO {
                scale = f(target_fixed) / f(total_fixed);
            } else {
                scale_available = false;
            }
        }
        for (i, c) in cols.iter().enumerate() {
            if !treat_as_fixed(c) {
                continue;
            }
            last = Some(i);
            sizes[i] = if scale_available {
                lf(scale * f(c.max.unwrap_or_default()))
            } else {
                lf(f(target) / n_fixed as f32)
            };
            assigned += sizes[i];
        }
    }
    if assigned >= target {
        return sizes;
    }
    if n_pct > 0 {
        let mut scale = 1.0f32;
        let mut scale_available = true;
        let up = total_pct < target - assigned && n_auto == 0;
        let down = total_pct > target - assigned;
        if up || down {
            if total_pct != L::ZERO {
                scale = f(target - assigned) / f(total_pct);
            } else {
                scale_available = false;
            }
        }
        for (i, c) in cols.iter().enumerate() {
            if c.percent.is_none() {
                continue;
            }
            last = Some(i);
            sizes[i] = if scale_available {
                lf(scale * f(c.resolve_percent(target)))
            } else {
                lf(f(target - assigned) / n_pct as f32)
            };
            assigned += sizes[i];
        }
    }
    let distributing = target - assigned;
    let distribute_zero = n_zero == cols.len();
    for (i, c) in cols.iter().enumerate() {
        if c.percent.is_some() || treat_as_fixed(c) {
            continue;
        }
        if zero_constrained(c) && !distribute_zero {
            continue;
        }
        last = Some(i);
        let n = if distribute_zero { n_zero } else { n_auto };
        sizes[i] = lf(f(distributing) / n as f32);
        assigned += sizes[i];
    }
    if let Some(i) = last {
        sizes[i] += target - assigned;
    }
    sizes
}

/// `SynchronizeAssignableTableInlineSizeAndColumns`.
pub(crate) fn sync_columns(target: L, is_fixed_layout: bool, cols: &[Column]) -> Vec<L> {
    if cols.is_empty() {
        return Vec::new();
    }
    if is_fixed_layout {
        sync_fixed(target, cols)
    } else {
        distribute_auto(target, cols, true)
    }
}

/// `DistributeColspanCellToColumnsFixed`.
fn colspan_fixed(cell: &ColspanCell, spacing: L, cols: &mut [Column]) {
    let end = (cell.start + cell.span).min(cols.len());
    let span = &mut cols[cell.start.min(end)..end];
    let mut inner_spacing = L::ZERO;
    let mut effective = 0usize;
    for _ in span.iter().filter(|c| !c.is_mergeable) {
        if effective > 0 {
            inner_spacing += spacing;
        }
        effective += 1;
    }
    if effective == 0 {
        return;
    }
    let min = if cell.c.is_constrained {
        (cell.c.min - inner_spacing).clamp_negative_to_zero()
    } else {
        L::ZERO
    };
    let max = (cell.c.max - inner_spacing).clamp_negative_to_zero();
    let mut err_min = min;
    let mut err_max = max;
    let new_min = lf(f(min) / effective as f32);
    let new_max = lf(f(max) / effective as f32);
    let new_percent = cell.c.percent.map(|p| p / effective as f32);
    let mut last = 0;
    for (i, c) in span.iter_mut().enumerate() {
        if c.is_mergeable {
            continue;
        }
        last = i;
        err_min -= new_min;
        err_max -= new_max;
        if c.min.is_none() {
            c.is_constrained |= cell.c.is_constrained;
            c.min = Some(new_min);
        }
        if c.max.is_none() {
            c.is_constrained |= cell.c.is_constrained;
            c.max = Some(new_max);
        }
        if c.percent.is_none() && !c.is_constrained && new_percent.is_some() {
            c.percent = new_percent;
        }
    }
    let l = &mut span[last];
    l.min = Some(l.min.unwrap_or_default() + err_min);
    l.max = Some(l.max.unwrap_or_default() + err_max);
}

/// `DistributeColspanCellToColumnsAuto`.
fn colspan_auto(cell: &ColspanCell, spacing: L, cols: &mut [Column]) {
    if cols.is_empty() || cell.start >= cols.len() {
        return;
    }
    let effective = cell.span.min(cols.len() - cell.start);
    let span = &mut cols[cell.start..cell.start + effective];
    let mut inner_spacing = L::ZERO;
    let mut first = true;
    for _ in span.iter().filter(|c| !c.is_mergeable) {
        if !first {
            inner_spacing += spacing;
        } else {
            first = false;
        }
    }
    let min = (cell.c.min - inner_spacing).clamp_negative_to_zero();
    let max = (cell.c.max - inner_spacing).clamp_negative_to_zero();
    if let Some(cell_pct) = cell.c.percent {
        let mut columns_pct = 0.0f32;
        let (mut n_all, mut n_pct, mut n_non) = (0usize, 0usize, 0usize);
        let mut non_max = L::ZERO;
        for c in span.iter_mut() {
            c.max.get_or_insert(L::ZERO);
            c.min.get_or_insert(L::ZERO);
            if c.is_mergeable {
                continue;
            }
            n_all += 1;
            if let Some(p) = c.percent {
                n_pct += 1;
                columns_pct += p;
            } else {
                n_non += 1;
                non_max += c.max.unwrap_or_default();
            }
        }
        let surplus = cell_pct - columns_pct;
        if surplus > 0.0 && n_all > n_pct {
            for c in span.iter_mut() {
                if c.percent.is_some() || c.is_mergeable {
                    continue;
                }
                c.percent = Some(if non_max != L::ZERO {
                    surplus * f(c.max.unwrap_or_default()) / f(non_max)
                } else {
                    surplus / n_non as f32
                });
            }
        }
    }
    for c in span.iter_mut() {
        c.min.get_or_insert(L::ZERO);
        c.max.get_or_insert(L::ZERO);
    }
    let sizes = distribute_auto(min, span, true);
    for (c, s) in span.iter_mut().zip(sizes) {
        c.min = Some(c.min.unwrap_or_default().max(s));
    }
    let sizes = distribute_auto(max, span, cell.c.is_constrained);
    for (c, s) in span.iter_mut().zip(sizes) {
        let (mn, mx) = (c.min.unwrap_or_default(), c.max.unwrap_or_default());
        c.max = Some(mn.max(mx).max(s));
    }
}

/// `DistributeColspanCellsToColumns`.
fn distribute_colspans(cells: &[ColspanCell], spacing: L, fixed: bool, cols: &mut [Column]) {
    for c in cells {
        if fixed {
            colspan_fixed(c, spacing, cols);
        } else {
            colspan_auto(c, spacing, cols);
        }
    }
}

/// `ComputeGridInlineMinMax`.
fn grid_inline_min_max(
    cols: &[Column],
    undistributable: L,
    is_fixed_layout: bool,
    allow_percent: bool,
) -> MinMax {
    let mut mm = MinMax::default();
    let mut pct_estimate = L::ZERO;
    let mut non_pct_max = L::ZERO;
    let mut pct_sum = 0.0f32;
    for c in cols {
        if let Some(min) = c.min {
            let max = c.max.unwrap_or_default();
            if is_fixed_layout && c.is_fixed() {
                mm.min += max;
            } else {
                mm.min += min;
            }
            match c.percent {
                Some(p) if p > 0.0 => {
                    if max > L::ZERO {
                        let est = lf(100.0 / p * f(max - c.percent_border_padding));
                        pct_estimate = pct_estimate.max(est);
                    }
                }
                _ => non_pct_max += max,
            }
        }
        if let Some(max) = c.max {
            mm.max += max;
        }
        if let Some(p) = c.percent {
            pct_sum += p;
        }
    }
    let pct_sum = pct_sum.min(100.0);
    if pct_sum > 0.0 && allow_percent {
        let mut from_pct = L::ZERO;
        if non_pct_max != L::ZERO {
            from_pct = if pct_sum == 100.0 {
                TABLE_MAX_INLINE_SIZE
            } else {
                lf((100.0 / (100.0 - pct_sum)) * f(non_pct_max))
            };
        }
        mm.max = mm.max.max(from_pct).max(pct_estimate);
    }
    mm.max = mm.min.max(mm.max);
    mm.add(undistributable)
}

/// `TableTypes::Row`.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Row {
    pub block_size: L,
    pub start_cell: usize,
    pub cell_count: usize,
    pub baseline: Option<L>,
    pub percent: Option<f32>,
    pub is_constrained: bool,
    pub has_rowspan_start: bool,
    pub is_collapsed: bool,
}

/// `TableTypes::Section`.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Section {
    pub start_row: usize,
    pub row_count: usize,
    pub block_size: L,
    pub percent: Option<f32>,
    pub is_constrained: bool,
    pub is_tbody: bool,
    pub needs_redistribution: bool,
}

/// `TableTypes::RowspanCell`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct RowspanCell {
    pub start_row: usize,
    pub rowspan: usize,
    pub min_block_size: L,
}

impl RowspanCell {
    /// `RowspanCell::operator<`.
    fn less(&self, o: &RowspanCell) -> bool {
        let enclosed = |a: &RowspanCell, b: &RowspanCell| {
            a.start_row >= b.start_row && a.start_row + a.rowspan <= b.start_row + b.rowspan
        };
        if self.start_row == o.start_row && self.rowspan == o.rowspan {
            return self.min_block_size > o.min_block_size;
        }
        if enclosed(self, o) {
            return true;
        }
        if enclosed(o, self) {
            return false;
        }
        self.start_row < o.start_row
    }
}

/// `DistributeExcessBlockSizeToRows`.
fn distribute_excess_to_rows(
    start: usize,
    count: usize,
    desired: L,
    is_rowspan: bool,
    spacing: L,
    pct_basis: L,
    rows: &mut [Row],
) {
    if count == 0 {
        return;
    }
    let end = start + count;
    let deficit = |r: &Row| {
        (lf(r.percent.unwrap_or(0.0) * f(pct_basis) / 100.0) - r.block_size)
            .clamp_negative_to_zero()
    };
    let mut originating = Vec::new();
    let mut pct_deficit_rows = Vec::new();
    let mut unconstrained_non_empty = Vec::new();
    let mut empty = Vec::new();
    let mut non_empty = Vec::new();
    let mut unconstrained_empty = Vec::new();
    let mut constrained_non_empty = 0usize;
    let mut total = L::ZERO;
    let mut pct_deficit = L::ZERO;
    let mut unconstrained_non_empty_size = L::ZERO;
    for (i, row) in rows.iter().enumerate().take(end).skip(start) {
        total += row.block_size;
        if is_rowspan && i != start && row.has_rowspan_start {
            originating.push(i);
        }
        let mut is_empty = row.block_size == L::ZERO;
        if row.percent.is_some_and(|p| p != 0.0) && pct_basis != INDEFINITE {
            let d = deficit(row);
            if d != L::ZERO {
                pct_deficit_rows.push(i);
                pct_deficit += d;
                is_empty = false;
            }
        }
        let constrained = row.is_constrained && (row.percent.is_none() || pct_basis != INDEFINITE);
        if is_empty {
            empty.push(i);
            if !constrained {
                unconstrained_empty.push(i);
            }
        } else {
            non_empty.push(i);
            if constrained {
                constrained_non_empty += 1;
            } else {
                unconstrained_non_empty.push(i);
                unconstrained_non_empty_size += row.block_size;
            }
        }
    }
    let mut dist = (desired - mul_n(spacing, count - 1)) - total;
    if dist <= L::ZERO {
        return;
    }
    if let Some(&last) = pct_deficit_rows.last() {
        let pct_dist = pct_deficit.min(dist);
        let mut rem = pct_dist;
        for &i in &pct_deficit_rows {
            let delta = pct_dist.mul_div(deficit(&rows[i]), pct_deficit);
            rows[i].block_size += delta;
            total += delta;
            dist -= delta;
            rem -= delta;
        }
        rows[last].block_size += rem;
        dist -= rem;
        if dist <= L::ZERO {
            return;
        }
    }
    if let Some(&last) = originating.last() {
        let mut rem = dist;
        for &i in &originating {
            let delta = div_u(dist, originating.len());
            rows[i].block_size += delta;
            rem -= delta;
        }
        rows[last].block_size += rem;
        rows[last].block_size = rows[last].block_size.max(L::ZERO);
        return;
    }
    if let Some(&last) = unconstrained_non_empty.last() {
        let mut rem = dist;
        for &i in &unconstrained_non_empty {
            let delta = dist.mul_div(rows[i].block_size, unconstrained_non_empty_size);
            rows[i].block_size += delta;
            rem -= delta;
        }
        rows[last].block_size += rem;
        return;
    }
    if !empty.is_empty() {
        let only_empty = empty.len() == count;
        if is_rowspan {
            if only_empty {
                rows[*empty.last().unwrap_or(&start)].block_size += dist;
                return;
            }
        } else if only_empty || empty.len() + constrained_non_empty == count {
            let mut rem = dist;
            let grow = if unconstrained_empty.is_empty() {
                &empty
            } else {
                &unconstrained_empty
            };
            for &i in grow {
                let delta = div_u(dist, grow.len());
                rows[i].block_size = delta;
                rem -= delta;
            }
            if let Some(&last) = grow.last() {
                rows[last].block_size += rem;
            }
            return;
        }
    }
    if let Some(&last) = non_empty.last() {
        let mut rem = dist;
        for &i in &non_empty {
            let delta = dist.mul_div(rows[i].block_size, total);
            rows[i].block_size += delta;
            rem -= delta;
        }
        rows[last].block_size += rem;
    }
}

/// `DistributeTableBlockSizeToSections`.
fn distribute_to_sections(spacing: L, table_block: L, sections: &mut [Section], rows: &mut [Row]) {
    if sections.is_empty() {
        return;
    }
    let undistributable = mul_n(spacing, sections.len() + 1);
    let distributable = (table_block - undistributable).clamp_negative_to_zero();
    let pct_size = |s: &Section| {
        s.block_size
            .max(lf(s.percent.unwrap_or(0.0) * f(distributable) / 100.0))
    };
    let mut min_guess = L::ZERO;
    let mut pct_guess = L::ZERO;
    let mut has_tbody = false;
    let (mut auto, mut fixed, mut pct) = (Vec::new(), Vec::new(), Vec::new());
    let (mut tb_auto, mut tb_fixed, mut tb_pct) = (Vec::new(), Vec::new(), Vec::new());
    let (mut auto_size, mut fixed_size, mut pct_sz) = (L::ZERO, L::ZERO, L::ZERO);
    let (mut tb_auto_size, mut tb_fixed_size, mut tb_pct_size) = (L::ZERO, L::ZERO, L::ZERO);
    for (i, s) in sections.iter().enumerate() {
        min_guess += s.block_size;
        pct_guess += if s.percent.is_some() {
            pct_size(s)
        } else {
            s.block_size
        };
        has_tbody |= s.is_tbody;
        if s.percent.is_some() {
            pct.push(i);
            if s.is_tbody {
                tb_pct.push(i);
            }
        } else if s.is_constrained {
            fixed.push(i);
            fixed_size += s.block_size;
            if s.is_tbody {
                tb_fixed.push(i);
                tb_fixed_size += s.block_size;
            }
        } else {
            auto.push(i);
            auto_size += s.block_size;
            if s.is_tbody {
                tb_auto.push(i);
                tb_auto_size += s.block_size;
            }
        }
    }
    if distributable <= min_guess {
        return;
    }
    if let Some(&last) = pct.last()
        && pct_guess > min_guess
    {
        let dist = pct_guess.min(distributable) - min_guess;
        let diff = pct_guess - min_guess;
        let mut rem = dist;
        for &i in &pct {
            let delta = dist.mul_div(pct_size(&sections[i]) - sections[i].block_size, diff);
            sections[i].block_size += delta;
            sections[i].needs_redistribution = true;
            rem -= delta;
            min_guess += delta;
            pct_sz += sections[i].block_size;
            if sections[i].is_tbody {
                tb_pct_size += sections[i].block_size;
            }
        }
        sections[last].block_size += rem;
        pct_sz += rem;
        min_guess += rem;
        if sections[last].is_tbody {
            tb_pct_size += rem;
        }
    }
    let (grow, size) = if has_tbody {
        if !tb_auto.is_empty() {
            (&tb_auto, tb_auto_size)
        } else if !tb_fixed.is_empty() {
            (&tb_fixed, tb_fixed_size)
        } else {
            (&tb_pct, tb_pct_size)
        }
    } else if !auto.is_empty() {
        (&auto, auto_size)
    } else if !fixed.is_empty() {
        (&fixed, fixed_size)
    } else {
        (&pct, pct_sz)
    };
    let dist = distributable - min_guess;
    if dist > L::ZERO
        && let Some(&last) = grow.last()
    {
        let mut rem = dist;
        for &i in grow {
            let delta = if size > L::ZERO {
                dist.mul_div(sections[i].block_size, size)
            } else {
                div_u(dist, grow.len())
            };
            sections[i].block_size += delta;
            sections[i].needs_redistribution = true;
            rem -= delta;
        }
        sections[last].block_size += rem;
    }
    for s in sections.iter() {
        if !s.needs_redistribution {
            continue;
        }
        distribute_excess_to_rows(
            s.start_row,
            s.row_count,
            s.block_size,
            false,
            spacing,
            s.block_size,
            rows,
        );
    }
}

// ---------------------------------------------------------------------------------------------
// Части таблицы в дереве боксов.

/// Роль бокса в таблице (`display: table*`, CSS 2.2 §17.2).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Role {
    Table,
    Caption,
    Header,
    Footer,
    Body,
    Row,
    Cell,
    ColGroup,
    Col,
}

/// Выравнивание содержимого ячейки (Blink `BlockContentAlignment`,
/// `ComputeContentAlignmentForTableCell`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum CellAlign {
    Start,
    Baseline,
    SafeCenter,
    UnsafeCenter,
    SafeEnd,
    UnsafeEnd,
}

/// Часть таблицы: роль и свойства стиля, нужные раскладке (у анонимной — наследуемые от
/// родителя, остальные — начальные).
#[derive(Clone, Debug)]
pub(crate) struct Part {
    pub role: Role,
    /// `IsFixedTableLayout`: `table-layout: fixed` при заданной ширине.
    pub fixed: bool,
    /// `border-collapse: collapse`.
    pub collapse: bool,
    /// `border-spacing` по горизонтали и вертикали (0 при `border-collapse: collapse`).
    pub spacing: (f32, f32),
    /// `caption-side: bottom`.
    pub caption_bottom: bool,
    /// `visibility: collapse`.
    pub collapsed: bool,
    pub align: CellAlign,
    /// `colspan` ячейки (1..=1000).
    pub colspan: usize,
    /// `rowspan` ячейки (1..=65534; 0 в атрибуте — до конца секции).
    pub rowspan: usize,
    /// `span` у `col` и `colgroup` (1..=1000).
    pub span: usize,
    /// Quirks-режим и атрибут `nowrap` у ячейки: минимум не меньше заданной ширины (Quirks
    /// §3.11, `TableTypes::CreateCellInlineConstraint`).
    pub nowrap_quirk: bool,
    pub width: AxisLens,
    pub height: AxisLens,
    /// `width: max-content` (`Length::HasMaxContent`).
    pub max_content_width: bool,
    /// Проценты колонок во внутренних размерах таблицы (`TableNode::AllowColumnPercentages`
    /// вне прохода раскладки): нет у таблиц внутри ячеек и flex- и grid-контейнеров.
    pub allow_percent_intrinsic: bool,
    /// Сдвиг содержимого ячейки по блочной оси для выравнивания (`FinalizeTableCellLayout`),
    /// задаётся строкой перед раскладкой ячейки; применяет [`finalize_cell`].
    pub shift: f32,
}

impl Part {
    /// Высота таблицы — от высоты основы процентов: в стиле Taffy её нет ([`prepare`]). Высоты
    /// остальных частей считает таблица.
    pub(crate) fn percent_height(&self) -> bool {
        let h = &self.height;
        self.role == Role::Table
            && [h.size, h.min, h.max]
                .iter()
                .any(|l| matches!(l, Len::Percent(_) | Len::Other))
    }
}

/// `kMaxRowSpan` (`layout_table_cell.h`).
const MAX_ROWSPAN: usize = 65_534;
/// `kMaxColSpan` (`html_table_cell_element.h`).
const MAX_COLSPAN: usize = 1_000;

fn role<T: LayoutTree>(b: &BoxTree<'_, T>, n: usize) -> Option<Role> {
    b.nodes[n].table.as_deref().map(|p| p.role)
}

fn part_of<'b, T: LayoutTree>(b: &'b BoxTree<'_, T>, n: usize) -> &'b Part {
    b.nodes[n].table.as_deref().expect("часть таблицы")
}

/// Вычисленный стиль элемента или анонимного бокса.
pub(crate) fn cs<'b, T: LayoutTree>(
    b: &'b BoxTree<'_, T>,
    n: usize,
) -> Option<&'b std::sync::Arc<ComputedStyle>> {
    match &b.nodes[n].kind {
        Kind::Element { cs, .. } | Kind::Anonymous { cs } => Some(cs),
        _ => None,
    }
}

/// Часть таблицы элемента `idx` со стилем `cs`: свойства стиля и атрибуты `colspan`, `rowspan`,
/// `span` (Blink `LayoutTableCell::ComputedRowSpan`, `ParseColSpanFromDOM`,
/// `LayoutTableColumn::UpdateFromElement`).
pub(crate) fn part<T: LayoutTree>(tree: &T, idx: u32, cs: &ComputedStyle, role: Role) -> Box<Part> {
    let mut p = convert::table_part(cs, role);
    match role {
        Role::Cell => {
            p.colspan = (tree.colspan(idx) as usize).clamp(1, MAX_COLSPAN);
            p.rowspan = match tree.rowspan(idx) as usize {
                0 => MAX_ROWSPAN,
                r => r.min(MAX_ROWSPAN),
            };
            p.nowrap_quirk =
                tree.quirks_mode() == QuirksMode::Quirks && tree.attribute(idx, "nowrap").is_some();
        }
        Role::Col | Role::ColGroup => p.span = (tree.col_span(idx) as usize).clamp(1, MAX_COLSPAN),
        _ => {}
    }
    Box::new(p)
}

/// Дети бокса `n` после построения: недостающие части таблицы — анонимными боксами
/// (CSS 2.2 §17.2.1, Blink `LayoutObject::AddChild`, `LayoutTable::AddChild`,
/// `LayoutTableSection::AddChild`, `LayoutTableRow::AddChild`). `true` — бокс таблицы, секции,
/// строки или колонки: дальше его детей не обрабатывать.
pub(crate) fn fixup<T: LayoutTree>(b: &mut BoxTree<'_, T>, n: usize) -> bool {
    match role(b, n) {
        Some(Role::Table | Role::Header | Role::Footer | Role::Body | Role::Row) => {
            wrap(b, n);
            true
        }
        Some(Role::ColGroup) => {
            // `LayoutTableColumn::IsChildAllowed`: у `colgroup` — только колонки.
            let kids = std::mem::take(&mut b.nodes[n].children);
            let (kids, other): (Vec<usize>, Vec<usize>) =
                kids.into_iter().partition(|&c| role(b, c) == Some(Role::Col));
            b.nodes[n].children = kids;
            other.into_iter().for_each(|c| b.discard(c));
            true
        }
        Some(Role::Col) => {
            let kids = std::mem::take(&mut b.nodes[n].children);
            kids.into_iter().for_each(|c| b.discard(c));
            true
        }
        _ => {
            wrap(b, n);
            false
        }
    }
}

fn wrap<T: LayoutTree>(b: &mut BoxTree<'_, T>, n: usize) {
    if !matches!(
        b.nodes[n].kind,
        Kind::Element { .. } | Kind::Anonymous { .. }
    ) {
        return;
    }
    let parent = role(b, n);
    let kids = std::mem::take(&mut b.nodes[n].children);
    let mut out: Vec<usize> = Vec::with_capacity(kids.len());
    let mut created = Vec::new();
    for c in kids {
        let r = role(b, c);
        let need = match parent {
            Some(Role::Table) => match r {
                Some(
                    Role::Caption
                    | Role::Col
                    | Role::ColGroup
                    | Role::Header
                    | Role::Footer
                    | Role::Body,
                ) => None,
                _ => Some(Role::Body),
            },
            Some(Role::Header | Role::Footer | Role::Body) => {
                (r != Some(Role::Row)).then_some(Role::Row)
            }
            Some(Role::Row) => (r != Some(Role::Cell)).then_some(Role::Cell),
            _ => match r {
                None | Some(Role::Table) => None,
                Some(_) => Some(Role::Table),
            },
        };
        let Some(need) = need else {
            out.push(c);
            continue;
        };
        if let Some(&last) = out.last()
            && matches!(b.nodes[last].kind, Kind::Anonymous { .. })
            && role(b, last) == Some(need)
        {
            b.nodes[last].children.push(c);
            continue;
        }
        let a = anonymous(b, n, need);
        b.nodes[a].children.push(c);
        out.push(a);
        created.push(a);
    }
    b.nodes[n].children = out;
    for a in created {
        wrap(b, a);
        if role(b, a) == Some(Role::Cell) {
            b.wrap_inline_runs(a);
        }
    }
}

/// Анонимная часть таблицы в боксе `parent` (`LayoutTable::CreateAnonymousWithParent` и др.):
/// наследуемые свойства — от родителя.
fn anonymous<T: LayoutTree>(b: &mut BoxTree<'_, T>, parent: usize, r: Role) -> usize {
    let cs = cs(b, parent).expect("часть таблицы в элементе").clone();
    let style = Style {
        display: if matches!(r, Role::Table | Role::Cell) {
            Display::FlowRoot
        } else {
            Display::Block
        },
        direction: b.nodes[parent].style.direction,
        ..Style::DEFAULT
    };
    let p = Box::new(convert::table_part_anonymous(&cs, r));
    let a = b.push(Kind::Anonymous { cs }, style, 0);
    b.nodes[a].table = Some(p);
    a
}

/// Стили частей таблицы для Taffy после построения дерева: размеры таблицы и ячеек считает
/// `compute`, поля и отступы у секций, строк и колонок не применяются (Blink
/// `ComputedStyle::AdjustStyleForTable*`, `TableBorders`).
pub(crate) fn prepare<T: LayoutTree>(b: &mut BoxTree<'_, T>) {
    let auto = Size {
        width: Dimension::auto(),
        height: Dimension::auto(),
    };
    let auto_lpa = Size {
        width: LengthPercentageAuto::auto(),
        height: LengthPercentageAuto::auto(),
    };
    let zero = LengthPercentage::length(0.0);
    let zero_rect = Rect {
        left: zero,
        right: zero,
        top: zero,
        bottom: zero,
    };
    let zero_margin = Rect {
        left: LengthPercentageAuto::length(0.0),
        right: LengthPercentageAuto::length(0.0),
        top: LengthPercentageAuto::length(0.0),
        bottom: LengthPercentageAuto::length(0.0),
    };
    // Схлопнутые рамки считаются по рамкам частей до их обнуления ниже.
    let mut collapsed: Vec<(usize, Rect<f32>)> = Vec::new();
    for n in 0..b.nodes.len() {
        if b.nodes[n]
            .table
            .as_deref()
            .is_some_and(|p| p.role == Role::Table && p.collapse)
        {
            collapsed.extend(collapsed_borders(b, n));
        }
    }
    let mut stack = vec![(VIEW, false)];
    while let Some((n, inside)) = stack.pop() {
        let node = &mut b.nodes[n];
        let r = node.table.as_deref().map(|p| p.role);
        let s = &mut node.style;
        match r {
            Some(Role::Table) => {
                let p = node.table.as_deref_mut().expect("часть таблицы");
                p.allow_percent_intrinsic = !inside;
                s.item_is_table = true;
                s.size = auto;
                s.min_size = auto_lpa;
                s.max_size = auto_lpa;
                if p.collapse {
                    s.padding = zero_rect;
                }
            }
            Some(Role::Cell) => {
                s.size = auto;
                s.min_size = auto_lpa;
                s.max_size = auto_lpa;
                s.margin = zero_margin;
                // Выравнивание содержимого ячейки делает `compute`.
                s.align_content = AlignContent::NORMAL;
            }
            Some(Role::Caption) | None => {}
            Some(_) => {
                s.margin = zero_margin;
                s.padding = zero_rect;
                s.border = zero_rect;
            }
        }
        let inside =
            inside || r == Some(Role::Cell) || matches!(s.display, Display::Flex | Display::Grid);
        for &c in &b.nodes[n].children {
            stack.push((c, inside));
        }
    }
    for (n, r) in collapsed {
        b.nodes[n].style.border = Rect {
            left: LengthPercentage::length(r.left),
            right: LengthPercentage::length(r.right),
            top: LengthPercentage::length(r.top),
            bottom: LengthPercentage::length(r.bottom),
        };
    }
}

// ---------------------------------------------------------------------------------------------
// Схлопнутые рамки (Blink `TableBorders`, CSS Tables 3 §3.6.2).

/// Сторона рамки источника: ширина и стиль в порядке `EBorderStyle` (`none` < `hidden` < `inset` <
/// `groove` < `outset` < `ridge` < `dotted` < `dashed` < `solid` < `double`).
#[derive(Clone, Copy, PartialEq, Debug)]
struct Side {
    width: L,
    style: u8,
}

const STYLE_NONE: u8 = 0;
const STYLE_HIDDEN: u8 = 1;

fn style_rank(s: crate::BorderStyle) -> u8 {
    use crate::BorderStyle as B;
    match s {
        B::None => STYLE_NONE,
        B::Hidden => STYLE_HIDDEN,
        B::Inset => 2,
        B::Groove => 3,
        B::Outset => 4,
        B::Ridge => 5,
        B::Dotted => 6,
        B::Dashed => 7,
        B::Solid => 8,
        B::Double => 9,
    }
}

/// Край сетки: пустой, закрытый объединённой ячейкой (`kDoNotFill`) или сторона источника.
#[derive(Clone, Copy, PartialEq, Default, Debug)]
enum Edge {
    #[default]
    Empty,
    DoNotFill,
    Set(Side),
}

/// Логические стороны в направлении таблицы.
#[derive(Clone, Copy, Default, Debug)]
struct Logical<V> {
    inline_start: V,
    inline_end: V,
    block_start: V,
    block_end: V,
}

/// `IsSourceMoreSpecificThanEdge`.
fn more_specific(src: Side, e: Edge) -> bool {
    match e {
        Edge::DoNotFill => false,
        Edge::Empty => true,
        Edge::Set(_) if src.style == STYLE_HIDDEN => true,
        Edge::Set(e) if e.style == STYLE_HIDDEN => false,
        Edge::Set(e) => src.width > e.width || (src.width == e.width && src.style > e.style),
    }
}

/// `TableBorders`: края сетки построчно — на каждую колонку край начала строки и край начала
/// блока, `per_row` краёв на строку.
struct Borders {
    edges: Vec<Edge>,
    per_row: usize,
    /// Первая строка и число строк секции.
    sections: Vec<(usize, usize)>,
    last_col: usize,
}

impl Borders {
    fn clamp_colspan(&self, col: usize, span: usize) -> usize {
        span.min(self.last_col.saturating_sub(col))
    }

    fn clamp_rowspan(&self, section: Option<usize>, row: usize, span: usize) -> usize {
        match section {
            Some(s) if span > 1 => {
                let (start, count) = self.sections[s];
                span.min(count - (row - start))
            }
            _ => span,
        }
    }

    /// `MergeBorders`; `section` — у ячеек.
    #[allow(clippy::too_many_arguments)]
    fn merge(
        &mut self,
        row: usize,
        col: usize,
        rowspan: usize,
        colspan: usize,
        src: Logical<Side>,
        cell: bool,
        section: Option<usize>,
    ) {
        if rowspan == 0 || colspan == 0 {
            return;
        }
        let colspan = self.clamp_colspan(col, colspan);
        let rowspan = if cell {
            self.clamp_rowspan(section, row, rowspan)
        } else {
            rowspan
        };
        let inner = cell && (rowspan > 1 || colspan > 1);
        if inner {
            self.ensure_col((col + colspan).saturating_sub(1));
            self.ensure_row((row + rowspan).saturating_sub(1));
        } else {
            let none = |s: Side| s.style == STYLE_NONE;
            if none(src.inline_start)
                && none(src.inline_end)
                && none(src.block_start)
                && none(src.block_end)
            {
                return;
            }
            if none(src.inline_end) && none(src.block_start) && none(src.block_end) {
                self.ensure_col(col);
            } else {
                self.ensure_col((col + colspan).saturating_sub(1));
            }
            if none(src.inline_start) && none(src.inline_end) && none(src.block_end) {
                self.ensure_row(row);
            } else {
                self.ensure_row((row + rowspan).saturating_sub(1));
            }
        }
        self.merge_row_axis(row, col, colspan, src.block_start);
        self.merge_row_axis(row + rowspan, col, colspan, src.block_end);
        self.merge_col_axis(row, col, rowspan, src.inline_start);
        self.merge_col_axis(row, col + colspan, rowspan, src.inline_end);
        if inner {
            self.mark_inner(row, col, rowspan, colspan);
        }
    }

    fn set(&mut self, i: usize, src: Side) {
        if let Some(e) = self.edges.get_mut(i)
            && more_specific(src, *e)
        {
            *e = Edge::Set(src);
        }
    }

    fn merge_row_axis(&mut self, row: usize, col: usize, colspan: usize, src: Side) {
        if src.style == STYLE_NONE {
            return;
        }
        let start = self.per_row * row + col * 2 + 1;
        for i in (start..start + colspan * 2).step_by(2) {
            self.set(i, src);
        }
    }

    fn merge_col_axis(&mut self, row: usize, col: usize, rowspan: usize, src: Side) {
        if src.style == STYLE_NONE || self.per_row == 0 {
            return;
        }
        let start = self.per_row * row + col * 2;
        for i in (start..start + rowspan * self.per_row).step_by(self.per_row) {
            self.set(i, src);
        }
    }

    /// `MarkInnerBordersAsDoNotFill`.
    fn mark_inner(&mut self, row: usize, col: usize, rowspan: usize, colspan: usize) {
        let mut fill = |i: usize| {
            if let Some(e) = self.edges.get_mut(i)
                && !matches!(e, Edge::Set(_))
            {
                *e = Edge::DoNotFill;
            }
        };
        let (start, end) = (col * 2 + 2, col * 2 + 2 + (colspan - 1) * 2);
        if start != end {
            for r in row..row + rowspan {
                for i in (r * self.per_row + start..r * self.per_row + end).step_by(2) {
                    fill(i);
                }
            }
        }
        let (start, end) = (col * 2 + 1, col * 2 + 1 + colspan * 2);
        for r in row + 1..row + rowspan {
            for i in (r * self.per_row + start..r * self.per_row + end).step_by(2) {
                fill(i);
            }
        }
    }

    /// `EnsureCellColumnFits`.
    fn ensure_col(&mut self, col: usize) {
        let desired = (col + 2) * 2;
        if desired <= self.per_row {
            return;
        }
        let rows = self.edges.len().checked_div(self.per_row).unwrap_or(1);
        let mut edges = vec![Edge::Empty; rows * desired];
        for r in 0..rows {
            for e in 0..self.per_row {
                edges[r * desired + e] = self.edges[r * self.per_row + e];
            }
        }
        self.edges = edges;
        self.per_row = desired;
    }

    /// `EnsureCellRowFits`.
    fn ensure_row(&mut self, row: usize) {
        let desired = row + 2;
        if self.per_row != 0 && desired > self.edges.len() / self.per_row {
            self.edges.resize(desired * self.per_row, Edge::Empty);
        }
    }

    /// Ширина края, если он рисуется (`CanPaint`), иначе 0.
    fn paint_width(&self, i: usize) -> L {
        match self.edges.get(i) {
            Some(Edge::Set(s)) if s.style > STYLE_HIDDEN => s.width,
            _ => L::ZERO,
        }
    }

    /// `GetCellBorders`: половины наибольших рисуемых краёв по сторонам области.
    fn cell(&self, row: usize, col: usize, rowspan: usize, colspan: usize) -> Logical<L> {
        let mut b = Logical::<L>::default();
        if self.per_row == 0 || col * 2 >= self.per_row || row >= self.edges.len() / self.per_row {
            return b;
        }
        let first_start = row * self.per_row + col * 2;
        let first_end = first_start + colspan * 2;
        for i in 0..rowspan {
            let s = first_start + i * self.per_row;
            b.inline_start = b.inline_start.max(self.paint_width(s));
            if s >= self.edges.len() {
                break;
            }
            b.inline_end = b
                .inline_end
                .max(self.paint_width(first_end + i * self.per_row));
        }
        for i in 0..colspan {
            let c = col * 2 + 1 + i * 2;
            if c >= self.per_row {
                break;
            }
            let s = row * self.per_row + c;
            b.block_start = b.block_start.max(self.paint_width(s));
            b.block_end = b
                .block_end
                .max(self.paint_width(s + rowspan * self.per_row));
        }
        let half = |v: L| v / 2;
        Logical {
            inline_start: half(b.inline_start),
            inline_end: half(b.inline_end),
            block_start: half(b.block_start),
            block_end: half(b.block_end),
        }
    }
}

/// Стороны рамки части `n` в направлении таблицы (у анонимной части рамки нет).
fn sides<T: LayoutTree>(b: &BoxTree<'_, T>, n: usize, rtl: bool) -> Logical<Side> {
    let none = Side {
        width: L::ZERO,
        style: STYLE_NONE,
    };
    let Kind::Element { cs, .. } = &b.nodes[n].kind else {
        return Logical {
            inline_start: none,
            inline_end: none,
            block_start: none,
            block_end: none,
        };
    };
    let w = b.nodes[n].style.border.resolve_or_zero(None, resolve);
    let [top, right, bottom, left] = convert::border_sides(cs).map(|(s, _)| style_rank(s));
    let side = |width: f32, style: u8| Side {
        width: lf(width),
        style,
    };
    let (left, right) = (side(w.left, left), side(w.right, right));
    let (start, end) = if rtl { (right, left) } else { (left, right) };
    Logical {
        inline_start: start,
        inline_end: end,
        block_start: side(w.top, top),
        block_end: side(w.bottom, bottom),
    }
}

/// Рамки таблицы `table` с `border-collapse: collapse` и её ячеек (`ComputeTableBorders`,
/// `UpdateTableBorder`, `CellBorder`): физические стороны в px.
fn collapsed_borders<T: LayoutTree>(b: &BoxTree<'_, T>, table: usize) -> Vec<(usize, Rect<f32>)> {
    let p = part_of(b, table);
    let rtl = b.nodes[table].style.direction == Direction::Rtl;
    let g = group(b, table);
    // `ComputeMaximumNonMergeableColumnCount`.
    let element = element_columns(b, &g, p.fixed);
    let mut col_count = element
        .iter()
        .rposition(|c| !c.is_mergeable)
        .map_or(0, |i| i + 1);
    let mut bd = Borders {
        edges: Vec::new(),
        per_row: 0,
        sections: Vec::new(),
        last_col: usize::MAX,
    };
    // (ячейка, строка, колонка, rowspan, colspan, секция)
    let mut cells = Vec::new();
    let mut row_index = 0;
    for (si, s) in g.sections.iter().enumerate() {
        let start = row_index;
        for r in &s.rows {
            for c in &r.cells {
                // `ComputeMaxColumn`.
                let max = if p.fixed {
                    c.col + c.colspan
                } else {
                    c.col + 1
                };
                col_count = col_count.max(max);
                cells.push((c.node, row_index, c.col, c.rowspan, c.colspan, si));
            }
            row_index += 1;
        }
        bd.sections.push((start, row_index - start));
    }
    bd.last_col = col_count;
    let rows = row_index;
    // Порядок источников — по убыванию приоритета при равных рамках: ячейки, строки, секции,
    // колонки, группы колонок, таблица.
    for &(c, r, col, rowspan, colspan, si) in &cells {
        bd.merge(r, col, rowspan, colspan, sides(b, c, rtl), true, Some(si));
    }
    let mut row_index = 0;
    for s in &g.sections {
        for r in &s.rows {
            bd.merge(
                row_index,
                0,
                1,
                col_count,
                sides(b, r.node, rtl),
                false,
                None,
            );
            row_index += 1;
        }
    }
    for (si, s) in g.sections.iter().enumerate() {
        let (start, count) = bd.sections[si];
        bd.merge(
            start,
            0,
            count,
            col_count,
            sides(b, s.node, rtl),
            false,
            None,
        );
    }
    // `VisitLayoutTableColumn`: сначала `col`, затем `colgroup`.
    for groups in [false, true] {
        let mut cur = 0;
        for &c in &g.columns {
            if cur >= col_count {
                break;
            }
            let q = part_of(b, c);
            if q.role == Role::Col {
                let span = q.span.min(col_count - cur);
                if !groups {
                    for i in 0..span {
                        bd.merge(0, cur + i, rows, 1, sides(b, c, rtl), false, None);
                    }
                }
                cur += span;
                continue;
            }
            let start = cur;
            let children = kids(b, c, Role::Col);
            if children.is_empty() {
                cur += q.span.min(col_count - cur);
            }
            for cc in children {
                let span = part_of(b, cc).span.min(col_count - cur);
                if !groups {
                    for i in 0..span {
                        bd.merge(0, cur + i, rows, 1, sides(b, cc, rtl), false, None);
                    }
                }
                cur += span;
                if cur >= col_count {
                    break;
                }
            }
            if groups {
                bd.merge(0, start, rows, cur - start, sides(b, c, rtl), false, None);
            }
        }
    }
    bd.merge(0, 0, rows, col_count, sides(b, table, rtl), false, None);
    let physical = |l: Logical<L>| {
        let (left, right) = if rtl {
            (l.inline_end, l.inline_start)
        } else {
            (l.inline_start, l.inline_end)
        };
        Rect {
            left: f(left),
            right: f(right),
            top: f(l.block_start),
            bottom: f(l.block_end),
        }
    };
    let mut out = Vec::with_capacity(cells.len() + 1);
    let table_border = if bd.per_row == 0 {
        Logical::default()
    } else {
        bd.cell(0, 0, rows, col_count)
    };
    out.push((table, physical(table_border)));
    for &(c, r, col, rowspan, colspan, si) in &cells {
        let rowspan = bd.clamp_rowspan(Some(si), r, rowspan);
        let colspan = bd.clamp_colspan(col, colspan);
        out.push((c, physical(bd.cell(r, col, rowspan, colspan))));
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Сетка: секции, строки, ячейки (Blink `TableGroupedChildren`, `ColspanCellTabulator`).

struct GCell {
    node: usize,
    col: usize,
    colspan: usize,
    rowspan: usize,
}

struct GRow {
    node: usize,
    cells: Vec<GCell>,
}

struct GSection {
    node: usize,
    rows: Vec<GRow>,
    tbody: bool,
}

#[derive(Default)]
struct Grouped {
    captions: Vec<usize>,
    columns: Vec<usize>,
    /// `thead` (первый), тела, `tfoot` (первый).
    sections: Vec<GSection>,
}

/// `ColspanCellTabulator`: номер колонки следующей ячейки с учётом занятых `rowspan`.
#[derive(Default)]
struct Tabulator {
    col: usize,
    /// Начало, ширина и оставшиеся строки ячеек с `rowspan > 1`.
    spans: Vec<(usize, usize, usize)>,
}

impl Tabulator {
    fn start_row(&mut self) {
        self.col = 0;
    }
    fn next_free(&mut self) {
        for &(start, span, _) in &self.spans {
            if start <= self.col && start + span > self.col {
                self.col = start + span;
            }
        }
    }
    fn process(&mut self, colspan: usize, rowspan: usize) {
        if rowspan > 1 {
            self.spans.push((self.col, colspan, rowspan));
        }
        self.col += colspan;
    }
    fn end_row(&mut self) {
        for s in &mut self.spans {
            s.2 -= 1;
        }
        self.spans.retain(|s| s.2 > 0);
        self.spans.sort_by_key(|s| s.0);
    }
}

fn kids<T: LayoutTree>(b: &BoxTree<'_, T>, n: usize, r: Role) -> Vec<usize> {
    b.nodes[n]
        .children
        .iter()
        .copied()
        .filter(|&c| role(b, c) == Some(r) && b.nodes[c].style.display != Display::None)
        .collect()
}

fn group<T: LayoutTree>(b: &BoxTree<'_, T>, table: usize) -> Grouped {
    let mut g = Grouped::default();
    let (mut header, mut footer, mut bodies) = (None, None, Vec::new());
    for &c in &b.nodes[table].children {
        if b.nodes[c].style.display == Display::None {
            continue;
        }
        match role(b, c) {
            Some(Role::Caption) => g.captions.push(c),
            Some(Role::Col | Role::ColGroup) => g.columns.push(c),
            Some(Role::Header) if header.is_none() => header = Some(c),
            Some(Role::Footer) if footer.is_none() => footer = Some(c),
            Some(Role::Header | Role::Footer | Role::Body) => bodies.push(c),
            _ => {}
        }
    }
    let order = header
        .map(|h| (h, false))
        .into_iter()
        .chain(bodies.into_iter().map(|s| (s, true)))
        .chain(footer.map(|f| (f, false)));
    for (s, tbody) in order {
        let mut tab = Tabulator::default();
        let mut rows = Vec::new();
        for r in kids(b, s, Role::Row) {
            tab.start_row();
            let mut cells = Vec::new();
            for c in kids(b, r, Role::Cell) {
                tab.next_free();
                let p = part_of(b, c);
                cells.push(GCell {
                    node: c,
                    col: tab.col,
                    colspan: p.colspan,
                    rowspan: p.rowspan,
                });
                tab.process(p.colspan, p.rowspan);
            }
            tab.end_row();
            rows.push(GRow { node: r, cells });
        }
        g.sections.push(GSection {
            node: s,
            rows,
            tbody,
        });
    }
    g
}

// ---------------------------------------------------------------------------------------------
// Колонки (Blink `ComputeColumnConstraints`).

fn input(
    run_mode: RunMode,
    axis: RequestedAxis,
    known: Size<Option<f32>>,
    parent: Size<Option<f32>>,
    available: Size<AvailableSpace>,
) -> LayoutInput {
    LayoutInput {
        run_mode,
        sizing_mode: SizingMode::InherentSize,
        axis,
        known_dimensions: known,
        known_dimensions_are_definite: Size {
            width: true,
            height: true,
        },
        parent_size: parent,
        available_space: available,
        vertical_margins_are_collapsible: Line::FALSE,
    }
}

/// `ColumnConstraintsBuilder`: колонки из `col` и `colgroup`.
fn element_columns<T: LayoutTree>(b: &BoxTree<'_, T>, g: &Grouped, fixed: bool) -> Vec<Column> {
    let mut cols = Vec::new();
    for &c in &g.columns {
        let p = part_of(b, c);
        if p.role == Role::Col {
            let col = create_column(p.width, p.collapsed, None, fixed);
            cols.extend(std::iter::repeat_n(col, p.span));
            continue;
        }
        let group = create_column(p.width, p.collapsed, None, fixed);
        let children = kids(b, c, Role::Col);
        if children.is_empty() {
            cols.extend(std::iter::repeat_n(group, p.span));
        }
        for cc in children {
            let q = part_of(b, cc);
            let default = if fixed { None } else { group.max };
            let col = create_column(q.width, q.collapsed, default, fixed);
            cols.extend(std::iter::repeat_n(col, q.span));
        }
    }
    cols
}

/// Внутренние ширины ячейки с рамкой и отступами (`CreateCellInlineConstraint`; проценты
/// отступов — 0, `CellPaddingForMeasure`).
fn cell_constraint<T: LayoutTree>(t: &mut BoxTree<'_, T>, c: usize, fixed: bool) -> CellInline {
    let s = &t.nodes[c].style;
    let pad = s.padding.resolve_or_zero(None, resolve);
    let bor = s.border.resolve_or_zero(None, resolve);
    let bp = lf(pad.left) + lf(pad.right) + lf(bor.left) + lf(bor.right);
    let content_box = s.box_sizing == BoxSizing::ContentBox;
    let p = part_of(t, c);
    let (a, nowrap_quirk) = (p.width, p.nowrap_quirk);
    let id = NodeId::from(c);
    cell_inline_constraint(a, content_box, bp, fixed, nowrap_quirk, &mut || {
        let mut m = |space| {
            let out = t.compute_child_layout(
                id,
                input(
                    RunMode::ComputeSize,
                    RequestedAxis::Horizontal,
                    Size::NONE,
                    Size::NONE,
                    Size {
                        width: space,
                        height: AvailableSpace::MaxContent,
                    },
                ),
            );
            L::from_f32_ceil(out.size.width)
        };
        MinMax {
            min: m(AvailableSpace::MinContent),
            max: m(AvailableSpace::MaxContent),
        }
    })
}

/// `EnsureDistributableColumnExists`.
fn ensure_distributable(start: usize, span: usize, cols: &mut [Column]) {
    if start >= cols.len() {
        return;
    }
    let end = start + span.min(cols.len() - start);
    let range = &mut cols[start..end];
    match range.iter_mut().find(|c| !c.is_collapsed) {
        Some(c) => c.is_mergeable = false,
        None => range[0].is_mergeable = false,
    }
}

/// `ComputeColumnConstraints`: ограничения колонок из элементов колонок и ячеек
/// (`ComputeSectionInlineConstraints`, `ApplyCellConstraintsToColumnConstraints`).
fn column_constraints<T: LayoutTree>(
    t: &mut BoxTree<'_, T>,
    g: &Grouped,
    fixed: bool,
    spacing: L,
) -> Vec<Column> {
    let mut cols = element_columns(t, g, fixed);
    let mut cells: Vec<Option<CellInline>> = Vec::new();
    let mut colspans: Vec<ColspanCell> = Vec::new();
    let mut first_section = true;
    for s in &g.sections {
        if s.rows.is_empty() {
            continue;
        }
        for (ri, r) in s.rows.iter().enumerate() {
            for c in &r.cells {
                let ignore = fixed && (!first_section || ri != 0);
                let max_col = if fixed { c.col + c.colspan } else { c.col + 1 };
                if max_col >= cells.len() {
                    cells.resize(max_col, None);
                }
                if ignore {
                    continue;
                }
                let ci = cell_constraint(t, c.node, fixed);
                if c.colspan == 1 {
                    match &mut cells[c.col] {
                        Some(x) => x.encompass(&ci),
                        slot => *slot = Some(ci),
                    }
                } else {
                    colspans.push(ColspanCell {
                        c: ci,
                        start: c.col,
                        span: c.colspan,
                    });
                }
            }
        }
        first_section = false;
    }
    if cols.len() < cells.len() {
        let d = Column {
            is_table_fixed: fixed,
            is_mergeable: !fixed,
            ..Column::default()
        };
        cols.resize(cells.len(), d);
    } else {
        let mut keep = cols.len();
        while keep > cells.len() && cols[keep - 1].is_mergeable {
            keep -= 1;
        }
        cols.truncate(keep);
    }
    for c in &colspans {
        ensure_distributable(c.start, c.span, &mut cols);
    }
    for (i, c) in cells.iter().enumerate() {
        cols[i].encompass(c.as_ref());
    }
    colspans.sort_by_key(|c| (c.span, c.start));
    distribute_colspans(&colspans, spacing, fixed, &mut cols);
    let mut total = 0.0f32;
    for c in &mut cols {
        if let Some(p) = c.percent {
            if !fixed && p + total > 100.0 {
                c.percent = Some(100.0 - total);
            }
            total += c.percent.unwrap_or(0.0);
        }
        c.min = Some(c.min.unwrap_or_default());
        c.max = Some(c.max.unwrap_or_default());
    }
    if fixed && total > 100.0 {
        for c in &mut cols {
            if let Some(p) = c.percent {
                c.percent = Some(p * 100.0 / total);
            }
        }
    }
    cols
}

/// `ComputeUndistributableTableSpace`.
fn undistributable(cols: &[Column], bp_inline: L, spacing: L) -> L {
    let mut count = 2usize;
    let mut first = true;
    for c in cols {
        if !c.is_mergeable {
            if first {
                first = false;
            } else {
                count += 1;
            }
        }
    }
    bp_inline + mul_n(spacing, count)
}

/// `TableColumnLocation` без `is_collapsed`: он только скрывает ячейку при отрисовке.
#[derive(Clone, Copy, Default, Debug)]
struct Loc {
    offset: L,
    size: L,
}

/// `ComputeLocationsFromColumns`; второе — есть ли схлопнутые (`visibility: collapse`) колонки.
fn locations(cols: &[Column], sizes: &[L], spacing: L, shrink: bool) -> (Vec<Loc>, bool) {
    let mut has_collapsed = false;
    let mut out = Vec::with_capacity(cols.len());
    let mut first = true;
    let mut offset = spacing;
    for (c, &size) in cols.iter().zip(sizes) {
        has_collapsed |= c.is_collapsed;
        if (c.is_mergeable && (size == INDEFINITE || size == L::ZERO)) || (shrink && c.is_collapsed)
        {
            out.push(Loc {
                offset,
                size: L::ZERO,
            });
            continue;
        }
        if first {
            first = false;
        } else {
            offset += spacing;
        }
        let size = if size == INDEFINITE { L::ZERO } else { size };
        out.push(Loc { offset, size });
        offset += size;
    }
    (out, has_collapsed)
}

/// Ширина ячейки по колонкам `col..col + colspan` (`SetupTableCellConstraintSpaceBuilder`).
fn span_width(locs: &[Loc], col: usize, colspan: usize) -> L {
    if col >= locs.len() {
        return L::ZERO;
    }
    let end = (col + colspan - 1).min(locs.len() - 1);
    locs[end].offset + locs[end].size - locs[col].offset
}

// ---------------------------------------------------------------------------------------------
// Высоты строк (Blink `ComputeSectionMinimumRowBlockSizes`, `ComputeMinimumRowBlockSize`).

/// `RowBaselineTabulator`.
#[derive(Default)]
struct BaselineTab {
    ascent: Option<L>,
    descent: Option<L>,
    fallback: Option<L>,
}

impl BaselineTab {
    fn process(&mut self, c: &CellBlock, rowspanned: bool) {
        if c.align == CellAlign::Baseline && c.has_children {
            self.ascent = Some(self.ascent.map_or(c.b0, |a| a.max(c.b0)));
            if rowspanned {
                self.descent.get_or_insert(L::ZERO);
            } else {
                let d = c.h0 - c.b0;
                self.descent = Some(self.descent.map_or(d, |x| x.max(d)));
            }
        }
        if self.ascent.is_none() {
            self.fallback = Some(self.fallback.map_or(c.bp_end, |x| x.min(c.bp_end)));
        }
    }
    fn row_block_size(&self, max_cell: L) -> L {
        match (self.ascent, self.descent) {
            (Some(a), Some(d)) => max_cell.max(a + d),
            _ => max_cell,
        }
    }
    fn baseline(&self, row: L) -> L {
        if let Some(a) = self.ascent {
            a
        } else if let Some(fb) = self.fallback {
            (row - fb).max(L::ZERO)
        } else {
            L::ZERO
        }
    }
}

/// Ячейка после измерения высоты (`CellBlockConstraint`).
struct CellBlock {
    node: usize,
    col: usize,
    colspan: usize,
    /// Действующий `rowspan` (не дальше конца секции).
    rowspan: usize,
    /// Высота при неопределённой высоте ячейки.
    h0: L,
    /// Первая базовая линия при этом (нет — низ области содержимого).
    b0: L,
    bp_end: L,
    /// Высота в стиле в `px` (`is_constrained`).
    fixed_height: bool,
    /// Есть фрагменты-потомки (`HasDescendantsForTablePart`: в потоке или вынесенные).
    has_children: bool,
    /// Есть дети в потоке (`FinalizeTableCellLayout`: `has_inflow_children`) — только они
    /// сдвигаются к базовой линии строки.
    has_inflow_children: bool,
    align: CellAlign,
}

struct RowsData {
    rows: Vec<Row>,
    sections: Vec<Section>,
    cells: Vec<CellBlock>,
    total_min: L,
}

/// Устойчивая сортировка по `RowspanCell::operator<` (`std::stable_sort`).
fn sort_rowspans(v: &mut [RowspanCell]) {
    for i in 1..v.len() {
        let mut j = i;
        while j > 0 && v[j].less(&v[j - 1]) {
            v.swap(j, j - 1);
            j -= 1;
        }
    }
}

fn compute_rows<T: LayoutTree>(
    t: &mut BoxTree<'_, T>,
    g: &Grouped,
    locs: &[Loc],
    grid_w: L,
    spacing: L,
    quirks: bool,
) -> RowsData {
    let mut d = RowsData {
        rows: Vec::new(),
        sections: Vec::new(),
        cells: Vec::new(),
        total_min: L::ZERO,
    };
    let gw = f(grid_w);
    for s in &g.sections {
        let sp = part_of(t, s.node).clone();
        let start_row = d.rows.len();
        let n_rows = s.rows.len();
        let mut rowspans = Vec::new();
        let mut section_block = L::ZERO;
        let mut total_pct = 0.0f32;
        for (ri, gr) in s.rows.iter().enumerate() {
            let rp = part_of(t, gr.node).clone();
            let row_index = start_row + ri;
            let start_cell = d.cells.len();
            let mut max_cell = L::ZERO;
            let mut pct: Option<f32> = None;
            let mut constrained = false;
            let mut has_rowspan_start = false;
            let mut tab = BaselineTab::default();
            for gc in &gr.cells {
                let cp = part_of(t, gc.node).clone();
                let rowspan = if gc.rowspan > 1 {
                    gc.rowspan.min(n_rows - ri)
                } else {
                    gc.rowspan
                };
                let w = f(span_width(locs, gc.col, gc.colspan));
                let out = t.compute_child_layout(
                    NodeId::from(gc.node),
                    LayoutInput {
                        known_dimensions_are_definite: Size {
                            width: true,
                            height: false,
                        },
                        ..input(
                            RunMode::ComputeSize,
                            RequestedAxis::Both,
                            Size {
                                width: Some(w),
                                height: None,
                            },
                            Size {
                                width: Some(gw),
                                height: None,
                            },
                            Size {
                                width: AvailableSpace::Definite(w),
                                height: AvailableSpace::MaxContent,
                            },
                        )
                    },
                );
                let st = &t.nodes[gc.node].style;
                let pad = st.padding.resolve_or_zero(Some(gw), resolve);
                let bor = st.border.resolve_or_zero(Some(gw), resolve);
                let bp_block = lf(pad.top) + lf(pad.bottom) + lf(bor.top) + lf(bor.bottom);
                let bp_end = lf(pad.bottom) + lf(bor.bottom);
                let border_box = st.box_sizing == BoxSizing::BorderBox;
                let h0 = lf(out.size.height);
                // Без базовой линии и при сдерживании раскладки — край содержимого (Blink
                // `FinalizeTableCellLayout`, table_layout_utils.cc:1618).
                let own = out.baselines.first.filter(|_| !st.contain.suppresses_baseline());
                let b0 = own.map_or(h0 - bp_end, lf);
                let cell = CellBlock {
                    node: gc.node,
                    col: gc.col,
                    colspan: gc.colspan,
                    rowspan,
                    h0,
                    b0,
                    bp_end,
                    fixed_height: cp.height.size.fixed().is_some(),
                    has_children: !t.nodes[gc.node].children.is_empty(),
                    has_inflow_children: t.nodes[gc.node].children.iter().any(|&k| {
                        !t.is_out_of_flow(k) && t.nodes[k].style.display != Display::None
                    }),
                    align: cp.align,
                };
                let spanned = rowspan > 1;
                constrained |= cell.fixed_height && !spanned;
                tab.process(&cell, spanned);
                d.cells.push(cell);
                let css_pct = cp.height.size.percent();
                let css_size = cp.height.size.fixed().map(|v| {
                    let v = lf(v);
                    if quirks || border_box {
                        bp_block.max(v)
                    } else {
                        bp_block + v
                    }
                });
                if !spanned {
                    if css_size.is_some() || css_pct.is_some() {
                        constrained = true;
                    }
                    if let Some(p) = css_pct {
                        pct = Some(pct.unwrap_or(0.0).max(p));
                    }
                    max_cell = max_cell.max(h0).max(css_size.unwrap_or_default());
                } else {
                    has_rowspan_start = true;
                    rowspans.push(RowspanCell {
                        start_row: row_index,
                        rowspan,
                        min_block_size: css_size.map_or(h0, |c| h0.max(c)),
                    });
                }
            }
            match rp.height.size {
                Len::Percent(p) => {
                    constrained = true;
                    pct = Some(pct.unwrap_or(0.0).max(p));
                }
                Len::Fixed(v) => {
                    constrained = true;
                    max_cell = lf(v).max(max_cell);
                }
                _ => {}
            }
            let block_size = tab.row_block_size(max_cell);
            let mut row = Row {
                block_size,
                start_cell,
                cell_count: d.cells.len() - start_cell,
                baseline: Some(tab.baseline(block_size)),
                percent: pct,
                is_constrained: constrained,
                has_rowspan_start,
                is_collapsed: sp.collapsed || rp.collapsed,
            };
            if let Some(p) = row.percent {
                let p = (100.0 - total_pct).min(p);
                row.percent = Some(p);
                total_pct += p;
            }
            section_block += block_size;
            d.rows.push(row);
        }
        sort_rowspans(&mut rowspans);
        for rc in &rowspans {
            distribute_excess_to_rows(
                rc.start_row,
                rc.rowspan,
                rc.min_block_size,
                true,
                spacing,
                INDEFINITE,
                &mut d.rows,
            );
        }
        if n_rows > 0 {
            section_block += mul_n(spacing, n_rows - 1);
        }
        if let Some(v) = sp.height.size.fixed() {
            let v = lf(v);
            if v > section_block {
                distribute_excess_to_rows(start_row, n_rows, v, false, spacing, v, &mut d.rows);
                section_block = v;
            }
        }
        d.sections.push(Section {
            start_row,
            row_count: n_rows,
            block_size: section_block,
            percent: sp.height.size.percent(),
            is_constrained: matches!(sp.height.size, Len::Fixed(_) | Len::Percent(_)),
            is_tbody: s.tbody,
            needs_redistribution: false,
        });
        d.total_min += section_block;
    }
    d
}

// ---------------------------------------------------------------------------------------------
// Раскладка таблицы (Blink `TableLayoutAlgorithm`).

/// Подпись после раскладки.
struct Cap {
    node: usize,
    bottom: bool,
    w: f32,
    h: f32,
    margin: Rect<f32>,
    out: LayoutOutput,
}

/// Наименьшая ширина подписей с полями (`ComputeCaptionConstraint`, `min_size`).
fn caption_min<T: LayoutTree>(t: &mut BoxTree<'_, T>, g: &Grouped, pw: Option<f32>) -> L {
    let mut m = L::ZERO;
    for &c in &g.captions {
        let out = t.compute_child_layout(
            NodeId::from(c),
            input(
                RunMode::ComputeSize,
                RequestedAxis::Horizontal,
                Size::NONE,
                Size {
                    width: pw,
                    height: None,
                },
                Size {
                    width: AvailableSpace::MinContent,
                    height: AvailableSpace::MaxContent,
                },
            ),
        );
        let s = &t.nodes[c].style;
        let margins = L::from_f32_ceil(out.size.width)
            + lf(s.margin.left.resolve_or_zero(pw, resolve))
            + lf(s.margin.right.resolve_or_zero(pw, resolve));
        m = m.max(margins);
    }
    m
}

/// Подпись шириной таблицы `tw` (`ComputeCaptionFragments`, `LayoutCaption`): поля от
/// ширины таблицы, авто-поля по строке — по `ResolveInlineAutoMargins`, по блоку — 0.
fn layout_caption<T: LayoutTree>(t: &mut BoxTree<'_, T>, c: usize, tw: f32, mode: RunMode) -> Cap {
    let s = &t.nodes[c].style;
    let pad = s.padding.resolve_or_zero(Some(tw), resolve);
    let bor = s.border.resolve_or_zero(Some(tw), resolve);
    let bp = lf(pad.left) + lf(pad.right) + lf(bor.left) + lf(bor.right);
    let m = |v: LengthPercentageAuto| v.maybe_resolve(Some(tw), resolve).map(lf);
    let (ml, mr) = (m(s.margin.left), m(s.margin.right));
    let content_box = s.box_sizing == BoxSizing::ContentBox;
    // Длины стиля — в `LayoutUnit` с отбрасыванием, как `ValueForLength` Blink.
    let adj = |v: Option<f32>| {
        v.map(|v| {
            if content_box {
                lf(v) + bp
            } else {
                lf(v).max(bp)
            }
        })
    };
    let avail = lf(tw);
    let (l0, r0) = (ml.unwrap_or(L::ZERO), mr.unwrap_or(L::ZERO));
    let mut size = adj(s.size.width.maybe_resolve(Some(tw), resolve))
        .unwrap_or((avail - (l0 + r0)).clamp_negative_to_zero());
    if let Some(mx) = adj(s.max_size.width.maybe_resolve(Some(tw), resolve)) {
        size = size.min(mx);
    }
    if let Some(mn) = adj(s.min_size.width.maybe_resolve(Some(tw), resolve)) {
        size = size.max(mn);
    }
    let size = size.max(bp);
    let w = size.to_f32();
    // `ResolveInlineAutoMargins` в `LayoutUnit`: половина свободного — с отбрасыванием, конец —
    // остаток (может быть отрицательным).
    let free = avail - (size + l0 + r0);
    let (left, right) = match (ml, mr) {
        (None, None) => {
            let l = (free / 2).clamp_negative_to_zero();
            (l, avail - size - l)
        }
        (None, Some(_)) => (free.clamp_negative_to_zero(), r0),
        (Some(_), None) => (l0, avail - size - l0),
        (Some(_), Some(_)) => (l0, r0),
    };
    let (left, right) = (left.to_f32(), right.to_f32());
    let margin = Rect {
        left,
        right,
        top: s.margin.top.resolve_or_zero(Some(tw), resolve),
        bottom: s.margin.bottom.resolve_or_zero(Some(tw), resolve),
    };
    let bottom = part_of(t, c).caption_bottom;
    let out = t.compute_child_layout(
        NodeId::from(c),
        input(
            mode,
            RequestedAxis::Both,
            Size {
                width: Some(w),
                height: None,
            },
            Size {
                width: Some(tw),
                height: None,
            },
            Size {
                width: AvailableSpace::Definite(w),
                height: AvailableSpace::MaxContent,
            },
        ),
    );
    Cap {
        node: c,
        bottom,
        w,
        h: out.size.height,
        margin,
        out,
    }
}

/// Длина ширины или высоты таблицы по рамке (`box-sizing`), проценты — от `basis`.
fn table_len(l: Len, basis: Option<f32>, content_box: bool, bp: L) -> Option<L> {
    let v = match l {
        Len::Fixed(v) => lf(v),
        Len::Percent(p) => lf(basis? * p / 100.0),
        _ => return None,
    };
    Some(if content_box { v + bp } else { v.max(bp) })
}

/// Место дочернего бокса: `Layout` и вклад в переполнение родителя.
struct Placed {
    location: Point<f32>,
    size: Size<f32>,
    out: LayoutOutput,
    padding: Rect<f32>,
    border: Rect<f32>,
    margin: Rect<f32>,
}

/// Выравнивание содержимого ячейки `n` (Blink `BlockLayoutAlgorithm::FinalizeForTableCell` →
/// `BoxFragmentBuilder::MoveChildrenInBlockDirection`): фрагменты детей, строки строчного
/// контекста, статические места вынесенных, базовые линии и переполнение сдвигаются на
/// `Part::shift` по блочной оси; размер и стиль ячейки не меняются. Вызывается из раскладки
/// бокса ячейки до размещения её вынесенных потомков.
pub(crate) fn finalize_cell<T: LayoutTree>(
    t: &mut BoxTree<'_, T>,
    n: usize,
    out: &mut LayoutOutput,
) {
    let shift = match t.nodes[n].table.as_deref() {
        Some(p) if p.role == Role::Cell && p.shift != 0.0 => p.shift,
        _ => return,
    };
    move_content(t, n, out, shift);
}

/// Сдвинуть содержимое бокса `n` с раскладкой `out` на `shift` по блочной оси
/// (`MoveChildrenInBlockDirection`).
pub(crate) fn move_content<T: LayoutTree>(
    t: &mut BoxTree<'_, T>,
    n: usize,
    out: &mut LayoutOutput,
    shift: f32,
) {
    if t.nodes[n].ifc {
        let children = t.nodes[n].children.clone();
        move_inline(t, &children, shift);
    } else {
        for c in t.nodes[n].children.clone() {
            move_box(t, c, shift);
        }
    }
    out.oof_candidates.translate(Point { x: 0.0, y: shift });
    let b = &mut out.baselines;
    b.first = b.first.map(|v| v + shift);
    b.last = b.last.map(|v| v + shift);
    let r = &mut out.scrollable_overflow_rect;
    if *r != Rect::ZERO {
        r.top += shift;
        r.bottom += shift;
    }
}

/// Сдвинуть бокс в потоке на `dy`; вынесенные стоят от содержащего блока по статическому месту
/// (сдвигается через кандидатов) или по своим сторонам.
fn move_box<T: LayoutTree>(t: &mut BoxTree<'_, T>, c: usize, dy: f32) {
    if !t.is_out_of_flow(c) {
        t.nodes[c].layout.location.y += dy;
    }
}

/// Сдвинуть содержимое строчного контекста: фрагменты строчных боксов и текста, отрезки текста,
/// атомарные и плавающие (их место — от корня контекста).
fn move_inline<T: LayoutTree>(t: &mut BoxTree<'_, T>, nodes: &[usize], dy: f32) {
    let d = lf(dy);
    for &c in nodes {
        let inline_box = match t.nodes[c].kind {
            Kind::Text { .. } | Kind::Break { .. } => true,
            Kind::Element { inline_box, .. } => inline_box,
            _ => false,
        };
        if !inline_box {
            move_box(t, c, dy);
            continue;
        }
        for fr in &mut t.nodes[c].fragments {
            fr.offset.top += d;
        }
        if let Some(nr) = t.runs.get_mut(&c) {
            for r in &mut nr.runs {
                r.baseline += d;
            }
        }
        let children = t.nodes[c].children.clone();
        move_inline(t, &children, dy);
    }
}

/// Записать раскладку ребёнка `c` и добавить его вклад в переполнение `overflow` родителя
/// шириной `parent_w` с рамкой `pb`; вынесенные потомки — в `candidates`.
#[allow(clippy::too_many_arguments)]
fn commit<T: LayoutTree>(
    t: &mut BoxTree<'_, T>,
    c: usize,
    mut p: Placed,
    parent_w: f32,
    pb: Rect<f32>,
    rtl: bool,
    perform: bool,
    overflow: &mut Rect<f32>,
    candidates: &mut OofCandidates,
) {
    let style = &t.nodes[c].style;
    let origin = Point {
        x: if rtl {
            parent_w - (p.location.x + p.size.width) - pb.right
        } else {
            p.location.x - pb.left
        },
        y: p.location.y - pb.top,
    };
    *overflow = unite(
        *overflow,
        overflow_contribution(origin, p.size, p.out.scrollable_overflow_rect, style, false),
    );
    if !perform {
        return;
    }
    let sb = |o: Overflow| {
        if o == Overflow::Scroll {
            style.scrollbar_width
        } else {
            0.0
        }
    };
    let layout = Layout {
        order: t.nodes[c].order.max(0) as u32,
        location: p.location,
        size: p.size,
        scrollable_overflow_rect: p.out.scrollable_overflow_rect,
        scrollbar_size: Size {
            width: sb(style.overflow.y),
            height: sb(style.overflow.x),
        },
        border: p.border,
        padding: p.padding,
        margin: p.margin,
    };
    let mut own = p.out.oof_candidates.take();
    own.translate(p.location);
    candidates.append(&mut own);
    t.set_unrounded_layout(NodeId::from(c), &layout);
}

/// Итог строки или секции для родителя: вынесенные потомки, для которых она содержащий
/// блок, размещаются здесь (`compute_oof_layout`), остальные идут выше.
fn container_output<T: LayoutTree>(
    t: &mut BoxTree<'_, T>,
    n: usize,
    size: Size<f32>,
    overflow: Rect<f32>,
    candidates: OofCandidates,
    perform: bool,
) -> LayoutOutput {
    let mut out = LayoutOutput {
        oof_candidates: candidates,
        oof_positioning_area: Some(OofPositioningArea {
            size,
            offset: Point::ZERO,
        }),
        ..LayoutOutput::from_sizes(size, overflow)
    };
    if perform {
        compute_oof_layout(t, NodeId::from(n), &mut out);
    }
    out
}

/// Раскладка бокса таблицы `n` (`TableLayoutAlgorithm::Layout`, `ComputeMinMaxSizes`,
/// `GenerateFragment`, `TableSectionLayoutAlgorithm`, `TableRowLayoutAlgorithm`).
pub(crate) fn compute<T: LayoutTree>(
    t: &mut BoxTree<'_, T>,
    n: usize,
    inputs: LayoutInput,
) -> LayoutOutput {
    let perform = inputs.run_mode == RunMode::PerformLayout;
    if inputs.run_mode == RunMode::ComputeSize
        && let Size {
            width: Some(width),
            height: Some(height),
        } = inputs.known_dimensions
    {
        return LayoutOutput::from_outer_size(Size { width, height });
    }
    let p = part_of(t, n).clone();
    let g = group(t, n);
    let pw = inputs.parent_size.width;
    let s = &t.nodes[n].style;
    let border = s.border.resolve_or_zero(pw, resolve);
    let padding = s.padding.resolve_or_zero(pw, resolve);
    let content_box = s.box_sizing == BoxSizing::ContentBox;
    let rtl = s.direction == Direction::Rtl;
    let bp = Rect {
        left: lf(border.left) + lf(padding.left),
        right: lf(border.right) + lf(padding.right),
        top: lf(border.top) + lf(padding.top),
        bottom: lf(border.bottom) + lf(padding.bottom),
    };
    let bp_inline = bp.left + bp.right;
    let bp_block = bp.top + bp.bottom;
    let spacing = (lf(p.spacing.0), lf(p.spacing.1));

    // Ширина таблицы и колонок.
    let cols = column_constraints(t, &g, p.fixed, spacing.0);
    let undist = undistributable(&cols, bp_inline, spacing.0);
    let cap = caption_min(t, &g, pw);
    let known_w = inputs.known_dimensions.width.map(lf);
    let assignable = match known_w {
        Some(w) => (w - undist).max(L::ZERO),
        None => {
            let avail = inputs.available_space.width;
            let intrinsic = !matches!(avail, AvailableSpace::Definite(_));
            let allow = !p.max_content_width && (!intrinsic || p.allow_percent_intrinsic);
            let mut gm = grid_inline_min_max(&cols, undist, p.fixed, allow);
            if intrinsic {
                gm.min = gm.min.max(cap);
                gm.max = gm.max.max(cap);
                if p.fixed && p.width.size.percent().is_some() {
                    gm.max = TABLE_MAX_INLINE_SIZE;
                }
            }
            let fit = match avail {
                AvailableSpace::Definite(a) => gm.min.max(gm.max.min(lf(a))),
                AvailableSpace::MinContent => gm.min,
                AvailableSpace::MaxContent => gm.max,
            };
            let mut used = if p.max_content_width {
                gm.max
            } else {
                table_len(p.width.size, pw, content_box, bp_inline).unwrap_or(fit)
            };
            if let Some(mx) = table_len(p.width.max, pw, content_box, bp_inline) {
                used = used.min(mx.max(gm.min));
            }
            if let Some(mn) = table_len(p.width.min, pw, content_box, bp_inline) {
                used = used.max(mn);
            }
            used = used.max(gm.min).max(cap);
            (used - undist).max(L::ZERO)
        }
    };
    let sizes = if cols.is_empty() {
        Vec::new()
    } else {
        sync_columns(assignable, p.fixed, &cols)
    };
    let (mut locs, has_collapsed) = locations(&cols, &sizes, spacing.0, false);
    let empty = locs.is_empty();
    let before_collapse = match locs.last() {
        None => {
            // `ComputeEmptyTableInlineSize`.
            if known_w.is_some() || p.width.size != Len::Auto || p.width.min != Len::Auto {
                assignable + undist
            } else if cap != L::ZERO {
                cap.max(bp_inline)
            } else if p.collapse {
                L::ZERO
            } else {
                assignable + bp_inline
            }
        }
        Some(l) => l.offset + l.size + bp_inline + spacing.0,
    };
    let width = match known_w {
        Some(w) => w,
        None if empty => before_collapse,
        None => {
            let (shrunk, _) = locations(&cols, &sizes, spacing.0, true);
            let l = shrunk.last().copied().unwrap_or_default();
            (l.offset + l.size + bp_inline + spacing.0).max(cap)
        }
    };
    let tw = f(width);
    if inputs.run_mode == RunMode::ComputeSize && inputs.axis == RequestedAxis::Horizontal {
        return LayoutOutput::from_outer_size(Size {
            width: tw,
            height: 0.0,
        });
    }

    // Подписи.
    let cap_mode = if perform {
        RunMode::PerformLayout
    } else {
        RunMode::ComputeSize
    };
    let caps: Vec<Cap> = g
        .captions
        .iter()
        .map(|&c| layout_caption(t, c, tw, cap_mode))
        .collect();

    // Высоты строк и секций (`ComputeRows`).
    let grid_w = before_collapse - bp_inline;
    let quirks = t.tree.quirks_mode() == QuirksMode::Quirks;
    let mut rd = compute_rows(t, &g, &locs, grid_w, spacing.1, quirks);
    let ph = inputs.parent_size.height;
    let css_height = match inputs.known_dimensions.height {
        Some(h) => lf(h),
        None => {
            let min = table_len(p.height.min, ph, content_box, bp_block);
            let base = table_len(p.height.size, ph, content_box, bp_block)
                .or_else(|| min.map(|_| bp_block));
            match base {
                None => INDEFINITE,
                Some(mut v) => {
                    if let Some(mx) = table_len(p.height.max, ph, content_box, bp_block) {
                        v = v.min(mx);
                    }
                    v.max(min.unwrap_or(bp_block))
                }
            }
        }
    };
    let mut minimal = L::ZERO;
    if css_height != INDEFINITE && !(quirks && g.sections.is_empty()) {
        minimal = css_height;
        let distributable = (css_height - bp_block).max(L::ZERO);
        if distributable > rd.total_min {
            distribute_to_sections(spacing.1, distributable, &mut rd.sections, &mut rd.rows);
        }
    }
    let n_rows = rd.rows.len();
    for row in &mut rd.rows {
        if !row.is_collapsed {
            continue;
        }
        if minimal != L::ZERO {
            minimal -= row.block_size;
            if n_rows > 1 {
                minimal -= spacing.1;
            }
        }
        row.block_size = L::ZERO;
    }
    if has_collapsed {
        locs = locations(&cols, &sizes, spacing.0, true).0;
    }

    // Фрагмент (`GenerateFragment`).
    let sp = if empty { (L::ZERO, L::ZERO) } else { spacing };
    let table_border = border;
    let mut overflow = Rect::ZERO;
    let mut candidates = OofCandidates::new();
    let mut y = L::ZERO;
    let place_caption = |t: &mut BoxTree<'_, T>,
                         c: Cap,
                         y: &mut L,
                         overflow: &mut Rect<f32>,
                         candidates: &mut OofCandidates| {
        *y += lf(c.margin.top);
        let x = if rtl {
            tw - c.margin.right - c.w
        } else {
            c.margin.left
        };
        let s = &t.nodes[c.node].style;
        let placed = Placed {
            location: Point { x, y: f(*y) },
            size: Size {
                width: c.w,
                height: c.h,
            },
            padding: s.padding.resolve_or_zero(Some(tw), resolve),
            border: s.border.resolve_or_zero(Some(tw), resolve),
            margin: c.margin,
            out: c.out,
        };
        *y += lf(c.h) + lf(c.margin.bottom);
        commit(
            t,
            c.node,
            placed,
            tw,
            table_border,
            rtl,
            perform,
            overflow,
            candidates,
        );
    };
    let (top_caps, bottom_caps): (Vec<Cap>, Vec<Cap>) = caps.into_iter().partition(|c| !c.bottom);
    for c in top_caps {
        place_caption(t, c, &mut y, &mut overflow, &mut candidates);
    }
    let section_x = bp.left + sp.0;
    let section_w = (width - bp_inline - sp.0 - sp.0).max(L::ZERO);
    let mut extent: Option<(L, L)> = None;
    let mut after_last = L::ZERO;
    // Блоковый размах непустых секций (`sections_bounding_box` в `ForAllSynthesizedFragments`).
    let mut sections_span: Option<(L, L)> = None;
    let mut first_baseline: Option<L> = None;
    let mut last_baseline: Option<L> = None;
    for (si, gs) in g.sections.iter().enumerate() {
        let mut new_extent = None;
        if extent.is_none() {
            new_extent = Some((y, y + bp.top));
            y += bp.top;
        }
        let childless_offset = y;
        y += sp.1;
        after_last = sp.1;
        if gs.rows.is_empty() {
            y = childless_offset;
        }
        let (out, h, baselines) = layout_section(
            t,
            si,
            gs,
            &rd,
            &locs,
            grid_w,
            section_w,
            sp,
            p.height.size != Len::Auto,
            perform,
        );
        if first_baseline.is_none() {
            first_baseline = baselines.0.map(|b| y + b);
        }
        if let Some(b) = baselines.1 {
            last_baseline = Some(y + b);
        }
        let placed = Placed {
            location: Point {
                x: f(section_x),
                y: f(y),
            },
            size: Size {
                width: f(section_w),
                height: f(h),
            },
            out,
            padding: Rect::ZERO,
            border: Rect::ZERO,
            margin: Rect::ZERO,
        };
        commit(
            t,
            gs.node,
            placed,
            tw,
            table_border,
            rtl,
            perform,
            &mut overflow,
            &mut candidates,
        );
        if section_w != L::ZERO && h != L::ZERO {
            sections_span =
                Some(sections_span.map_or((y, y + h), |(a, b)| (a.min(y), b.max(y + h))));
        }
        y += h;
        let e = extent.get_or_insert_with(|| new_extent.unwrap_or((y, y)));
        e.1 = y;
    }
    let (start, end) = extent.unwrap_or((y, y + bp.top));
    let end = end + after_last + bp.bottom;
    let grid = (end - start).max(minimal);
    y = start + grid;
    for c in bottom_caps {
        place_caption(t, c, &mut y, &mut overflow, &mut candidates);
    }
    let height = match inputs.known_dimensions.height {
        Some(h) => h,
        None => f(y.max(L::ZERO)),
    };
    if perform {
        for &c in &g.columns {
            t.set_unrounded_layout(NodeId::from(c), &Layout::with_order(0));
            for cc in t.nodes[c].children.clone() {
                t.set_unrounded_layout(NodeId::from(cc), &Layout::with_order(0));
            }
        }
        let decorations = if rtl { bp.right } else { bp.left } + spacing.0;
        place_columns(t, &g, &locs, sections_span, decorations, tw, rtl);
    }
    let size = Size { width: tw, height };
    LayoutOutput {
        size,
        scrollable_overflow_rect: overflow,
        baselines: Baselines {
            first: first_baseline.map(f),
            last: last_baseline.map(f),
        },
        top_margin: CollapsibleMarginSet::ZERO,
        bottom_margin: CollapsibleMarginSet::ZERO,
        margins_can_collapse_through: false,
        oof_candidates: candidates,
        oof_positioning_area: Some(OofPositioningArea {
            size: Size {
                width: tw - border.left - border.right,
                height: height - border.top - border.bottom,
            },
            offset: Point {
                x: border.left,
                y: border.top,
            },
        }),
    }
}

/// Колонка для `place_columns`: узел, начало, размах, родительская группа (смещение и ширина).
type Found = (usize, usize, usize, Option<(L, L)>);

/// Геометрия `col` и `colgroup`, которым Blink не даёт фрагментов (`ColumnGeometriesBuilder`,
/// `LayoutTableColumn::ForAllSynthesizedFragments`): по вложенности `VisitLayoutTableColumn`.
/// Прямоугольник — колонки по `locs` (отступ от первой колонки + начало таблицы `decorations`),
/// блок — размах непустых секций `sections` (нет секций — нулевая высота в нуле); `col` внутри
/// `colgroup` — относительно группы и по её ширине (блоковое смещение 0).
fn place_columns<T: LayoutTree>(
    t: &mut BoxTree<'_, T>,
    g: &Grouped,
    locs: &[Loc],
    sections: Option<(L, L)>,
    decorations: L,
    table_w: f32,
    rtl: bool,
) {
    let col_count = locs.len();
    if col_count == 0 {
        return;
    }
    let (top, block) = sections.map_or((L::ZERO, L::ZERO), |(a, b)| (a, b - a));
    let inline_of = |start: usize, span: usize| {
        let end = start + span - 1;
        (
            locs[start].offset - locs[0].offset,
            locs[end].offset + locs[end].size - locs[start].offset,
        )
    };
    // (узел, начало, размах, родительская группа: смещение и ширина).
    let mut found: Vec<Found> = Vec::new();
    let mut cur = 0;
    for &c in &g.columns {
        if cur >= col_count {
            break;
        }
        let q = part_of(t, c);
        if q.role == Role::Col {
            let span = q.span.min(col_count - cur);
            found.push((c, cur, span, None));
            cur += span;
            continue;
        }
        let start = cur;
        let children = kids(t, c, Role::Col);
        let own_span = q.span;
        if children.is_empty() {
            cur += own_span.min(col_count - cur);
        }
        let mut nested = Vec::new();
        for cc in children {
            let span = part_of(t, cc).span.min(col_count - cur);
            nested.push((cc, cur, span));
            cur += span;
            if cur >= col_count {
                break;
            }
        }
        if cur == start {
            continue;
        }
        let group = inline_of(start, cur - start);
        found.push((c, start, cur - start, None));
        for (cc, s, span) in nested {
            found.push((cc, s, span, Some(group)));
        }
    }
    for (node, start, span, parent) in found {
        let (offset, size) = inline_of(start, span);
        let (x, y) = match parent {
            Some((po, pw)) => {
                let rel = offset - po;
                (if rtl { pw - rel - size } else { rel }, L::ZERO)
            }
            None => {
                let x = decorations + offset;
                (if rtl { lf(table_w) - x - size } else { x }, top)
            }
        };
        let order = t.nodes[node].order.max(0) as u32;
        let mut layout = Layout::with_order(order);
        layout.location = Point { x: f(x), y: f(y) };
        layout.size = Size {
            width: f(size),
            height: f(block),
        };
        t.set_unrounded_layout(NodeId::from(node), &layout);
    }
}

/// Секция `si` (`TableSectionLayoutAlgorithm`): строки через `border-spacing`; высота, первая
/// и последняя базовые линии.
#[allow(clippy::too_many_arguments)]
fn layout_section<T: LayoutTree>(
    t: &mut BoxTree<'_, T>,
    si: usize,
    gs: &GSection,
    rd: &RowsData,
    locs: &[Loc],
    grid_w: L,
    section_w: L,
    sp: (L, L),
    height_specified: bool,
    perform: bool,
) -> (LayoutOutput, L, (Option<L>, Option<L>)) {
    let sec = &rd.sections[si];
    let mut overflow = Rect::ZERO;
    let mut candidates = OofCandidates::new();
    let mut offset = L::ZERO;
    let mut first_non_collapsed = true;
    let mut first = None;
    let mut last = None;
    for (ri, gr) in gs.rows.iter().enumerate() {
        let index = sec.start_row + ri;
        let row = &rd.rows[index];
        if !first_non_collapsed && !row.is_collapsed {
            offset += sp.1;
        }
        let baseline = row.baseline.unwrap_or_default();
        if first.is_none() {
            first = Some(offset + baseline);
        }
        last = Some(offset + baseline);
        let out = layout_row(
            t,
            gr,
            index,
            rd,
            locs,
            grid_w,
            section_w,
            sp,
            height_specified,
            perform,
        );
        let placed = Placed {
            location: Point {
                x: 0.0,
                y: f(offset),
            },
            size: Size {
                width: f(section_w),
                height: f(row.block_size),
            },
            out,
            padding: Rect::ZERO,
            border: Rect::ZERO,
            margin: Rect::ZERO,
        };
        commit(
            t,
            gr.node,
            placed,
            f(section_w),
            Rect::ZERO,
            false,
            perform,
            &mut overflow,
            &mut candidates,
        );
        offset += row.block_size;
        first_non_collapsed &= row.is_collapsed;
    }
    let h = if gs.rows.is_empty() {
        sec.block_size
    } else {
        offset
    };
    let size = Size {
        width: f(section_w),
        height: f(h),
    };
    let out = container_output(t, gs.node, size, overflow, candidates, perform);
    (out, h, (first, last))
}

/// Строка `index` (`TableRowLayoutAlgorithm`): ячейки по колонкам; при `perform` — их раскладка
/// с выравниванием содержимого (`FinalizeTableCellLayout`).
#[allow(clippy::too_many_arguments)]
fn layout_row<T: LayoutTree>(
    t: &mut BoxTree<'_, T>,
    gr: &GRow,
    index: usize,
    rd: &RowsData,
    locs: &[Loc],
    grid_w: L,
    row_w: L,
    sp: (L, L),
    height_specified: bool,
    perform: bool,
) -> LayoutOutput {
    let row = &rd.rows[index];
    let size = Size {
        width: f(row_w),
        height: f(row.block_size),
    };
    let mut overflow = Rect::ZERO;
    let mut candidates = OofCandidates::new();
    if !perform {
        return LayoutOutput::from_sizes(size, overflow);
    }
    let rtl = t.nodes[gr.node].style.direction == Direction::Rtl;
    let gw = f(grid_w);
    let row_baseline = row.baseline.unwrap_or_default();
    for k in 0..row.cell_count {
        let c = &rd.cells[row.start_cell + k];
        let w = span_width(locs, c.col, c.colspan);
        let x = locs.get(c.col).map_or(L::ZERO, |l| l.offset) - sp.0;
        let x = if rtl { row_w - x - w } else { x };
        // `ComputeCellBlockSize`.
        let mut h = L::ZERO;
        if !row.is_collapsed {
            for i in 0..c.rowspan {
                let r = &rd.rows[index + i];
                if r.is_collapsed {
                    continue;
                }
                h += r.block_size;
                if i != 0 {
                    h += sp.1;
                }
            }
        }
        let grown = h > c.h0;
        let indefinite = !(c.fixed_height || (grown && height_specified));
        if c.rowspan <= 1 {
            h = row.block_size;
        }
        let free = h - c.h0;
        let shift = match c.align {
            CellAlign::Start => L::ZERO,
            CellAlign::Baseline if c.has_inflow_children => row_baseline - c.b0,
            CellAlign::Baseline => L::ZERO,
            CellAlign::SafeCenter => free.max(L::ZERO) / 2,
            CellAlign::UnsafeCenter => free / 2,
            CellAlign::SafeEnd => free.max(L::ZERO),
            CellAlign::UnsafeEnd => free,
        };
        let id = NodeId::from(c.node);
        let style = &t.nodes[c.node].style;
        let padding = style.padding.resolve_or_zero(Some(gw), resolve);
        let border = style.border.resolve_or_zero(Some(gw), resolve);
        // Сдвиг не входит во входы кэша Taffy: при его смене прежняя раскладка недействительна.
        let part = t.nodes[c.node]
            .table
            .as_deref_mut()
            .expect("ячейка таблицы");
        if part.shift != f(shift) {
            part.shift = f(shift);
            t.cache_clear(id);
        }
        let (wf, hf) = (f(w), f(h));
        let out = t.compute_child_layout(
            id,
            LayoutInput {
                known_dimensions_are_definite: Size {
                    width: true,
                    height: !indefinite,
                },
                ..input(
                    RunMode::PerformLayout,
                    RequestedAxis::Both,
                    Size {
                        width: Some(wf),
                        height: Some(hf),
                    },
                    Size {
                        width: Some(gw),
                        height: None,
                    },
                    Size {
                        width: AvailableSpace::Definite(wf),
                        height: AvailableSpace::Definite(hf),
                    },
                )
            },
        );
        let placed = Placed {
            location: Point { x: f(x), y: 0.0 },
            size: Size {
                width: wf,
                height: hf,
            },
            out,
            padding,
            border,
            margin: Rect::ZERO,
        };
        commit(
            t,
            c.node,
            placed,
            f(row_w),
            Rect::ZERO,
            false,
            true,
            &mut overflow,
            &mut candidates,
        );
    }
    container_output(t, gr.node, size, overflow, candidates, true)
}
