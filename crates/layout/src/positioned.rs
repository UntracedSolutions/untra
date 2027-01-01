// Copyright 2021 The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.

//! Позиционирование: содержащий блок вынесенных боксов (Blink
//! `LayoutObject::ComputeIsFixedContainer`/`ComputeIsAbsoluteContainer`), стиль контейнера для
//! Taffy с этим решением, `offsetParent` (Blink `LayoutObject::OffsetParent`) и смещение
//! `position: sticky` от прокрутки (Blink `StickyPositionScrollingConstraints`).

use std::collections::HashMap;

use taffy::{
    ContainingBlockClaims, CoreStyle, Direction, GridContainerStyle, LayoutOutput, MaybeResolve,
    NodeId, OofCandidate, OofCandidates, OofPositioningArea, Point, Rect, ResolveOrZero, Size,
    Style, compute_oof_layout, compute_oof_layout_for_area,
};
use untra_css::{PropertyId as P, Sep, Value, ValueId as K};
use untra_style::ComputedStyle;

use crate::boxes::{BoxTree, Kind};
use crate::calc::resolve;
use crate::convert;
use crate::{
    Geom, Layout, LayoutTree, LayoutUnit, PhysicalOffset, PhysicalRect, PhysicalSize, ScrollState,
    is_body,
    scroll_shift,
};

/// Что из `will-change` влияет на содержащий блок (Blink `StyleWillChangeData`,
/// `WillChange::ApplyValue`): имена свойств, shorthand — по его longhand-ам.
#[derive(Default)]
struct WillChange {
    position: bool,
    contain: bool,
    filter: bool,
    backdrop_filter: bool,
    /// `has_any_transform_property`: `transform`, `perspective`, `transform-style`,
    /// `translate`, `scale`, `rotate`, `offset-path`, `offset-position`.
    any_transform: bool,
}

fn will_change(cs: &ComputedStyle) -> WillChange {
    let mut w = WillChange::default();
    let items: &[Value] = match cs.get(P::WillChange) {
        Some(Value::List(Sep::Comma | Sep::Space, v)) => v,
        None | Some(Value::Ident(K::Auto)) => return w,
        Some(v) => std::slice::from_ref(v),
    };
    for item in items {
        let name = match item {
            Value::CustomIdent(s) => s.to_ascii_lowercase(),
            Value::Ident(k) => k.name().to_owned(),
            _ => continue,
        };
        let Some(id) = P::from_name(&name) else {
            continue;
        };
        let id = id.resolve();
        let own = [id];
        let longhands = match id.longhands() {
            [] => &own[..],
            l => l,
        };
        for &l in longhands {
            match l {
                P::Position => w.position = true,
                P::Contain => w.contain = true,
                P::Filter => w.filter = true,
                P::BackdropFilter => w.backdrop_filter = true,
                P::Transform
                | P::Perspective
                | P::TransformStyle
                | P::Translate
                | P::Scale
                | P::Rotate
                | P::OffsetPath
                | P::OffsetPosition => w.any_transform = true,
                _ => {}
            }
        }
    }
    w
}

/// `will-change` с любым свойством преобразования.
pub(crate) fn will_transform(cs: &ComputedStyle) -> bool {
    will_change(cs).any_transform
}

/// Вычисленное значение задано и не `none` (`transform`, `filter`, `translate`…: пустой список
/// операций или отсутствие значения у Blink).
fn not_none(cs: &ComputedStyle, p: P) -> bool {
    !matches!(cs.get(p), None | Some(Value::Ident(K::None)))
}

/// Blink `ComputedStyle::HasTransformRelatedProperty` или вычисленный `transform-style:
/// preserve-3d`: `HasTransform` (`transform`, `offset-path`/`offset-position`, `translate`,
/// `rotate`, `scale`), `perspective`, `will-change` с любым свойством преобразования.
fn transform_related(cs: &ComputedStyle, w: &WillChange) -> bool {
    let offset_position = !matches!(
        cs.get(P::OffsetPosition),
        None | Some(Value::Ident(K::Auto | K::Normal))
    );
    [P::Transform, P::Translate, P::Rotate, P::Scale, P::OffsetPath, P::Perspective]
        .into_iter()
        .any(|p| not_none(cs, p))
        || offset_position
        || w.any_transform
        || matches!(cs.get(P::TransformStyle), Some(Value::Ident(K::Preserve3d)))
}

/// Сдерживание раскладки или отрисовки либо `will-change: contain`.
fn layout_or_paint_containment(cs: &ComputedStyle, w: &WillChange) -> bool {
    convert::layout_paint_containment(cs) != taffy::Contain::NONE
        || (w.contain && !convert::uncontained_table_part(cs))
}

/// Для каких вынесенных потомков бокс элемента со стилем `cs` — содержащий блок (Blink
/// `ComputeIsFixedContainer`, `ComputeIsAbsoluteContainer`). `inline_box` — строчный бокс (не
/// `LayoutBox`: преобразования и сдерживание к нему не применяются), `root` — корень документа
/// (`filter` и `backdrop-filter` не действуют).
pub(crate) fn claims(
    cs: &ComputedStyle,
    position: taffy::Position,
    inline_box: bool,
    root: bool,
) -> ContainingBlockClaims {
    let w = will_change(cs);
    let filter = !root
        && (not_none(cs, P::Filter)
            || w.filter
            || not_none(cs, P::BackdropFilter)
            || w.backdrop_filter);
    let fixed = filter
        || (!inline_box
            && (transform_related(cs, &w)
                || layout_or_paint_containment(cs, &w)));
    ContainingBlockClaims {
        absolute: fixed || position.is_positioned() || w.position,
        fixed,
    }
}

