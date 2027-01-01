//! Сетка: перевод вычисленных `grid-*` (форма значений — `untra_css` `parse/grid.rs` после
//! `untra_style` `grid.rs`) в стиль Taffy и используемые размеры дорожек для `getComputedStyle`
//! (Blink `LayoutGrid::TrackSizesForComputedStyle`). Значение, которое Taffy не выражает
//! (`calc()` в номерах линий, единицы, которых `style` не переводит в `px`), — начальное значение
//! свойства (`SPEC.md`, «Остаток»). `subgrid` — ось на дорожках родителя (раскладка в
//! `third_party/taffy`, `compute/grid/subgrid.rs`).

use taffy::{
    DetailedGridInfo, DetailedGridTracksInfo, GridPlacement, GridTemplateArea, GridTemplateAreas,
    GridTemplateComponent, GridTemplateRepetition, Line, MaxTrackSizingFunction,
    MinTrackSizingFunction, RepetitionCount, Style, TrackSizingFunction,
};
use untra_css::{PropertyId as P, Unit, Value, ValueId as K};
use untra_style::ComputedStyle;

use crate::LayoutUnit;
use crate::calc::{Lp, lp};

/// Предел номера линии и числа повторов `span` у Taffy (`MAX_GRID_TRACKS`); у Blink —
/// `kGridMaxTracks` (10⁷), `SPEC.md`, «Остаток».
const MAX_LINE: f64 = 10_000.0;

/// Нижняя граница дорожки (`<inflexible-breadth>`).
fn min_breadth(v: &Value) -> Option<MinTrackSizingFunction> {
    Some(match v {
        Value::Ident(K::Auto) => MinTrackSizingFunction::auto(),
        Value::Ident(K::MinContent) => MinTrackSizingFunction::min_content(),
        Value::Ident(K::MaxContent) => MinTrackSizingFunction::max_content(),
        v => match lp(v)? {
            Lp::Px(n) => MinTrackSizingFunction::length(n),
            Lp::Calc(p) => MinTrackSizingFunction::calc(p),
        },
    })
}

/// Верхняя граница дорожки (`<track-breadth>`).
fn max_breadth(v: &Value) -> Option<MaxTrackSizingFunction> {
    Some(match v {
        Value::Ident(K::Auto) => MaxTrackSizingFunction::auto(),
        Value::Ident(K::MinContent) => MaxTrackSizingFunction::min_content(),
        Value::Ident(K::MaxContent) => MaxTrackSizingFunction::max_content(),
        Value::Numeric(n, Unit::Flex) => MaxTrackSizingFunction::fr(*n as f32),
        v => match lp(v)? {
            Lp::Px(n) => MaxTrackSizingFunction::length(n),
            Lp::Calc(p) => MaxTrackSizingFunction::calc(p),
        },
    })
}

/// `<track-size>` (Blink `GridTrackSize`): одиночная ширина — и нижняя, и верхняя граница,
/// кроме `<flex>` — `minmax(auto, <flex>)` (CSS Grid 1 §7.2.4); `fit-content(x)` —
/// `minmax(auto, max-content)` с пределом `x` (§7.2.3).
fn track_size(v: &Value) -> Option<TrackSizingFunction> {
    Some(match v {
        Value::Function(K::Minmax, args) => match &args[..] {
            [min, max] => TrackSizingFunction {
                min: min_breadth(min)?,
                max: max_breadth(max)?,
            },
            _ => return None,
        },
        Value::Function(K::FitContent, args) => TrackSizingFunction {
            min: MinTrackSizingFunction::auto(),
            max: match lp(args.first()?)? {
                Lp::Px(n) => MaxTrackSizingFunction::fit_content_px(n),
                Lp::Calc(p) => MaxTrackSizingFunction::fit_content_calc(p),
            },
        },
        Value::Numeric(n, Unit::Flex) => TrackSizingFunction {
            min: MinTrackSizingFunction::auto(),
            max: MaxTrackSizingFunction::fr(*n as f32),
        },
        v => TrackSizingFunction {
            min: min_breadth(v)?,
            max: max_breadth(v)?,
        },
    })
}

