//! Внутренние размеры строки flex (Blink `FlexLayoutAlgorithm::ComputeMinMaxSizeOfRowContainer`).
//!
//! Taffy считает min-/max-content строки через «flex fractions», а ширину по месту
//! (`fit-content`) — суммой гипотетических размеров; Blink — суммой вкладов элементов с
//! правилом «cant_move». Здесь — алгоритм Blink; раскладка с найденной шириной — у Taffy.

use taffy::{
    AlignItemsKeyword, AvailableSpace, BoxSizing, ExpandedDimension, LayoutInput,
    LayoutOutput, LayoutPartialTree, LengthPercentageAuto, Line, MaybeMath, MaybeResolve, NodeId,
    Overflow, RequestedAxis, ResolveOrZero, RunMode, Size, SizingMode, Style,
    compute_flexbox_layout,
};

use crate::LayoutTree;
use crate::boxes::BoxTree;
use crate::calc::resolve;
use crate::convert::{self, Ratio};

/// Раскладка flex-контейнера: строке с неизвестной шириной — ширина по внутренним размерам Blink.
pub(crate) fn compute<T: LayoutTree>(
    t: &mut BoxTree<'_, T>,
    n: usize,
    mut inputs: LayoutInput,
) -> LayoutOutput {
    if inputs.known_dimensions.width.is_none()
        && let Some(w) = width(t, n, &inputs)
    {
        inputs.known_dimensions.width = Some(w);
    }
    let inner = inner_size(t, n, &inputs);
    let kids = t.nodes[n].children.clone();
    let mut saved = Vec::new();
    for c in kids {
        if t.is_out_of_flow(c) {
            continue;
        }
        let margins = h_margins(&t.nodes[c].style, inner.width);
        if let Some(r) = t.nodes[c].replaced.as_mut() {
            r.flex_width = inner.width.map(|w| (w - margins).max(0.0));
        } else if let Some(min) = ratio_auto_min(t, n, c, inner) {
            saved.push((c, t.nodes[c].style.min_size));
            let row = convert::is_row(t.nodes[n].style.flex_direction);
            let m = &mut t.nodes[c].style.min_size;
            if row {
                m.width = LengthPercentageAuto::length(min);
            } else {
                m.height = LengthPercentageAuto::length(min);
            }
            t.key_flex_min(c, Some(min));
        }
    }
    let out = compute_flexbox_layout(t, NodeId::from(n), inputs);
    for (c, min) in saved {
        t.nodes[c].style.min_size = min;
        t.key_flex_min(c, None);
    }
    out
}

/// Определённый размер содержимого контейнера (Blink `ChildAvailableSize`): заданный родителем
/// или стилем; `auto` — нет.
fn inner_size<T: LayoutTree>(t: &BoxTree<'_, T>, n: usize, i: &LayoutInput) -> Size<Option<f32>> {
    let s = &t.nodes[n].style;
    let pw = i.parent_size.width;
    let (bw, bh) = (inline_bp(s, pw), block_bp(s, pw));
    let own = |size, min: LengthPercentageAuto, max: LengthPercentageAuto, basis, bp| {
        if i.sizing_mode != SizingMode::InherentSize {
            return None;
        }
        border_len(s, size, basis, bp)
            .maybe_min(border_len(s, max.into(), basis, bp))
            .maybe_max(border_len(s, min.into(), basis, bp))
    };
    let w = i
        .known_dimensions
        .width
        .or_else(|| own(s.size.width, s.min_size.width, s.max_size.width, pw, bw));
    let h = i
        .known_dimensions
        .height
        .filter(|_| i.known_dimensions_are_definite.height)
        .or_else(|| {
            let (min, max) = (s.min_size.height, s.max_size.height);
            own(s.size.height, min, max, i.parent_size.height, bh)
        });
    Size {
        width: w.map(|w| (w - bw).max(0.0)),
        height: h.map(|h| (h - bh).max(0.0)),
    }
}

fn h_margins(s: &Style, basis: Option<f32>) -> f32 {
    let r = |m: LengthPercentageAuto| m.maybe_resolve(basis, resolve).unwrap_or(0.0);
    r(s.margin.left) + r(s.margin.right)
}

fn v_margins(s: &Style, basis: Option<f32>) -> f32 {
    let r = |m: LengthPercentageAuto| m.maybe_resolve(basis, resolve).unwrap_or(0.0);
    r(s.margin.top) + r(s.margin.bottom)
}