/// Прямоугольник содержащего блока строчного бокса (Blink
/// `OutOfFlowLayoutPart::AddInlineContainingBlockInfo`, геометрия — `InlineContainingBlockGeometry`
/// из `inline_containing_block_utils.cc`): начало — рамка первого фрагмента бокса (объединение
/// фрагментов на первой строке), конец — рамка последнего на непустой строке (`IsEmptyLineBox`);
/// от них отнимаются рамки бокса (поле отступа), при другом направлении, чем у контейнера, —
/// только блочные.
/// `start`/`end` — рамки фрагментов от рамки корня строчного контекста, `direction` — у корня,
/// `inline` — у строчного бокса, `border` — его рамки (сверху, справа, снизу, слева).
fn inline_containing_block(
    start: PhysicalRect,
    end: PhysicalRect,
    direction: Direction,
    inline: Direction,
    border: Rect<LayoutUnit>,
) -> PhysicalRect {
    let same = direction == inline;
    let (left, right) = if same {
        (border.left, border.right)
    } else {
        (LayoutUnit::ZERO, LayoutUnit::ZERO)
    };
    let top = start.offset.top + border.top;
    let height = (end.offset.top + end.size.height - border.bottom - top).clamp_negative_to_zero();
    // Размер по строчной оси не отрицательный; при нуле место — у начала строчной оси.
    let (x, width) = if direction == Direction::Rtl {
        let r = start.offset.left + start.size.width - right;
        let w = (r - (end.offset.left + left)).clamp_negative_to_zero();
        (r - w, w)
    } else {
        let x = start.offset.left + left;
        (x, (end.offset.left + end.size.width - right - x).clamp_negative_to_zero())
    };
    PhysicalRect {
        offset: PhysicalOffset { left: x, top },
        size: PhysicalSize { width, height },
    }
}

/// Строчные боксы корня строчного контекста `n`, которые — содержащий блок для вынесенных
/// (Blink `LayoutObject::Container`), в порядке документа; без фрагментов — нет.
fn inline_containers<T: LayoutTree>(t: &BoxTree<'_, T>, n: usize, out: &mut Vec<usize>) {
    for &c in &t.nodes[n].children {
        let node = &t.nodes[c];
        if let Kind::Element {
            inline_box: true, ..
        } = node.kind
        {
            if (node.claims.absolute || node.claims.fixed) && !node.fragments.is_empty() {
                out.push(c);
            }
            inline_containers(t, c, out);
        }
    }
}

/// Родитель каждого бокса поддерева `n` (корень контекста — без родителя).
fn parents<T: LayoutTree>(t: &BoxTree<'_, T>, n: usize, out: &mut HashMap<usize, usize>) {
    for &c in &t.nodes[n].children {
        out.insert(c, n);
        parents(t, c, out);
    }
}

/// Переполнение вынесенных из области строчного бокса (`r` — от начала области в системе
/// `inline`, как у Taffy) в систему корня `root`: сначала физические границы от левого края
/// области (в RTL отражение по ширине области), затем сдвиг области и отражение по ширине
/// области отступа корня.
fn root_overflow(
    r: Rect<f32>,
    cb: OofPositioningArea,
    inline: Direction,
    root: Direction,
    area: OofPositioningArea,
) -> Rect<f32> {
    let (mut left, mut right) = if inline == Direction::Rtl {
        (cb.size.width - r.right, cb.size.width - r.left)
    } else {
        (r.left, r.right)
    };
    left += cb.offset.x - area.offset.x;
    right += cb.offset.x - area.offset.x;
    if root == Direction::Rtl {
        (left, right) = (area.size.width - right, area.size.width - left);
    }
    let dy = cb.offset.y - area.offset.y;
    Rect {
        left,
        right,
        top: r.top + dy,
        bottom: r.bottom + dy,
    }
}