/// Слова списка через пробел или одно значение.
fn items(v: &Value) -> &[Value] {
    match v {
        Value::List(_, items) => items,
        v => std::slice::from_ref(v),
    }
}

fn names(v: &Value) -> Option<impl Iterator<Item = String> + '_> {
    match v {
        Value::Bracketed(names) => Some(names.iter().filter_map(|n| match n {
            Value::CustomIdent(s) => Some(s.clone()),
            _ => None,
        })),
        _ => None,
    }
}

/// Дорожки и имена линий `repeat()`: наборы имён позиционны — по набору на каждую линию
/// повтора (дорожек + 1) или ни одного.
fn repetition(args: &[Value]) -> Option<GridTemplateRepetition<String>> {
    let [count, inner] = args else {
        return None;
    };
    let count = match count {
        Value::Ident(K::AutoFill) => RepetitionCount::AutoFill,
        Value::Ident(K::AutoFit) => RepetitionCount::AutoFit,
        Value::Numeric(n, _) => RepetitionCount::Count(n.clamp(1.0, f64::from(u16::MAX)) as u16),
        _ => return None,
    };
    let mut tracks = Vec::new();
    let mut line_names = vec![Vec::new()];
    for item in items(inner) {
        if let Some(n) = names(item) {
            line_names.last_mut()?.extend(n);
        } else {
            tracks.push(track_size(item)?);
            line_names.push(Vec::new());
        }
    }
    if line_names.iter().all(Vec::is_empty) {
        line_names.clear();
    }
    Some(GridTemplateRepetition {
        count,
        tracks,
        line_names,
    })
}

/// Явная сетка по оси: дорожки и имена линий между ними (набор перед каждой дорожкой или
/// повтором и после последней). `none` и невыразимое — пусто; `subgrid` — набор
/// имён на каждую линию (`subgrid_names`).
type Template = (Vec<GridTemplateComponent<String>>, Vec<Vec<String>>);

fn template(v: Option<&Value>) -> Template {
    let Some(v @ Value::List(..)) = v else {
        return Template::default();
    };
    let list = items(v);
    if list.first() == Some(&Value::Ident(K::Subgrid)) {
        return subgrid_names(&list[1..]);
    }
    let mut components = Vec::new();
    let mut line_names = vec![Vec::new()];
    for item in list {
        let component = if let Some(n) = names(item) {
            if let Some(last) = line_names.last_mut() {
                last.extend(n);
            }
            continue;
        } else if let Value::Function(K::Repeat, args) = item {
            repetition(args).map(GridTemplateComponent::Repeat)
        } else {
            track_size(item).map(GridTemplateComponent::Single)
        };
        let Some(component) = component else {
            return Template::default();
        };
        components.push(component);
        line_names.push(Vec::new());
    }
    (components, line_names)
}

/// `<line-name-list>` после `subgrid` (CSS Grid 2 §9.1): набор имён на линию, `repeat(<число>, …)`
/// раскрыт. Число повторов `repeat(auto-fill, …)` зависит от охвата подсетки, его считает taffy
/// (`subgrid_names.rs`): повтор стоит в списке как автоповтор `auto`-дорожек с пустым набором перед
/// ним, наборы вокруг — между одиночными `auto`-дорожками, которые места не занимают.
fn subgrid_names(list: &[Value]) -> Template {
    let auto = || track_size(&Value::Ident(K::Auto));
    let mut components = Vec::new();
    let mut out: Vec<Vec<String>> = Vec::new();
    for item in list {
        if let Some(n) = names(item) {
            out.push(n.collect());
        } else if let Value::Function(K::Repeat, args) = item
            && let [count, inner] = &args[..]
        {
            let sets = items(inner)
                .iter()
                .filter_map(|v| names(v).map(Iterator::collect));
            if let Value::Numeric(count, _) = count {
                let sets: Vec<Vec<String>> = sets.collect();
                for _ in 0..(*count as usize).min(MAX_LINE as usize) {
                    out.extend(sets.iter().cloned());
                }
            } else {
                let mut line_names: Vec<Vec<String>> = sets.collect();
                let tracks: Vec<_> = line_names.iter().filter_map(|_| auto()).collect();
                line_names.push(Vec::new());
                components.extend(
                    out.iter()
                        .filter_map(|_| auto())
                        .map(GridTemplateComponent::Single),
                );
                components.push(GridTemplateComponent::Repeat(GridTemplateRepetition {
                    count: RepetitionCount::AutoFill,
                    tracks,
                    line_names,
                }));
                out.push(Vec::new());
            }
        }
    }
    if !components.is_empty() {
        while components.len() + 1 < out.len() {
            components.extend(auto().map(GridTemplateComponent::Single));
        }
    }
    (components, out)
}

