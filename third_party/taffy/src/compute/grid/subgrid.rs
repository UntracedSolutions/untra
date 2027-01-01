//! UNTRA: subgrid (CSS Grid 2 §9), ported from Blink 157 `core/layout/grid`
//! (Copyright 2020 The Chromium Authors, BSD-style license):
//! - the items of a subgrid take part in sizing the parent's tracks in the subgridded axes, the
//!   subgrid itself does not (grid_layout_utils.cc:786 `BuildGridSizingSubtree`,
//!   `AppendSubgriddedItems`; grid_item.cc:272);
//! - their contributions include the subgrid's extra margins (grid_track_collection.cc:558
//!   `StartExtraMargin`, :564 `EndExtraMargin`; grid_layout_algorithm.cc:723), and a subgrid
//!   spanning intrinsic tracks makes room for its edge margins (grid_layout_utils.cc:1283
//!   `AccommodateSubgridExtraMargins`);
//! - the subgrid lays out on the parent's tracks shifted by its margin, border, scrollbar and
//!   padding and by the gap difference (grid_track_collection.cc:626 `CreateSubgridTrackCollection`);
//!   a `normal` gap is the parent's (grid_track_sizing_algorithm.cc:156 `CalculateGutterSize`);
//! - the explicit grid in a subgridded axis is the subgrid's span (grid_line_resolver.cc:530), the
//!   clamping of the items into it is in `placement.rs`, the inherited names are in `subgrid_names.rs`.
//!
//! Columns are sized before rows, so the items of subgrids are appended twice: for the columns with
//! nothing but the definite track sizes known, and for the rows with the columns of every level known.
use super::subgrid_names::{inherit_areas, AreaMap, AxisLineNames, GridNames};
use super::types::{GridItem, GridTrack, TrackCounts};
use super::{place_children, size_grid_tracks, AutoRepeatStrategy, OriginZeroLine};
use crate::compute::common::alignment::{apply_alignment_fallback, compute_alignment_offset};
use crate::geometry::{AbsoluteAxis, AbstractAxis, InBothAbsAxis, Line, Point, Rect, Size};
use crate::style::{
    AlignContent, AlignItems, AlignItemsKeyword, AvailableSpace, CoreStyle, Dimension, GridContainerStyle, GridItemStyle,
    LengthPercentage, LengthPercentageAuto, MaxTrackSizingFunction, MinTrackSizingFunction, Overflow,
};
use crate::tree::{LayoutGridContainer, LayoutInput, LayoutPartialTreeExt, NodeId, RequestedAxis, RunMode, SizingMode};
use crate::util::sys::{abs, f32_max, floor, Arc, Map, Vec};
use crate::util::{MaybeMath, ResolveOrZero};
use core::cell::RefCell;
use core::ops::Range;

/// A track handed by a parent grid to its subgrid
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct SubgridTrack {
    /// The size of the subgrid's track
    size: f32,
    /// An empty `auto-fit` track of the parent
    collapsed: bool,
    /// The baseline of the parent's items in this row, from the top of the subgrid's one ([`GridTrack::baseline`])
    baseline: f32,
}

/// The geometry of one subgridded axis, handed by a parent grid to its subgrid
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SubgridAxisGeometry {
    /// The subgrid's span in the parent
    pub(super) span: u16,
    /// The subgrid's tracks (the parent's tracks in its area, less the subgrid's margin, border,
    /// scrollbar and padding at the edges and half the gap difference inside), in the subgrid's
    /// direction. `None`: the parent's tracks are not sized yet, `auto` tracks stand for them
    tracks: Option<Vec<SubgridTrack>>,
    /// The subgrid's gutter between its tracks
    gap: f32,
    /// The subgrid's own line names merged with the parent's
    pub(super) names: Arc<AxisLineNames>,
}

/// The geometry handed by a parent grid to its subgrid, per subgridded axis
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SubgridGeometry {
    /// Columns, if the subgrid is subgridded in the horizontal axis
    pub(super) columns: Option<SubgridAxisGeometry>,
    /// Rows, if the subgrid is subgridded in the vertical axis
    pub(super) rows: Option<SubgridAxisGeometry>,
    /// The subgrid's own areas merged with the parent's
    pub(super) areas: Arc<AreaMap>,
}

impl SubgridAxisGeometry {
    /// Whether the parent's tracks are sized, and so are the subgrid's
    pub(super) fn is_sized(&self) -> bool {
        self.tracks.is_some()
    }
}

impl SubgridGeometry {
    /// The geometry of `axis`, if it is subgridded
    pub(super) fn axis(&self, axis: AbsoluteAxis) -> Option<&SubgridAxisGeometry> {
        match axis {
            AbsoluteAxis::Horizontal => self.columns.as_ref(),
            AbsoluteAxis::Vertical => self.rows.as_ref(),
        }
    }

