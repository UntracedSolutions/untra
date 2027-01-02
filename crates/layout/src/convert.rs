//! Перевод вычисленного стиля (`untra_style::ComputedStyle`) в стиль Taffy. Значение, которого
//! `style` не вычислил или которое Taffy не выражает, — начальное значение свойства (список — в
//! `SPEC.md`, «Остаток»).

use taffy::{
    AlignContent, AlignItems, AlignmentSafety, BoxSizing, Clear, Dimension, Direction, Display,
    FlexDirection, FlexWrap, Float, GridAutoFlow, LengthPercentage, LengthPercentageAuto, Overflow,
    Position, Style, TextAlign,
};
use taffy::{Point, Rect, Size};
use untra_css::{PropertyId as P, Sep, Unit, Value, ValueId as K};
use untra_style::ComputedStyle;

use crate::calc::Lp;
use crate::scrollbar::Mode;
use crate::table::{AxisLens, CellAlign, Len, Part, Role};
use crate::{BoxEdges, LayoutUnit};

/// Пределы длины CSS в px (`kMinValueForCssLength`, `kMaxValueForCssLength`, css_primitive_value.cc:51).
pub(crate) const MIN_LENGTH: f64 = -33_554_430.0;
pub(crate) const MAX_LENGTH: f64 = 33_554_429.0;

/// Как элемент участвует в дереве блоков.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum BoxKind {
    /// `display: none` — ни бокса, ни потомков.
    None,
    /// `display: contents` — без бокса, дети — детям родителя.
    Contents,
    Box(Display),
}

fn get(s: &ComputedStyle, p: P) -> Option<&Value> {
    s.get(p)
}

pub(crate) fn ident(s: &ComputedStyle, p: P) -> Option<K> {
    match get(s, p) {
        Some(Value::Ident(k)) => Some(*k),
        _ => None,
    }
}

/// Слова значения: одно слово или список слов через пробел.
fn word_iter(v: Option<&Value>) -> impl Iterator<Item = K> {
    let items = match v {
        Some(Value::List(Sep::Space, items)) => items.as_slice(),
        Some(v) => std::slice::from_ref(v),
        None => &[],
    };
    items.iter().filter_map(|i| match i {
        Value::Ident(k) => Some(*k),
        _ => None,
    })
}

fn words(v: Option<&Value>) -> Vec<K> {
    word_iter(v).collect()
}

fn lp(v: Option<&Value>) -> Option<Lp> {
    crate::calc::lp(v?)
}

fn length_percentage(v: Option<&Value>) -> LengthPercentage {
    match lp(v) {
        Some(Lp::Px(n)) => LengthPercentage::length(n),
        Some(Lp::Calc(p)) => LengthPercentage::calc(p),
        None => LengthPercentage::length(0.0),
    }
}

/// `margin-*`, `top`… (`auto` — начальное у вставок), `min-*`/`max-*` (`auto`/`none`).
fn length_percentage_auto(
    v: Option<&Value>,
    initial: LengthPercentageAuto,
) -> LengthPercentageAuto {
    match lp(v) {
        Some(Lp::Px(n)) => LengthPercentageAuto::length(n),
        Some(Lp::Calc(p)) => LengthPercentageAuto::calc(p),
        None if matches!(v, Some(Value::Ident(K::Auto | K::None))) => LengthPercentageAuto::auto(),
        None => initial,
    }
}

/// `width`/`height`/`flex-basis`: длина, процент, `auto` и ключевые слова размера.
fn dimension(v: Option<&Value>) -> Dimension {
    match lp(v) {
        Some(Lp::Px(n)) => return Dimension::length(n),
        Some(Lp::Calc(p)) => return Dimension::calc(p),
        None => {}
    }
    match v {
        Some(Value::Ident(k)) => match k {
            K::MinContent | K::WebkitMinContent => Dimension::min_content(),
            K::MaxContent | K::WebkitMaxContent => Dimension::max_content(),
            K::FitContent | K::WebkitFitContent => Dimension::fit_content(),
            K::Stretch | K::WebkitFillAvailable => Dimension::stretch(),
            K::Content => Dimension::content(),
            _ => Dimension::auto(),
        },
        _ => Dimension::auto(),
    }
}

/// Ширина рамки (CSS Backgrounds 3 §3.3): при стиле `none`/`hidden` — 0; `thin`, `medium`,
/// `thick` — 1, 3 и 5 px.
fn border_width(s: &ComputedStyle, width: P, style: P) -> LengthPercentage {
    if matches!(ident(s, style), Some(K::None | K::Hidden) | None) {
        return LengthPercentage::length(0.0);
    }
    let v = get(s, width);
    let px = match v {
        Some(Value::Ident(K::Thin)) => 1.0,
        Some(Value::Ident(K::Medium)) => 3.0,
        Some(Value::Ident(K::Thick)) => 5.0,
        Some(Value::Numeric(n, Unit::Length("px"))) => line_px(*n),
        _ => return length_percentage(v),
    };
    LengthPercentage::length(px)
}

/// Ширина линии от `style` — целое число физических px, делённое на плотность; до 1/64 px она
/// округляется вверх. С отбрасыванием обратный перевод давал бы чуть меньше целого, и отрисовка,
/// усекая, теряла бы физический px. У Blink `LayoutUnit` — сами физические px. Погрешность плотности
/// (`float`) не в счёт: 39 физических px при 1.3 — 30 px, а не 30 + 1/64.
fn line_px(n: f64) -> f32 {
    let n = n * (1.0 - f64::from(f32::EPSILON));
    (n * 64.0).ceil() as f32 / 64.0
}

/// Вид бокса по `display` (значения разбора `css`: одно слово или список слов). Строчный бокс
/// в Taffy — блок: его раскладывает строчный контекст (`inline.rs`); неподдержанные виды — блок
/// (`SPEC.md`).
pub(crate) fn box_kind(s: &ComputedStyle, root: bool) -> BoxKind {
    let w = words(get(s, P::Display));
    let has = |k: K| w.contains(&k);
    if has(K::None) {
        return BoxKind::None;
    }
    if has(K::Contents) {
        // CSS Display 3 §2.5: у корневого элемента `contents` вычисляется в `block`.
        return if root {
            BoxKind::Box(Display::FlowRoot)
        } else {
            BoxKind::Contents
        };
    }
    let d = if has(K::Flex) || has(K::InlineFlex) || has(K::WebkitFlex) || has(K::WebkitInlineFlex)
    {
        Display::Flex
    } else if has(K::Grid) || has(K::InlineGrid) {
        Display::Grid
    } else if has(K::FlowRoot)
        || has(K::InlineBlock)
        || has(K::Table)
        || has(K::InlineTable)
        || has(K::TableCell)
        || has(K::TableCaption)
    {
        // Таблица, ячейка и подпись — свой контекст форматирования (`table.rs`); остальные
        // части таблицы — блоки, их раскладывает таблица.
        Display::FlowRoot
    } else {
        Display::Block
    };
    // CSS 2 §9.4.1: корневой элемент создаёт контекст блочного форматирования.
    if root && d == Display::Block {
        return BoxKind::Box(Display::FlowRoot);
    }
    BoxKind::Box(d)
}