/// Вынесенные корня строчного контекста `n`, чей содержащий блок — строчный бокс: размещает их
/// Taffy по прямоугольнику бокса ([`inline_containing_block`]); остальные остаются в `out` для
/// содержащего блока выше. Содержащий блок кандидата — первый строчный бокс с фрагментами,
/// который для него содержащий, при подъёме по предкам (Blink `LayoutObject::Container`);
/// невзятые из размещённого бокса идут выше него. Размещённые — в списке.
fn claim_in_inline<T: LayoutTree>(
    t: &mut BoxTree<'_, T>,
    id: NodeId,
    out: &mut LayoutOutput,
    area: OofPositioningArea,
) -> Vec<NodeId> {
    let n = usize::from(id);
    let mut containers = Vec::new();
    inline_containers(t, n, &mut containers);
    let mut hoisted = Vec::new();
    if containers.is_empty() {
        return hoisted;
    }
    let mut parent = HashMap::new();
    parents(t, n, &mut parent);
    let direction = t.nodes[n].style.direction;
    // Кандидат и бокс, с родителя которого искать содержащий блок.
    let mut pending: Vec<(OofCandidate, usize)> = out
        .oof_candidates
        .take()
        .iter()
        .map(|&c| (c, usize::from(c.node)))
        .collect();
    let mut rest = OofCandidates::new();
    while !pending.is_empty() {
        let mut groups: Vec<(usize, Vec<OofCandidate>)> = Vec::new();
        for (c, from) in std::mem::take(&mut pending) {
            let mut a = parent.get(&from).copied();
            while let Some(x) = a {
                if containers.contains(&x) && t.nodes[x].claims.for_position(c.position) {
                    break;
                }
                a = parent.get(&x).copied();
            }
            match a {
                None => rest.push(c),
                Some(x) => match groups.iter_mut().find(|g| g.0 == x) {
                    Some(g) => g.1.push(c),
                    None => groups.push((x, vec![c])),
                },
            }
        }
        for (x, mine) in groups {
            let node = &t.nodes[x];
            let claims = node.claims;
            let b = node.style.border.resolve_or_zero(Some(0.0), resolve);
            let border = Rect {
                top: LayoutUnit::from_f32(b.top),
                right: LayoutUnit::from_f32(b.right),
                bottom: LayoutUnit::from_f32(b.bottom),
                left: LayoutUnit::from_f32(b.left),
            };
            let inline = node.style.direction;
            // Пустая строка (фрагмент нулевой высоты, не строка блока) конец не двигает.
            let first = node.fragments[0];
            let last = (0..node.fragments.len())
                .rev()
                .find(|i| {
                    node.fragments[*i].size.height != LayoutUnit::ZERO
                        || node.opaque.binary_search(i).is_ok()
                })
                .map_or(first, |i| node.fragments[i]);
            let cb = inline_containing_block(first, last, direction, inline, border);
            let cb_area = OofPositioningArea {
                size: Size {
                    width: cb.size.width.to_f32(),
                    height: cb.size.height.to_f32(),
                },
                offset: Point {
                    x: cb.offset.left.to_f32(),
                    y: cb.offset.top.to_f32(),
                },
            };
            let result = compute_oof_layout_for_area(t, id, &mine, cb_area, inline, claims);
            hoisted.extend(result.hoisted);
            pending.extend(result.unclaimed.iter().map(|&c| (c, x)));
            let r = root_overflow(result.scrollable_overflow_rect, cb_area, inline, direction, area);
            out.scrollable_overflow_rect = out.scrollable_overflow_rect.union(r);
        }
    }
    out.oof_candidates = rest;
    hoisted
}

/// Размещение вынесенных боксов бокса `id` (Taffy `compute_oof_layout`) с содержащим блоком —
/// строчным боксом его строчного контекста ([`claim_in_inline`]). Порядок размещённых — по
/// порядку кандидатов (порядок строки); невзятые из размещённого бокса идут за ним.
pub(crate) fn layout_oof<T: LayoutTree>(
    t: &mut BoxTree<'_, T>,
    id: NodeId,
    out: &mut LayoutOutput,
) {
    let n = usize::from(id);
    t.top_layer_static(n, out);
    let order: HashMap<usize, usize> = out
        .oof_candidates
        .iter()
        .enumerate()
        .map(|(i, c)| (usize::from(c.node), i))
        .collect();
    let inline = match out.oof_positioning_area {
        Some(area) if t.nodes[n].ifc && !out.oof_candidates.is_empty() => {
            claim_in_inline(t, id, out, area)
        }
        _ => Vec::new(),
    };
    compute_oof_layout(t, id, out);
    if !inline.is_empty() {
        let own = std::mem::take(&mut t.nodes[n].hoisted);
        let mut keyed = Vec::new();
        for list in [own, inline] {
            let mut key = 0;
            for c in list {
                key = order.get(&usize::from(c)).copied().unwrap_or(key);
                keyed.push((key, c));
            }
        }
        keyed.sort_by_key(|&(k, _)| k);
        t.nodes[n].hoisted = keyed.into_iter().map(|(_, c)| c).collect();
    }
}

/// Стиль контейнера для Taffy: `Style` бокса с его решением о содержащем блоке
/// ([`claims`]) вместо правила Taffy по умолчанию (только `position`).
#[derive(Clone, Copy)]
pub(crate) struct CbStyle<'a> {
    pub style: &'a Style,
    pub claims: ContainingBlockClaims,
}

impl CoreStyle for CbStyle<'_> {
    type CustomIdent = <Style as CoreStyle>::CustomIdent;

    fn box_generation_mode(&self) -> taffy::BoxGenerationMode {
        self.style.box_generation_mode()
    }
    fn is_block(&self) -> bool {
        self.style.is_block()
    }
    fn is_compressible_replaced(&self) -> bool {
        self.style.is_compressible_replaced()
    }
    fn is_replaced(&self) -> bool {
        CoreStyle::is_replaced(self.style)
    }
    fn box_sizing(&self) -> taffy::BoxSizing {
        self.style.box_sizing()
    }
    fn direction(&self) -> taffy::Direction {
        self.style.direction()
    }
    fn overflow(&self) -> taffy::Point<taffy::Overflow> {
        self.style.overflow()
    }
    fn scrollbar_width(&self) -> f32 {
        self.style.scrollbar_width()
    }
    fn scrollbar_height(&self) -> f32 {
        self.style.scrollbar_height()
    }
    fn position(&self) -> taffy::Position {
        self.style.position()
    }
    fn inset(&self) -> taffy::Rect<taffy::LengthPercentageAuto> {
        self.style.inset()
    }
    fn is_containing_block(&self) -> ContainingBlockClaims {
        self.claims
    }
    fn size(&self) -> taffy::Size<taffy::Dimension> {
        self.style.size()
    }
    fn min_size(&self) -> taffy::Size<taffy::LengthPercentageAuto> {
        self.style.min_size()
    }
    fn max_size(&self) -> taffy::Size<taffy::LengthPercentageAuto> {
        self.style.max_size()
    }
    fn aspect_ratio(&self) -> Option<f32> {
        self.style.aspect_ratio()
    }
    fn margin(&self) -> taffy::Rect<taffy::LengthPercentageAuto> {
        self.style.margin()
    }
    fn padding(&self) -> taffy::Rect<taffy::LengthPercentage> {
        self.style.padding()
    }
    fn border(&self) -> taffy::Rect<taffy::LengthPercentage> {
        self.style.border()
    }
    fn contain(&self) -> taffy::Contain {
        self.style.contain()
    }
}