    /// The subgridded axes
    pub(super) fn axes(&self) -> InBothAbsAxis<bool> {
        InBothAbsAxis { horizontal: self.columns.is_some(), vertical: self.rows.is_some() }
    }
}

/// Half of a gap difference in Blink's `LayoutUnit`: a multiple of 1/64, truncated towards zero
fn half_gap_delta(delta: f32) -> f32 {
    let half = floor(abs(delta) * 32.0) / 64.0;
    if delta < 0.0 {
        -half
    } else {
        half
    }
}

/// Accumulated extra margins of a grid in one axis (Blink `GridLayoutTrackCollection`
/// `accumulated_start_extra_margin_`, `accumulated_end_extra_margin_`, `accumulated_gutter_size_delta_`)
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct ExtraMargins {
    /// At the start edge
    start: f32,
    /// At the end edge
    end: f32,
    /// Sum of the gap differences of the nested subgrids
    gutter_delta: f32,
}

impl ExtraMargins {
    /// Blink `StartExtraMargin(set_index)`: the edge margin at the first line, else half the gap delta
    fn at_start(&self, line: u16) -> f32 {
        if line == 0 {
            self.start
        } else {
            half_gap_delta(self.gutter_delta)
        }
    }

    /// Blink `EndExtraMargin(set_index)`: the edge margin at the last line, else half the gap delta
    fn at_end(&self, line: u16, last_line: u16) -> f32 {
        if line < last_line {
            half_gap_delta(self.gutter_delta)
        } else {
            self.end
        }
    }
}

/// Set the `axis` component
pub(super) fn set<T>(v: &mut InBothAbsAxis<T>, axis: AbsoluteAxis, value: T) {
    match axis {
        AbsoluteAxis::Horizontal => v.horizontal = value,
        AbsoluteAxis::Vertical => v.vertical = value,
    }
}

/// The item's placement in `axis`
fn line_mut(item: &mut GridItem, axis: AbsoluteAxis) -> &mut Line<OriginZeroLine> {
    match axis {
        AbsoluteAxis::Horizontal => &mut item.column,
        AbsoluteAxis::Vertical => &mut item.row,
    }
}

/// The abstract axis of an absolute axis (the grid algorithm works in the container's axes)
fn abstract_axis(axis: AbsoluteAxis) -> AbstractAxis {
    match axis {
        AbsoluteAxis::Horizontal => AbstractAxis::Inline,
        AbsoluteAxis::Vertical => AbstractAxis::Block,
    }
}

/// Mark an item that is a subgrid of the grid being laid out (Blink grid_item.cc:272): it does not
/// take part in sizing its subgridded axes, and in them it is stretched, its preferred, min and
/// max sizes are ignored and `auto` margins are zero (css-grid-2 §9 "the subgrid is always stretched
/// in its subgridded dimensions")
pub(super) fn mark_subgrid(item: &mut GridItem, axes: Point<bool>) {
    item.subgrid = InBothAbsAxis { horizontal: axes.x, vertical: axes.y };
    item.considered_for_sizing = InBothAbsAxis { horizontal: !axes.x, vertical: !axes.y };
    let fixed = |margin: &mut LengthPercentageAuto| {
        if margin.is_auto() {
            *margin = LengthPercentageAuto::length(0.0);
        }
    };
    if axes.x {
        item.justify_self = AlignItems::STRETCH;
        item.size.width = Dimension::auto();
        item.min_size.width = LengthPercentageAuto::auto();
        item.max_size.width = LengthPercentageAuto::auto();
        fixed(&mut item.margin.left);
        fixed(&mut item.margin.right);
    }
    if axes.y {
        item.align_self = AlignItems::STRETCH;
        item.size.height = Dimension::auto();
        item.min_size.height = LengthPercentageAuto::auto();
        item.max_size.height = LengthPercentageAuto::auto();
        fixed(&mut item.margin.top);
        fixed(&mut item.margin.bottom);
    }
}

/// Drop the components of the subgridded axes: the preferred, min and max sizes do not apply there
pub(super) fn without_subgridded<T>(size: Size<Option<T>>, axes: InBothAbsAxis<bool>) -> Size<Option<T>> {
    Size { width: size.width.filter(|_| !axes.horizontal), height: size.height.filter(|_| !axes.vertical) }
}

