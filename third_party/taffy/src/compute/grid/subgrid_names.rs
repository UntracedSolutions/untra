//! UNTRA: line names and areas a subgrid inherits from its parent grid (CSS Grid 2 §9
//! "subgrid-area-inheritance"), ported from Blink 157 `core/layout/grid/grid_line_resolver.cc`
//! (constructor of a subgrid's `GridLineResolver`) and `grid_named_line_collection.cc` (`Contains`).
//
// Copyright 2022 The Chromium Authors
// Use of this source code is governed by a BSD-style license that can be
// found in the LICENSE file.
use super::subgrid::SubgridGeometry;
use crate::geometry::{AbsoluteAxis, Line, Point};
use crate::style::{GenericGridTemplateComponent, GenericRepetition, GridContainerStyle, RepetitionCount};
use crate::sys::{Arc, Map, String, Vec};
use crate::CheapCloneStr;

/// The occurrences of the line names of an axis: zero-based positions with the names, ascending and
/// unique. Blink has a map from names to positions (`NamedGridLinesMap`). The names in an area are a
/// slice here, and [`NamedLineResolver`](super::NamedLineResolver) indexes them by name once per placement
type NamedLines = Vec<(u32, Arc<str>)>;

/// The line names of one axis of a grid as its subgrids see them
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AxisLineNames {
    /// The names outside of an auto-repeat. The auto-repeat counts as one track here
    explicit: NamedLines,
    /// The names inside of an auto-repeat, relative to its start
    auto_repeat: NamedLines,
    /// The line where the auto-repeat starts (Blink `GetAutoRepeatInsertionPoint`)
    insertion: u32,
    /// The track count of one repetition
    length: u32,
    /// The repetition count
    repeats: u32,
    /// Whether the grid is itself a subgrid (in any axis: Blink creates both merged maps then)
    is_subgrid: bool,
}

/// A named area with zero-based lines
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct NamedArea {
    /// The row lines
    pub rows: Line<u32>,
    /// The column lines
    pub columns: Line<u32>,
}

/// The named areas of a grid
pub(super) type AreaMap = Map<String, NamedArea>;

/// The line names and areas of a grid as its subgrids see them
#[derive(Clone, Debug, Default)]
pub(super) struct GridNames {
    /// The column lines
    pub columns: Arc<AxisLineNames>,
    /// The row lines
    pub rows: Arc<AxisLineNames>,
    /// The areas
    pub areas: Arc<AreaMap>,
}

/// The number of steps the current thread has made over line names: occurrences visited and compared
/// while sorting (debug builds, for tests of the cost)
#[cfg(all(debug_assertions, feature = "std"))]
mod steps {
    std::thread_local!(static STEPS: core::cell::Cell<u64> = const { core::cell::Cell::new(0) });

    /// Count one step
    pub(super) fn count() {
        STEPS.set(STEPS.get() + 1);
    }

    /// The steps so far
    pub fn subgrid_name_steps() -> u64 {
        STEPS.get()
    }
}
#[cfg(all(debug_assertions, feature = "std"))]
pub use steps::subgrid_name_steps;

/// Count one step over line names in debug builds
#[inline(always)]
fn step() {
    #[cfg(all(debug_assertions, feature = "std"))]
    steps::count();
}

impl GridNames {
    /// The names of a grid. `geometry`: what it got from its own parent, if it is a subgrid
    pub(super) fn new<S: CheapCloneStr>(
        style: &impl GridContainerStyle<CustomIdent = S>,
        geometry: Option<&SubgridGeometry>,
        column_repeats: u16,
        row_repeats: u16,
    ) -> Self {
        let axis = |axis, repeats| match geometry.and_then(|g| g.axis(axis)) {
            Some(inherited) => inherited.names.clone(),
            None => Arc::new(AxisLineNames {
                repeats: repeats as u32,
                is_subgrid: geometry.is_some(),
                ..AxisLineNames::from_style(style, axis)
            }),
        };
        GridNames {
            columns: axis(AbsoluteAxis::Horizontal, column_repeats),
            rows: axis(AbsoluteAxis::Vertical, row_repeats),
            areas: geometry.map_or_else(|| Arc::new(style_areas(style)), |g| g.areas.clone()),
        }
    }

    /// The names of `axis`
    pub(super) fn axis(&self, axis: AbsoluteAxis) -> &AxisLineNames {
        match axis {
            AbsoluteAxis::Horizontal => &self.columns,
            AbsoluteAxis::Vertical => &self.rows,
        }
    }
}