impl GridContainerStyle for CbStyle<'_> {
    type Repetition<'b>
        = <Style as GridContainerStyle>::Repetition<'b>
    where
        Self: 'b;
    type TemplateTrackList<'b>
        = <Style as GridContainerStyle>::TemplateTrackList<'b>
    where
        Self: 'b;
    type AutoTrackList<'b>
        = <Style as GridContainerStyle>::AutoTrackList<'b>
    where
        Self: 'b;
    type TemplateLineNames<'b>
        = <Style as GridContainerStyle>::TemplateLineNames<'b>
    where
        Self: 'b;
    type GridTemplateAreas<'b>
        = <Style as GridContainerStyle>::GridTemplateAreas<'b>
    where
        Self: 'b;

    fn grid_template_rows(&self) -> Option<Self::TemplateTrackList<'_>> {
        self.style.grid_template_rows()
    }
    fn grid_template_columns(&self) -> Option<Self::TemplateTrackList<'_>> {
        self.style.grid_template_columns()
    }
    fn grid_auto_rows(&self) -> Self::AutoTrackList<'_> {
        self.style.grid_auto_rows()
    }
    fn grid_auto_columns(&self) -> Self::AutoTrackList<'_> {
        self.style.grid_auto_columns()
    }
    fn grid_template_areas(&self) -> Option<Self::GridTemplateAreas<'_>> {
        self.style.grid_template_areas()
    }
    fn grid_template_area_row_count(&self) -> u16 {
        self.style.grid_template_area_row_count()
    }
    fn grid_template_area_column_count(&self) -> u16 {
        self.style.grid_template_area_column_count()
    }
    fn grid_template_column_names(&self) -> Option<Self::TemplateLineNames<'_>> {
        self.style.grid_template_column_names()
    }
    fn grid_template_row_names(&self) -> Option<Self::TemplateLineNames<'_>> {
        self.style.grid_template_row_names()
    }
    fn grid_auto_flow(&self) -> taffy::GridAutoFlow {
        self.style.grid_auto_flow()
    }
    fn gap(&self) -> taffy::Size<taffy::LengthPercentage> {
        self.style.gap()
    }
    fn align_content(&self) -> taffy::AlignContent {
        self.style.align_content()
    }
    fn justify_content(&self) -> taffy::JustifyContent {
        self.style.justify_content()
    }
    fn align_items(&self) -> taffy::AlignItems {
        self.style.align_items()
    }
    fn justify_items(&self) -> taffy::AlignItems {
        self.style.justify_items()
    }
}

impl Layout {
    /// `offsetParent` (CSSOM View §7, Blink `LayoutObject::OffsetParent`): у корня и `body` —
    /// нет. Иначе подъём по предкам с боксом: у `fixed` (и у бокса внутри `fixed`-предка) —
    /// до содержащего блока `fixed` (`CanContainFixedPositionObjects`: преобразование,
    /// `filter`, сдерживание…), без такого — нет; у остальных — до содержащего блока
    /// `absolute` (`CanContainAbsolutePositionObjects`), HTML-элемента `body` или (у элемента со
    /// `position: static`) HTML-элемента `td`, `th`, `table`. «`body`» — любой HTML-элемент
    /// `body` (Blink `IsA<HTMLBodyElement>`), не только `document.body`.
    pub fn offset_parent<T: LayoutTree>(&self, tree: &T, el: u32) -> Option<u32> {
        // `br` — `LayoutBR`: не позиционирован (флаги позиции есть только у боксов).
        let (positioned, fixed) = match self.boxes.get(&el) {
            Some(g) => (g.positioned, g.fixed),
            None if self.breaks.contains_key(&el) => (false, false),
            None => return None,
        };
        if Some(el) == tree.document_element() || is_body(tree, el) {
            return None;
        }
        let mut in_fixed = fixed;
        let mut a = self.up(tree, el);
        while let Some(anc) = a {
            if let Some(ag) = self.boxes.get(&anc) {
                if in_fixed {
                    if ag.claims.fixed {
                        return Some(anc);
                    }
                } else {
                    let cell = !positioned
                        && tree.is_html_element(anc)
                        && matches!(tree.local_name(anc), "td" | "th" | "table");
                    if ag.claims.absolute || is_body(tree, anc) || cell {
                        return Some(anc);
                    }
                }
                in_fixed |= ag.fixed;
            }
            a = self.up(tree, anc);
        }
        None
    }
}

/// Отрезок на оси: начало и длина (Blink `BoxEdge`).
#[derive(Clone, Copy, Debug)]
struct Range {
    offset: LayoutUnit,
    size: LayoutUnit,
}

impl Range {
    fn of(r: PhysicalRect, horizontal: bool) -> Range {
        if horizontal {
            Range {
                offset: r.offset.left,
                size: r.size.width,
            }
        } else {
            Range {
                offset: r.offset.top,
                size: r.size.height,
            }
        }
    }

    fn end(self) -> LayoutUnit {
        self.offset + self.size
    }
}