/// Внешний вид `display` (CSS Display 3 §2.1) у бокса в потоке блочного контейнера.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Outer {
    Block,
    /// Атомарный строчный бокс: `inline-block`, `inline-table`, `inline-flex`, `inline-grid` и
    /// двухсловные `inline flow-root`/`table`/`flex`/`grid`.
    AtomicInline,
    /// Строчный бокс (`inline`, `inline flow`, `inline list-item`, `ruby`, `ruby-text`): не
    /// `LayoutBox` Blink.
    Inline,
}

/// Внешний вид `display`. Виды, которые `box_kind` сводит к блоку (`inline math`,
/// `-webkit-inline-box`), — `Block` до переноса `-webkit-box` (`SPEC.md`).
pub(crate) fn outer_display(s: &ComputedStyle) -> Outer {
    let w = words(get(s, P::Display));
    let has = |k: K| w.contains(&k);
    let atomic_inner = has(K::FlowRoot) || has(K::Flex) || has(K::Grid) || has(K::Table);
    if has(K::InlineBlock)
        || has(K::InlineTable)
        || has(K::InlineFlex)
        || has(K::WebkitInlineFlex)
        || has(K::InlineGrid)
        || (has(K::Inline) && atomic_inner)
    {
        return Outer::AtomicInline;
    }
    let inline_inner = w
        .iter()
        .all(|k| matches!(k, K::Inline | K::Flow | K::ListItem | K::Ruby));
    if !w.is_empty() && inline_inner && (has(K::Inline) || has(K::Ruby)) {
        return Outer::Inline;
    }
    // `ruby-text` в потоке строк — строчный бокс аннотации (Blink `LayoutRubyText` с
    // `IsInlineRubyText`); вне потока строк стиль уже блокифицировал его в `block`.
    if w == [K::RubyText] {
        return Outer::Inline;
    }
    Outer::Block
}

/// Роль строчного бокса в ruby: контейнер (`ruby`, `inline ruby`) или аннотация (`ruby-text`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Ruby {
    Container,
    Text,
}

pub(crate) fn ruby(s: &ComputedStyle) -> Option<Ruby> {
    let w = words(get(s, P::Display));
    if w == [K::RubyText] {
        Some(Ruby::Text)
    } else if w.contains(&K::Ruby) && w.iter().all(|k| matches!(k, K::Inline | K::Ruby)) {
        Some(Ruby::Container)
    } else {
        None
    }
}

/// Соотношение сторон раскладки (Blink — `PhysicalSize` из `LayoutRatioFromSizeF`): ширина и
/// высота в `LayoutUnit`, обе больше нуля. Размер по соотношению — `MulDiv`, как в Blink.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Ratio {
    pub w: LayoutUnit,
    pub h: LayoutUnit,
}

impl Ratio {
    fn new(w: LayoutUnit, h: LayoutUnit) -> Option<Ratio> {
        (w > LayoutUnit::ZERO && h > LayoutUnit::ZERO).then_some(Ratio { w, h })
    }

    /// Для Taffy (`Style::aspect_ratio`, граница `f32`).
    pub fn to_f32(self) -> f32 {
        (f64::from(self.w.raw()) / f64::from(self.h.raw())) as f32
    }

    /// `InlineSizeFromAspectRatio` (`length_utils.cc`): ширина рамки по высоте рамки `block`;
    /// `bp` — рамка и отступы (ширина, высота); `border_box` — соотношение у рамки бокса.
    pub fn inline_size(self, bp: (f32, f32), border_box: bool, block: f32) -> f32 {
        let (bi, bb, block) = (lu(bp.0), lu(bp.1), lu(block));
        if border_box {
            bi.max(block.mul_div(self.w, self.h)).to_f32()
        } else {
            ((block - bb).mul_div(self.w, self.h) + bi).to_f32()
        }
    }

    /// `BlockSizeFromAspectRatio`: высота рамки по ширине рамки `inline`.
    pub fn block_size(self, bp: (f32, f32), border_box: bool, inline: f32) -> f32 {
        let (bi, bb, inline) = (lu(bp.0), lu(bp.1), lu(inline));
        if border_box {
            bb.max(inline.mul_div(self.h, self.w)).to_f32()
        } else {
            ((inline - bi).mul_div(self.h, self.w) + bb).to_f32()
        }
    }
}

/// Длина с границы Taffy (кратна 1/64) в `LayoutUnit`.
fn lu(v: f32) -> LayoutUnit {
    LayoutUnit::from_f32(v)
}

/// Соотношение для раскладки (Blink `LayoutRatioFromSizeF`, `platform/geometry/physical_size.cc`):
/// пара `LayoutUnit`, неточная — по цепной дроби; вырожденная (нулевая сторона) — `None`.
pub(crate) fn layout_ratio(w: f32, h: f32) -> Option<Ratio> {
    let (w, h) = (gfx_dim(w), gfx_dim(h));
    let (lw, lh) = (LayoutUnit::from_f32(w), LayoutUnit::from_f32(h));
    if (lw.to_f32() == w && lh.to_f32() == h) || w <= 0.0 || h <= 0.0 {
        return Ratio::new(lw, lh);
    }
    if w == h {
        return Ratio::new(LayoutUnit::from_int(1), LayoutUnit::from_int(1));
    }
    let initial = w / h;
    let mut x = initial;
    let (mut h0, mut h1, mut k0, mut k1) = (0i32, 1i32, 1i32, 0i32);
    for _ in 0..16 {
        if !x.is_finite() {
            break;
        }
        if (initial - h1 as f32 / k1 as f32).abs() < 0.000_001 {
            break;
        }
        // `ClampFloor`: приведение насыщает.
        let a = x.floor() as i32;
        let h2 = h1.saturating_mul(a).saturating_add(h0);
        let k2 = k1.saturating_mul(a).saturating_add(k0);
        if h2 == i32::MAX || k2 == i32::MAX {
            break;
        }
        (h0, k0, h1, k1) = (h1, k1, h2, k2);
        x = 1.0 / (x - a as f32);
    }
    if h1 == 0 || k1 == 0 {
        return Ratio::new(lw, lh);
    }
    Ratio::new(LayoutUnit::from_raw(h1), LayoutUnit::from_raw(k1))
}