/// The border-box size of a subgrid: `stretched` (its area less its margins) in the subgridded axes, in
/// the other one `size`, `stretched` if `stretch`, or what the aspect ratio transfers to it
pub(super) fn subgrid_size(
    size: Size<Option<f32>>,
    stretched: Size<Option<f32>>,
    box_sizing_adjustment: Size<f32>,
    aspect_ratio: Option<f32>,
    axes: InBothAbsAxis<bool>,
    stretch: InBothAbsAxis<bool>,
) -> Size<Option<f32>> {
    let own = |size: Option<f32>, stretched: Option<f32>, stretch: bool| size.or(stretched.filter(|_| stretch));
    let fill = |size: Size<Option<f32>>| Size {
        width: if axes.horizontal { stretched.width } else { own(size.width, stretched.width, stretch.horizontal) },
        height: if axes.vertical { stretched.height } else { own(size.height, stretched.height, stretch.vertical) },
    };
    let transferred = fill(size)
        .maybe_sub(box_sizing_adjustment)
        .maybe_apply_aspect_ratio(aspect_ratio)
        .maybe_add(box_sizing_adjustment);
    fill(transferred)
}

/// Build the tracks of a subgridded axis from the geometry handed down by the parent
pub(super) fn subgrid_tracks(tracks: &mut Vec<GridTrack>, geometry: &SubgridAxisGeometry) {
    let fixed = |size: f32| {
        GridTrack::new(
            MinTrackSizingFunction::from(LengthPercentage::length(size)),
            MaxTrackSizingFunction::from(LengthPercentage::length(size)),
        )
    };
    tracks.clear();
    tracks.push(GridTrack::gutter(LengthPercentage::length(0.0)));
    let mut after_track = false;
    for index in 0..geometry.span as usize {
        let track = geometry.tracks.as_ref().map(|tracks| tracks[index]);
        let collapsed = track.is_some_and(|track| track.collapsed);
        if index > 0 {
            // There is a gutter between two tracks that are not collapsed
            let mut gutter = GridTrack::gutter(LengthPercentage::length(geometry.gap));
            if collapsed || !after_track {
                gutter.collapse();
            }
            tracks.push(gutter);
        }
        after_track |= !collapsed;
        let mut track = match track {
            Some(SubgridTrack { size, baseline, .. }) => {
                GridTrack { baseline, ..fixed(size) }
            }
            None => GridTrack::new(MinTrackSizingFunction::auto(), MaxTrackSizingFunction::auto()),
        };
        if collapsed {
            track.collapse();
        }
        tracks.push(track);
    }
    tracks.push(GridTrack::gutter(LengthPercentage::length(0.0)));
    tracks.first_mut().unwrap().collapse();
    tracks.last_mut().unwrap().collapse();
}

/// Whether the rows of a grid may have items to align by their baselines among those of its subgrid `node`
fn aligns_baselines<Tree: LayoutGridContainer>(tree: &Tree, node: NodeId) -> bool {
    let align_items = tree.get_grid_container_style(node).align_items();
    tree.child_ids(node).any(|child| {
        let style = tree.get_grid_child_style(child);
        if style.subgrid_axes().y {
            aligns_baselines(tree, child)
        } else {
            style.align_self().unwrap_or(align_items).keyword == AlignItemsKeyword::Baseline
        }
    })
}

/// The resolved margin, border, scrollbar and padding of a subgrid in the area of `area` size, and its
/// gap in each axis (`None`: `normal`)
fn subgrid_box<Tree: LayoutGridContainer>(
    tree: &Tree,
    item: &GridItem,
    area: Size<Option<f32>>,
) -> (Rect<f32>, Size<Option<f32>>) {
    let calc = |val, basis| tree.calc(val, basis);
    let margin = item.margin.map(|m| m.resolve_or_zero(area.width, calc));
    let border = item.border.map(|b| b.resolve_or_zero(area.width, calc));
    let padding = item.padding.map(|p| p.resolve_or_zero(area.width, calc));
    let mut edges = margin + border + padding;
    let style = tree.get_grid_child_style(item.node);
    if item.overflow.x == Overflow::Scroll {
        edges.bottom += style.scrollbar_height();
    }
    if item.overflow.y == Overflow::Scroll {
        let side = if style.direction().is_rtl() { &mut edges.left } else { &mut edges.right };
        *side += style.scrollbar_width();
    }
    let gap_is_normal = style.gap_is_normal();
    drop(style);
    let gap = tree.get_grid_container_style(item.node).gap();
    let content = |area: Option<f32>, edges: f32| area.map(|area| f32_max(area - edges, 0.0));
    let gap = Size {
        width: (!gap_is_normal.x)
            .then(|| gap.width.resolve_or_zero(content(area.width, edges.horizontal_axis_sum()), calc)),
        height: (!gap_is_normal.y)
            .then(|| gap.height.resolve_or_zero(content(area.height, edges.vertical_axis_sum()), calc)),
    };
    (edges, gap)
}

/// The space between the adjacent `tracks` of a sized axis: the gutter and what `justify-content` or
/// `align-content` adds to it (Blink keeps both in `gutter_size_`, grid_layout_utils.cc `ComputeSetGeometry`)
fn effective_gap(tracks: &[GridTrack], container_size: f32, alignment: AlignContent, gap: f32) -> f32 {
    let used: f32 = tracks.iter().map(|track| track.base_size).sum();
    let count = tracks.iter().skip(1).step_by(2).filter(|track| !track.is_collapsed).count();
    if count < 2 {
        return gap;
    }
    let free = container_size - used;
    gap + compute_alignment_offset(free, count, 0.0, apply_alignment_fallback(free, count, alignment), false, false)
}