/// `grid-auto-rows`/`-columns`: невыразимое — начальное `auto`.
fn auto_tracks(v: Option<&Value>) -> Vec<TrackSizingFunction> {
    v.map(items)
        .unwrap_or_default()
        .iter()
        .map(track_size)
        .collect::<Option<Vec<_>>>()
        .unwrap_or_default()
}

/// `grid-template-areas`: строки нормализованы `css` (ячейки через пробел, `.` — пустая),
/// области прямоугольны (проверено при разборе). Линии — с 1, конец — линия за областью.
fn areas(v: Option<&Value>) -> Option<GridTemplateAreas<String>> {
    let rows: Vec<&str> = match v? {
        Value::List(_, rows) => rows
            .iter()
            .filter_map(|r| match r {
                Value::String(s) => Some(s.as_str()),
                _ => None,
            })
            .collect(),
        _ => return None,
    };
    let mut out: Vec<GridTemplateArea<String>> = Vec::new();
    let mut columns = 0;
    for (r, row) in rows.iter().enumerate() {
        let r = r as u16 + 1;
        let cells: Vec<&str> = row.split(' ').collect();
        columns = columns.max(cells.len());
        for (c, cell) in cells.into_iter().enumerate() {
            let c = c as u16 + 1;
            if cell.starts_with('.') {
                continue;
            }
            match out.iter_mut().find(|a| a.name == cell) {
                Some(a) => {
                    a.row_end = a.row_end.max(r + 1);
                    a.column_end = a.column_end.max(c + 1);
                }
                None => out.push(GridTemplateArea {
                    name: cell.to_owned(),
                    row_start: r,
                    row_end: r + 1,
                    column_start: c,
                    column_end: c + 1,
                }),
            }
        }
    }
    Some(GridTemplateAreas {
        areas: out,
        row_count: rows.len() as u16,
        column_count: columns as u16,
    })
}

/// `grid-row-start`… (`ValueForGridPosition`): `auto`, `<custom-ident>` или список
/// `[span]? <число>? <custom-ident>?` (`style` уже ограничил числа и убрал `span 1` при имени).
fn placement(v: Option<&Value>) -> GridPlacement<String> {
    let Some(v) = v else {
        return GridPlacement::Auto;
    };
    let words = items(v);
    let span = words.first() == Some(&Value::Ident(K::Span));
    let mut number = None;
    let mut name = None;
    for w in words {
        match w {
            Value::Numeric(n, _) => number = Some(*n),
            Value::CustomIdent(s) => name = Some(s.clone()),
            _ => {}
        }
    }
    let line = |n: f64| n.clamp(-MAX_LINE, MAX_LINE) as i16;
    let count = |n: f64| n.clamp(1.0, MAX_LINE) as u16;
    match (span, number, name) {
        (true, n, Some(name)) => GridPlacement::NamedSpan(name, count(n.unwrap_or(1.0))),
        (true, n, None) => GridPlacement::Span(count(n.unwrap_or(1.0))),
        // Номер 0 у Taffy — «без номера»: у `<custom-ident>` без числа так и есть.
        (false, n, Some(name)) => GridPlacement::NamedLine(name, n.map_or(0, line)),
        (false, Some(n), None) => taffy::style_helpers::line(line(n)),
        (false, None, None) => GridPlacement::Auto,
    }
}