/// `gfx::SizeF`: отрицательное и ничтожное (меньше 8 ε) — 0.
fn gfx_dim(v: f32) -> f32 {
    if v > 8.0 * f32::EPSILON { v } else { 0.0 }
}

/// CSS `aspect-ratio` (CSS Sizing 4 §5.1): есть ли `auto` и соотношение ширины к высоте.
/// Вырожденное соотношение (ноль или бесконечность) — как `auto` (§5.1 «degenerate ratio»).
pub(crate) fn aspect_ratio(s: &ComputedStyle) -> (bool, Option<Ratio>) {
    fn num(v: &Value) -> Option<f32> {
        match v {
            Value::Numeric(n, Unit::Number | Unit::Integer) => Some(*n as f32),
            _ => None,
        }
    }
    fn ratio(v: &Value) -> Option<Ratio> {
        match v {
            Value::List(Sep::Slash, ab) if ab.len() == 2 => {
                layout_ratio(num(&ab[0])?, num(&ab[1])?)
            }
            v => layout_ratio(num(v)?, 1.0),
        }
    }
    match get(s, P::AspectRatio) {
        Some(Value::List(Sep::Space, items)) => {
            let auto = items.contains(&Value::Ident(K::Auto));
            match items.iter().find_map(ratio) {
                Some(r) => (auto, Some(r)),
                None => (true, None),
            }
        }
        Some(Value::Ident(K::Auto)) | None => (true, None),
        Some(v) => match ratio(v) {
            Some(r) => (false, Some(r)),
            None => (true, None),
        },
    }
}

/// Соотношение замещаемого бокса (CSS Sizing 4 §5.1, Blink `ComputedStyle::AspectRatio` с
/// `auto` — собственное): `<ratio>` — заданное; `auto && <ratio>` — собственное, а без него —
/// заданное.
pub(crate) fn replaced_ratio(n: crate::NaturalSize, cs: &ComputedStyle) -> Option<Ratio> {
    // `NaturalSizingInfo` → `LayoutRatioFromSizeF(aspect_ratio)`: у Blink это пара сторон
    // (собственный размер); при обоих размерах берётся она, иначе — соотношение к 1.
    let natural = match (n.width, n.height, n.ratio) {
        (_, _, None) => None,
        (Some(w), Some(h), Some(_)) if w > 0.0 && h > 0.0 => layout_ratio(w, h),
        (_, _, Some(r)) if r.is_finite() && r > 0.0 => layout_ratio(r, 1.0),
        _ => None,
    };
    match aspect_ratio(cs) {
        (false, Some(r)) => Some(r),
        (_, css) => natural.or(css),
    }
}

/// Главная ось flex — горизонтальная.
pub(crate) fn is_row(d: taffy::FlexDirection) -> bool {
    matches!(
        d,
        taffy::FlexDirection::Row | taffy::FlexDirection::RowReverse
    )
}

/// `box-sizing: border-box`.
pub(crate) fn is_border_box(s: &ComputedStyle) -> bool {
    ident(s, P::BoxSizing) == Some(K::BorderBox)
}

/// Сдерживание размера по ширине и высоте (Blink `ShouldApplyInlineSizeContainment`,
/// `ShouldApplyBlockSizeContainment`): `contain`, `container-type`, `content-visibility: hidden`.
pub(crate) fn size_containment(s: &ComputedStyle) -> (bool, bool) {
    let contain = words(get(s, P::Contain));
    let container = words(get(s, P::ContainerType));
    let both = contain.contains(&K::Size)
        || contain.contains(&K::Strict)
        || container.contains(&K::Size)
        || ident(s, P::ContentVisibility) == Some(K::Hidden);
    let inline = contain.contains(&K::InlineSize) || container.contains(&K::InlineSize);
    (both || inline, both)
}

/// Бокс таблицы, к которому сдерживание раскладки и отрисовки не применяется (Blink
/// `IsEligibleForPaintOrLayoutContainment` у строк, секций и колонок).
pub(crate) fn uncontained_table_part(s: &ComputedStyle) -> bool {
    word_iter(get(s, P::Display)).any(|k| {
        matches!(
            k,
            K::TableRow
                | K::TableRowGroup
                | K::TableHeaderGroup
                | K::TableFooterGroup
                | K::TableColumn
                | K::TableColumnGroup
        )
    })
}

/// Содержимое пропущено: `content-visibility: hidden`; на строчный бокс не действует.
pub(crate) fn skips_contents(s: &ComputedStyle) -> bool {
    ident(s, P::ContentVisibility) == Some(K::Hidden) && !matches!(outer_display(s), Outer::Inline)
}

/// Сдерживание раскладки и отрисовки бокса, кроме строчного (Blink `EffectiveContainment`,
/// `ShouldApplyLayoutContainment`, `ShouldApplyPaintContainment`): `contain`,
/// `content-visibility` не `visible`.
pub(crate) fn layout_paint_containment(s: &ComputedStyle) -> taffy::Contain {
    let both = taffy::Contain::LAYOUT | taffy::Contain::PAINT;
    let mut contain = match get(s, P::ContentVisibility) {
        None | Some(Value::Ident(K::Visible)) => taffy::Contain::NONE,
        _ => both,
    };
    for k in word_iter(get(s, P::Contain)) {
        contain |= match k {
            K::Strict | K::Content => both,
            K::Layout => taffy::Contain::LAYOUT,
            K::Paint => taffy::Contain::PAINT,
            _ => taffy::Contain::NONE,
        };
    }
    if contain == taffy::Contain::NONE || uncontained_table_part(s) {
        return taffy::Contain::NONE;
    }
    contain
}

/// Сдерживание раскладки и отрисовки в стиле раскладки; блок с ним — корень контекста
/// форматирования (Blink `LayoutBlockFlow::CreatesNewFormattingContext`).
pub(crate) fn apply_containment(s: &mut Style, cs: &ComputedStyle) {
    s.contain = layout_paint_containment(cs);
    if s.contain != taffy::Contain::NONE && s.display == Display::Block {
        s.display = Display::FlowRoot;
    }
}