/// A track of a grid on the way from the grid being sized down to its nested subgrids
#[derive(Clone, Copy, Debug)]
pub(super) struct LevelTrack {
    /// The size, if known
    size: Option<f32>,
    /// An empty `auto-fit` track
    collapsed: bool,
    /// [`GridTrack::baseline`]
    baseline: f32,
}

/// The tracks of an axis, with the sizes given by `size`
pub(super) fn level_tracks(tracks: &[GridTrack], size: impl Fn(&GridTrack) -> Option<f32>) -> Vec<LevelTrack> {
    let tracks = tracks.iter().skip(1).step_by(2);
    let level = |track| LevelTrack { size: size(track), collapsed: track.is_collapsed, baseline: track.baseline };
    tracks.map(level).collect()
}

/// One axis of a [`GridLevel`]
#[derive(Debug, Default)]
pub(super) struct LevelAxis {
    /// All tracks in the grid's direction, the implicit ones included
    pub tracks: Vec<LevelTrack>,
    /// The space between them
    pub gap: f32,
    /// The number of implicit tracks before the explicit grid
    pub negative_implicit: u16,
}

impl LevelAxis {
    /// An axis whose tracks are not sized
    fn unsized_tracks(counts: TrackCounts) -> Self {
        let mut axis = LevelAxis { negative_implicit: counts.negative_implicit, ..Default::default() };
        axis.tracks.resize(counts.len(), LevelTrack { size: None, collapsed: false, baseline: f32::NEG_INFINITY });
        axis
    }

    /// The indexes of the tracks between two lines
    fn range(&self, line: Line<OriginZeroLine>) -> Range<usize> {
        let index = |line: OriginZeroLine| (line.0 + self.negative_implicit as i16) as usize;
        index(line.start)..index(line.end)
    }

    /// The size of the area between two lines
    fn area_size(&self, line: Line<OriginZeroLine>) -> Option<f32> {
        let tracks = &self.tracks[self.range(line)];
        let count = tracks.iter().filter(|track| !track.collapsed).count();
        let sizes: f32 = tracks.iter().map(|track| track.size).sum::<Option<f32>>()?;
        Some(f32_max(sizes + self.gap * count.saturating_sub(1) as f32, 0.0))
    }

    /// The same axis as seen by a subgrid in `line`: `start` and `end` are its margin, border, scrollbar
    /// and padding, `gap` its own gap (Blink grid_track_collection.cc:626 `CreateSubgridTrackCollection`)
    fn subgrid(&self, line: Line<OriginZeroLine>, edges: Line<f32>, gap: Option<f32>, reversed: bool) -> LevelAxis {
        let gap = gap.unwrap_or(self.gap);
        // A track starts half of the difference later and ends the rest of it earlier, in its own direction
        let half_delta = half_gap_delta(gap - self.gap);
        let other_half = gap - self.gap - half_delta;
        let (start_delta, end_delta) = if reversed { (other_half, half_delta) } else { (half_delta, other_half) };
        let mut tracks: Vec<LevelTrack> = Vec::from(&self.tracks[self.range(line)]);
        let first = tracks.iter().position(|track| !track.collapsed);
        let last = tracks.iter().rposition(|track| !track.collapsed);
        for (index, track) in tracks.iter_mut().enumerate().filter(|(_, track)| !track.collapsed) {
            let before = if Some(index) == first { edges.start } else { start_delta };
            let after = if Some(index) == last { edges.end } else { end_delta };
            // The track may get negative, only the size of an area is clamped (Blink
            // grid_track_collection.cc `CalculateSetSpanSize`)
            track.size = track.size.map(|size| size - before - after);
            // Blink grid_track_collection.cc:863 `CreateSubgridBaselines`
            track.baseline -= before;
        }
        if reversed {
            tracks.reverse();
        }
        LevelAxis { tracks, gap, negative_implicit: 0 }
    }
}

/// A sized axis of a grid whose content box is `container_size`
pub(super) fn sized_axis(
    tracks: &[GridTrack],
    counts: TrackCounts,
    container_size: f32,
    alignment: AlignContent,
    gap: f32,
) -> LevelAxis {
    LevelAxis {
        tracks: level_tracks(tracks, |track| Some(track.base_size)),
        gap: effective_gap(tracks, container_size, alignment, gap),
        negative_implicit: counts.negative_implicit,
    }
}