/// Ограничения `sticky` по оси (Blink `StickyPositionScrollingConstraints::PerAxisData`):
/// отрезки — от начала поля отступа контейнера прокрутки этой оси, без прокрутки и смещений
/// `sticky`.
#[derive(Clone, Copy, Debug)]
struct StickyAxis {
    /// Контейнер прокрутки оси; `None` — окно.
    scroller: Option<u32>,
    /// Бокс внутри `fixed` в окне (Blink `is_fixed_to_view`): прокрутка окна его не сдвигает.
    fixed_to_view: bool,
    /// Поле отступа содержащего блока без его отступов и полей `sticky`-бокса.
    containing_block: Range,
    sticky_box: Range,
    /// Поле отступа контейнера прокрутки без отступов (Blink `ComputeStickyConstrainingRect`).
    constraining: Range,
    /// `top`/`left` и `bottom`/`right`; конечный уменьшен, если места на оба нет.
    min_inset: Option<LayoutUnit>,
    max_inset: Option<LayoutUnit>,
    /// `min_inset_for_get_computed_style`/`max_inset_for_get_computed_style`: до уменьшения
    /// конечного, если места на оба нет.
    min_style: Option<LayoutUnit>,
    max_style: Option<LayoutUnit>,
    /// Ближайший `sticky` в цепочке контейнеров от контейнера бокса до содержащего блока
    /// (Blink `FindNearestStickyLayerShiftingStickyBox`) и от содержащего блока до контейнера
    /// прокрутки (`FindNearestStickyLayerShiftingContainingBlock`).
    shifting_box: Option<u32>,
    shifting_containing_block: Option<u32>,
}

/// Ограничения `position: sticky` бокса со смещающими сторонами (Blink
/// `ComputeStickyPositionConstraints`): по осям, где заданы стороны.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Sticky {
    x: Option<StickyAxis>,
    y: Option<StickyAxis>,
    /// Ближайший `sticky`-предок в цепочке контейнеров: его смещение сдвигает и этот бокс.
    outer: Option<u32>,
}

impl Sticky {
    /// Вставки для `getComputedStyle` (Blink `StickyPositionScrollingConstraints::
    /// {Left,Top,Right,Bottom}InsetForGetComputedStyle`): `None` — нет данных оси или сторона `auto`.
    pub(crate) fn style_insets(&self) -> crate::UsedInsets {
        crate::UsedInsets {
            top: self.y.and_then(|a| a.min_style),
            bottom: self.y.and_then(|a| a.max_style),
            left: self.x.and_then(|a| a.min_style),
            right: self.x.and_then(|a| a.max_style),
        }
    }
}

/// Смещение `sticky` по оси и суммы с предками (Blink `sticky_offset`,
/// `total_sticky_box_sticky_offset`, `total_containing_block_sticky_offset`).
#[derive(Clone, Copy)]
struct Totals {
    own: LayoutUnit,
    sticky_box: LayoutUnit,
    containing_block: LayoutUnit,
}

/// Blink `MinimumValueForLength`: `auto` — нет значения.
fn inset(v: taffy::LengthPercentageAuto, base: LayoutUnit) -> Option<LayoutUnit> {
    v.maybe_resolve(Some(base.to_f32()), resolve)
        .map(LayoutUnit::from_f32)
}

/// `PhysicalRect::ContractEdges`.
fn contract(r: PhysicalRect, top: LayoutUnit, right: LayoutUnit, bottom: LayoutUnit, left: LayoutUnit) -> PhysicalRect {
    let mut r = r;
    r.offset.left += left;
    r.offset.top += top;
    r.size.width -= left + right;
    r.size.height -= top + bottom;
    r
}

impl Layout {
    /// Контейнер бокса `el` (Blink `LayoutObject::Container`): у `absolute`/`fixed` — его
    /// содержащий блок, у остальных — ближайший предок с боксом; `None` — окно.
    fn container_of<T: LayoutTree>(&self, tree: &T, el: u32) -> Option<u32> {
        let g = self.boxes.get(&el)?;
        let mut a = self.up(tree, el);
        while let Some(anc) = a {
            if let Some(ag) = self.boxes.get(&anc) {
                let claims = if g.fixed {
                    ag.claims.fixed
                } else if g.out_of_flow {
                    ag.claims.absolute
                } else {
                    true
                };
                if claims {
                    return Some(anc);
                }
            }
            a = self.up(tree, anc);
        }
        None
    }

    /// Первый `sticky` с ограничениями в цепочке контейнеров от `from` (включительно) до
    /// `below` (исключительно; `None` — до окна). Blink `FindFirstStickyContainer`.
    fn first_sticky<T: LayoutTree>(
        &self,
        tree: &T,
        from: Option<u32>,
        below: Option<u32>,
    ) -> Option<u32> {
        let mut a = from;
        while let Some(el) = a {
            if Some(el) == below {
                return None;
            }
            if self.sticky.contains_key(&el) {
                return Some(el);
            }
            a = self.container_of(tree, el);
        }
        None
    }

    /// Контейнер прокрутки, к которому `sticky`-бокс `g` прилипает по оси (Blink
    /// `FragmentBuilder::PropagateStickyDescendants`: ближайший, прокручивающий эту ось), и
    /// признак `is_fixed_to_view` для окна.
    fn sticky_scroller(&self, g: &Geom, horizontal: bool) -> (Option<u32>, bool) {
        let mut window = g.window_scrolled;
        let mut p = g.scroll_parent;
        while let Some(s) = p {
            let Some(sg) = self.boxes.get(&s) else { break };
            if (horizontal && sg.scrolls_x) || (!horizontal && sg.scrolls_y) {
                return (Some(s), false);
            }
            window = sg.window_scrolled;
            p = sg.scroll_parent;
        }
        (None, !window)
    }