/// Элемент растянут поперёк определённой высоты или ширины контейнера без переноса (Blink
/// `WillChildCrossSizeBeContainerCrossSize`).
fn stretched<T: LayoutTree>(t: &BoxTree<'_, T>, n: usize, c: usize) -> bool {
    let (p, s) = (&t.nodes[n].style, &t.nodes[c].style);
    let align = s.align_self.unwrap_or(p.align_items);
    let (size, a, b) = if convert::is_row(p.flex_direction) {
        (s.size.height, s.margin.top, s.margin.bottom)
    } else {
        (s.size.width, s.margin.left, s.margin.right)
    };
    p.flex_wrap == taffy::FlexWrap::NoWrap
        && matches!(
            align.keyword,
            AlignItemsKeyword::Normal | AlignItemsKeyword::Stretch
        )
        && size.is_auto()
        && !a.is_auto()
        && !b.is_auto()
}

/// Автоминимум незамещаемого элемента с `aspect-ratio` для раскладки Taffy (в боксе
/// `box-sizing`): меньшее из заданного размера и большего из размера по соотношению
/// (`SizeType::kContent`) и по содержимому (`kIntrinsic`). `None` — решает Taffy: соотношения или
/// определённого поперечного размера нет, `min-*` задан, элемент прокручивается.
fn ratio_auto_min<T: LayoutTree>(
    t: &mut BoxTree<'_, T>,
    n: usize,
    c: usize,
    inner: Size<Option<f32>>,
) -> Option<f32> {
    let row = convert::is_row(t.nodes[n].style.flex_direction);
    let s = &t.nodes[c].style;
    s.aspect_ratio?;
    let (auto, ratio) = convert::aspect_ratio(crate::table::cs(t, c)?);
    let ratio = ratio?;
    let (overflow, min, max, size, basis) = if row {
        let (a, b) = (s.min_size.width, s.max_size.width);
        (s.overflow.x, a, b, s.size.width, inner.width)
    } else {
        let (a, b) = (s.min_size.height, s.max_size.height);
        (s.overflow.y, a, b, s.size.height, inner.height)
    };
    if !min.is_auto() || matches!(overflow, Overflow::Hidden | Overflow::Scroll) {
        return None;
    }
    let (bw, bh) = (inline_bp(s, inner.width), block_bp(s, inner.width));
    let (main_bp, cross_bp) = if row { (bw, bh) } else { (bh, bw) };
    let fill = stretched(t, n, c);
    let cross = if row {
        border_len(s, s.size.height, inner.height, bh)
            .or_else(|| Some(inner.height.filter(|_| fill)? - v_margins(s, inner.width)))
            .maybe_min(border_len(s, s.max_size.height.into(), inner.height, bh))
            .maybe_max(border_len(s, s.min_size.height.into(), inner.height, bh))
    } else {
        border_len(s, s.size.width, inner.width, bw)
            .or_else(|| Some(inner.width.filter(|_| fill)? - h_margins(s, inner.width)))
            .maybe_min(border_len(s, s.max_size.width.into(), inner.width, bw))
            .maybe_max(border_len(s, s.min_size.width.into(), inner.width, bw))
    }?
    .max(cross_bp);
    let border_box = s.box_sizing == BoxSizing::BorderBox;
    let by_ratio = if row {
        ratio.inline_size((main_bp, cross_bp), !auto && border_box, cross)
    } else {
        ratio.block_size((cross_bp, main_bp), !auto && border_box, cross)
    };
    let specified = border_len(s, size, basis, main_bp).unwrap_or(f32::INFINITY);
    let limit = border_len(s, max.into(), basis, main_bp);
    let content = if row {
        measure(t, c, AvailableSpace::MinContent, false, None)
    } else {
        t.compute_child_layout(
            NodeId::from(c),
            LayoutInput {
                run_mode: RunMode::ComputeSize,
                sizing_mode: SizingMode::ContentSize,
                axis: RequestedAxis::Vertical,
                known_dimensions: Size {
                    width: Some(cross),
                    height: None,
                },
                known_dimensions_are_definite: Size {
                    width: true,
                    height: true,
                },
                parent_size: Size {
                    width: inner.width,
                    height: None,
                },
                available_space: Size {
                    width: AvailableSpace::Definite(cross),
                    height: AvailableSpace::MinContent,
                },
                vertical_margins_are_collapsible: Line::FALSE,
            },
        )
        .size
        .height
    };
    let min = specified.min(content.max(by_ratio)).maybe_min(limit);
    Some(if border_box {
        min
    } else {
        (min - main_bp).max(0.0)
    })
}