/// The columns before they are sized, on which the items of subgrids are measured for the columns: only the
/// fixed sizes are known, percentages of `container_width` among them
pub(super) fn unsized_columns(
    tracks: &[GridTrack],
    counts: TrackCounts,
    container_width: Option<f32>,
    gap: f32,
    calc: impl Fn(*const (), f32) -> f32 + Copy,
) -> LevelAxis {
    LevelAxis {
        tracks: level_tracks(tracks, |track| {
            let max = track.max_track_sizing_function.definite_value(container_width, calc);
            max.filter(|_| track.min_track_sizing_function.definite_value(container_width, calc) == max)
        }),
        gap,
        negative_implicit: counts.negative_implicit,
    }
}

/// A grid on the way from the grid being sized down to its nested subgrids
#[derive(Debug)]
pub(super) struct GridLevel {
    /// The columns
    pub columns: LevelAxis,
    /// The rows
    pub rows: LevelAxis,
    /// The line names and areas its subgrids inherit
    pub names: GridNames,
    /// Whether its direction is `rtl`
    pub rtl: bool,
    /// Whether its rows are not those of a parent grid
    pub own_rows: bool,
    /// What its subgrids have inherited of `names`, by node: it does not depend on the track sizes
    pub inherited: RefCell<Map<u64, GridNames>>,
}

/// A subgrid with everything it takes from its parent
struct ResolvedSubgrid {
    /// What is handed down for its layout
    geometry: SubgridGeometry,
    /// Its columns, if they are subgridded
    columns: Option<LevelAxis>,
    /// Its rows, if they are subgridded
    rows: Option<LevelAxis>,
    /// Its margin, border, scrollbar and padding
    edges: Rect<f32>,
    /// Whether its direction is `rtl`
    rtl: bool,
}

/// The place of a grid in the axis being sized of the root grid
#[derive(Clone, Copy)]
struct RootPath {
    /// The line of the root grid at the edge nearest to its start
    origin: i16,
    /// The track count
    len: u16,
    /// Whether the direction is opposite to that of the root grid
    reversed: bool,
    /// The accumulated extra margins, in the direction of the root grid
    extra: ExtraMargins,
    /// Whether the direction of the root grid is `rtl`
    root_rtl: bool,
    /// The place in the other axis of the root grid
    other_line: Line<OriginZeroLine>,
}

impl RootPath {
    /// The lines of the root grid around the tracks `range`
    fn root_line(&self, range: Range<usize>) -> Line<OriginZeroLine> {
        let (start, end) = (range.start as i16, range.end as i16);
        let (start, end) = if self.reversed { (self.len as i16 - end, self.len as i16 - start) } else { (start, end) };
        Line { start: OriginZeroLine(self.origin + start), end: OriginZeroLine(self.origin + end) }
    }

    /// The extra margins of an item between two lines of the root grid
    fn extra_at(&self, line: Line<OriginZeroLine>) -> Line<f32> {
        let index = |line: OriginZeroLine| (line.0 - self.origin) as u16;
        Line { start: self.extra.at_start(index(line.start)), end: self.extra.at_end(index(line.end), self.len) }
    }
}

impl GridLevel {
    /// One of the axes
    fn axis(&self, axis: AbsoluteAxis) -> &LevelAxis {
        match axis {
            AbsoluteAxis::Horizontal => &self.columns,
            AbsoluteAxis::Vertical => &self.rows,
        }
    }

    /// The size of the item's area
    fn area_size(&self, item: &GridItem) -> Size<Option<f32>> {
        Size { width: self.columns.area_size(item.column), height: self.rows.area_size(item.row) }
    }

    /// Resolve the subgrid `item` placed in this grid
    fn resolve<Tree: LayoutGridContainer>(&self, tree: &Tree, item: &GridItem) -> ResolvedSubgrid {
        let (edges, gap) = subgrid_box(tree, item, self.area_size(item));
        let style = tree.get_grid_container_style(item.node);
        let rtl = style.direction().is_rtl();
        let reversed = rtl != self.rtl;
        let left_to_right = Line { start: edges.left, end: edges.right };
        let columns = item.subgrid.horizontal.then(|| {
            let edges = if self.rtl { Line { start: edges.right, end: edges.left } } else { left_to_right };
            self.columns.subgrid(item.column, edges, gap.width, reversed)
        });
        let rows = item
            .subgrid
            .vertical
            .then(|| self.rows.subgrid(item.row, Line { start: edges.top, end: edges.bottom }, gap.height, false));
        let GridNames { columns: column_names, rows: row_names, areas } =
            self.inherited.borrow_mut().entry(item.node.into()).or_insert_with(|| self.inherit(&style, item)).clone();
        let geometry = |level: &LevelAxis, names| SubgridAxisGeometry {
            span: level.tracks.len() as u16,
            tracks: level
                .tracks
                .iter()
                .map(|&LevelTrack { size, collapsed, baseline }| {
                    size.map(|size| SubgridTrack { size, collapsed, baseline })
                })
                .collect(),
            gap: level.gap,
            names,
        };
        let geometry = SubgridGeometry {
            columns: columns.as_ref().map(|level| geometry(level, column_names)),
            rows: rows.as_ref().map(|level| geometry(level, row_names)),
            areas,
        };
        ResolvedSubgrid { geometry, columns, rows, edges, rtl }
    }