    /// Ограничения `sticky`-бокса элемента `el` со стилем `style` (Blink
    /// `LayoutBoxModelObject::ComputeStickyPositionConstraints`); `None` — стороны все `auto`
    /// (Blink `HasStickyConstrainedPosition`). Предки `el` уже собраны.
    pub(crate) fn sticky_constraints<T: LayoutTree>(
        &self,
        tree: &T,
        el: u32,
        style: &Style,
        outer: Option<u32>,
    ) -> Option<Sticky> {
        let g = self.boxes.get(&el)?;
        let i = style.inset;
        let vertical = !i.top.is_auto() || !i.bottom.is_auto();
        let horizontal = !i.left.is_auto() || !i.right.is_auto();
        if !vertical && !horizontal {
            return None;
        }
        // Содержащий блок (`ContainingBlock`, без анонимных): ближайший предок с блочным боксом.
        let mut sticky_container = None;
        let mut a = self.up(tree, el);
        while let Some(anc) = a {
            if self.boxes.get(&anc).is_some_and(|ag| !ag.inline) {
                sticky_container = Some(anc);
                break;
            }
            a = self.up(tree, anc);
        }
        let container = self.container_of(tree, el);
        let viewport = PhysicalRect {
            offset: PhysicalOffset::default(),
            size: PhysicalSize {
                width: self.inner.width,
                height: self.inner.height,
            },
        };
        let axis = |horizontal: bool| -> StickyAxis {
            let (scroller, fixed_to_view) = self.sticky_scroller(g, horizontal);
            let sg = scroller.and_then(|s| self.boxes.get(&s));
            // Начало поля отступа контейнера прокрутки и `ComputeStickyConstrainingRect`.
            let (origin, constraining) = match sg {
                Some(sg) => {
                    let origin = sg.rect.offset
                        + PhysicalOffset {
                            left: sg.client_left(),
                            top: sg.client_top(),
                        };
                    let p = sg.padding;
                    let client = PhysicalRect {
                        offset: PhysicalOffset::default(),
                        size: sg.padding_box_size(),
                    };
                    (origin, contract(client, p.top, p.right, p.bottom, p.left))
                }
                None => (PhysicalOffset::default(), viewport),
            };
            let cg = sticky_container.and_then(|c| self.boxes.get(&c));
            let mut cb = match (cg, sg) {
                // Содержащий блок — сам контейнер прокрутки: его область прокрутки.
                (Some(cg), Some(sg)) if sticky_container == scroller => {
                    let client = sg.padding_box_size();
                    PhysicalRect {
                        offset: cg.origin.corner(client, sg.scroll_size),
                        size: sg.scroll_size,
                    }
                }
                (Some(cg), _) => PhysicalRect {
                    offset: cg.rect.offset
                        + PhysicalOffset {
                            left: cg.client_left(),
                            top: cg.client_top(),
                        }
                        - origin,
                    size: cg.padding_box_size(),
                },
                (None, _) => PhysicalRect {
                    offset: self.view_origin.corner(
                        PhysicalSize {
                            width: self.inner.width,
                            height: self.inner.height,
                        },
                        self.document_size,
                    ) - origin,
                    size: self.document_size,
                },
            };
            let mut content_width = self.inner.width;
            if let Some(cg) = cg {
                let p = cg.padding;
                cb = contract(cb, p.top, p.right, p.bottom, p.left);
                content_width = cg.padding_box_size().width - p.left - p.right;
            }
            // `LayoutIgnoreMarginsForSticky` выключен: поля бокса сужают область.
            let m = |v| inset(v, content_width).unwrap_or(LayoutUnit::ZERO);
            let margin = style.margin;
            cb = contract(
                cb,
                m(margin.top),
                m(margin.right),
                m(margin.bottom),
                m(margin.left),
            );
            let sticky_box = PhysicalRect {
                offset: g.rect.offset - origin,
                size: g.rect.size,
            };
            let constraining = Range::of(constraining, horizontal);
            let available = constraining.size;
            let (min, max) = if horizontal {
                (i.left, i.right)
            } else {
                (i.top, i.bottom)
            };
            let mut min_inset = inset(min, available);
            let mut max_inset = inset(max, available);
            let (min_style, max_style) = (min_inset, max_inset);
            let sticky_box = Range::of(sticky_box, horizontal);
            if let (Some(lo), Some(hi)) = (min_inset, max_inset) {
                let free = available - sticky_box.size - lo - hi;
                if free < LayoutUnit::ZERO {
                    let flipped = cg.map_or(self.view_origin, |cg| cg.flipped);
                    let flipped = if horizontal { flipped.right } else { flipped.bottom };
                    if flipped {
                        min_inset = Some(lo + free);
                    } else {
                        max_inset = Some(hi + free);
                    }
                }
            }
            StickyAxis {
                scroller,
                fixed_to_view,
                containing_block: Range::of(cb, horizontal),
                sticky_box,
                constraining,
                min_inset,
                max_inset,
                min_style,
                max_style,
                shifting_box: self.first_sticky(tree, container, sticky_container),
                shifting_containing_block: match sticky_container {
                    Some(_) => self.first_sticky(tree, sticky_container, scroller),
                    None => None,
                },
            }
        };
        Some(Sticky {
            x: horizontal.then(|| axis(true)),
            y: vertical.then(|| axis(false)),
            outer,
        })
    }