/// The areas of `grid-template-areas`
fn style_areas<S: CheapCloneStr>(style: &impl GridContainerStyle<CustomIdent = S>) -> AreaMap {
    let mut out = AreaMap::default();
    for area in style.grid_template_areas().into_iter().flatten() {
        let lines = |start: u16, end: u16| Line { start: start.max(1) as u32 - 1, end: end.max(2) as u32 - 1 };
        let area_lines =
            NamedArea { rows: lines(area.row_start, area.row_end), columns: lines(area.column_start, area.column_end) };
        out.insert(String::from(area.name.as_ref()), area_lines);
    }
    out
}

/// The names of a set
fn names_of<S: AsRef<str>>(set: impl IntoIterator<Item = S>) -> impl Iterator<Item = Arc<str>> {
    set.into_iter().map(|name| Arc::from(name.as_ref()))
}

/// Order the occurrences and drop the repeated ones
fn normalize(lines: &mut NamedLines) {
    lines.sort_unstable_by(|a, b| {
        step();
        a.cmp(b)
    });
    lines.dedup();
}

/// Blink `GridSpan::Contains`: both edge lines belong to the span
fn contains(span: Line<u32>, line: u32) -> bool {
    span.start <= line && line <= span.end
}

impl AxisLineNames {
    /// The names of the grid's own template in `axis` (`repeats` and `is_subgrid` are left unset)
    fn from_style<S: CheapCloneStr>(style: &impl GridContainerStyle<CustomIdent = S>, axis: AbsoluteAxis) -> Self {
        let (tracks, names) = match axis {
            AbsoluteAxis::Horizontal => (style.grid_template_columns(), style.grid_template_column_names()),
            AbsoluteAxis::Vertical => (style.grid_template_rows(), style.grid_template_row_names()),
        };
        let mut out = AxisLineNames::default();
        let (Some(mut tracks), Some(names)) = (tracks, names) else { return out };
        let mut position = 0;
        for set in names {
            out.explicit.extend(names_of(set).map(|name| (position, name)));
            let Some(GenericGridTemplateComponent::Repeat(repeat)) = tracks.next() else {
                position += 1;
                continue;
            };
            let length = repeat.track_count() as u32;
            let mut repeated = NamedLines::new();
            for (line, set) in (0..).zip(repeat.lines_names()) {
                repeated.extend(names_of(set).map(|name| (line, name)));
            }
            if let RepetitionCount::Count(count) = repeat.count() {
                for repetition in 0..count as u32 {
                    let start = position + repetition * length;
                    out.explicit.extend(repeated.iter().map(|(line, name)| (start + line, name.clone())));
                }
                position += count as u32 * length;
            } else {
                (out.insertion, out.length, out.auto_repeat) = (position, length, repeated);
                position += 1;
            }
        }
        normalize(&mut out.explicit);
        normalize(&mut out.auto_repeat);
        out
    }

    /// The names of a subgridded axis of a subgrid: its own ones merged with those of the `parent`
    /// axis. `area`: the subgrid's lines in the parent; `reversed`: their directions differ
    /// (Blink `MergeNamedGridLinesWithParent`, `ExpandAutoRepeatTracksFromParent`).
    pub(super) fn inherit<S: CheapCloneStr>(
        style: &impl GridContainerStyle<CustomIdent = S>,
        axis: AbsoluteAxis,
        parent: &AxisLineNames,
        area: Line<u32>,
        reversed: bool,
    ) -> Self {
        let mut own = AxisLineNames { is_subgrid: true, ..AxisLineNames::from_style(style, axis) };
        let span = area.end - area.start;
        own.repeats = own.subgrid_repetitions(style, axis, span);
        let relative = |line: u32| if reversed { area.end - line } else { line - area.start };

        let first = parent.explicit.partition_point(|(line, _)| *line < area.start);
        for (line, name) in parent.explicit[first..].iter().take_while(|(line, _)| *line <= area.end) {
            step();
            own.explicit.push((relative(*line), name.clone()));
        }

        let total = parent.length * parent.repeats;
        if total > 0 {
            // The lines after the auto-repeat were numbered as if it had one track. Blink shifts the
            // merged lines, i.e. already relative to the subgrid, and not those of nested subgrids
            if !parent.is_subgrid {
                own.explicit.retain_mut(|(line, _)| {
                    step();
                    if *line < parent.insertion {
                        return true;
                    }
                    *line += total;
                    contains(area, *line)
                });
            }
            // Blink adds the indexes of the repetition and of its track to the position of the name, so it
            // names all lines from `start` to `end`
            for (line, name) in &parent.auto_repeat {
                let start = parent.insertion + line;
                let end = start + parent.repeats + parent.length - 2;
                for line in start.max(area.start)..=end.min(area.end) {
                    step();
                    own.explicit.push((relative(line), name.clone()));
                }
            }
        }
        normalize(&mut own.explicit);
        own
    }