/// Рамка и отступы по горизонтали; проценты — от `basis`.
fn inline_bp(s: &Style, basis: Option<f32>) -> f32 {
    let p = s.padding.resolve_or_zero(basis, resolve);
    let b = s.border.resolve_or_zero(basis, resolve);
    p.left + p.right + b.left + b.right
}

/// Место вертикальной полосы по инлайн-оси (Blink `ComputeScrollbarsForNonAnonymous`): у Taffy
/// оно есть при `Overflow::Scroll` по вертикали (`Bars::apply`).
fn inline_bar(s: &Style) -> f32 {
    if s.overflow.y == Overflow::Scroll {
        s.scrollbar_width
    } else {
        0.0
    }
}

/// Рамка и отступы по вертикали; проценты — от `basis` (ширины).
fn block_bp(s: &Style, basis: Option<f32>) -> f32 {
    let p = s.padding.resolve_or_zero(basis, resolve);
    let b = s.border.resolve_or_zero(basis, resolve);
    p.top + p.bottom + b.top + b.bottom
}

/// Длина размера в рамке бокса (`box-sizing`), если она определена без процентной базы
/// `basis` — иначе `None`.
fn border_len(s: &Style, d: taffy::Dimension, basis: Option<f32>, bp: f32) -> Option<f32> {
    let v = d.maybe_resolve(basis, resolve)?;
    Some(if s.box_sizing == BoxSizing::ContentBox {
        v + bp
    } else {
        v.max(bp)
    })
}

/// Ширина рамки flex-контейнера с неизвестной шириной или `None`, если её решает Taffy
/// (колонка с переносом, заданная ширина, `aspect-ratio` при определённой высоте,
/// `min-width` ≥ `max-width`).
fn width<T: LayoutTree>(t: &mut BoxTree<'_, T>, n: usize, inputs: &LayoutInput) -> Option<f32> {
    let s = &t.nodes[n].style;
    let column = !convert::is_row(s.flex_direction);
    if column && s.flex_wrap != taffy::FlexWrap::NoWrap {
        return None;
    }
    let pw = inputs.parent_size.width;
    let bp = inline_bp(s, pw);
    let inherent = inputs.sizing_mode == SizingMode::InherentSize;
    // `BlockNode::ComputeMinMaxSizes`: с соотношением и определённой высотой ширина — из неё
    // (переносит Taffy); иначе — алгоритм строки.
    if s.aspect_ratio.is_some()
        && (inputs.known_dimensions.height.is_some()
            || (inherent && {
                let bp_block = block_bp(s, pw);
                border_len(s, s.size.height, inputs.parent_size.height, bp_block).is_some()
            }))
    {
        return None;
    }
    let (min_w, max_w) = if inherent {
        (
            border_len(s, s.min_size.width.into(), pw, bp),
            border_len(s, s.max_size.width.into(), pw, bp),
        )
    } else {
        (None, None)
    };
    if inherent {
        if border_len(s, s.size.width, pw, bp).is_some() {
            return None;
        }
        if let (Some(a), Some(b)) = (min_w, max_w)
            && b <= a
        {
            return None;
        }
    }
    let keyword = if inherent {
        s.size.width.expand()
    } else {
        ExpandedDimension::Auto
    };
    // `sizes += BorderScrollbarPadding().InlineSum()`: место полосы (и `scrollbar-gutter`) — во
    // внутренних размерах; `both-edges` у начала строки уже в рамке (`Bars::reserve_start`).
    let bsp = bp + inline_bar(s);
    let (min, max) = if column {
        column_min_max(t, n, bsp)
    } else {
        let inner_height = inner_size(t, n, inputs).height;
        min_max(t, n, bsp, inner_height)
    };
    let w = match (keyword, inputs.available_space.width) {
        (ExpandedDimension::MinContent, _) | (_, AvailableSpace::MinContent) => min,
        (ExpandedDimension::MaxContent, _) | (_, AvailableSpace::MaxContent) => max,
        // `fit-content`: min(max-content, max(min-content, доступно)).
        (_, AvailableSpace::Definite(a)) => min.max(max.min(a)),
    };
    // `ClampSizeToMinAndMax`: max(min-width, min(max-width, размер)).
    Some(w.maybe_min(max_w).maybe_max(min_w).max(bp))
}