/// Ширина атомарного строчного бокса (CSS 2.2 §10.3.9 → §10.3.5): `auto` — shrink-to-fit
/// (`fit-content` Taffy: доступная ширина между min- и max-content), `auto` у `margin-left`/
/// `-right` — 0.
pub(crate) fn shrink_to_fit(s: &mut Style) {
    if s.size.width.is_auto() {
        s.size.width = Dimension::fit_content();
    }
    for m in [&mut s.margin.left, &mut s.margin.right] {
        if m.is_auto() {
            *m = LengthPercentageAuto::length(0.0);
        }
    }
}

fn position(s: &ComputedStyle) -> Position {
    match ident(s, P::Position) {
        Some(K::Relative) => Position::Relative,
        Some(K::Absolute) => Position::Absolute,
        Some(K::Fixed) => Position::Fixed,
        Some(K::Sticky) => Position::Sticky,
        _ => Position::Static,
    }
}

pub(crate) fn direction(s: &ComputedStyle) -> Direction {
    match ident(s, P::Direction) {
        Some(K::Rtl) => Direction::Rtl,
        _ => Direction::Ltr,
    }
}

/// Вертикальный режим письма (`!IsHorizontalWritingMode()`).
pub(crate) fn vertical_writing(s: &ComputedStyle) -> bool {
    matches!(
        ident(s, P::WritingMode),
        Some(K::VerticalRl | K::VerticalLr | K::SidewaysRl | K::SidewaysLr)
    )
}

fn overflow_value(s: &ComputedStyle, p: P) -> Overflow {
    match ident(s, p) {
        Some(K::Hidden) => Overflow::Hidden,
        Some(K::Clip) => Overflow::Clip,
        // Место под полосы — `scrollbar.rs`.
        Some(K::Scroll | K::Auto | K::Overlay) => Overflow::Scroll,
        _ => Overflow::Visible,
    }
}

/// `overflow-x`/`-y` вычисленного стиля: `AdjustOverflow` уже сделан в `style`.
pub(crate) fn overflow(s: &ComputedStyle) -> Point<Overflow> {
    Point {
        x: overflow_value(s, P::OverflowX),
        y: overflow_value(s, P::OverflowY),
    }
}

/// Поле отсчёта `overflow-clip-margin` (Blink `StyleOverflowClipMargin::ReferenceBox`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum ClipBox {
    Border,
    Padding,
    Content,
}

/// Вычисленный `overflow-clip-margin`: поле отсчёта и длина (по умолчанию `padding-box`). Длина
/// по грамматике — `<length>` без процентов, `style` вычисляет её в px (`em`, `calc()` — тест
/// `overflow_clip_margin_relative_length`); иное значение — не длина, отступ 0 как начальный.
fn overflow_clip_margin(s: &ComputedStyle) -> (ClipBox, f32) {
    let parts: &[Value] = match get(s, P::OverflowClipMargin) {
        Some(Value::List(Sep::Space, items)) => items,
        Some(v) => std::slice::from_ref(v),
        None => &[],
    };
    let (mut reference, mut margin) = (ClipBox::Padding, 0.0);
    for v in parts {
        match v {
            Value::Ident(K::ContentBox) => reference = ClipBox::Content,
            Value::Ident(K::BorderBox) => reference = ClipBox::Border,
            Value::Numeric(n, Unit::Length("px")) => margin = *n as f32,
            _ => {}
        }
    }
    (reference, margin)
}

/// Длина `overflow-clip-margin` ненулевая: край обрезки может быть за рамкой бокса. При нулевой он
/// не дальше рамки при любом поле отсчёта.
pub(crate) fn clip_margin_reaches_out(s: &ComputedStyle) -> bool {
    overflow_clip_margin(s).1 > 0.0
}

/// Сдвиг краёв обрезки от поля отступа наружу по `overflow-clip-margin` (Blink
/// `LayoutBox::BorderOutsetsForClipping`, `PhysicalBoxFragment::OverflowClipMarginOutsets`);
/// `None` — сдвига нет (`OverflowClipMarginHasAnEffect`).
pub(crate) fn clip_margin_outsets(
    s: &ComputedStyle,
    border: BoxEdges,
    padding: BoxEdges,
) -> Option<BoxEdges> {
    let (reference, m) = overflow_clip_margin(s);
    if reference == ClipBox::Padding && m == 0.0 {
        return None;
    }
    let m = LayoutUnit::from_f32(m);
    let side = |border: LayoutUnit, padding: LayoutUnit| match reference {
        ClipBox::Border => border + m,
        ClipBox::Padding => m,
        ClipBox::Content => m - padding,
    };
    Some(BoxEdges {
        top: side(border.top, padding.top),
        right: side(border.right, padding.right),
        bottom: side(border.bottom, padding.bottom),
        left: side(border.left, padding.left),
    })
}

/// Режимы полос по `overflow-x`/`-y` (Blink `ComputeScrollbarExistence`).
pub(crate) fn scrollbar_modes(s: &ComputedStyle) -> Point<Mode> {
    let mode = |p| match ident(s, p) {
        Some(K::Scroll) => Mode::AlwaysOn,
        Some(K::Auto | K::Overlay) => Mode::Auto,
        _ => Mode::AlwaysOff,
    };
    Point {
        x: mode(P::OverflowX),
        y: mode(P::OverflowY),
    }
}

/// Толщина полосы по `scrollbar-width`.
pub(crate) fn scrollbar_thickness(s: &ComputedStyle, w: crate::ScrollbarWidths) -> LayoutUnit {
    match ident(s, P::ScrollbarWidth) {
        Some(K::None) => LayoutUnit::ZERO,
        Some(K::Thin) => w.thin,
        _ => w.auto,
    }
}