    /// The names and areas the subgrid `item` with `style` takes from this grid in its subgridded axes
    fn inherit(&self, style: &impl GridContainerStyle, item: &GridItem) -> GridNames {
        // Blink mirrors the names of the rows as well (`is_opposite_direction_to_parent`)
        let reversed = style.direction().is_rtl() != self.rtl;
        let span = |axis: AbsoluteAxis, line| {
            item.subgrid.get(axis).then(|| {
                let range = self.axis(axis).range(line);
                Line { start: range.start as u32, end: range.end as u32 }
            })
        };
        let spans = Point { x: span(AbsoluteAxis::Horizontal, item.column), y: span(AbsoluteAxis::Vertical, item.row) };
        let names = |axis: AbsoluteAxis, span: Option<Line<u32>>| {
            span.map(|span| Arc::new(AxisLineNames::inherit(style, axis, self.names.axis(axis), span, reversed)))
                .unwrap_or_default()
        };
        GridNames {
            columns: names(AbsoluteAxis::Horizontal, spans.x),
            rows: names(AbsoluteAxis::Vertical, spans.y),
            areas: Arc::new(inherit_areas(style, &self.names.areas, spans)),
        }
    }

    /// Hand the known tracks down to the subgrids among `items` that are measured when `axis` is
    /// sized, i.e. those with their own tracks in it
    pub(super) fn hand_down_for_sizing<Tree: LayoutGridContainer>(
        &self,
        tree: &mut Tree,
        items: &[GridItem],
        axis: AbsoluteAxis,
    ) {
        for item in items.iter().filter(|item| !item.subgrid.get(axis) && item.subgrid.get(axis.other_axis())) {
            let geometry = self.resolve(tree, item).geometry;
            tree.set_subgrid_geometry(item.node, Some(geometry));
        }
    }

    /// Hand the final tracks down to the subgrids among `items`
    pub(super) fn hand_down<Tree: LayoutGridContainer>(&self, tree: &mut Tree, items: &[GridItem]) {
        for item in items.iter().filter(|item| item.subgrid.horizontal || item.subgrid.vertical) {
            let geometry = self.resolve(tree, item).geometry;
            // Sizing the rows has measured the items of this subgrid over its head, so its layout
            // is not to be reused even if the tracks are the same
            if item.subgrid.vertical {
                tree.set_subgrid_geometry(item.node, None);
            }
            tree.set_subgrid_geometry(item.node, Some(geometry));
        }
    }

    /// The items of the subgrids among `items` that take part in sizing the tracks of `axis` of this
    /// grid (Blink grid_layout_utils.cc:786 `BuildGridSizingSubtree`, `AppendSubgriddedItems`)
    pub(super) fn subgridded_items<Tree: LayoutGridContainer>(
        &self,
        tree: &mut Tree,
        items: &mut [GridItem],
        axis: AbsoluteAxis,
    ) -> Vec<GridItem> {
        let mut out = Vec::new();
        let root = self.axis(axis);
        for item in items.iter_mut().filter(|item| item.subgrid.get(axis)) {
            let path = RootPath {
                origin: -(root.negative_implicit as i16),
                len: root.tracks.len() as u16,
                reversed: false,
                extra: ExtraMargins::default(),
                root_rtl: self.rtl,
                other_line: item.placement(abstract_axis(axis.other_axis())),
            };
            // Tracks with fixed sizes do not depend on the items. Percentages of an indefinite size do: they are
            // `auto`. In fixed rows the items are only aligned by their baselines, with those of this grid
            let abstract_axis = abstract_axis(axis);
            if item.crosses_intrinsic_track(abstract_axis)
                || item.crosses_flexible_track(abstract_axis)
                || root.tracks[root.range(item.placement(abstract_axis))].iter().any(|track| track.size.is_none())
                || (axis == AbsoluteAxis::Vertical && self.own_rows && aligns_baselines(tree, item.node))
            {
                self.append_items_of(tree, item, &path, axis, &mut out);
            }
        }
        out
    }