/// Вклад элемента (рамка) при ширине места `space`; `inherent` — с собственными
/// `width`/`min-width`/`max-width`; `height` — растянутая высота рамки, если определена.
fn measure<T: LayoutTree>(
    t: &mut BoxTree<'_, T>,
    c: usize,
    space: AvailableSpace,
    inherent: bool,
    height: Option<f32>,
) -> f32 {
    t.compute_child_layout(
        NodeId::from(c),
        LayoutInput {
            run_mode: RunMode::ComputeSize,
            sizing_mode: if inherent {
                SizingMode::InherentSize
            } else {
                SizingMode::ContentSize
            },
            axis: RequestedAxis::Horizontal,
            known_dimensions: Size {
                width: None,
                height,
            },
            known_dimensions_are_definite: Size {
                width: true,
                height: true,
            },
            parent_size: Size::NONE,
            available_space: Size {
                width: space,
                height: AvailableSpace::MaxContent,
            },
            vertical_margins_are_collapsible: Line::FALSE,
        },
    )
    .size
    .width
}

/// `ComputeMinMaxSizeOfRowContainer`: min- и max-content рамки строки flex. Процентная база
/// при внутренних размерах неопределённа: проценты отступов, полей, промежутков — 0.
fn min_max<T: LayoutTree>(
    t: &mut BoxTree<'_, T>,
    n: usize,
    bp: f32,
    inner_height: Option<f32>,
) -> (f32, f32) {
    let s = &t.nodes[n].style;
    let multi_line = s.flex_wrap != taffy::FlexWrap::NoWrap;
    let gap = s.gap.width.resolve_or_zero(None, resolve);
    let kids: Vec<usize> = t.nodes[n]
        .children
        .iter()
        .copied()
        .filter(|&c| !t.is_out_of_flow(c) && t.nodes[c].style.display != taffy::Display::None)
        .collect();
    let (mut min, mut max) = (0.0f32, 0.0f32);
    let mut largest_min = 0.0f32;
    for &c in &kids {
        // `BuildSpaceForIntrinsicInlineSize`: у замещаемого растянутая высота даёт ширину через
        // соотношение.
        let height = inner_height
            .filter(|_| t.nodes[c].replaced.is_some() && stretched(t, n, c))
            .map(|h| {
                let s = &t.nodes[c].style;
                let b = block_bp(s, None);
                (h - v_margins(s, None))
                    .maybe_min(border_len(s, s.max_size.height.into(), Some(h), b))
                    .maybe_max(border_len(s, s.min_size.height.into(), Some(h), b))
                    .max(b)
            });
        let min_c = measure(t, c, AvailableSpace::MinContent, true, height);
        let max_c = measure(t, c, AvailableSpace::MaxContent, true, height);
        let item = item(t, c);
        let margins = {
            let m = &t.nodes[c].style.margin;
            m.left.maybe_resolve(None, resolve).unwrap_or(0.0)
                + m.right.maybe_resolve(None, resolve).unwrap_or(0.0)
        };
        // «cant_move»: вклад не достижим растяжением или сжатием — берётся гипотетический
        // размер (только при определённой основе).
        let mut choose = |contribution: f32| match item.base {
            Some(base)
                if (contribution > base && item.grow == 0.0)
                    || (contribution < base && item.shrink == 0.0) =>
            {
                hypothetical(t, c, &item, base)
            }
            _ => contribution,
        };
        if multi_line {
            largest_min = largest_min.max(min_c + margins);
        } else {
            min += choose(min_c) + margins;
        }
        max += choose(max_c) + margins;
    }
    let gaps = gap * kids.len().saturating_sub(1) as f32;
    min += gaps;
    max += gaps;
    if multi_line {
        min = largest_min;
    }
    let max = max.max(min).max(0.0);
    let min = min.max(0.0);
    (min + bp, max + bp)
}