/// Размер части своей полосы: `height` или `width` с пределами (`LayoutCustomScrollbarPart::ComputeWidth`
/// и `ComputeHeight`, layout_custom_scrollbar_part.cc:133): каждая длина усекается до целого
/// физического px (`zoom` — зум раскладки), проценты — от `base`; `auto` и ключевые слова — `auto`.
pub(crate) fn scrollbar_part_size(s: &ComputedStyle, height: bool, auto: f32, base: f32, zoom: f32) -> f32 {
    if ident(s, P::Display) == Some(K::None) {
        return 0.0;
    }
    let [size, min, max] = if height {
        [P::Height, P::MinHeight, P::MaxHeight]
    } else {
        [P::Width, P::MinWidth, P::MaxWidth]
    };
    let compute = |p| {
        let px = match lp(get(s, p)) {
            Some(Lp::Px(n)) => n,
            Some(Lp::Calc(c)) => crate::calc::resolve(c, base),
            None => return auto,
        };
        LayoutUnit::from_f32(px * zoom).to_int() as f32 / zoom
    };
    let size = compute(size);
    let max = match ident(s, max) {
        Some(K::None) => size,
        _ => compute(max),
    };
    let min = match ident(s, min) {
        Some(K::Auto) => 0.0,
        _ => compute(min),
    };
    size.min(max).max(min)
}

/// Поля части своей полосы вдоль оси, физические px: проценты — от 0 (`ComputeMargin`,
/// layout_custom_scrollbar_part.cc:222).
pub(crate) fn scrollbar_part_margins(s: &ComputedStyle, horizontal: bool, zoom: f32) -> [i32; 2] {
    let sides = if horizontal { [P::MarginLeft, P::MarginRight] } else { [P::MarginTop, P::MarginBottom] };
    sides.map(|p| match lp(get(s, p)) {
        Some(Lp::Px(n)) => LayoutUnit::from_f32(n * zoom).round(),
        Some(Lp::Calc(c)) => LayoutUnit::from_f32(crate::calc::resolve(c, 0.0) * zoom).round(),
        None => 0,
    })
}

/// `scrollbar-gutter`: `stable` и `both-edges`.
pub(crate) fn scrollbar_gutter(s: &ComputedStyle) -> (bool, bool) {
    let w = words(get(s, P::ScrollbarGutter));
    (w.contains(&K::Stable), w.contains(&K::BothEdges))
}

/// `ComputedStyle::HasResize`.
pub(crate) fn has_resizer(s: &ComputedStyle) -> bool {
    !matches!(ident(s, P::Resize), None | Some(K::None))
}

fn safety(w: &[K]) -> AlignmentSafety {
    if w.contains(&K::Safe) {
        AlignmentSafety::Safe
    } else if w.contains(&K::Unsafe) {
        AlignmentSafety::Unsafe
    } else {
        AlignmentSafety::Default
    }
}

/// `align-items`, `align-self`, `justify-items`, `justify-self`; `None` — `auto` (и `legacy`
/// без позиции). `left`/`right` — начало и конец строки при `direction`.
fn self_alignment(s: &ComputedStyle, p: P) -> Option<AlignItems> {
    let w = words(get(s, p));
    let rtl = direction(s) == Direction::Rtl;
    let (left, right) = if rtl {
        (AlignItems::END, AlignItems::START)
    } else {
        (AlignItems::START, AlignItems::END)
    };
    let a = w.iter().find_map(|k| {
        Some(match k {
            K::Normal => AlignItems::NORMAL,
            K::Stretch => AlignItems::STRETCH,
            K::Baseline => AlignItems::BASELINE,
            K::Start => AlignItems::START,
            K::End => AlignItems::END,
            K::FlexStart => AlignItems::FLEX_START,
            K::FlexEnd => AlignItems::FLEX_END,
            K::SelfStart => AlignItems::SELF_START,
            K::SelfEnd => AlignItems::SELF_END,
            K::Center => AlignItems::CENTER,
            K::Left => left,
            K::Right => right,
            _ => return None,
        })
    })?;
    Some(a.with_safety(safety(&w)))
}

/// `justify-content`, `align-content`.
fn content_alignment(s: &ComputedStyle, p: P) -> AlignContent {
    let w = words(get(s, p));
    let rtl = direction(s) == Direction::Rtl;
    let (left, right) = if rtl {
        (AlignContent::END, AlignContent::START)
    } else {
        (AlignContent::START, AlignContent::END)
    };
    let a = w
        .iter()
        .find_map(|k| {
            Some(match k {
                K::Normal => AlignContent::NORMAL,
                K::Stretch => AlignContent::STRETCH,
                K::SpaceBetween => AlignContent::SPACE_BETWEEN,
                K::SpaceAround => AlignContent::SPACE_AROUND,
                K::SpaceEvenly => AlignContent::SPACE_EVENLY,
                K::Start => AlignContent::START,
                K::End => AlignContent::END,
                K::FlexStart => AlignContent::FLEX_START,
                K::FlexEnd => AlignContent::FLEX_END,
                K::Center => AlignContent::CENTER,
                K::Left => left,
                K::Right => right,
                // `baseline` в `align-content` — выравнивание `start` (CSS Align 3 §4.2).
                K::Baseline => AlignContent::START,
                _ => return None,
            })
        })
        .unwrap_or(AlignContent::NORMAL);
    AlignContent {
        keyword: a.keyword,
        safety: safety(&w),
    }
}

fn gap(s: &ComputedStyle, p: P) -> LengthPercentage {
    // `normal` у flex и grid — 0.
    length_percentage(get(s, p))
}

fn number(s: &ComputedStyle, p: P, initial: f32) -> f32 {
    match get(s, p) {
        Some(Value::Numeric(n, Unit::Number | Unit::Integer)) => *n as f32,
        _ => initial,
    }
}

/// Цель проверки попадания (Blink `LayoutObject::VisibleToHitTestRequest`): `visibility:
/// visible` и `UsedPointerEvents` не `none` (у инертного — `none`, computed_style.h:1865).
pub(crate) fn hit_testable(s: &ComputedStyle) -> bool {
    !matches!(ident(s, P::Visibility), Some(K::Hidden | K::Collapse))
        && ident(s, P::PointerEvents) != Some(K::None)
        && !s.is_inert()
}

/// Бокс рисует себя: `visibility: visible` (CSS 2 §11.2: `hidden`/`collapse` — нет, потомки —
/// по своему значению).
pub(crate) fn visible(s: &ComputedStyle) -> bool {
    !matches!(ident(s, P::Visibility), Some(K::Hidden | K::Collapse))
}

/// `opacity` (CSS Color 4 §3.2): вычисленное значение из `ComputedStyle::opacity()`.
pub(crate) fn opacity(s: &ComputedStyle) -> f32 {
    s.opacity()
}

/// Фон элемента виден (CSS Backgrounds 3 §2.11.2): `background-color` не прозрачный или
/// `background-image` не `none`.
pub(crate) fn has_background(s: &ComputedStyle) -> bool {
    background_color(s).is_some()
        || !matches!(
            get(s, P::BackgroundImage),
            Some(Value::Ident(K::None)) | None
        )
}