    /// Смещение `sticky` элемента `el` по оси при прокрутке `state` (Blink
    /// `PerAxisData::ComputeOffset`); `None` — у бокса нет ограничений по этой оси.
    fn sticky_axis(
        &self,
        state: &ScrollState,
        el: u32,
        horizontal: bool,
        memo: &mut HashMap<(u32, bool), Option<Totals>>,
    ) -> Option<Totals> {
        if let Some(t) = memo.get(&(el, horizontal)) {
            return *t;
        }
        let s = self.sticky.get(&el)?;
        let d = if horizontal { s.x } else { s.y };
        let t = d.map(|d| {
            let mut ancestor = |a: Option<u32>| {
                a.and_then(|a| self.sticky_axis(state, a, horizontal, memo))
            };
            let box_offset = ancestor(d.shifting_box).map_or(LayoutUnit::ZERO, |t| t.sticky_box);
            let cb_offset = ancestor(d.shifting_containing_block)
                .map_or(LayoutUnit::ZERO, |t| t.containing_block);
            let sticky_box = Range {
                offset: d.sticky_box.offset + box_offset + cb_offset,
                size: d.sticky_box.size,
            };
            let cb = Range {
                offset: d.containing_block.offset + cb_offset,
                size: d.containing_block.size,
            };
            let mut content = d.constraining;
            if !d.fixed_to_view {
                let o = match d.scroller {
                    Some(sc) => self.element_scroll(state, sc),
                    None => self.window_scroll(state),
                };
                let shift = scroll_shift(o);
                content.offset += if horizontal { shift.left } else { shift.top };
            }
            let mut moved = sticky_box.offset;
            if let Some(max) = d.max_inset {
                let limit = content.end() - max;
                let delta = (limit - sticky_box.end()).min(LayoutUnit::ZERO);
                let available = (cb.offset - sticky_box.offset).min(LayoutUnit::ZERO);
                moved += delta.max(available);
            }
            if let Some(min) = d.min_inset {
                let limit = content.offset + min;
                let delta = (limit - sticky_box.offset).max(LayoutUnit::ZERO);
                let available = (cb.end() - sticky_box.end()).max(LayoutUnit::ZERO);
                moved += delta.min(available);
            }
            let own = moved - sticky_box.offset;
            Totals {
                own,
                sticky_box: box_offset + own,
                containing_block: box_offset + cb_offset + own,
            }
        });
        memo.insert((el, horizontal), t);
        t
    }

    /// Собственное смещение `sticky`-бокса `el` (Blink `StickyPositionOffset`); не `sticky` или
    /// без ограничений — 0.
    fn own_sticky_offset(
        &self,
        state: &ScrollState,
        el: u32,
        memo: &mut HashMap<(u32, bool), Option<Totals>>,
    ) -> PhysicalOffset {
        let own = |t: Option<Totals>| t.map_or(LayoutUnit::ZERO, |t| t.own);
        PhysicalOffset {
            left: own(self.sticky_axis(state, el, true, memo)),
            top: own(self.sticky_axis(state, el, false, memo)),
        }
    }

    /// Сдвиг `sticky`-боксами цепочки от `sticky` (ближайший `sticky` в цепочке контейнеров,
    /// включая сам бокс) при прокрутке `state`.
    pub(crate) fn sticky_shift(&self, state: &ScrollState, sticky: Option<u32>) -> PhysicalOffset {
        let mut memo = HashMap::new();
        let mut shift = PhysicalOffset::default();
        let mut s = sticky;
        while let Some(el) = s {
            shift = shift + self.own_sticky_offset(state, el, &mut memo);
            s = self.sticky.get(&el).and_then(|st| st.outer);
        }
        shift
    }

    /// Смещение `position: sticky` элемента `el` при прокрутке `state` (Blink
    /// `LayoutBoxModelObject::StickyPositionOffset`); не `sticky`, без бокса или все стороны
    /// `auto` — 0.
    pub fn sticky_offset(&self, state: &ScrollState, el: u32) -> PhysicalOffset {
        self.own_sticky_offset(state, el, &mut HashMap::new())
    }

