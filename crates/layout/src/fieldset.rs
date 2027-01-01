//! `fieldset` с показанной легендой (Blink `FieldsetLayoutAlgorithm`): легенда стоит на верхней
//! рамке, содержимое начинается под ней. Анонимного бокса содержимого нет — вместо него на время
//! раскладки содержимого увеличен верхний отступ.

use taffy::{
    AvailableSpace, BoxSizing, Dimension, Layout, LayoutInput, LayoutOutput, LayoutPartialTree,
    LengthPercentage, LengthPercentageAuto, MaybeResolve, NodeId, Overflow, Point, ResolveOrZero,
    RunMode, Size,
};

use crate::{LayoutTree, LayoutUnit};
use crate::boxes::BoxTree;
use crate::calc::resolve;
use crate::convert::{self, Align};

/// `ComputeLegendBlockAlignment`: доля свободного места перед легендой.
fn alignment(auto: (bool, bool), align: Align, rtl: bool) -> f32 {
    match auto {
        (true, true) => 0.5,
        (true, false) => 1.0,
        (false, true) => 0.0,
        _ => match align {
            Align::Center => 0.5,
            Align::Left if rtl => 1.0,
            Align::Right if !rtl => 1.0,
            _ => 0.0,
        },
    }
}

/// `LayoutUnit / 2`: свободное место кратно 1/64, половина — с отбрасыванием
/// (fieldset_layout_algorithm.cc:272, 306).
fn half(v: f32) -> f32 {
    (LayoutUnit::from_f32(v) / 2).to_f32()
}

/// Сдвиг `position: relative`: `left` раньше `right` (в `rtl` наоборот), `top` раньше `bottom`;
/// проценты — от ширины и высоты содержимого `fieldset`.
fn relative_offset(s: &taffy::Style, width: f32, height: Option<f32>, rtl: bool) -> Point<f32> {
    if s.position != taffy::Position::Relative {
        return Point { x: 0.0, y: 0.0 };
    }
    let l = s.inset.left.maybe_resolve(Some(width), resolve);
    let r = s.inset.right.maybe_resolve(Some(width), resolve);
    let t = s.inset.top.maybe_resolve(height, resolve);
    let b = s.inset.bottom.maybe_resolve(height, resolve);
    let x = if rtl {
        r.map(|v| -v).or(l)
    } else {
        l.or(r.map(|v| -v))
    };
    Point {
        x: x.unwrap_or(0.0),
        y: t.or(b.map(|v| -v)).unwrap_or(0.0),
    }
}

/// Раскладка `fieldset` `n` с легендой `legend` — одним из его детей.
pub(crate) fn compute<T: LayoutTree>(
    t: &mut BoxTree<'_, T>,
    n: usize,
    legend: usize,
    i: LayoutInput,
) -> LayoutOutput {
    let kids = std::mem::take(&mut t.nodes[n].children);
    let rest: Vec<usize> = kids.iter().copied().filter(|&c| c != legend).collect();
    let saved = t.nodes[n].style.clone();
    let padding = saved.padding.resolve_or_zero(i.parent_size.width, resolve);
    let border = saved.border.resolve_or_zero(i.parent_size.width, resolve);
    let bp = (padding + border).sum_axes();

    // `ComputeMinMaxSizes`: наибольшая из ширин содержимого и легенды.
    let width = i.known_dimensions.width.unwrap_or_else(|| {
        let measure = LayoutInput {
            run_mode: RunMode::ComputeSize,
            ..i
        };
        t.nodes[n].children = rest.clone();
        let content = t.contents(n, measure, None).size.width;
        t.nodes[n].children = vec![legend];
        t.nodes[n].style.display = taffy::Display::FlowRoot;
        let own = t.contents(n, measure, None).size.width;
        t.nodes[n].style.display = saved.display;
        content.max(own)
    });
    let inner = (width - bp.width).max(0.0);

    // `LayoutLegend`: поле до рамки легенды в её место по блоку не входит.
    let basis = Size {
        width: Some(inner),
        height: None,
    };
    let mut l = t.size_child(legend, AvailableSpace::Definite(inner), basis, i.run_mode);
    let y = half((border.top - l.out.size.height).max(0.0));
    let extra = (y + l.out.size.height + l.margin.bottom - border.top).max(0.0);

    // Легенда отнимает место у содержимого заданной высоты и увеличивает наименьшую высоту.
    let add = if saved.box_sizing == BoxSizing::ContentBox {
        bp.height
    } else {
        0.0
    };
    let floor = bp.height + extra;
    let length = |d: Dimension| {
        let v = d.maybe_resolve(i.parent_size.height, resolve)?;
        Some(if add > 0.0 {
            (v + add - floor).max(0.0)
        } else {
            v.max(floor)
        })
    };
    let s = &mut t.nodes[n].style;
    if let Some(v) = length(s.size.height) {
        s.size.height = Dimension::length(v);
    }
    if let Some(v) = length(s.min_size.height.into()) {
        s.min_size.height = LengthPercentageAuto::length(v);
    }
    if let Some(v) = length(s.max_size.height.into()) {
        s.max_size.height = LengthPercentageAuto::length(v);
    }
    s.padding.top = LengthPercentage::length(padding.top + extra);
    t.nodes[n].children = rest;
    let mut known = i.known_dimensions;
    known.width = Some(width);
    known.height = known.height.map(|h| h.max(floor));
    let mut out = t.contents(
        n,
        LayoutInput {
            known_dimensions: known,
            ..i
        },
        None,
    );
    t.nodes[n].children = kids;
    t.nodes[n].style = saved;
    if i.run_mode != RunMode::PerformLayout {
        return out;
    }

    let rtl = t.nodes[n].style.direction == taffy::Direction::Rtl;
    let style = &t.nodes[legend].style;
    let (start, end) = if rtl {
        (style.margin.right, style.margin.left)
    } else {
        (style.margin.left, style.margin.right)
    };
    let (m_start, m_end) = if rtl {
        (l.margin.right, l.margin.left)
    } else {
        (l.margin.left, l.margin.right)
    };
    let at = alignment(
        (start.is_auto(), end.is_auto()),
        convert::text_align(t.cs(legend)),
        rtl,
    );
    let free = (inner - l.out.size.width).max(0.0);
    let mut x = m_start;
    if at == 0.5 {
        x += half(free);
    } else if at == 1.0 && free > 0.0 {
        x += free - m_end;
    }
    let x = if rtl {
        width - border.right - padding.right - x - l.out.size.width
    } else {
        border.left + padding.left + x
    };
    // Сдвиг `position: relative` (`ComputeRelativeOffsetForBoxFragment`) — от места легенды.
    let shift = relative_offset(style, inner, i.known_dimensions.height, rtl);
    let location = Point {
        x: x + shift.x,
        y: y + shift.y,
    };
    let bar = |o: Overflow| {
        if o == Overflow::Scroll {
            style.scrollbar_width
        } else {
            0.0
        }
    };
    let layout = Layout {
        order: 0,
        location,
        size: l.out.size,
        scrollable_overflow_rect: l.out.scrollable_overflow_rect,
        scrollbar_size: Size {
            width: bar(style.overflow.y),
            height: bar(style.overflow.x),
        },
        border: style.border.resolve_or_zero(Some(inner), resolve),
        padding: style.padding.resolve_or_zero(Some(inner), resolve),
        margin: l.margin,
    };
    let mut own = l.out.oof_candidates.take();
    own.translate(location);
    out.oof_candidates.append(&mut own);
    t.set_unrounded_layout(NodeId::from(legend), &layout);
    out
}