/// Цвет рисования свойства `p` (`untra_style::used_color`); рисовать нечего — прозрачный.
pub(crate) fn color(s: &ComputedStyle, p: P) -> crate::Color {
    untra_style::used_color(s, p).map_or(crate::Color::TRANSPARENT, |c| crate::Color {
        r: c.r as f32,
        g: c.g as f32,
        b: c.b as f32,
        a: c.a as f32,
    })
}

/// Цвет фона (`background-color`); прозрачный — `None`.
pub(crate) fn background_color(s: &ComputedStyle) -> Option<crate::Color> {
    Some(color(s, P::BackgroundColor)).filter(|c| c.a > 0.0)
}

/// Стили и цвета сторон рамки: сверху, справа, снизу, слева.
pub(crate) fn border_sides(s: &ComputedStyle) -> [(crate::BorderStyle, crate::Color); 4] {
    use crate::BorderStyle as B;
    [
        (P::BorderTopStyle, P::BorderTopColor),
        (P::BorderRightStyle, P::BorderRightColor),
        (P::BorderBottomStyle, P::BorderBottomColor),
        (P::BorderLeftStyle, P::BorderLeftColor),
    ]
    .map(|(st, c)| {
        let style = match ident(s, st) {
            Some(K::Hidden) => B::Hidden,
            Some(K::Solid) => B::Solid,
            Some(K::Dashed) => B::Dashed,
            Some(K::Dotted) => B::Dotted,
            Some(K::Double) => B::Double,
            Some(K::Groove) => B::Groove,
            Some(K::Ridge) => B::Ridge,
            Some(K::Inset) => B::Inset,
            Some(K::Outset) => B::Outset,
            _ => B::None,
        };
        (style, color(s, c))
    })
}

/// Стековый контекст бокса и его `z-index` (Blink `StyleAdjuster`: `z-index` действует у
/// позиционированного бокса и у ребёнка flex/grid): `z-index` не `auto` там, где действует, или
/// другой признак (`paint/stacking.rs`; `auto` таких — 0). `inline` — строчный незамещённый бокс,
/// `fixed_block` — бокс содержащий блок для `fixed`. `None` — не создаёт.
pub(crate) fn stacking(
    s: &ComputedStyle,
    positioned: bool,
    fixed_or_sticky: bool,
    item: bool,
    inline: bool,
    fixed_block: bool,
) -> Option<i32> {
    let z_index = positioned || item;
    let z = match get(s, P::ZIndex) {
        Some(Value::Numeric(n, Unit::Integer)) if z_index => Some(*n as i32),
        _ => None,
    };
    z.or_else(|| {
        crate::paint::stacking::creates(s, positioned, fixed_or_sticky, z_index, inline, fixed_block)
            .then_some(0)
    })
}

/// `order` (CSS Display 3 §5.4): целое, начальное 0.
pub(crate) fn order(s: &ComputedStyle) -> i32 {
    match get(s, P::Order) {
        Some(Value::Numeric(n, Unit::Integer)) => *n as i32,
        _ => 0,
    }
}

fn float(s: &ComputedStyle, rtl: bool) -> Float {
    match ident(s, P::Float) {
        Some(K::Left) => Float::Left,
        Some(K::Right) => Float::Right,
        Some(K::InlineStart) => {
            if rtl {
                Float::Right
            } else {
                Float::Left
            }
        }
        Some(K::InlineEnd) => {
            if rtl {
                Float::Left
            } else {
                Float::Right
            }
        }
        _ => Float::None,
    }
}

fn clear(s: &ComputedStyle, rtl: bool) -> Clear {
    match ident(s, P::Clear) {
        Some(K::Left) => Clear::Left,
        Some(K::Right) => Clear::Right,
        Some(K::Both) => Clear::Both,
        Some(K::InlineStart) => {
            if rtl {
                Clear::Right
            } else {
                Clear::Left
            }
        }
        Some(K::InlineEnd) => {
            if rtl {
                Clear::Left
            } else {
                Clear::Right
            }
        }
        _ => Clear::None,
    }
}

fn grid_auto_flow(s: &ComputedStyle) -> GridAutoFlow {
    let w = words(get(s, P::GridAutoFlow));
    match (w.contains(&K::Column), w.contains(&K::Dense)) {
        (false, false) => GridAutoFlow::Row,
        (false, true) => GridAutoFlow::RowDense,
        (true, false) => GridAutoFlow::Column,
        (true, true) => GridAutoFlow::ColumnDense,
    }
}

/// Стиль Taffy бокса элемента с видом `display`.
pub(crate) fn element_style(s: &ComputedStyle, display: Display) -> Style {
    let mut style = box_style(s, display);
    crate::grid::apply(s, &mut style);
    style
}