/// `FlexLayoutAlgorithm::ComputeMinMaxSizes` у колонки без переноса: наибольшие вклады
/// элементов (`ComputeMinAndMaxContentContribution`, с полями) — не размер по соотношению от
/// гипотетической высоты, как у Taffy.
fn column_min_max<T: LayoutTree>(t: &mut BoxTree<'_, T>, n: usize, bp: f32) -> (f32, f32) {
    let kids: Vec<usize> = t.nodes[n]
        .children
        .iter()
        .copied()
        .filter(|&c| !t.is_out_of_flow(c) && t.nodes[c].style.display != taffy::Display::None)
        .collect();
    let (mut min, mut max) = (0.0f32, 0.0f32);
    for c in kids {
        let margins = h_margins(&t.nodes[c].style, None);
        min = min.max(measure(t, c, AvailableSpace::MinContent, true, None) + margins);
        max = max.max(measure(t, c, AvailableSpace::MaxContent, true, None) + margins);
    }
    let max = max.max(min).max(0.0);
    (min.max(0.0) + bp, max + bp)
}

struct Item {
    grow: f32,
    shrink: f32,
    /// Основа flex (рамка), если определена без содержимого (`is_used_flex_basis_indefinite`).
    base: Option<f32>,
    bp: f32,
}

fn item<T: LayoutTree>(t: &BoxTree<'_, T>, c: usize) -> Item {
    let s = &t.nodes[c].style;
    let bp = inline_bp(s, None);
    let base = if s.flex_basis.is_auto() {
        border_len(s, s.size.width, None, bp)
    } else {
        border_len(s, s.flex_basis, None, bp)
    };
    Item {
        grow: s.flex_grow,
        shrink: s.flex_shrink,
        base,
        bp,
    }
}

/// Гипотетический размер (рамка): основа в пределах `min-width` (или автоминимума) и
/// `max-width` (`ClampSizeToMinAndMax`).
fn hypothetical<T: LayoutTree>(t: &mut BoxTree<'_, T>, c: usize, item: &Item, base: f32) -> f32 {
    let s = &t.nodes[c].style;
    let max = border_len(s, s.max_size.width.into(), None, item.bp);
    let min = if s.min_size.width.is_auto() {
        auto_min(t, c, item, base, max)
    } else {
        border_len(s, s.min_size.width.into(), None, item.bp)
    };
    base.maybe_min(max).maybe_max(min)
}

/// Автоминимум (CSS Flexbox §4.5, Blink `ShouldApplyAutoMinSize`): у прокручиваемого и со
/// сдерживанием размера — нет; иначе меньшее из заданного размера и min-content содержимого
/// (в пределах `max-width`).
fn auto_min<T: LayoutTree>(
    t: &mut BoxTree<'_, T>,
    c: usize,
    item: &Item,
    base: f32,
    max: Option<f32>,
) -> Option<f32> {
    let s = &t.nodes[c].style;
    if matches!(s.overflow.x, Overflow::Hidden | Overflow::Scroll) {
        return None;
    }
    let ratio = match crate::table::cs(t, c) {
        Some(cs) if convert::size_containment(cs).1 => return None,
        Some(cs) if !s.item_is_replaced => match convert::aspect_ratio(cs) {
            (auto, Some(r)) => Some((auto, r)),
            _ => None,
        },
        _ => None,
    };
    let specified = border_len(s, s.size.width, None, item.bp).unwrap_or(f32::INFINITY);
    // Blink: заданный размер не больше основы и сжатие запрещено — содержимое не меряется.
    if specified <= base && item.shrink == 0.0 {
        return Some(specified);
    }
    let mut content = measure(t, c, AvailableSpace::MinContent, false, None);
    // Незамещаемый с соотношением: не меньше ширины из определённой высоты (Blink
    // `ComputeMinMaxSizes(kContent)` — `InlineSizeFromAspectRatio`).
    if let Some((auto, r)) = ratio
        && let Some(w) = width_from_ratio(&t.nodes[c].style, auto, r, item.bp)
    {
        content = content.max(w);
    }
    Some(specified.min(content.maybe_min(max)))
}

/// `InlineSizeFromAspectRatio` от определённой высоты рамки (в пределах `min-height`/
/// `max-height`); `auto` в `aspect-ratio` — соотношение поля содержимого.
fn width_from_ratio(s: &Style, auto: bool, r: Ratio, bp: f32) -> Option<f32> {
    let bp_block = block_bp(s, None);
    let h = border_len(s, s.size.height, None, bp_block)?
        .maybe_min(border_len(s, s.max_size.height.into(), None, bp_block))
        .maybe_max(border_len(s, s.min_size.height.into(), None, bp_block));
    Some(r.inline_size(
        (bp, bp_block),
        !auto && s.box_sizing == BoxSizing::BorderBox,
        h,
    ))
}