    /// The repetitions of `subgrid repeat(auto-fill, <line-names>)`: as many as fit the span next to
    /// the other line name sets, possibly none
    fn subgrid_repetitions<S: CheapCloneStr>(
        &self,
        style: &impl GridContainerStyle<CustomIdent = S>,
        axis: AbsoluteAxis,
        span: u32,
    ) -> u32 {
        if self.length == 0 {
            return 0;
        }
        let sets = match axis {
            AbsoluteAxis::Horizontal => style.grid_template_column_names().map_or(0, |names| names.len()),
            AbsoluteAxis::Vertical => style.grid_template_row_names().map_or(0, |names| names.len()),
        };
        // One set of the encoded template stands for the auto-repeat (`crates/layout/src/grid.rs`)
        let explicit = sets.saturating_sub(1) as u32;
        if explicit > span || self.length > span {
            0
        } else {
            (span - explicit + 1) / self.length
        }
    }

    /// Call `f` with the names of the lines of a subgridded axis with `span` tracks: the lines for which
    /// Blink `GridNamedLineCollection::Contains` holds. A name may come up twice on a line
    pub(super) fn for_each_line(&self, span: u16, mut f: impl FnMut(&str, u32)) {
        let mut name_line = |name: &str, line: u32| {
            step();
            if line <= span as u32 {
                f(name, line);
            }
        };
        let total = self.length * self.repeats;
        for (line, name) in &self.explicit {
            // The auto-repeat counts as one track here, but it has `total` of them
            if self.length == 0 || *line < self.insertion || (*line == self.insertion && total > 0) {
                name_line(name, *line);
            } else if *line > self.insertion {
                name_line(name, line + total - 1);
            }
        }
        for (line, name) in &self.auto_repeat {
            for repetition in 0..self.repeats {
                name_line(name, self.insertion + repetition * self.length + line);
            }
        }
    }
}

/// Blink `GridSpan::Intersect` (the span keeps at least one track)
fn intersect(span: Line<u32>, limit: Line<u32>) -> Line<u32> {
    let start = span.start.max(limit.start);
    Line { start, end: span.end.min(limit.end).max(start + 1) }
}

/// The areas of a subgrid: its own ones merged with those of its `parent`. `spans`: its lines in the
/// parent in the subgridded axes (Blink `ClampSubgridAreas`, `MergeAndClampGridAreasWithParent`)
pub(super) fn inherit_areas<S: CheapCloneStr>(
    style: &impl GridContainerStyle<CustomIdent = S>,
    parent: &AreaMap,
    spans: Point<Option<Line<u32>>>,
) -> AreaMap {
    let mut out = style_areas(style);
    let own_limit = |span: Line<u32>| Line { start: 0, end: span.end - span.start };
    for area in out.values_mut() {
        if let Some(span) = spans.x {
            area.columns = intersect(area.columns, own_limit(span));
        }
        if let Some(span) = spans.y {
            area.rows = intersect(area.rows, own_limit(span));
        }
    }
    // Blink `GridSpan::Intersects`: an area ending at the subgrid's first line does intersect
    let intersects =
        |span: Option<Line<u32>>, area: Line<u32>| span.is_some_and(|s| s.start < area.end && s.end >= area.start);
    let clamp = |area: Line<u32>, span: Option<Line<u32>>, own: Option<Line<u32>>| {
        let Some(span) = span else { return area };
        let line = intersect(area, span).map(|line| line - span.start);
        own.map_or(line, |own| {
            let start = line.start.min(own.start);
            Line { start, end: line.end.min(own.end).max(start + 1) }
        })
    };
    for (name, &area) in parent {
        if !intersects(spans.x, area.columns) && !intersects(spans.y, area.rows) {
            continue;
        }
        let own = out.get(name).copied();
        let merged = NamedArea {
            rows: clamp(area.rows, spans.y, own.map(|own| own.rows)),
            columns: clamp(area.columns, spans.x, own.map(|own| own.columns)),
        };
        out.insert(name.clone(), merged);
    }
    out
}