fn box_style(s: &ComputedStyle, display: Display) -> Style {
    let rtl = direction(s) == Direction::Rtl;
    let auto = LengthPercentageAuto::auto();
    let zero = LengthPercentageAuto::length(0.0);
    let lpa = |p: P, init| length_percentage_auto(get(s, p), init);
    let lp = |p: P| length_percentage(get(s, p));
    Style {
        display,
        box_sizing: match ident(s, P::BoxSizing) {
            Some(K::BorderBox) => BoxSizing::BorderBox,
            _ => BoxSizing::ContentBox,
        },
        direction: direction(s),
        text_align: legacy_text_align(s),
        overflow: overflow(s),
        scrollbar_width: 0.0,
        scrollbar_height: 0.0,
        float: float(s, rtl),
        clear: clear(s, rtl),
        position: position(s),
        inset: Rect {
            left: lpa(P::Left, auto),
            right: lpa(P::Right, auto),
            top: lpa(P::Top, auto),
            bottom: lpa(P::Bottom, auto),
        },
        size: Size {
            width: dimension(get(s, P::Width)),
            height: dimension(get(s, P::Height)),
        },
        min_size: Size {
            width: lpa(P::MinWidth, auto),
            height: lpa(P::MinHeight, auto),
        },
        max_size: Size {
            width: lpa(P::MaxWidth, auto),
            height: lpa(P::MaxHeight, auto),
        },
        margin: Rect {
            left: lpa(P::MarginLeft, zero),
            right: lpa(P::MarginRight, zero),
            top: lpa(P::MarginTop, zero),
            bottom: lpa(P::MarginBottom, zero),
        },
        padding: Rect {
            left: lp(P::PaddingLeft),
            right: lp(P::PaddingRight),
            top: lp(P::PaddingTop),
            bottom: lp(P::PaddingBottom),
        },
        border: Rect {
            left: border_width(s, P::BorderLeftWidth, P::BorderLeftStyle),
            right: border_width(s, P::BorderRightWidth, P::BorderRightStyle),
            top: border_width(s, P::BorderTopWidth, P::BorderTopStyle),
            bottom: border_width(s, P::BorderBottomWidth, P::BorderBottomStyle),
        },
        align_items: self_alignment(s, P::AlignItems).unwrap_or(AlignItems::NORMAL),
        align_self: self_alignment(s, P::AlignSelf),
        justify_items: self_alignment(s, P::JustifyItems).unwrap_or(AlignItems::NORMAL),
        justify_self: self_alignment(s, P::JustifySelf),
        align_content: content_alignment(s, P::AlignContent),
        justify_content: content_alignment(s, P::JustifyContent),
        gap: Size {
            width: gap(s, P::ColumnGap),
            height: gap(s, P::RowGap),
        },
        flex_direction: match ident(s, P::FlexDirection) {
            Some(K::Column) => FlexDirection::Column,
            Some(K::RowReverse) => FlexDirection::RowReverse,
            Some(K::ColumnReverse) => FlexDirection::ColumnReverse,
            _ => FlexDirection::Row,
        },
        flex_wrap: match ident(s, P::FlexWrap) {
            Some(K::Wrap) => FlexWrap::Wrap,
            Some(K::WrapReverse) => FlexWrap::WrapReverse,
            _ => FlexWrap::NoWrap,
        },
        flex_basis: dimension(get(s, P::FlexBasis)),
        flex_grow: number(s, P::FlexGrow, 0.0),
        flex_shrink: number(s, P::FlexShrink, 1.0),
        grid_auto_flow: grid_auto_flow(s),
        aspect_ratio: aspect_ratio(s).1.map(Ratio::to_f32),
        ..Style::DEFAULT
    }
}

/// Лист текста: блочный бокс без полей и рамок, направление — от родителя.
pub(crate) fn text_style(parent: &ComputedStyle) -> Style {
    Style {
        display: Display::Block,
        direction: direction(parent),
        ..Style::DEFAULT
    }
}

/// `white-space-collapse` (CSS Text 4 §3.1; Blink `WhiteSpaceCollapse`). `preserve-spaces` Blink
/// не поддерживает — как начальное значение.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum WhiteSpace {
    Collapse,
    Preserve,
    PreserveBreaks,
    BreakSpaces,
}

impl WhiteSpace {
    /// `ShouldPreserveWhiteSpaces`.
    pub fn preserves_spaces(self) -> bool {
        matches!(self, WhiteSpace::Preserve | WhiteSpace::BreakSpaces)
    }
    /// `ShouldPreserveBreaks`.
    pub fn preserves_breaks(self) -> bool {
        self != WhiteSpace::Collapse
    }
}

pub(crate) fn white_space_collapse(s: &ComputedStyle) -> WhiteSpace {
    match ident(s, P::WhiteSpaceCollapse) {
        Some(K::Preserve) => WhiteSpace::Preserve,
        Some(K::PreserveBreaks) => WhiteSpace::PreserveBreaks,
        Some(K::BreakSpaces) => WhiteSpace::BreakSpaces,
        _ => WhiteSpace::Collapse,
    }
}

/// `text-wrap-mode` не `nowrap` (Blink `ShouldWrapLine`).
pub(crate) fn wraps(s: &ComputedStyle) -> bool {
    ident(s, P::TextWrapMode) != Some(K::Nowrap)
}

/// `font-size` в px.
pub(crate) fn font_size(s: &ComputedStyle) -> f32 {
    match get(s, P::FontSize) {
        Some(Value::Numeric(n, Unit::Length("px"))) => *n as f32,
        _ => 16.0,
    }
}

/// Вычисленный `line-height`: `normal`, доля размера шрифта (число или процент) или длина в px.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum LineHeight {
    Normal,
    /// В процентах размера шрифта: Blink хранит число `n` как `n * 100` %.
    Percent(f32),
    Px(f32),
}

pub(crate) fn line_height(s: &ComputedStyle) -> LineHeight {
    match get(s, P::LineHeight) {
        Some(Value::Numeric(n, Unit::Number | Unit::Integer)) => {
            LineHeight::Percent(*n as f32 * 100.0)
        }
        Some(Value::Numeric(n, Unit::Percent)) => LineHeight::Percent(*n as f32),
        Some(Value::Numeric(n, Unit::Length("px"))) => LineHeight::Px(*n as f32),
        _ => LineHeight::Normal,
    }
}

/// Выравнивание строки (`text-align`, CSS Text 3 §6.1). `match-parent` — как `start`
/// (`SPEC.md`, «Остаток»); `-webkit-left`/`-right`/`-center` — как `left`/`right`/`center`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Align {
    Start,
    End,
    Left,
    Right,
    Center,
    Justify,
}

fn align(k: Option<K>) -> Option<Align> {
    Some(match k? {
        K::End => Align::End,
        K::Left | K::WebkitLeft => Align::Left,
        K::Right | K::WebkitRight => Align::Right,
        K::Center | K::WebkitCenter => Align::Center,
        K::Justify => Align::Justify,
        K::Auto => return None,
        _ => Align::Start,
    })
}

/// `text-align: -webkit-left/-right/-center` для блочных детей (Blink
/// `WebkitTextAlignAndJustifySelfOffset`); остальные значения — `Auto`.
fn legacy_text_align(s: &ComputedStyle) -> TextAlign {
    match ident(s, P::TextAlign) {
        Some(K::WebkitLeft) => TextAlign::LegacyLeft,
        Some(K::WebkitRight) => TextAlign::LegacyRight,
        Some(K::WebkitCenter) => TextAlign::LegacyCenter,
        _ => TextAlign::Auto,
    }
}

pub(crate) fn text_align(s: &ComputedStyle) -> Align {
    align(ident(s, P::TextAlign)).unwrap_or(Align::Start)
}

/// `text-align-last`; `auto` — `None`.
pub(crate) fn text_align_last(s: &ComputedStyle) -> Option<Align> {
    align(ident(s, P::TextAlignLast))
}