    /// Append the items of `subgrid`, an item of this grid subgridded in `axis`, and of its nested subgrids
    fn append_items_of<Tree: LayoutGridContainer>(
        &self,
        tree: &mut Tree,
        subgrid: &mut GridItem,
        path: &RootPath,
        axis: AbsoluteAxis,
        out: &mut Vec<GridItem>,
    ) {
        let node = subgrid.node;
        let resolved = self.resolve(tree, subgrid);
        let other_axis = axis.other_axis();
        let line = subgrid.placement(abstract_axis(axis));
        let root_line = path.root_line(self.axis(axis).range(line));

        // Blink grid_track_collection.cc:700-776
        let edges = resolved.edges;
        let edges = match axis {
            AbsoluteAxis::Horizontal if path.root_rtl => Line { start: edges.right, end: edges.left },
            AbsoluteAxis::Horizontal => Line { start: edges.left, end: edges.right },
            AbsoluteAxis::Vertical => Line { start: edges.top, end: edges.bottom },
        };
        let gap = resolved.geometry.axis(axis).map_or(0.0, |geometry| geometry.gap);
        let parent_extra = path.extra_at(root_line);
        let extra = ExtraMargins {
            start: edges.start + parent_extra.start,
            end: edges.end + parent_extra.end,
            gutter_delta: gap - self.axis(axis).gap + path.extra.gutter_delta,
        };
        match axis {
            AbsoluteAxis::Horizontal => {
                (subgrid.subgrid_edge_margin.left, subgrid.subgrid_edge_margin.right) = (extra.start, extra.end)
            }
            AbsoluteAxis::Vertical => {
                (subgrid.subgrid_edge_margin.top, subgrid.subgrid_edge_margin.bottom) = (extra.start, extra.end)
            }
        }
        let path = RootPath {
            origin: root_line.start.0,
            len: (root_line.end.0 - root_line.start.0) as u16,
            reversed: path.reversed != (axis == AbsoluteAxis::Horizontal && resolved.rtl != self.rtl),
            extra,
            root_rtl: path.root_rtl,
            other_line: path.other_line,
        };

        // Place the items in the subgrid's own grid, with the sizes of its tracks known by now
        let own_columns = axis == AbsoluteAxis::Vertical && !subgrid.subgrid.horizontal;
        let (items, level) = if own_columns {
            let (items, level) = self.own_tracks(tree, subgrid, &resolved, AbsoluteAxis::Horizontal);
            (items, GridLevel { rows: resolved.rows.unwrap_or_default(), ..level })
        } else {
            let style = tree.get_grid_container_style(node);
            let strategy = Size {
                width: AutoRepeatStrategy::MinRepetitionsThatDoOverflow,
                height: AutoRepeatStrategy::MinRepetitionsThatDoOverflow,
            };
            let placed = place_children(tree, node, &style, Size::NONE, strategy, Some(&resolved.geometry));
            let names = GridNames::new(
                &style,
                Some(&resolved.geometry),
                placed.col_auto_repetition_count,
                placed.row_auto_repetition_count,
            );
            let columns = resolved.columns.unwrap_or_else(|| LevelAxis::unsized_tracks(placed.final_col_counts));
            let rows = resolved.rows.unwrap_or_else(|| LevelAxis::unsized_tracks(placed.final_row_counts));
            (placed.items, GridLevel { columns, rows, names, rtl: resolved.rtl, own_rows: false, inherited: RefCell::default() })
        };

        level.hand_down_for_sizing(tree, &items, axis);
        for mut item in items {
            let line = item.placement(abstract_axis(axis));
            let item_root_line = path.root_line(level.axis(axis).range(line));
            let is_subgrid = item.subgrid.get(axis);
            if is_subgrid {
                level.append_items_of(tree, &mut item, &path, axis, out);
            }
            let area = level.area_size(&item);
            let margin = path.extra_at(item_root_line);
            item.standalone_size = Size { width: None, height: None };
            match axis {
                AbsoluteAxis::Horizontal => {
                    item.standalone_size.height = Some(area.height);
                    (item.extra_margin.left, item.extra_margin.right) = (margin.start, margin.end);
                }
                AbsoluteAxis::Vertical => {
                    item.standalone_size.width = Some(area.width);
                    (item.extra_margin.top, item.extra_margin.bottom) = (margin.start, margin.end);
                }
            }
            item.is_subgridded = true;
            set(&mut item.considered_for_sizing, axis, !is_subgrid);
            set(&mut item.considered_for_sizing, other_axis, false);
            // In the other axis the area is `standalone_size`
            *line_mut(&mut item, axis) = item_root_line;
            *line_mut(&mut item, other_axis) = path.other_line;
            item.clear_sizing_caches();
            out.push(item);
        }
    }

    /// Hand the sized rows down to the subgrids inside those of `items` that are subgridded in the columns, for
    /// their widths. The tracks of this grid are sized; a subgrid with its own rows sizes them here
    pub(super) fn hand_down_rows<Tree: LayoutGridContainer>(&self, tree: &mut Tree, items: &mut [GridItem]) {
        for item in items.iter_mut().filter(|item| item.subgrid.horizontal) {
            let resolved = self.resolve(tree, item);
            let (mut items, level) = self.own_tracks(tree, item, &resolved, AbsoluteAxis::Vertical);
            level.hand_down_for_sizing(tree, &items, AbsoluteAxis::Horizontal);
            level.hand_down_rows(tree, &mut items);
        }
    }