/// Оси `subgrid` (Blink `GridItemData`, grid_item.cc:193): подсеткой не бывает сетка со
/// сдерживанием раскладки или отрисовки и контейнер запросов размера — у них независимый
/// контекст форматирования (CSS Grid 2 §9). Родитель-сетка проверяется при раскладке.
fn subgrid_axes(s: &ComputedStyle) -> taffy::Point<bool> {
    let is_subgrid = |p| matches!(s.get(p).map(items), Some([Value::Ident(K::Subgrid), ..]));
    let container = s.get(P::ContainerType).map(items).unwrap_or_default();
    let independent = crate::convert::layout_paint_containment(s) != taffy::Contain::NONE
        || container
            .iter()
            .any(|v| matches!(v, Value::Ident(K::Size | K::InlineSize)));
    taffy::Point {
        x: !independent && is_subgrid(P::GridTemplateColumns),
        y: !independent && is_subgrid(P::GridTemplateRows),
    }
}

/// Свойства сетки контейнера и элемента сетки.
pub(crate) fn apply(s: &ComputedStyle, style: &mut Style) {
    style.subgrid = subgrid_axes(s);
    let normal = |p| matches!(s.get(p), None | Some(Value::Ident(K::Normal)));
    style.gap_is_normal = taffy::Point {
        x: normal(P::ColumnGap),
        y: normal(P::RowGap),
    };
    (style.grid_template_rows, style.grid_template_row_names) =
        template(s.get(P::GridTemplateRows));
    (
        style.grid_template_columns,
        style.grid_template_column_names,
    ) = template(s.get(P::GridTemplateColumns));
    style.grid_auto_rows = auto_tracks(s.get(P::GridAutoRows));
    style.grid_auto_columns = auto_tracks(s.get(P::GridAutoColumns));
    style.grid_template_areas = areas(s.get(P::GridTemplateAreas));
    style.grid_row = Line {
        start: placement(s.get(P::GridRowStart)),
        end: placement(s.get(P::GridRowEnd)),
    };
    style.grid_column = Line {
        start: placement(s.get(P::GridColumnStart)),
        end: placement(s.get(P::GridColumnEnd)),
    };
}

/// Используемые дорожки сетки по одной оси (Blink `LayoutGrid::TrackSizesForComputedStyle`,
/// `ExplicitGridStartForDirection`, `ExplicitGridEndForDirection`).
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct GridAxis {
    /// Размеры всех дорожек (неявные перед явной сеткой, явные, неявные после) без промежутков
    /// и без распределения `justify-content`/`align-content`; свёрнутые `auto-fit` — 0.
    pub sizes: Vec<LayoutUnit>,
    /// Индекс первой явной дорожки в `sizes`.
    pub explicit_start: usize,
    /// Число явных дорожек (с раскрытыми повторами).
    pub explicit_count: usize,
}

/// Используемые дорожки grid-контейнера.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct GridTracks {
    pub columns: GridAxis,
    pub rows: GridAxis,
}

fn axis(info: &DetailedGridTracksInfo<String>) -> GridAxis {
    let collapsed = |i: usize| info.collapsed_tracks.iter().any(|r| r.contains(&i));
    GridAxis {
        sizes: info
            .positions
            .iter()
            .enumerate()
            .map(|(i, p)| {
                if collapsed(i) {
                    LayoutUnit::default()
                } else {
                    LayoutUnit::from_f32_round(p.end - p.start)
                }
            })
            .collect(),
        explicit_start: usize::from(info.negative_implicit_tracks),
        explicit_count: usize::from(info.explicit_tracks),
    }
}

pub(crate) fn tracks(info: &DetailedGridInfo<String>) -> GridTracks {
    GridTracks {
        columns: axis(&info.columns),
        rows: axis(&info.rows),
    }
}