/// Поведение исходного `display` у вынесенного бокса (Blink `IsOriginalDisplayInlineType`):
/// строчный уровень.
pub(crate) fn original_inline(s: &ComputedStyle) -> bool {
    // `display` вычисленного стиля уже блокифицирован (`position: absolute`): признак хранит
    // `style` до блокификации; без него — `true`.
    !matches!(
        s.extra("IsOriginalDisplayInlineType"),
        Some(Value::Ident(K::False))
    )
}

/// Роль бокса в таблице по `display` (CSS 2.2 §17.2).
pub(crate) fn table_role(s: &ComputedStyle) -> Option<Role> {
    let w = words(get(s, P::Display));
    w.iter().find_map(|k| {
        Some(match k {
            K::Table | K::InlineTable => Role::Table,
            K::TableCaption => Role::Caption,
            K::TableHeaderGroup => Role::Header,
            K::TableFooterGroup => Role::Footer,
            K::TableRowGroup => Role::Body,
            K::TableRow => Role::Row,
            K::TableCell => Role::Cell,
            K::TableColumnGroup => Role::ColGroup,
            K::TableColumn => Role::Col,
            _ => return None,
        })
    })
}

/// Длина свойства размера для таблиц (Blink `Length`): `px` — `Fixed`, проценты — `Percent`.
fn table_len(v: Option<&Value>) -> Len {
    if let Some(Value::Numeric(n, Unit::Percent)) = v {
        return Len::Percent(*n as f32);
    }
    match lp(v) {
        Some(Lp::Px(n)) => Len::Fixed(n),
        None if matches!(v, Some(Value::Ident(K::Auto | K::None)) | None) => Len::Auto,
        _ => Len::Other,
    }
}

fn axis_lens(s: &ComputedStyle, size: P, min: P, max: P) -> AxisLens {
    AxisLens {
        size: table_len(get(s, size)),
        min: table_len(get(s, min)),
        max: table_len(get(s, max)),
    }
}

/// `border-spacing` в `px` (по горизонтали, по вертикали).
fn border_spacing(s: &ComputedStyle) -> (f32, f32) {
    let px = |p: P| match lp(get(s, p)) {
        Some(Lp::Px(n)) => n,
        _ => 0.0,
    };
    (
        px(P::WebkitBorderHorizontalSpacing),
        px(P::WebkitBorderVerticalSpacing),
    )
}

/// Выравнивание содержимого ячейки (Blink `ComputeContentAlignmentForTableCell`): `align-content`,
/// при `normal` — `vertical-align`.
fn cell_align(s: &ComputedStyle) -> CellAlign {
    let w = words(get(s, P::AlignContent));
    let unsafe_ = w.contains(&K::Unsafe);
    let center = if unsafe_ {
        CellAlign::UnsafeCenter
    } else {
        CellAlign::SafeCenter
    };
    let end = if unsafe_ {
        CellAlign::UnsafeEnd
    } else {
        CellAlign::SafeEnd
    };
    let a = w.iter().find_map(|k| {
        Some(match k {
            K::SpaceBetween | K::Stretch => CellAlign::Start,
            K::SpaceAround | K::SpaceEvenly => CellAlign::SafeCenter,
            K::Center => center,
            K::End | K::FlexEnd => end,
            K::Start | K::FlexStart => CellAlign::Start,
            K::Baseline if w.contains(&K::Last) => CellAlign::SafeEnd,
            K::Baseline => CellAlign::Baseline,
            _ => return None,
        })
    });
    if let Some(a) = a {
        return a;
    }
    match ident(s, P::VerticalAlign) {
        Some(K::Top) => CellAlign::Start,
        Some(K::Middle) => CellAlign::SafeCenter,
        Some(K::Bottom) => CellAlign::SafeEnd,
        _ => CellAlign::Baseline,
    }
}

/// Свойства части таблицы `role` из её стиля; `span` и прочее из атрибутов — 1.
pub(crate) fn table_part(s: &ComputedStyle, role: Role) -> Part {
    let collapse = ident(s, P::BorderCollapse) == Some(K::Collapse);
    let width = axis_lens(s, P::Width, P::MinWidth, P::MaxWidth);
    let max_content_width = matches!(
        get(s, P::Width),
        Some(Value::Ident(K::MaxContent | K::WebkitMaxContent))
    );
    Part {
        role,
        // `ComputedStyle::IsFixedTableLayout`.
        fixed: ident(s, P::TableLayout) == Some(K::Fixed)
            && width.size != Len::Auto
            && !max_content_width,
        collapse,
        spacing: if collapse {
            (0.0, 0.0)
        } else {
            border_spacing(s)
        },
        caption_bottom: ident(s, P::CaptionSide) == Some(K::Bottom),
        collapsed: ident(s, P::Visibility) == Some(K::Collapse),
        align: cell_align(s),
        colspan: 1,
        rowspan: 1,
        span: 1,
        width,
        height: axis_lens(s, P::Height, P::MinHeight, P::MaxHeight),
        max_content_width,
        allow_percent_intrinsic: true,
        nowrap_quirk: false,
        shift: 0.0,
    }
}

/// Части анонимного бокса таблицы со стилем родителя `parent`: наследуемые свойства — его,
/// прочие — начальные.
pub(crate) fn table_part_anonymous(parent: &ComputedStyle, role: Role) -> Part {
    let auto = AxisLens {
        size: Len::Auto,
        min: Len::Auto,
        max: Len::Auto,
    };
    Part {
        fixed: false,
        align: CellAlign::Baseline,
        width: auto,
        height: auto,
        max_content_width: false,
        ..table_part(parent, role)
    }
}

#[cfg(test)]
mod tests {
    use super::line_px;

    /// `k` физических px после раскладки усекаются снова в `k`, а целые px CSS остаются целыми. У
    /// плотности, не точной во `float`, широкие линии (117 физических px при 1.3) не разрешимы.
    #[test]
    fn line_width_keeps_physical_px() {
        let exact = [1.0f32, 1.25, 1.5, 1.75, 2.0, 2.25, 2.5, 3.0].map(|z| (z, 1000));
        let inexact = [1.1f32, 1.2, 1.3, 1.4, 1.666_666_7].map(|z| (z, 100));
        for (zoom, widest) in exact.into_iter().chain(inexact) {
            for k in 1..=widest {
                let n = f64::from(k) / f64::from(zoom);
                let got = line_px(n);
                assert_eq!((got * zoom).floor(), k as f32, "{k} при {zoom}: {got}");
                if (n - n.round()).abs() < 1e-5 {
                    assert_eq!(got, n.round() as f32, "{k} при {zoom}");
                }
            }
        }
    }
}