    /// `offsetLeft`/`offsetTop` при прокрутке `state` (Blink
    /// `LayoutBoxModelObject::AdjustedPositionRelativeTo`): [`offset_position`] и, если есть
    /// `offsetParent`, смещение `sticky` самого элемента ([`sticky_offset`]).
    ///
    /// [`offset_position`]: Layout::offset_position
    /// [`sticky_offset`]: Layout::sticky_offset
    pub fn offset_position_at<T: LayoutTree>(
        &self,
        tree: &T,
        state: &ScrollState,
        el: u32,
    ) -> PhysicalOffset {
        let base = self.offset_position(tree, el);
        if is_body(tree, el) || self.offset_parent(tree, el).is_none() {
            return base;
        }
        base + self.sticky_offset(state, el)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn style(set: &[(P, Value)]) -> ComputedStyle {
        let mut cs = (*ComputedStyle::initial()).clone();
        for (p, v) in set {
            cs.set(*p, v.clone());
        }
        cs
    }

    const STATIC: taffy::Position = taffy::Position::Static;

    fn frag(x: i32, y: i32, w: i32, h: i32) -> PhysicalRect {
        let u = LayoutUnit::from_int;
        PhysicalRect {
            offset: PhysicalOffset {
                left: u(x),
                top: u(y),
            },
            size: PhysicalSize {
                width: u(w),
                height: u(h),
            },
        }
    }

    fn edges(top: i32, right: i32, bottom: i32, left: i32) -> Rect<LayoutUnit> {
        let u = LayoutUnit::from_int;
        Rect {
            top: u(top),
            right: u(right),
            bottom: u(bottom),
            left: u(left),
        }
    }

    #[test]
    fn inline_cb_rtl_runs_between_start_right_and_end_left() {
        // Контейнер и бокс справа налево: от правого края первого фрагмента до левого
        // последнего, рамки — поля отступа.
        let r = inline_containing_block(
            frag(60, 0, 40, 20),
            frag(0, 20, 50, 20),
            Direction::Rtl,
            Direction::Rtl,
            edges(1, 2, 3, 4),
        );
        assert_eq!(r, frag(4, 1, 94, 36));
        // Фрагменты не перекрываются по горизонтали: размер — ноль у начала (справа).
        let r = inline_containing_block(
            frag(0, 0, 40, 20),
            frag(60, 20, 40, 20),
            Direction::Rtl,
            Direction::Rtl,
            edges(0, 0, 0, 0),
        );
        assert_eq!(r, frag(40, 0, 0, 40));
    }

    #[test]
    fn inline_cb_ignores_inline_borders_in_opposite_direction() {
        let r = inline_containing_block(
            frag(10, 0, 40, 20),
            frag(10, 0, 40, 20),
            Direction::Ltr,
            Direction::Rtl,
            edges(1, 2, 3, 4),
        );
        assert_eq!(r, frag(10, 1, 40, 16));
    }

    #[test]
    fn initial_style_claims_nothing() {
        let cs = style(&[]);
        assert_eq!(claims(&cs, STATIC, false, false), ContainingBlockClaims::NONE);
        let rel = claims(&cs, taffy::Position::Relative, false, false);
        assert_eq!(rel, ContainingBlockClaims { absolute: true, fixed: false });
    }

    #[test]
    fn transform_claims_fixed_only_on_boxes() {
        let t = Value::Function(K::TranslateX, vec![Value::Numeric(1.0, untra_css::Unit::Length("px"))]);
        let cs = style(&[(P::Transform, t)]);
        assert_eq!(claims(&cs, STATIC, false, false), ContainingBlockClaims::ALL);
        // Строчный бокс — не `LayoutBox`: преобразование содержащий блок не создаёт.
        assert_eq!(claims(&cs, STATIC, true, false), ContainingBlockClaims::NONE);
        // Корень: преобразование действует, `filter` — нет.
        assert_eq!(claims(&cs, STATIC, false, true), ContainingBlockClaims::ALL);
    }

    #[test]
    fn filter_claims_except_on_root() {
        let f = Value::Function(K::Blur, vec![Value::Numeric(1.0, untra_css::Unit::Length("px"))]);
        let cs = style(&[(P::Filter, f)]);
        assert_eq!(claims(&cs, STATIC, true, false), ContainingBlockClaims::ALL);
        assert_eq!(claims(&cs, STATIC, false, true), ContainingBlockClaims::NONE);
    }

    #[test]
    fn containment_and_content_visibility() {
        for k in [K::Layout, K::Paint, K::Strict, K::Content] {
            let cs = style(&[(P::Contain, Value::Ident(k))]);
            assert_eq!(claims(&cs, STATIC, false, false), ContainingBlockClaims::ALL);
            assert_eq!(claims(&cs, STATIC, true, false), ContainingBlockClaims::NONE);
        }
        let size = style(&[(P::Contain, Value::Ident(K::Size))]);
        assert_eq!(claims(&size, STATIC, false, false), ContainingBlockClaims::NONE);
        let cv = style(&[(P::ContentVisibility, Value::Ident(K::Auto))]);
        assert_eq!(claims(&cv, STATIC, false, false), ContainingBlockClaims::ALL);
        let row = style(&[
            (P::Contain, Value::Ident(K::Paint)),
            (P::Display, Value::Ident(K::TableRow)),
        ]);
        assert_eq!(claims(&row, STATIC, false, false), ContainingBlockClaims::NONE);
    }

    #[test]
    fn preserve_3d_and_will_change() {
        let p3d = style(&[(P::TransformStyle, Value::Ident(K::Preserve3d))]);
        assert_eq!(claims(&p3d, STATIC, false, false), ContainingBlockClaims::ALL);
        let list = |names: &[&str]| {
            Value::List(
                Sep::Comma,
                names.iter().map(|n| Value::CustomIdent((*n).into())).collect(),
            )
        };
        let wc = |names: &[&str]| style(&[(P::WillChange, list(names))]);
        let pos = ContainingBlockClaims { absolute: true, fixed: false };
        assert_eq!(claims(&wc(&["position"]), STATIC, false, false), pos);
        assert_eq!(claims(&wc(&["opacity", "Transform"]), STATIC, false, false), ContainingBlockClaims::ALL);
        // `offset` — shorthand: `offset-path`, `offset-position` среди longhand-ов.
        assert_eq!(claims(&wc(&["offset"]), STATIC, false, false), ContainingBlockClaims::ALL);
        assert_eq!(claims(&wc(&["contain"]), STATIC, false, false), ContainingBlockClaims::ALL);
        assert_eq!(claims(&wc(&["filter"]), STATIC, true, false), ContainingBlockClaims::ALL);
        assert_eq!(claims(&wc(&["opacity"]), STATIC, false, false), ContainingBlockClaims::NONE);
    }
}