    /// Size the tracks of `subgrid`, an item of this grid, that are its own: the columns if it is subgridded
    /// only in the rows, as its items get their widths from them, or also the rows up to `last`
    /// (Blink sizes the columns of the whole tree before any row, grid_layout_algorithm.cc
    /// `CompleteTrackSizingAlgorithm`)
    fn own_tracks<Tree: LayoutGridContainer>(
        &self,
        tree: &mut Tree,
        subgrid: &mut GridItem,
        resolved: &ResolvedSubgrid,
        last: AbsoluteAxis,
    ) -> (Vec<GridItem>, GridLevel) {
        tree.set_subgrid_geometry(subgrid.node, Some(resolved.geometry.clone()));

        let area = Size { width: self.columns.area_size(subgrid.column), height: None };
        // The width of its area is final, so percentage margins resolve against it here
        let margin = subgrid.margin;
        subgrid.margin = margin.map(|m| match m.is_auto() {
            true => m,
            false => LengthPercentageAuto::length(m.resolve_or_zero(area.width, |val, basis| tree.calc(val, basis))),
        });
        let known = subgrid.known_dimensions(tree, area);
        let margins = subgrid.margins_axis_sums_with_baseline_shims(area.width, tree).width;
        subgrid.margin = margin;

        let available_space = Size {
            width: area
                .width
                .map_or(AvailableSpace::MaxContent, |width| AvailableSpace::Definite(f32_max(width - margins, 0.0))),
            height: AvailableSpace::MaxContent,
        };
        let width = known.width.unwrap_or_else(|| {
            tree.measure_child_size(
                subgrid.node,
                Size::NONE,
                area,
                available_space,
                SizingMode::InherentSize,
                AbsoluteAxis::Horizontal,
                Line::FALSE,
            )
        });
        size_grid_tracks(
            tree,
            subgrid.node,
            LayoutInput {
                known_dimensions: Size { width: Some(width), height: None },
                known_dimensions_are_definite: Size { width: true, height: false },
                parent_size: area,
                available_space: Size { width: AvailableSpace::Definite(width), ..available_space },
                sizing_mode: SizingMode::InherentSize,
                axis: RequestedAxis::Both,
                run_mode: RunMode::PerformLayout,
                vertical_margins_are_collapsible: Line::FALSE,
            },
            last,
        )
    }
}

/// Make room for the edge margins of subgrids spanning intrinsic tracks before sizing `axis`
/// (Blink grid_layout_utils.cc:1283 `AccommodateSubgridExtraMargins`, definite positions)
pub(super) fn accommodate_subgrid_extra_margins(axis: AbstractAxis, tracks: &mut [GridTrack], items: &[GridItem]) {
    let raise = |track: &mut GridTrack, extra: f32| {
        if track.min_track_sizing_function.is_intrinsic() && track.base_size < extra {
            track.base_size = extra;
            track.growth_limit = f32_max(track.growth_limit, extra);
        }
    };
    for item in items {
        let is_subgrid = match axis {
            AbstractAxis::Inline => item.subgrid.horizontal,
            AbstractAxis::Block => item.subgrid.vertical,
        };
        if !is_subgrid || !item.crosses_intrinsic_track(axis) {
            continue;
        }
        let (start, end) = match axis {
            AbstractAxis::Inline => (item.subgrid_edge_margin.left, item.subgrid_edge_margin.right),
            AbstractAxis::Block => (item.subgrid_edge_margin.top, item.subgrid_edge_margin.bottom),
        };
        let range = item.track_range_excluding_lines(axis);
        let (first, last) = (range.start, range.end - 1);
        if first < last {
            raise(&mut tracks[first], start);
            raise(&mut tracks[last], end);
        } else {
            raise(&mut tracks[first], start + end);
        }
    }
}

/// The resolved gap of a grid: the parent's in a subgridded axis (its geometry), else its own
pub(super) fn own_gap(
    style: &impl GridContainerStyle,
    geometry: Option<&SubgridGeometry>,
    inner_node_size: Size<Option<f32>>,
    calc: impl Fn(*const (), f32) -> f32 + Copy,
) -> InBothAbsAxis<f32> {
    let gap = style.gap();
    InBothAbsAxis {
        horizontal: geometry
            .and_then(|g| g.columns.as_ref())
            .map_or_else(|| gap.width.resolve_or_zero(inner_node_size.width, calc), |g| g.gap),
        vertical: geometry
            .and_then(|g| g.rows.as_ref())
            .map_or_else(|| gap.height.resolve_or_zero(inner_node_size.height, calc), |g| g.gap),
    }
}
