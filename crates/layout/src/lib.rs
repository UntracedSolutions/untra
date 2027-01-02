//! Раскладка (ADR 040): дерево блоков по вычисленным стилям, алгоритмы Taffy за трейтом
//! `LayoutTree`, результат в `LayoutUnit`, запросы CSSOM View. Цепочка: `page` → `dom` →
//! `layout` → `style` → `css`.
#![forbid(unsafe_code)]

mod background;
mod gradient;
mod boxes;
mod calc;
mod convert;
mod counts;
mod fieldset;
mod flex;
mod font_select;
mod form;
mod generated;
mod grid;
mod image_fallback;
mod inline;
mod multicol;
mod paint;
mod partial;
mod positioned;
mod pseudo_box;
mod repaint;
mod replaced;
mod script_run;
mod scroll;
mod scrollbar;
mod table;
mod text;
mod text_decoration;
mod top_layer;
pub mod text_transform;
mod transform;
mod unit;
mod writing_mode;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use selectors::context::QuirksMode;
use taffy::{MaybeResolve, ResolveOrZero};
use untra_style::{ComputedStyle, StyleTree, Styles};

pub use gradient::Gradient;
use generated::{Owner, Part};
pub use background::{
    Area as ImageArea, BoxRects, Content as ImageContent, Fit as ObjectFit, Images,
    Layer as ImageLayer, Repeat as ImageRepeat, Source as LayerSource, Tiles,
};
pub use boxes::replaced_by_element;
#[doc(hidden)]
pub use counts::{LayoutCounts, layout_counts_for_testing};
pub use form::{Control, DatePart, FieldState, control_by_element, control_with};
use calc::resolve;
use writing_mode::Frame;
pub use grid::{GridAxis, GridTracks};
pub use partial::{Change, Refusal, relayout_partial};
pub use repaint::Repaint;
pub use scrollbar::ScrollbarHint;
pub use paint::{
    Border, BorderSide, BorderStyle, CanvasBackground, Color, Decoration, PaintBox, PaintClip, PaintImages, PaintItem,
    PaintScrollbars, PaintSurface, PaintText, Radii, RoundedClip, ScrollCorner, ScrollbarAxis, Shadow,
    inside_border_contour,
};
pub use scroll::{ScrollAlign, ScrollBehavior, ScrolledArea};
pub use font_select::{FaceLookup, FontSelector, NoFontFaces};
pub use text::{DocumentText, GfxText, text_indent, text_spacing};
pub use transform::{Quad, RectF};
pub use unit::LayoutUnit;

/// Ребёнок узла в плоском дереве.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Child {
    /// Элемент — индекс `StyleTree`.
    Element(u32),
    /// Текстовый узел — идентификатор вызывающего (`LayoutTree::text`).
    Text(u32),
}

/// Дерево для раскладки: дети по порядку плоского дерева и текст поверх `StyleTree`.
pub trait LayoutTree: StyleTree {
    /// Корневой элемент документа (`documentElement`).
    fn document_element(&self) -> Option<u32>;
    /// Элемент `body` документа (`document.body`, HTML 3.1.3).
    fn body(&self) -> Option<u32>;
    /// Элемент в пространстве имён HTML.
    fn is_html_element(&self, idx: u32) -> bool;
    /// Дети элемента в плоском дереве по порядку.
    fn children(&self, idx: u32) -> impl Iterator<Item = Child> + '_;
    /// Элементы верхнего слоя по порядку списка (`Document::TopLayerElements`), без `::backdrop`.
    fn top_layer(&self) -> &[u32] {
        &[]
    }
    /// Данные текстового узла.
    fn text(&self, id: u32) -> &str;
    /// Атрибут `colspan` ячейки таблицы (HTML 4.9.11, `td`/`th`): разобранное значение, 1 без
    /// атрибута.
    fn colspan(&self, _idx: u32) -> u32 {
        1
    }
    /// Атрибут `rowspan` ячейки: разобранное значение (0 — до конца секции), 1 без атрибута.
    fn rowspan(&self, _idx: u32) -> u32 {
        1
    }
    /// Атрибут `span` у `col`/`colgroup`, 1 без атрибута.
    fn col_span(&self, _idx: u32) -> u32 {
        1
    }
    /// Замещаемый элемент (Blink `LayoutReplaced`) и его собственные размеры; `None` — бокс
    /// обычный. По умолчанию — по элементу и атрибутам, без загруженного содержимого
    /// (`SPEC.md`, «Замещаемые элементы»).
    fn replaced(&self, idx: u32) -> Option<NaturalSize> {
        boxes::replaced_by_element(self, idx)
    }
    /// Запасное содержимое изображения (Blink `HTMLImageFallbackHelper`): `Some` у `img` без
    /// картинки (нет источника или ошибка загрузки; пока грузится — `None`) и у
    /// `input type=image` без источника. Бокс хозяина — обычный (не замещаемый), в нём — теневое
    /// дерево с текстом `alt` (`SPEC.md`). По умолчанию `None`.
    fn image_fallback(&self, _idx: u32) -> Option<ImageFallback> {
        None
    }
    /// Собственные размеры изображения `url()` в `content` псевдоэлемента хозяина `host` (Blink
    /// `LayoutImageResourceStyleImage::GetNaturalDimensions`): `url` — текст `url()` вычисленного
    /// стиля, адрес разрешает и загружает реализация. `None` — размер недоступен (грузится,
    /// ошибка): бокс изображения 0×0, как у Blink (`LayoutImage::UpdateNaturalSizeIfNeeded`).
    /// По умолчанию `None`.
    fn style_image(&self, _host: u32, _url: &str) -> Option<NaturalSize> {
        None
    }
    /// Поле формы; `None` — обычный бокс. По умолчанию — по элементу и атрибутам: значения, набранные
    /// пользователем и заданные сценарием, и надписи на языке профиля даёт дерево.
    fn control(&self, idx: u32) -> Option<Control> {
        form::control_by_element(self, idx)
    }
    /// Толщина полос прокрутки, занимающих место (Blink `ScrollbarTheme::ScrollbarThickness`), —
    /// из профиля. По умолчанию 0: полосы поверх содержимого или скрыты.
    fn scrollbars(&self) -> ScrollbarWidths {
        ScrollbarWidths::default()
    }
    /// Есть ли полосы окна (Blink: при печати `LayoutView` раскладывается по листу без полос
    /// окна, полосы контейнеров остаются). По умолчанию — есть.
    fn window_scrollbars(&self) -> bool {
        true
    }
    /// Основной язык профиля (BCP 47): надписи и шаблоны полей форм. По умолчанию en-US.
    fn language(&self) -> &str {
        "en-US"
    }
    /// Документ основного окна вкладки (Blink `LocalFrame::IsOutermostMainFrame`); `false` — кадр
    /// (`iframe`): вертикальная полоса окна в RTL у него слева.
    fn outermost_main_frame(&self) -> bool {
        true
    }
}

/// Толщина полосы прокрутки в CSS px при `scrollbar-width: auto` и `thin`; 0 — места не занимает.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct ScrollbarWidths {
    pub auto: LayoutUnit,
    pub thin: LayoutUnit,
}

/// Данные хозяина запасного содержимого изображения (Blink `StyleUAShadowHostData`).
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct ImageFallback {
    /// `input type=image` (не `img`).
    pub input: bool,
    /// `HTMLElement::AltText()`: у `img` — `alt`, иначе `title`; у `input` — `alt`, `title`,
    /// `value`, иначе надпись «Submit»; `None` — нет ни одного.
    pub alt_text: Option<String>,
    /// Атрибут `alt` пуст или отсутствует (`AltAttribute().empty()`).
    pub alt_attr_empty: bool,
    /// Атрибут `src` непуст (`!SrcAttribute().empty()`).
    pub src_set: bool,
}

/// Собственные размеры замещаемого элемента (Blink `PhysicalNaturalSizingInfo`): ширина и
/// высота поля содержимого и соотношение сторон (ширина / высота); каждое может отсутствовать.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct NaturalSize {
    pub width: Option<f32>,
    pub height: Option<f32>,
    pub ratio: Option<f32>,
}

impl NaturalSize {
    /// Нет собственных размеров (Blink `PhysicalNaturalSizingInfo::None`): раскладка берёт
    /// размер по умолчанию 300×150.
    pub const NONE: NaturalSize = NaturalSize {
        width: None,
        height: None,
        ratio: None,
    };

    /// Заданный размер (Blink `MakeFixed`): соотношение — только у непустого.
    pub fn fixed(width: f32, height: f32) -> NaturalSize {
        NaturalSize {
            width: Some(width),
            height: Some(height),
            ratio: (width > 0.0 && height > 0.0).then_some(width / height),
        }
    }
}

/// Метрики первичного шрифта стиля (Blink `FontHeight` из `SimpleFontData`): `ascent` и
/// `descent` — выше и ниже базовой линии, `line_spacing` — высота строки при
/// `line-height: normal`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct FontMetrics {
    pub ascent: LayoutUnit,
    pub descent: LayoutUnit,
    pub line_spacing: LayoutUnit,
}

/// Замер текста (реализует `gfx`); `style` — стиль элемента, которому принадлежит текст.
pub trait TextMeasure {
    /// Ширина отрезка текста в одну строку (Blink `ShapeResult::SnappedWidth`).
    fn width(&self, text: &str, style: &ComputedStyle) -> LayoutUnit;
    /// Ширина отрезка без округления (Blink `ComputeTextWidth`, `float`); по умолчанию — `width`.
    fn text_width(&self, text: &str, style: &ComputedStyle) -> f32 {
        self.width(text, style).to_f32()
    }
    /// Ширина отрезка без `letter-spacing` и `word-spacing` стиля: шаг табуляции (Blink
    /// `SimpleFontData::SpaceWidth`), дефис переноса (`HyphenResult`, hyphen_result.cc:13);
    /// по умолчанию — `text_width` стиля с нулевыми интервалами.
    fn plain_width(&self, text: &str, style: &ComputedStyle) -> f32 {
        match text::without_spacing(style) {
            Some(plain) => self.text_width(text, &plain),
            None => self.text_width(text, style),
        }
    }
    /// Метрики первичного шрифта.
    fn metrics(&self, style: &ComputedStyle) -> FontMetrics;
    /// Метрики шрифтов, которыми реально замеряется `text` (Blink `ShapeResult::UsedFonts`):
    /// по одному на прогон; пусто — шрифты не известны, берётся первичный.
    fn used_fonts(&self, _text: &str, _style: &ComputedStyle) -> Vec<FontMetrics> {
        Vec::new()
    }
    /// Пикселей раскладки Blink в CSS px (`LayoutZoomFactor`): в целых таких пикселях — поля и
    /// фигура маркера списка.
    fn layout_zoom(&self) -> f32 {
        1.0
    }
    /// Высота x первичного шрифта (Blink `FontMetrics::XHeight`) для `vertical-align: middle`;
    /// `None` — неизвестна: сдвиг без неё, как у Blink без первичного шрифта.
    fn x_height(&self, _style: &ComputedStyle) -> Option<f32> {
        None
    }
    /// Подъём em-бокса первичного шрифта (Blink `SimpleFontData::NormalizedTypoAscent`); `None` —
    /// по отношению подъёма к спуску из `metrics`.
    fn em_ascent(&self, _style: &ComputedStyle) -> Option<f32> {
        None
    }
    /// Средняя и наибольшая ширина знака первичного шрифта (Blink `SimpleFontData::AvgCharWidth`,
    /// `MaxCharWidth`: `xAvgCharWidth` из OS/2 и правило платформы) — ширина полей форм; `None` —
    /// неизвестны: ширина «0», как у Blink без верного `avgCharWidth`.
    fn char_widths(&self, _style: &ComputedStyle) -> Option<(f32, f32)> {
        None
    }
}

/// Замер без шрифтов (до `gfx`): ширина текста 0, у шрифта — высота `line_height` над базовой
/// линией.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct NoTextShaping {
    pub line_height: LayoutUnit,
}

impl TextMeasure for NoTextShaping {
    fn width(&self, _: &str, _: &ComputedStyle) -> LayoutUnit {
        LayoutUnit::ZERO
    }
    fn metrics(&self, _: &ComputedStyle) -> FontMetrics {
        FontMetrics {
            ascent: self.line_height,
            descent: LayoutUnit::ZERO,
            line_spacing: self.line_height,
        }
    }
}

/// Окно просмотра (начальный содержащий блок) в CSS px — вход от вызывающего.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Viewport {
    pub width: LayoutUnit,
    pub height: LayoutUnit,
}

/// Смещение в координатах документа.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct PhysicalOffset {
    pub left: LayoutUnit,
    pub top: LayoutUnit,
}

impl std::ops::Add for PhysicalOffset {
    type Output = PhysicalOffset;
    fn add(self, o: PhysicalOffset) -> PhysicalOffset {
        PhysicalOffset {
            left: self.left + o.left,
            top: self.top + o.top,
        }
    }
}

impl std::ops::Sub for PhysicalOffset {
    type Output = PhysicalOffset;
    fn sub(self, o: PhysicalOffset) -> PhysicalOffset {
        PhysicalOffset {
            left: self.left - o.left,
            top: self.top - o.top,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct PhysicalSize {
    pub width: LayoutUnit,
    pub height: LayoutUnit,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct PhysicalRect {
    pub offset: PhysicalOffset,
    pub size: PhysicalSize,
}

/// Ширины по сторонам бокса (рамка, поле или внешний отступ).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct BoxEdges {
    pub top: LayoutUnit,
    pub right: LayoutUnit,
    pub bottom: LayoutUnit,
    pub left: LayoutUnit,
}

impl BoxEdges {
    fn of(r: taffy::Rect<f32>) -> Self {
        BoxEdges {
            top: unit(r.top),
            right: unit(r.right),
            bottom: unit(r.bottom),
            left: unit(r.left),
        }
    }
}

/// Блочная модель бокса ([`Layout::box_model`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct BoxModel {
    /// Рамка в координатах окна.
    pub border_box: PhysicalRect,
    pub border: BoxEdges,
    pub padding: BoxEdges,
    pub margin: BoxEdges,
}

/// Использованные вставки позиционированного бокса ([`Layout::used_insets`]): физические
/// стороны; `None` — Blink отдаёт вычисленное значение стороны (`auto`).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct UsedInsets {
    pub top: Option<LayoutUnit>,
    pub right: Option<LayoutUnit>,
    pub bottom: Option<LayoutUnit>,
    pub left: Option<LayoutUnit>,
}

/// Разрешённое значение `transform` ([`Layout::used_transform`]), числа по столбцам (Blink
/// `ComputedStyleUtils::ValueForTransform`).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum UsedTransform {
    /// `matrix(a, b, c, d, e, f)`: плоская матрица.
    Matrix([f64; 6]),
    /// `matrix3d(...)`: шестнадцать чисел по столбцам.
    Matrix3d([f64; 16]),
}

/// Смещение прокрутки, видимое странице (`scrollLeft`/`scrollTop`, `scrollX`/`scrollY`): целые
/// CSS px от начала прокрутки; при начале справа или снизу (`ScrollOrigin`) ≤ 0.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct ScrollOffset {
    pub x: i32,
    pub y: i32,
}

/// Смещения прокрутки документа — окна и контейнеров прокрутки (у Blink —
/// `PaintLayerScrollableArea`). Переживают раскладку: хранит вызывающий, после каждой раскладки
/// — `Layout::clamp_scroll`.
#[derive(Clone, Debug, Default)]
pub struct ScrollState {
    window: ScrollOffset,
    elements: HashMap<u32, ScrollOffset>,
}

impl ScrollState {
    /// Сохранённое смещение окна: зажато в диапазон последней раскладки (`Layout::clamp_scroll`).
    /// Значение для страницы, зажатое в текущий диапазон как у Chrome, — `Layout::window_scroll`.
    pub fn window(&self) -> ScrollOffset {
        self.window
    }

    /// Элементы, у которых есть своё смещение, в том числе без бокса.
    pub fn elements(&self) -> impl Iterator<Item = (u32, ScrollOffset)> + '_ {
        self.elements.iter().map(|(&el, &o)| (el, o))
    }

    /// Сохранённое смещение элемента `el`, `None` — окна.
    pub fn get(&self, el: Option<u32>) -> ScrollOffset {
        el.map_or(self.window, |el| self.elements.get(&el).copied().unwrap_or_default())
    }

    /// Возвращает смещение элемента `el` (`None` — окна) без зажима.
    pub fn restore(&mut self, el: Option<u32>, to: ScrollOffset) {
        match el {
            Some(el) => drop(self.elements.insert(el, to)),
            None => self.window = to,
        }
    }

    /// Номера элементов сменились: `to` — новый номер, `None` — элемент снят, смещение забыто.
    pub fn renumber(&mut self, to: impl Fn(u32) -> Option<u32>) {
        self.elements = std::mem::take(&mut self.elements).into_iter().filter_map(|(el, o)| Some((to(el)?, o))).collect();
    }

    /// Сколько элементов в [`ScrollState::elements`].
    pub fn len(&self) -> usize {
        self.elements.len()
    }

    /// Элементов с записью нет; смещение окна — отдельно.
    pub fn is_empty(&self) -> bool {
        self.elements.is_empty()
    }

    /// Элемент `el` снят: смещение забыто.
    pub fn forget(&mut self, el: u32) {
        self.elements.remove(&el);
    }

    /// Отпечаток смещений: разный — что-то прокручено. Нулевое смещение — как отсутствие записи.
    pub fn digest(&self) -> u64 {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let one = |key: Option<u32>, o: ScrollOffset| {
            let mut h = DefaultHasher::new();
            (key, o.x, o.y).hash(&mut h);
            if o == ScrollOffset::default() { 0 } else { h.finish() }
        };
        // Порядок обхода таблицы случаен — складываем.
        self.elements.iter().fold(one(None, self.window), |sum, (&el, &o)| sum.wrapping_add(one(Some(el), o)))
    }
}

/// Допустимые смещения по осям: `[min, max]`.
#[derive(Clone, Copy)]
struct ScrollRange {
    x: (i32, i32),
    y: (i32, i32),
}

impl ScrollRange {
    /// Диапазон по длине прокрутки: при начале справа или снизу — к отрицательным.
    fn new(extent_x: i32, extent_y: i32, origin: ScrollOrigin) -> ScrollRange {
        let axis = |extent: i32, back: bool| {
            let e = extent.max(0);
            if back { (-e, 0) } else { (0, e) }
        };
        ScrollRange {
            x: axis(extent_x, origin.right),
            y: axis(extent_y, origin.bottom),
        }
    }

    fn clamp(self, o: ScrollOffset) -> ScrollOffset {
        ScrollOffset {
            x: o.x.clamp(self.x.0, self.x.1),
            y: o.y.clamp(self.y.0, self.y.1),
        }
    }

    /// Новое смещение из значения IDL (Blink `Element::setScrollLeft`, `ScrollableArea`):
    /// не конечное — 0, перевод в `float`, зажим в диапазон, округление до целого.
    fn set(self, cur: ScrollOffset, x: Option<f64>, y: Option<f64>) -> ScrollOffset {
        let axis = |v: f64, (min, max): (i32, i32)| {
            let v = if v.is_finite() { v as f32 } else { 0.0 };
            v.clamp(min as f32, max as f32).round() as i32
        };
        ScrollOffset {
            x: x.map_or(cur.x, |v| axis(v, self.x)),
            y: y.map_or(cur.y, |v| axis(v, self.y)),
        }
    }
}

/// Бокс элемента после раскладки.
#[derive(Clone, Copy, Debug)]
struct Geom {
    /// Рамка в координатах документа.
    rect: PhysicalRect,
    /// Начало рамки контейнера: родительского бокса, у `absolute`/`fixed` — содержащего блока.
    container: PhysicalOffset,
    border_left: LayoutUnit,
    border_top: LayoutUnit,
    border_right: LayoutUnit,
    border_bottom: LayoutUnit,
    /// Поля и внешние отступы (используемые значения).
    padding: BoxEdges,
    margin: BoxEdges,
    /// Место полос прокрутки и `scrollbar-gutter`: всего по осям, части слева и сверху.
    scrollbar: PhysicalSize,
    scrollbar_left: LayoutUnit,
    scrollbar_top: LayoutUnit,
    /// Элемент `fieldset`: полосы — у анонимного бокса содержимого, свои `client*` без них.
    fieldset: bool,
    positioned: bool,
    fixed: bool,
    out_of_flow: bool,
    /// Для каких вынесенных потомков бокс — содержащий блок (`positioned::claims`).
    claims: taffy::ContainingBlockClaims,
    /// Строчный бокс (`display: inline`): не `LayoutBox` Blink, `client*` — 0; `rect` —
    /// объединение его фрагментов в строках.
    inline: bool,
    /// Левый верхний угол первого фрагмента (у блочного бокса — рамки), координаты документа.
    first: PhysicalOffset,
    /// Начало прокрутки; у не контейнера прокрутки не используется.
    origin: ScrollOrigin,
    /// Начало содержимого по режиму письма и `direction` (`IsFlippedX`, `IsFlippedY`).
    flipped: ScrollOrigin,
    /// Прокручиваемые оси (Blink `ScrollableAxes`); обе `false` — не контейнер прокрутки.
    scrolls_x: bool,
    scrolls_y: bool,
    /// `scrollWidth`/`scrollHeight` (Blink `LayoutBox::ScrollWidth`/`ScrollHeight`).
    scroll_size: PhysicalSize,
    /// Ближайший контейнер прокрутки в цепочке контейнеров: его прокрутка сдвигает бокс.
    scroll_parent: Option<u32>,
    /// Бокс сдвигается прокруткой окна (нет — у `fixed` и боксов внутри него).
    window_scrolled: bool,
    /// Ближайший `sticky`-бокс с ограничениями в цепочке контейнеров, включая сам бокс.
    sticky: Option<u32>,
    /// Ближайший бокс с преобразованием в цепочке контейнеров, включая сам бокс.
    transform: Option<u32>,
    /// Ближайший предок в цепочке контейнеров, обрезающий переполнение (контейнер прокрутки или
    /// `overflow: clip`), и оси, по которым обрезает сам бокс.
    clip_parent: Option<u32>,
    clip_x: bool,
    clip_y: bool,
    /// Цель проверки попадания (`visibility`, `pointer-events`).
    hit: bool,
    /// `z-index` стекового контекста бокса; `None` — бокс его не создаёт.
    stack: Option<i32>,
    /// Бокс рисует себя (`visibility: visible`).
    visible: bool,
    /// Плавающий бокс в потоке блочного контейнера (рисуется атомарно в фазе плавающих).
    float: bool,
    /// Атомарный строчный бокс (`inline-block`…: рисуется атомарно в строчной фазе).
    atomic: bool,
    /// `order` flex- или grid-элемента (не вне потока): порядок отрисовки (Flexbox §5.4,
    /// Grid §9.5); `None` — не элемент контейнера.
    item_order: Option<i32>,
}

impl Geom {
    fn is_scroll_container(&self) -> bool {
        self.scrolls_x || self.scrolls_y
    }

    /// Левый край поля отступа без полос прокрутки от рамки (Blink `LayoutBox::ClientLeft`).
    fn client_left(&self) -> LayoutUnit {
        self.border_left + self.scrollbar_left
    }

    /// Верхний край того же (Blink `LayoutBox::ClientTop`).
    fn client_top(&self) -> LayoutUnit {
        self.border_top + self.scrollbar_top
    }

    /// Поле отступа без полос прокрутки.
    fn padding_box_size(&self) -> PhysicalSize {
        PhysicalSize {
            width: (self.rect.size.width
                - self.border_left
                - self.border_right
                - self.scrollbar.width)
                .clamp_negative_to_zero(),
            height: (self.rect.size.height
                - self.border_top
                - self.border_bottom
                - self.scrollbar.height)
                .clamp_negative_to_zero(),
        }
    }

    /// Диапазон смещений (Blink `PaintLayerScrollableArea::Minimum`/`MaximumScrollOffsetInt`):
    /// снап размера области прокрутки минус округлённое поле отступа; непрокручиваемая ось — 0.
    fn scroll_range(&self) -> ScrollRange {
        let client = self.padding_box_size();
        // `PixelSnappedContentsSize(PhysicalPaddingBoxRect().offset)`: смещение — локальное
        // (рамка), не координата в документе.
        let ex = LayoutUnit::snap_size_to_pixel(self.scroll_size.width, self.border_left)
            - client.width.round();
        let ey = LayoutUnit::snap_size_to_pixel(self.scroll_size.height, self.border_top)
            - client.height.round();
        ScrollRange::new(
            if self.scrolls_x { ex } else { 0 },
            if self.scrolls_y { ey } else { 0 },
            self.origin,
        )
    }
}

/// Текстовый узел после раскладки.
struct TextGeom {
    /// Прямоугольники по строкам, координаты документа.
    frags: Vec<PhysicalRect>,
    scrollers: Scrollers,
    /// Стиль, которым текст замерялся (`TextMeasure`): стиль родительского элемента.
    style: Arc<ComputedStyle>,
    /// Текст после обработки пробелов (пусто — отрезков нет).
    text: Box<str>,
    runs: Vec<paint::Run>,
    /// Линии `text-decoration` отрезков.
    lines: text_decoration::Lines,
}

/// Кто сдвигает бокс прокруткой: ближайший элемент — контейнер прокрутки и окно.
#[derive(Clone, Copy)]
struct Scrollers {
    element: Option<u32>,
    window: bool,
    /// Ближайший `sticky`-бокс с ограничениями в цепочке контейнеров.
    sticky: Option<u32>,
    /// Ближайший бокс, обрезающий переполнение (`overflow` не `visible`), в цепочке контейнеров.
    clip: Option<u32>,
    /// Ближайший бокс с преобразованием в цепочке контейнеров (`transform.rs`).
    transform: Option<u32>,
    /// У бокса или предка есть матрица либо `will-change` со свойством преобразования.
    transformed: bool,
}

/// Длина с границы Taffy (`boxes::snap_output`), уже кратная 1/64: `LayoutUnit(float)`.
fn unit(v: f32) -> LayoutUnit {
    LayoutUnit::from_f32(v)
}

/// Результат раскладки документа.
pub struct Layout {
    viewport: Viewport,
    /// Окно без места полос прокрутки и `scrollbar-gutter`: начальный содержащий блок.
    inner: Viewport,
    /// Окно без полос прокрутки (`clientWidth`/`clientHeight` корня).
    client: PhysicalSize,
    /// [`Styles::layout_zoom`].
    zoom: f32,
    boxes: HashMap<u32, Geom>,
    /// Фрагменты строчных боксов по строкам, координаты документа.
    fragments: HashMap<u32, Vec<PhysicalRect>>,
    /// Номера фрагментов строчных боксов на строках блоков внутри них (Blink
    /// `PhysicalBoxFragment::IsOpaque`): не рисуются, попадание — ниже потомков бокса, в
    /// `getClientRects` есть.
    opaque: HashMap<u32, Vec<usize>>,
    /// Текстовые узлы: фрагменты по строкам, отрезки для отрисовки.
    texts: HashMap<u32, TextGeom>,
    /// Сгенерированные тексты и боксы по элементу, в порядке детей.
    generated: HashMap<u32, Vec<generated::Generated>>,
    /// Боксы псевдоэлементов: их номера в таблицах — [`generated`].
    pseudos: Vec<generated::PseudoRef>,
    /// Картинки `content` псевдоэлементов по номеру их бокса.
    pseudo_images: HashMap<u32, untra_css::Value>,
    /// HTML `br` (Blink `LayoutBR`, не `LayoutBoxModelObject`): фрагмент разрыва в строке,
    /// координаты документа, и кто его сдвигает прокруткой.
    breaks: HashMap<u32, (PhysicalRect, Scrollers)>,
    /// `opacity` меньше 1 (только такие боксы).
    opacity: HashMap<u32, f32>,
    /// `filter` и `mix-blend-mode` (только боксы, где они заданы).
    effects: HashMap<u32, Box<paint::Effects>>,
    /// Фон и рамка боксов, у которых есть что рисовать (только такие).
    decor: HashMap<u32, paint::Decor>,
    /// Радиусы углов боксов со скруглением (только таких).
    radii: HashMap<u32, paint::Radii>,
    /// Стиль полос прокрутки боксов, у которых они есть (только такие), и окна.
    bar_styles: HashMap<u32, paint::BarStyle>,
    /// Свои полосы, уголок и ручка боксов (`::-webkit-scrollbar-*`).
    own_bars: HashMap<u32, paint::CustomBars>,
    /// В куче: прямо в раскладке раздул бы стек, на котором её строят, а вложенные фреймы раскладываются рекурсивно.
    window_own_bars: Option<Box<paint::CustomBars>>,
    window_bar_style: Option<paint::BarStyle>,
    /// Картинки фона, маски и содержимого (только у боксов, где они есть).
    images: HashMap<u32, background::Images>,
    /// Фон холста ([`Layout::canvas_background`]).
    canvas: Option<CanvasBackground>,
    /// Используемая схема корня тёмная ([`Layout::dark_root`]).
    dark_root: bool,
    /// Размер содержимого окна (Blink `LayoutViewport()->ContentsSize()`): целые px, не меньше окна.
    document_size: PhysicalSize,
    /// Окно прокручивает пользователь ([`boxes::window_user_scrolls`]).
    user_scrolls: bool,
    /// Начало прокрутки окна.
    view_origin: ScrollOrigin,
    /// Используемые дорожки grid-контейнеров.
    grids: HashMap<u32, GridTracks>,
    /// Ограничения `position: sticky` (только боксы со смещающими сторонами).
    sticky: HashMap<u32, positioned::Sticky>,
    /// Преобразования боксов (только такие боксы).
    transforms: HashMap<u32, transform::Transform>,
    /// Строчные элементы с `transform-style: preserve-3d`: контекста нет, но дети — листы.
    inline_scenes: HashSet<u32>,
    /// Листы строчных `preserve-3d`: не `preserve-3d`, а родитель — в `inline_scenes`. Блочный лист — слой
    /// со своим узлом переноса вне 3D-контекста: обратная сторона считается от него самого (Blink
    /// `NeedsPaintOffsetTranslation`, paint_property_tree_builder.cc:699).
    inline_leaves: HashSet<u32>,
    /// Использованные вставки `relative`/`absolute`/`fixed`/`sticky` боксов.
    insets: HashMap<u32, UsedInsets>,
    /// Разрешённый `transform` боксов, включая строчные незамещённые.
    used_transforms: HashMap<u32, UsedTransform>,
    /// Сдвиг краёв обрезки от поля отступа по `overflow-clip-margin` (только боксы, где он
    /// действует: Blink `ShouldApplyOverflowClipMargin`), положительный — наружу.
    clip_margins: HashMap<u32, BoxEdges>,
    /// Свои линии `text-decoration` элементов и элементы, у чьих псевдоэлементов они есть.
    decorating: HashMap<u32, text_decoration::Own>,
    decorating_pseudo: HashSet<u32>,
    /// Полосы прокрутки `auto` этой раскладки — начало следующей.
    scrollbar_hint: ScrollbarHint,
    /// Свои полосы сменились после раскладки ([`Layout::restyle_bars`]).
    bars_moved: bool,
    /// Замещаемые элементы, чей размер от собственного не зависит ([`Layout::sized_without_natural`]).
    natural_free: HashSet<u32>,
    /// Боксы со слоями `background-attachment: fixed`, которые под преобразованием действуют как
    /// `scroll` (Blink `BoxBackgroundPaintContext::HasBackgroundFixedToViewport`).
    unfixed: HashSet<u32>,
    /// Элементы с `display: none` ([`boxes::BoxTree::undisplayed`]): отрисовка их не обходит.
    undisplayed: HashSet<u32>,
    /// Дерево боксов этой раскладки — основа перераскладки ([`relayout_natural`]).
    retained: Option<RetainedKey>,
}

thread_local! {
    /// Деревья боксов живых раскладок потока по номеру [`RetainedKey`]: в дереве `Rc` (элементы
    /// строчных контекстов, текст), а `Layout` живёт в куче сборщика и должен быть `Send`.
    static RETAINED: std::cell::RefCell<Retained> = std::cell::RefCell::new(Retained {
        trees: HashMap::new(),
        inbox: std::sync::Arc::default(),
    });
}

/// Таблица деревьев потока и его ящик сирот.
struct Retained {
    trees: HashMap<u64, Box<boxes::Retained>>,
    inbox: std::sync::Arc<Inbox>,
}

/// Номера деревьев потока, чья раскладка ушла на другом потоке: удалить дерево из таблицы чужого
/// потока нельзя, его удаляет поток-владелец при следующем сохранении или взятии дерева. Ящик
/// живёт, пока жива таблица потока: с завершением потока уходят и деревья, и номера сирот, а
/// раскладка, ушедшая позже, номер уже не кладёт (ссылка на ящик слабая).
#[derive(Default)]
struct Inbox {
    /// Длина `list` — без захвата замка, пока сирот у потока нет.
    count: std::sync::atomic::AtomicUsize,
    list: std::sync::Mutex<Vec<u64>>,
}

impl Inbox {
    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<u64>> {
        self.list.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl Retained {
    /// Удаляет из таблицы деревья раскладок, ушедших на других потоках.
    fn purge(&mut self) {
        if self.inbox.count.load(std::sync::atomic::Ordering::Acquire) == 0 {
            return;
        }
        let orphans = {
            let mut o = self.inbox.lock();
            self.inbox.count.store(0, std::sync::atomic::Ordering::Release);
            std::mem::take(&mut *o)
        };
        let gone: Vec<_> = orphans.iter().filter_map(|n| self.trees.remove(n)).collect();
        drop(gone);
    }
}

/// Номера деревьев — сквозные для процесса: номер дерева одного потока не совпадёт с номером
/// дерева другого.
static NEXT_RETAINED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Дерево боксов раскладки в таблице потока `owner`; уходит из неё вместе с раскладкой, на
/// каком бы потоке та ни ушла. На другом потоке дерево не берётся — перераскладка там полная.
struct RetainedKey {
    n: u64,
    owner: std::thread::ThreadId,
    inbox: std::sync::Weak<Inbox>,
}

impl RetainedKey {
    fn store(r: boxes::Retained) -> RetainedKey {
        let n = NEXT_RETAINED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let inbox = RETAINED.with_borrow_mut(|t| {
            t.purge();
            t.trees.insert(n, Box::new(r));
            std::sync::Arc::downgrade(&t.inbox)
        });
        RetainedKey {
            n,
            owner: std::thread::current().id(),
            inbox,
        }
    }

    fn take(self) -> Option<Box<boxes::Retained>> {
        if self.owner != std::thread::current().id() {
            return None;
        }
        RETAINED.with_borrow_mut(|t| {
            t.purge();
            t.trees.remove(&self.n)
        })
    }
}

impl Drop for RetainedKey {
    fn drop(&mut self) {
        if self.owner == std::thread::current().id() {
            let r = RETAINED.try_with(|t| t.try_borrow_mut().ok()?.trees.remove(&self.n));
            drop(r);
        } else if let Some(inbox) = self.inbox.upgrade() {
            let mut o = inbox.lock();
            o.push(self.n);
            inbox.count.store(o.len(), std::sync::atomic::Ordering::Release);
        }
    }
}

/// Сколько деревьев боксов живых раскладок хранит этот поток (после удаления деревьев
/// раскладок, ушедших на других потоках) — для тестов.
#[doc(hidden)]
pub fn retained_trees_for_testing() -> usize {
    RETAINED.with_borrow_mut(|t| {
        t.purge();
        t.trees.len()
    })
}

/// Номеров сирот в ящике этого потока (до удаления их деревьев) — для тестов.
#[doc(hidden)]
pub fn retained_orphans_for_testing() -> usize {
    RETAINED.with_borrow(|t| t.inbox.count.load(std::sync::atomic::Ordering::Acquire))
}

/// Раскладывает документ `tree` в окне `viewport`; стили — из `styles`, текст меряет `text`.
pub fn layout<T: LayoutTree>(
    tree: &T,
    styles: &mut Styles,
    viewport: Viewport,
    text: &dyn TextMeasure,
) -> Layout {
    layout_with_hint(tree, styles, viewport, text, &ScrollbarHint::default())
}

/// То же, что [`layout`], но полосы прокрутки `auto` окна и контейнеров начинают с решения
/// прошлой раскладки того же документа (`hint` — её [`Layout::scrollbar_hint`]): не нужные
/// больше убираются после первого прохода (Blink `PaintLayerScrollableArea` хранит полосы между
/// раскладками, `UpdateAfterLayout` убирает лишние).
pub fn layout_with_hint<T: LayoutTree>(
    tree: &T,
    styles: &mut Styles,
    viewport: Viewport,
    text: &dyn TextMeasure,
    hint: &ScrollbarHint,
) -> Layout {
    let _t = untra_gfx::stages::span(untra_gfx::stages::Stage::Layout);
    calc::reset();
    let _fonts = font_select::Pass::begin();
    let (bars, bar_left) = window_bars(tree, styles, hint);
    let window = scrollbar::Window::new(viewport, bars.as_ref(), bar_left);
    let b = boxes::BoxTree::build(tree, styles, window.inner, text, hint);
    finish(tree, styles, viewport, text, hint, b, bars, bar_left)
}

/// Перераскладка документа прошлой раскладки `prev` после смены только собственных размеров
/// замещаемых элементов `changed` (загрузка изображения): дерево боксов `prev` с его
/// запомненными раскладками, заново — только боксы этих элементов, их предки и затронутые ими
/// (Blink `LayoutImage::ImageChanged`: `SetNeedsLayoutAndIntrinsicWidthsRecalc` помечает цепочку
/// контейнеров, `LayoutObject` остальных живут с прежними результатами). Полосы прокрутки
/// начинают с решения `prev`. Результат тот же, что у [`layout_with_hint`] с подсказкой
/// `prev.scrollbar_hint()`. `None` — так нельзя (дерево `prev` уже взято, сборка зависела от
/// окна, элемент стал или перестал быть замещаемым): нужна полная раскладка.
pub fn relayout_natural<T: LayoutTree>(
    prev: &mut Layout,
    tree: &T,
    styles: &mut Styles,
    viewport: Viewport,
    text: &dyn TextMeasure,
    changed: &[u32],
) -> Option<Layout> {
    let _t = untra_gfx::stages::span(untra_gfx::stages::Stage::Layout);
    let retained = prev.retained.take()?.take()?;
    let hint = prev.scrollbar_hint.clone();
    let _fonts = font_select::Pass::begin();
    let (bars, bar_left) = window_bars(tree, styles, &hint);
    let window = scrollbar::Window::new(viewport, bars.as_ref(), bar_left);
    let mut b = boxes::BoxTree::resume(tree, text, &hint, *retained);
    if !b.restart(styles, window.inner) || !b.renatural(changed) {
        return None;
    }
    crate::counts::add(|c| c.relayouts += 1);
    Some(finish(tree, styles, viewport, text, &hint, b, bars, bar_left))
}

/// Полосы окна, начиная с подсказки, и сторона вертикальной.
fn window_bars<T: LayoutTree>(
    tree: &T,
    styles: &mut Styles,
    hint: &ScrollbarHint,
) -> (Option<scrollbar::Bars>, bool) {
    let mut bars = boxes::window_bars(tree, styles);
    if let Some(w) = &mut bars {
        let source = boxes::window_bar_source(tree, styles);
        let restyled = boxes::window_restyled(tree, styles);
        w.begin(tree, styles, source.unwrap_or(0), hint.window.as_ref(), restyled);
    }
    let bar_left = bars.is_some() && boxes::window_bar_left(tree, styles);
    (bars, bar_left)
}

/// Толщина своих полос окна по их состоянию.
fn refresh_window<T: LayoutTree>(
    bars: &mut scrollbar::Bars,
    tree: &T,
    styles: &mut Styles,
    was: &scrollbar::Bars,
) {
    if bars.custom
        && let Some(idx) = boxes::window_bar_source(tree, styles)
    {
        bars.refresh(tree, styles, idx, was);
    }
}

/// Проходы раскладки дерева `b` до решения полос окна и вывод.
#[allow(clippy::too_many_arguments)]
fn finish<'a, T: LayoutTree>(
    tree: &'a T,
    styles: &mut Styles,
    viewport: Viewport,
    text: &'a dyn TextMeasure,
    hint: &'a ScrollbarHint,
    mut b: boxes::BoxTree<'a, T>,
    mut bars: Option<scrollbar::Bars>,
    bar_left: bool,
) -> Layout {
    let mut window = scrollbar::Window::new(viewport, bars.as_ref(), bar_left);
    /// Проходы, на которых своя полоса окна ещё может выключиться, дальше — только включиться.
    const DISABLE: usize = 8;
    let mut pass = 0;
    let (rx, ry) = loop {
        b.settle(styles, window.inner);
        writing_mode::to_physical(&mut b);
        let root = &b.nodes[boxes::VIEW];
        let r = reach(&b, boxes::VIEW, &Area::physical(root), root.frame);
        // Полоса окна из подсказки убирается только после первого прохода, дальше полосы
        // только появляются (один раз на ось): проходов конечное число.
        let inner = taffy::Size {
            width: window.inner.width.to_f32(),
            height: window.inner.height.to_f32(),
        };
        let Some(w) = &mut bars else { break r };
        let before = *w;
        if w.update(inner, r, pass == 0, pass < DISABLE) {
            refresh_window(w, tree, styles, &before);
        }
        if !w.differs(&before) {
            break r;
        }
        w.hold_appeared(&before);
        pass += 1;
        // Меньше окно — то же дерево с новым начальным содержащим блоком (Blink раскладывает
        // `LayoutView` заново, `LayoutObject` и `InlineNodeData` остаются); заново — только если
        // сборка сама зависела от размера окна.
        window = scrollbar::Window::new(viewport, bars.as_ref(), bar_left);
        if !b.resize(window.inner) {
            b = boxes::BoxTree::build(tree, styles, window.inner, text, hint);
        }
    };
    let mut out = Layout {
        viewport,
        inner: window.inner,
        client: window.client,
        zoom: styles.layout_zoom(),
        boxes: HashMap::new(),
        fragments: HashMap::new(),
        opaque: HashMap::new(),
        texts: HashMap::new(),
        generated: HashMap::new(),
        pseudos: Vec::new(),
        pseudo_images: HashMap::new(),
        breaks: HashMap::new(),
        opacity: HashMap::new(),
        effects: HashMap::new(),
        decor: HashMap::new(),
        radii: HashMap::new(),
        bar_styles: HashMap::new(),
        own_bars: HashMap::new(),
        window_own_bars: bars.as_ref().filter(|w| w.custom).and_then(|w| {
            let host = boxes::window_bar_source(tree, styles)?;
            paint::CustomBars::of(tree, styles, host, Some(w), false, bar_left).map(Box::new)
        }),
        window_bar_style: bars.as_ref().zip(tree.document_element()).and_then(|(w, root)| {
            paint::BarStyle::window(&styles.resolve(tree, root), w, bar_left, tree.outermost_main_frame())
        }),
        images: HashMap::new(),
        canvas: None,
        dark_root: tree.document_element().is_some_and(|root| paint::dark_root(&styles.resolve(tree, root), styles)),
        document_size: PhysicalSize {
            width: LayoutUnit::from_int(unit(rx).max(window.inner.width).round()),
            height: LayoutUnit::from_int(unit(ry).max(window.inner.height).round()),
        },
        user_scrolls: boxes::window_user_scrolls(tree, styles),
        view_origin: {
            let root = &b.nodes[boxes::VIEW];
            ScrollOrigin::of(&root.style, root.frame)
        },
        grids: HashMap::new(),
        sticky: HashMap::new(),
        transforms: HashMap::new(),
        inline_scenes: inline_scenes(&b),
        inline_leaves: HashSet::new(),
        insets: HashMap::new(),
        used_transforms: HashMap::new(),
        clip_margins: HashMap::new(),
        decorating: HashMap::new(),
        decorating_pseudo: HashSet::new(),
        scrollbar_hint: b.scrollbar_hint(bars.as_ref()),
        bars_moved: false,
        natural_free: HashSet::new(),
        unfixed: HashSet::new(),
        undisplayed: b.undisplayed.clone(),
        retained: None,
    };
    let view = Scrollers {
        element: None,
        window: true,
        sticky: None,
        clip: None,
        transform: None,
        transformed: false,
    };
    let chain = text_decoration::Chain::new(boxes::VIEW);
    collect(&b, boxes::VIEW, window.origin, view, &mut out, false, &chain);
    for node in b.nodes.iter().filter(|n| n.is_scroll_container()) {
        let boxes::Kind::Element { idx, inline_box: false, cs, pseudo: None, .. } = &node.kind else { continue };
        let resizer = !node.fieldset && convert::has_resizer(cs);
        let left = paint::BarStyle::on_left(cs);
        if let Some(own) = paint::CustomBars::of(tree, styles, *idx, node.bars.as_ref(), resizer, left) {
            out.own_bars.insert(*idx, own);
        }
    }
    out.find_escapes(b.tree);
    out.canvas = paint::canvas_background(tree, |el| Some(styles.resolve(tree, el)), &out.boxes);
    out.retained = Some(RetainedKey::store(b.into_retained()));
    out
}

/// Размер области прокрутки контейнера прокрутки `n` от начала прокрутки ([`ScrollOrigin`]) в
/// сторону прокрутки, как у Taffy `scrollable_overflow_rect`, но по краям детей
/// (`overflow_edges`: верно и при `direction` ребёнка, отличном от родителя) и с «inflow-bounds»
/// Blink (`BoxFragmentBuilder`, `ScrollableOverflowCalculator::Result`): рамки детей в потоке с
/// полями на дальней стороне (отрицательное — не больше размера рамки; в блочном потоке конечное —
/// после схлопывания с потомками) плюс отступ той же стороны. `fixed` в окне область прокрутки окна не расширяет
/// (Blink `OutOfFlowLayoutPart`). Целиком недостижимое — до начала прокрутки хотя бы по одной
/// оси — не учитывается (`AdjustOverflowForScrollOrigin`, `AddOverflow`).
///
/// `area` и раскладка детей — в одной системе: `frame` — режим письма `n` после `to_physical`
/// (`Area::physical`) или `Horizontal` до неё, в логических осях `n` (`Area::logical`).
fn reach<T: LayoutTree>(b: &boxes::BoxTree<'_, T>, n: usize, area: &Area, frame: Frame) -> (f32, f32) {
    let node = &b.nodes[n];
    let view = n == boxes::VIEW;
    let origin = ScrollOrigin::of(&node.style, frame);
    let corner = area.padding_box(&node.style, frame);
    let far = |e: Edges| origin.far(corner, e);
    let (mut rx, mut ry) = (0.0f32, 0.0f32);
    if node.ifc {
        // Строчный контекст: область строк, атомарных и плавающих уже посчитана в его раскладке,
        // кроме вышедшего в пределах `overflow-clip-margin` (`released_edges`).
        (rx, ry) = far(area.content);
    }
    let block_flow = matches!(
        node.style.display,
        taffy::Display::Block | taffy::Display::FlowRoot
    );
    let pad = origin.far_sides(area.padding);
    let in_flow = node
        .children
        .iter()
        .copied()
        .filter(|&c| (!node.ifc || b.clip_margins) && !b.is_out_of_flow(c));
    let hoisted = node
        .hoisted
        .iter()
        .map(|&c| usize::from(c))
        .filter(|&c| !(view && b.nodes[c].style.position == taffy::Position::Fixed));
    for c in in_flow.chain(hoisted) {
        let child = &b.nodes[c];
        let cl = &child.layout;
        let released = released_edges(b, c, || escaped_edges(b, c));
        let in_line = node.ifc && !child.style.position.is_out_of_flow();
        let edges = match released {
            _ if !in_line => unite_edges(overflow_edges(child), released),
            Some(e) => e,
            None => continue,
        };
        let (x, y) = far(move_edges(edges, cl.location));
        if !is_empty(edges) && x > 0.0 && y > 0.0 {
            rx = rx.max(x);
            ry = ry.max(y);
        }
        if !in_line && !child.style.position.is_out_of_flow() {
            let mut margin = cl.margin;
            if block_flow {
                let mut m = frame.sides(margin);
                m.bottom = child.end_margin.collapse_with_margin(m.bottom).resolve();
                margin = frame.physical_sides(m);
            }
            let margin = origin.far_sides(margin);
            // Inflow-bounds берутся по исходному месту рамки, без `position: relative`
            // (`BoxFragmentBuilder::AddChild`: «original offset»); сдвинутая рамка входит в
            // область прокрутки через переполнение ребёнка выше.
            let (x, y) = far(move_edges(border_edges(cl.size), child.flow_location));
            rx = rx.max(x + margin.0.max(-cl.size.width) + pad.0);
            ry = ry.max(y + margin.1.max(-cl.size.height) + pad.1);
        }
    }
    (rx, ry)
}

/// Сторона начала прокрутки: по каким осям содержимое растёт влево и вверх (Blink
/// `LayoutBox::HasLeftOverflow`, `HasTopOverflow`).
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
struct ScrollOrigin {
    /// Начало у правого края: прокрутка влево, `scrollLeft` ≤ 0.
    right: bool,
    /// Начало у нижнего края: прокрутка вверх, `scrollTop` ≤ 0.
    bottom: bool,
}

impl ScrollOrigin {
    /// Начало содержимого по режиму письма и `direction` (Blink
    /// `WritingDirectionMode::IsFlippedX`, `IsFlippedY`; у `LayoutBox` оно и начало прокрутки).
    fn of_writing(s: &taffy::Style, frame: Frame) -> ScrollOrigin {
        ScrollOrigin::new(s.direction == taffy::Direction::Rtl, false, frame)
    }

    /// Начало прокрутки бокса: у flex-контейнера обратное направление и `wrap-reverse`
    /// разворачивают свою ось (`LayoutFlexibleBox`, `GetOverflowConverter`), у остальных, в том
    /// числе grid, — по режиму письма.
    fn of(s: &taffy::Style, frame: Frame) -> ScrollOrigin {
        let (mut line, mut block) = (s.direction == taffy::Direction::Rtl, false);
        if s.display == taffy::Display::Flex {
            let reverse = matches!(
                s.flex_direction,
                taffy::FlexDirection::RowReverse | taffy::FlexDirection::ColumnReverse
            );
            let wrap = s.flex_wrap == taffy::FlexWrap::WrapReverse;
            let (on_line, on_block) = if convert::is_row(s.flex_direction) {
                (reverse, wrap)
            } else {
                (wrap, reverse)
            };
            line ^= on_line;
            block ^= on_block;
        }
        ScrollOrigin::new(line, block, frame)
    }

    /// `line`, `block` — содержимое растёт к левому краю строки и к началу блоков.
    fn new(line: bool, block: bool, frame: Frame) -> ScrollOrigin {
        let grows = frame.physical_sides(taffy::Rect {
            left: line,
            right: !line,
            top: block,
            bottom: !block,
        });
        ScrollOrigin {
            right: grows.left,
            bottom: grows.top,
        }
    }

    /// Дальние от начала прокрутки края `e`: расстояния от угла поля отступа `corner`.
    fn far(self, corner: Edges, e: Edges) -> (f32, f32) {
        (
            if self.right { corner.right - e.left } else { e.right - corner.left },
            if self.bottom { corner.bottom - e.top } else { e.bottom - corner.top },
        )
    }

    /// Значения дальних от начала прокрутки сторон.
    fn far_sides(self, r: taffy::Rect<f32>) -> (f32, f32) {
        (
            if self.right { r.left } else { r.right },
            if self.bottom { r.top } else { r.bottom },
        )
    }

    /// Левый верхний угол области прокрутки `area` от поля отступа размера `client`.
    fn corner(self, client: PhysicalSize, area: PhysicalSize) -> PhysicalOffset {
        let start = |far: bool, client, area| if far { client - area } else { LayoutUnit::ZERO };
        PhysicalOffset {
            left: start(self.right, client.width, area.width),
            top: start(self.bottom, client.height, area.height),
        }
    }
}

/// Рамка бокса в одной системе координат: размеры и края содержимого от её угла.
struct Area {
    size: taffy::Size<f32>,
    border: taffy::Rect<f32>,
    padding: taffy::Rect<f32>,
    bars: taffy::Size<f32>,
    content: Edges,
}

impl Area {
    /// Раскладка бокса как есть.
    fn physical(node: &boxes::Node) -> Area {
        let l = &node.layout;
        Area {
            size: l.size,
            border: l.border,
            padding: l.padding,
            bars: l.scrollbar_size,
            content: content_edges(node),
        }
    }

    /// Поле отступа без полос: вертикальная — слева при `rtl` в горизонтальном письме (Blink
    /// `ShouldPlaceBlockDirectionScrollbarOnLogicalLeft`), горизонтальная — снизу.
    fn padding_box(&self, s: &taffy::Style, frame: Frame) -> Edges {
        let left = s.direction == taffy::Direction::Rtl && !frame.vertical();
        let (l, r) = if left { (self.bars.width, 0.0) } else { (0.0, self.bars.width) };
        Edges {
            left: self.border.left + l,
            right: self.size.width - self.border.right - r,
            top: self.border.top,
            bottom: self.size.height - self.border.bottom - self.bars.height,
        }
    }
}

fn border_edges(size: taffy::Size<f32>) -> Edges {
    Edges {
        left: 0.0,
        right: size.width,
        top: 0.0,
        bottom: size.height,
    }
}

fn move_edges(e: Edges, by: taffy::Point<f32>) -> Edges {
    Edges {
        left: e.left + by.x,
        right: e.right + by.x,
        top: e.top + by.y,
        bottom: e.bottom + by.y,
    }
}

/// Размер содержимого не контейнера прокрутки с краями `e` от начала поля отступа (Blink
/// `LayoutBox::ScrollWidth`, `ScrollHeight`): по ширине — от начала содержимого, по высоте —
/// всегда от верха.
fn visible_reach(node: &boxes::Node, e: Edges) -> (f32, f32) {
    let l = &node.layout;
    let width = if ScrollOrigin::of_writing(&node.style, node.frame).right {
        l.size.width - l.border.right - e.left
    } else {
        e.right - l.border.left
    };
    (width, e.bottom - l.border.top)
}

/// Края рамки бокса вместе с прокручиваемым переполнением, которое выходит за неё (Taffy
/// `compute_scrollable_overflow_contribution`; контейнер прокрутки, ось `clip` и сдерживание
/// раскладки или отрисовки его не пропускают).
fn overflow_edges(node: &boxes::Node) -> Edges {
    let l = &node.layout;
    let o = node.style.overflow;
    let propagates = !o.x.is_scroll_container()
        && !o.y.is_scroll_container()
        && !node.style.contain.contains_scrollable_overflow();
    let content = content_edges(node);
    let mut e = Edges {
        left: 0.0,
        right: l.size.width,
        top: 0.0,
        bottom: l.size.height,
    };
    if propagates && o.x == taffy::Overflow::Visible {
        e.left = e.left.min(content.left);
        e.right = e.right.max(content.right);
    }
    if propagates && o.y == taffy::Overflow::Visible {
        e.top = e.top.min(content.top);
        e.bottom = e.bottom.max(content.bottom);
    }
    e
}

/// Края, физически от левого верхнего угла рамки бокса.
type Edges = taffy::Rect<f32>;

fn unite_edges(a: Edges, b: Option<Edges>) -> Edges {
    b.map_or(a, |b| Edges {
        left: a.left.min(b.left),
        right: a.right.max(b.right),
        top: a.top.min(b.top),
        bottom: a.bottom.max(b.bottom),
    })
}

/// Пустой прямоугольник область прокрутки не расширяет (Blink
/// `ScrollableOverflowCalculator::AddOverflow`).
fn is_empty(e: Edges) -> bool {
    e.right <= e.left || e.bottom <= e.top
}

/// Края прокручиваемого переполнения содержимого бокса от его рамки.
fn content_edges(node: &boxes::Node) -> Edges {
    let l = &node.layout;
    let rtl = node.style.direction == taffy::Direction::Rtl;
    from_start(l.scrollable_overflow_rect, rtl, l.border, l.size)
}

/// `scrollable_overflow_rect` Taffy (от угла поля отступа на стороне начала строки, в RTL `x`
/// влево) — в края от рамки.
fn from_start(r: Edges, rtl: bool, border: taffy::Rect<f32>, size: taffy::Size<f32>) -> Edges {
    let (left, right) = if rtl {
        let origin = size.width - border.right;
        (origin - r.right, origin - r.left)
    } else {
        (border.left + r.left, border.left + r.right)
    };
    Edges {
        left,
        right,
        top: border.top + r.top,
        bottom: border.top + r.bottom,
    }
}

/// Обратное к [`from_start`].
fn to_start(e: Edges, rtl: bool, border: taffy::Rect<f32>, size: taffy::Size<f32>) -> Edges {
    let (left, right) = if rtl {
        let origin = size.width - border.right;
        (origin - e.right, origin - e.left)
    } else {
        (e.left - border.left, e.right - border.left)
    };
    Edges {
        left,
        right,
        top: e.top - border.top,
        bottom: e.bottom - border.top,
    }
}

/// К боксу применяется ненулевой `overflow-clip-margin` (Blink
/// `LayoutObject::ShouldApplyOverflowClipMargin`): обрезка по обеим осям — `overflow: clip` или
/// сдерживание отрисовки — не контейнером прокрутки. `RespectsCSSOverflow`: не для `fieldset`,
/// частей таблицы и корня. У замещаемых своего переполнения нет. От раскладки не зависит:
/// `BoxTree::clip_margins` считается один раз при сборке дерева.
fn has_clip_margin<T: LayoutTree>(b: &boxes::BoxTree<'_, T>, node: &boxes::Node) -> bool {
    let o = node.style.overflow;
    let clip = o.x == taffy::Overflow::Clip && o.y == taffy::Overflow::Clip;
    let paint = node.style.contain.contains(taffy::Contain::PAINT);
    if !(clip || paint)
        || o.x.is_scroll_container()
        || o.y.is_scroll_container()
        || node.fieldset
        || node.replaced.is_some()
    {
        return false;
    }
    let boxes::Kind::Element { idx, cs, pseudo, .. } = &node.kind else {
        return false;
    };
    convert::clip_margin_reaches_out(cs)
        && !convert::uncontained_table_part(cs)
        && (pseudo.is_some() || b.tree.document_element() != Some(*idx))
}

/// Сдвиг краёв обрезки от поля отступа у бокса с [`has_clip_margin`].
fn clip_margin<T: LayoutTree>(b: &boxes::BoxTree<'_, T>, node: &boxes::Node) -> Option<BoxEdges> {
    let boxes::Kind::Element { cs, .. } = &node.kind else {
        return None;
    };
    if !has_clip_margin(b, node) {
        return None;
    }
    let l = &node.layout;
    convert::clip_margin_outsets(cs, BoxEdges::of(l.border), BoxEdges::of(l.padding))
}

/// Переполнение, которое бокс `n` передаёт предку благодаря `overflow-clip-margin` — своему или
/// потомков: Taffy отсекает его у бокса с обрезкой целиком, Blink
/// (`ScrollableOverflowCalculator::ScrollableOverflowForPropagation`,
/// scrollable_overflow_calculator.cc:265-298) — по краю обрезки. Сдерживание раскладки не передаёт
/// ничего. Без таких боксов в дереве (`BoxTree::clip_margins`) — сразу `None`, без обхода
/// потомков. `inner` — вышедшее из детей ([`escaped_edges`]). `scrollable_overflow_calculator.cc`
/// Blink — образец поведения, код свой (ADR 010 п. 3).
fn released_edges<T: LayoutTree>(
    b: &boxes::BoxTree<'_, T>,
    n: usize,
    inner: impl FnOnce() -> Option<Edges>,
) -> Option<Edges> {
    let node = &b.nodes[n];
    if !b.clip_margins {
        debug_assert!(!has_clip_margin(b, node), "признак clip_margins устарел");
        return None;
    }
    let (l, o) = (&node.layout, node.style.overflow);
    if o.x.is_scroll_container()
        || o.y.is_scroll_container()
        || node.style.contain.contains(taffy::Contain::LAYOUT)
    {
        return None;
    }
    if let Some(m) = clip_margin(b, node) {
        let e = unite_edges(content_edges(node), inner());
        return Some(Edges {
            left: e.left.max(l.border.left - m.left.to_f32()).min(0.0),
            right: e
                .right
                .min(l.size.width - l.border.right + m.right.to_f32())
                .max(l.size.width),
            top: e.top.max(l.border.top - m.top.to_f32()).min(0.0),
            bottom: e
                .bottom
                .min(l.size.height - l.border.bottom + m.bottom.to_f32())
                .max(l.size.height),
        });
    }
    if node.style.contain.contains(taffy::Contain::PAINT) {
        return None;
    }
    let mut e = inner()?;
    if o.x == taffy::Overflow::Clip {
        (e.left, e.right) = (0.0, l.size.width);
    }
    if o.y == taffy::Overflow::Clip {
        (e.top, e.bottom) = (0.0, l.size.height);
    }
    Some(e)
}

/// Объединение [`released_edges`] детей и вынесенных боксов `n`, от его рамки.
fn escaped_edges<T: LayoutTree>(b: &boxes::BoxTree<'_, T>, n: usize) -> Option<Edges> {
    debug_assert!(b.clip_margins, "обход без боксов с overflow-clip-margin");
    let node = &b.nodes[n];
    let in_flow = node
        .children
        .iter()
        .copied()
        .filter(|&c| !b.is_out_of_flow(c));
    let hoisted = node.hoisted.iter().map(|&c| usize::from(c));
    in_flow.chain(hoisted).fold(None, |all, c| {
        let e = released_edges(b, c, || escaped_edges(b, c));
        add_released(all, &b.nodes[c], e)
    })
}

/// Добавить к вышедшему из детей непустые края ребёнка `child` — от рамки его родителя в раскладке.
fn add_released(all: Option<Edges>, child: &boxes::Node, e: Option<Edges>) -> Option<Edges> {
    let Some(e) = e.filter(|&e| !is_empty(e)) else {
        return all;
    };
    let p = child.layout.location;
    let e = Edges {
        left: e.left + p.x,
        right: e.right + p.x,
        top: e.top + p.y,
        bottom: e.bottom + p.y,
    };
    Some(unite_edges(e, all))
}

/// Blink `ComputedStyleUtils::ValueForPositionOffset` для `relative`, `absolute` и `fixed`.
/// `node` — родитель в раскладке (у вынесенного — содержащий блок), `origin` — начало его рамки.
fn used_insets<T: LayoutTree>(
    b: &boxes::BoxTree<'_, T>,
    node: &boxes::Node,
    origin: PhysicalOffset,
    idx: u32,
    style: &taffy::Style,
    g: &Geom,
    out: &Layout,
) -> UsedInsets {
    let i = style.inset;
    let at = |v: taffy::LengthPercentageAuto, base: LayoutUnit| {
        v.maybe_resolve(Some(base.to_f32()), resolve).map(LayoutUnit::from_f32)
    };
    if g.out_of_flow {
        // Поле отступа содержащего блока (`OutOfFlowInsetsForGetComputedStyle`).
        let cg = match &node.kind {
            boxes::Kind::Element { idx: el, .. } => out.boxes.get(el),
            _ => None,
        };
        let (left, top, size) = match cg {
            Some(cg) => (
                origin.left + cg.client_left(),
                origin.top + cg.client_top(),
                cg.padding_box_size(),
            ),
            None => (origin.left, origin.top, out.inner_size()),
        };
        let (right, bottom) = (left + size.width, top + size.height);
        let r = g.rect;
        let (m, rr) = (g.margin, r.offset);
        // Заданная сторона — её значение от поля отступа, `auto` — расстояние от края поля
        // отступа до внешнего края полей бокса (`node_dimensions.inset - margins`).
        return UsedInsets {
            left: Some(at(i.left, size.width).unwrap_or(rr.left - left - m.left)),
            right: Some(at(i.right, size.width).unwrap_or(right - (rr.left + r.size.width) - m.right)),
            top: Some(at(i.top, size.height).unwrap_or(rr.top - top - m.top)),
            bottom: Some(
                at(i.bottom, size.height).unwrap_or(bottom - (rr.top + r.size.height) - m.bottom),
            ),
        };
    }
    // `relative`: основа процентов — содержимое контейнера (`ContainingBlockLogicalWidthForContent`,
    // `ContainingBlockLogicalHeightForRelPositioned`); у строчного контейнера высота — рамка строк.
    let mut basis = out.inner_size();
    let (mut w, mut h) = (None, None);
    let mut a = top_layer::parent(b.tree, idx);
    while let Some(anc) = a {
        if let Some(ag) = out.boxes.get(&anc) {
            if ag.inline {
                // Blink `ContainingBlockLogicalHeightForRelPositioned`: рамка строк без рамок и
                // полей, не меньше 0; без фрагментов — 0.
                let lines = if out.fragments.contains_key(&anc) {
                    (ag.rect.size.height
                        - ag.border_top
                        - ag.border_bottom
                        - ag.padding.top
                        - ag.padding.bottom)
                        .clamp_negative_to_zero()
                } else {
                    LayoutUnit::ZERO
                };
                h.get_or_insert(lines);
            } else {
                let p = ag.padding;
                let c = ag.padding_box_size();
                w = Some((c.width - p.left - p.right).clamp_negative_to_zero());
                h.get_or_insert((c.height - p.top - p.bottom).clamp_negative_to_zero());
                break;
            }
        }
        a = top_layer::parent(b.tree, anc);
    }
    basis.width = w.unwrap_or(basis.width);
    basis.height = h.unwrap_or(basis.height);
    // У строчного бокса (`LayoutInline`, не `LayoutBox`) Blink проценты и `calc()` с процентом
    // не разрешает: сторона — вычисленное значение (`None`).
    let inline = g.inline;
    let relative_to_base = |v: taffy::LengthPercentageAuto| {
        let r = |base| v.maybe_resolve(Some(base), resolve);
        !v.is_auto() && r(0.0) != r(1000.0)
    };
    let side = |v: taffy::LengthPercentageAuto, opposite: taffy::LengthPercentageAuto, base| {
        if !v.is_auto() {
            return if inline && relative_to_base(v) {
                None
            } else {
                at(v, base)
            };
        }
        if opposite.is_auto() {
            return Some(LayoutUnit::ZERO);
        }
        if inline && relative_to_base(opposite) {
            return None;
        }
        at(opposite, base).map(|o| LayoutUnit::ZERO - o)
    };
    UsedInsets {
        left: side(i.left, i.right, basis.width),
        right: side(i.right, i.left, basis.width),
        top: side(i.top, i.bottom, basis.height),
        bottom: side(i.bottom, i.top, basis.height),
    }
}

/// [`Layout::inline_scenes`]. Обход от корня — только когда такие боксы есть: частичная раскладка
/// оставляет в `nodes` и старые.
fn inline_scenes<T: LayoutTree>(b: &boxes::BoxTree<'_, T>) -> HashSet<u32> {
    let scene = |n: &boxes::Node| match &n.kind {
        boxes::Kind::Element { idx, cs, inline_box: true, pseudo: None, .. } if transform::preserves_3d(cs) => Some(*idx),
        _ => None,
    };
    let mut found = HashSet::new();
    if !b.nodes.iter().any(|n| scene(n).is_some()) {
        return found;
    }
    let mut left = vec![boxes::VIEW];
    while let Some(n) = left.pop() {
        found.extend(scene(&b.nodes[n]));
        left.extend(&b.nodes[n].children);
    }
    found
}

/// Обход как у `taffy::round_layout`: место бокса в потоке — от родителя, вынесенного
/// (`absolute`/`fixed`) — от содержащего блока. Возвращает [`escaped_edges`] бокса `n`.
fn collect<T: LayoutTree>(
    b: &boxes::BoxTree<'_, T>,
    n: usize,
    origin: PhysicalOffset,
    scrollers: Scrollers,
    out: &mut Layout,
    locked: bool,
    chain: &text_decoration::Chain,
) -> Option<Edges> {
    let node = &b.nodes[n];
    // Дети заблокированного бокса (слот закрытого `details`) не рисуются и не получают попаданий.
    let locked = locked || node.locked;
    let in_flow = node
        .children
        .iter()
        .copied()
        .filter(|&c| !b.is_out_of_flow(c));
    let hoisted = node.hoisted.iter().map(|&c| usize::from(c));
    let mut escaped = None;
    for c in in_flow.chain(hoisted) {
        let child = &b.nodes[c];
        let l = &child.layout;
        let offset = origin
            + PhysicalOffset {
                left: unit(l.location.x),
                top: unit(l.location.y),
            };
        let position = child.style.position;
        // В окне `fixed` прокрутка окна не сдвигает; глубже — как у контейнера.
        let own = if n == boxes::VIEW {
            Scrollers {
                element: None,
                window: position != taffy::Position::Fixed,
                sticky: None,
                clip: None,
                transform: None,
                transformed: false,
            }
        } else {
            scrollers
        };
        let mut inner = own;
        if let boxes::Kind::Text { src, cs } = &child.kind
            && !child.fragments.is_empty()
        {
            let frags = child
                .fragments
                .iter()
                .map(|f| PhysicalRect {
                    offset: offset + f.offset,
                    size: f.size,
                })
                .collect();
            let (text, runs) = match b.runs.get(&c) {
                Some(nr) if !nr.runs.is_empty() && !locked => paint::text_runs(nr, offset),
                _ => (Box::default(), Vec::new()),
            };
            let lines = match b.runs.get(&c) {
                Some(nr) if !runs.is_empty() => chain.lines(b, nr, cs),
                _ => Default::default(),
            };
            let geom = TextGeom {
                frags,
                scrollers: own,
                style: cs.clone(),
                text,
                runs,
                lines,
            };
            match src {
                boxes::TextSrc::Node(id) => {
                    out.texts.insert(*id, geom);
                }
                boxes::TextSrc::Generated { el, part, .. } | boxes::TextSrc::Symbol { el, part, .. } => {
                    out.add_generated_text(*el, *part, geom);
                }
            }
        }
        if let boxes::Kind::Break { idx, .. } = &child.kind
            && let Some(f) = child.fragments.first()
        {
            let r = PhysicalRect {
                offset: offset + f.offset,
                size: f.size,
            };
            out.breaks.insert(*idx, (r, own));
        }
        if let boxes::Kind::Element {
            idx,
            inline_box,
            cs,
            level,
            pseudo,
        } = &child.kind
            // Бокса запасного содержимого изображения в отрисовке нет, есть его текст.
            && *pseudo != Some(Part::OWN)
        {
            let inline = *inline_box;
            let idx = match *pseudo {
                None => *idx,
                Some(part) if part.owner == Owner::Backdrop => top_layer::backdrop(*idx),
                Some(part) => out.add_pseudo(*idx, part),
            };
            let item = matches!(
                node.style.display,
                taffy::Display::Flex | taffy::Display::Grid
            );
            // Blink `LayoutImage::NeedsLayoutOnNaturalSizeChange` (layout_image.cc:224); элементы
            // grid и вертикальное письмо — с перераскладкой, как элементы flex.
            if child.replaced.is_some()
                && !item
                && !convert::vertical_writing(cs)
                && replaced::fixed_size(&child.style)
            {
                out.natural_free.insert(idx);
            }
            let stack = convert::stacking(
                cs,
                position.is_positioned(),
                matches!(position, taffy::Position::Fixed | taffy::Position::Sticky),
                item,
                inline,
                child.claims.fixed,
            );
            let o = child.style.overflow;
            let (scrolls_x, scrolls_y) = (o.x.is_scroll_container(), o.y.is_scroll_container());
            let scroll_container = scrolls_x || scrolls_y;
            if scroll_container {
                inner.element = Some(idx);
            }
            let (clip_x, clip_y) = (
                o.x != taffy::Overflow::Visible,
                o.y != taffy::Overflow::Visible,
            );
            if clip_x || clip_y {
                inner.clip = Some(idx);
            }
            let flipped = ScrollOrigin::of_writing(&child.style, child.frame);
            let (rx, ry) = if scroll_container {
                reach(b, c, &Area::physical(child), child.frame)
            } else {
                visible_reach(child, content_edges(child))
            };
            let mut rect = PhysicalRect {
                offset,
                size: PhysicalSize {
                    width: unit(l.size.width),
                    height: unit(l.size.height),
                },
            };
            let mut first = offset;
            if inline && !child.fragments.is_empty() {
                let frags: Vec<PhysicalRect> = child
                    .fragments
                    .iter()
                    .map(|f| PhysicalRect {
                        offset: offset + f.offset,
                        size: f.size,
                    })
                    .collect();
                first = frags[0].offset;
                // Blink `LayoutInline::PhysicalLinesBoundingBox`: `UniteIfNonZero` фрагментов.
                rect = frags[1..]
                    .iter()
                    .fold(frags[0], |a, &f| unite_if_non_zero(a, f));
                out.fragments.insert(idx, frags);
                if !child.opaque.is_empty() {
                    out.opaque.insert(idx, child.opaque.clone());
                }
            } else if !child.fragments.is_empty() {
                // Блок, разорванный колонками (`multicol.rs`): фрагменты от своей рамки, размер —
                // сшитый (Blink `LayoutBox::Size` у фрагментированного: сумма высот фрагментов).
                let frags: Vec<PhysicalRect> = child
                    .fragments
                    .iter()
                    .map(|f| PhysicalRect {
                        offset: offset + f.offset,
                        size: f.size,
                    })
                    .collect();
                rect.size.height = frags.iter().map(|f| f.size.height).fold(LayoutUnit::ZERO, |a, h| a + h);
                out.fragments.insert(idx, frags);
            }
            // Вертикальная полоса слева — только в горизонтальном письме.
            let rtl = child.style.direction == taffy::Direction::Rtl && !child.frame.vertical();
            // Место `both-edges` в Taffy — часть рамки на стороне начала строки.
            let start = child.bars.map_or(taffy::Size::ZERO, |b| b.start());
            let (start, start_top) = (unit(start.width), unit(start.height));
            let bar = unit(l.scrollbar_size.width);
            let (start_left, start_right) = if rtl {
                (LayoutUnit::ZERO, start)
            } else {
                (start, LayoutUnit::ZERO)
            };
            let mut g = Geom {
                rect,
                first,
                container: origin,
                border_left: unit(l.border.left) - start_left,
                border_top: unit(l.border.top) - start_top,
                border_right: unit(l.border.right) - start_right,
                border_bottom: unit(l.border.bottom),
                padding: BoxEdges::of(l.padding),
                margin: BoxEdges::of(l.margin),
                scrollbar: PhysicalSize {
                    width: bar + start,
                    height: unit(l.scrollbar_size.height) + start_top,
                },
                scrollbar_top: start_top,
                fieldset: child.fieldset,
                scrollbar_left: if rtl { bar } else { start },
                positioned: position.is_positioned(),
                fixed: position == taffy::Position::Fixed,
                out_of_flow: position.is_out_of_flow(),
                claims: child.claims,
                inline,
                flipped,
                origin: ScrollOrigin::of(&child.style, child.frame),
                scrolls_x,
                scrolls_y,
                scroll_size: PhysicalSize::default(),
                scroll_parent: own.element,
                window_scrolled: own.window,
                sticky: own.sticky,
                transform: own.transform,
                clip_parent: own.clip,
                clip_x,
                clip_y,
                hit: !locked && convert::hit_testable(cs),
                stack,
                visible: !locked && convert::visible(cs),
                float: !position.is_out_of_flow()
                    && child.style.float != taffy::Float::None
                    && matches!(
                        node.style.display,
                        taffy::Display::Block | taffy::Display::FlowRoot
                    ),
                atomic: (*level == boxes::Level::Atomic || item)
                    && !position.is_out_of_flow()
                    && child.style.float == taffy::Float::None,
                item_order: (item && !position.is_out_of_flow()).then(|| convert::order(cs)),
            };
            // `overflow-clip-margin` (CSS Overflow 4 §3.2) с условиями Blink
            // `LayoutBox::OverflowClipRect` при `ShouldApplyOverflowClipMargin`: обрезка по обеим
            // осям не контейнера прокрутки, у незамещённого — `overflow: clip`. `layout_box.cc` и
            // `layout_object.h` Blink — LGPL (ADR 010 п. 3): код свой, Blink — образец поведения.
            let clip_by = if node.replaced.is_some() {
                clip_x && clip_y
            } else {
                o.x == taffy::Overflow::Clip && o.y == taffy::Overflow::Clip
            };
            if clip_by && !scroll_container {
                let border = BoxEdges {
                    top: g.border_top,
                    right: g.border_right,
                    bottom: g.border_bottom,
                    left: g.border_left,
                };
                if let Some(m) = convert::clip_margin_outsets(cs, border, g.padding) {
                    out.clip_margins.insert(idx, m);
                }
            }
            let opacity = convert::opacity(cs);
            if opacity < 1.0 {
                out.opacity.insert(idx, opacity);
            }
            if let Some(e) = paint::Effects::of(cs) {
                out.effects.insert(idx, e);
            }
            // Строчному боксу Taffy рамок не даёт: ширины — из стиля (длины, процентов нет).
            let widths = if inline && !child.fragments.is_empty() {
                BoxEdges::of(child.style.border.resolve_or_zero(None, resolve))
            } else {
                BoxEdges {
                    top: g.border_top,
                    right: g.border_right,
                    bottom: g.border_bottom,
                    left: g.border_left,
                }
            };
            if let Some(d) = paint::Decor::of(cs, widths, inline) {
                out.decor.insert(idx, d);
            }
            let whole = if inline && !child.fragments.is_empty() {
                paint::flow_size(&child.fragments, &child.opaque)
            } else {
                rect.size
            };
            if let Some(r) = paint::radii_of(cs, whole) {
                out.radii.insert(idx, r);
            }
            // `LayoutBox::CanResize`; `fieldset` — не контейнер прокрутки, а анонимному содержимому
            // `resize` не передаётся (`LayoutFieldset::UpdateAnonymousChildStyle`).
            let resizer = child.is_scroll_container() && !child.fieldset && convert::has_resizer(cs);
            if let Some(b) = paint::BarStyle::of(cs, child.bars.as_ref(), resizer) {
                out.bar_styles.insert(idx, b);
            }
            let mut images = background::Images::of(cs, child.replaced.is_some());
            if let Some(v) = child.replaced.as_ref().and_then(|r| r.source.as_ref())
                && let Some(i) = &mut images
            {
                i.content_from(v, cs);
                out.pseudo_images.insert(idx, v.clone());
            }
            // Blink `LayoutBox::ScrollWidth`/`ScrollHeight`: не меньше поля отступа.
            let client = g.padding_box_size();
            g.scroll_size = PhysicalSize {
                width: client.width.max(unit(rx)),
                height: client.height.max(unit(ry)),
            };
            let box_size = if inline {
                taffy::Size::ZERO
            } else {
                l.size
            };
            if let Some(u) = transform::used(cs, box_size) {
                out.used_transforms.insert(idx, u);
            }
            let parent = out.element_parent(b.tree, idx);
            let apart = parent.is_some_and(|p| out.inline_scenes.contains(&p)) && !transform::preserves_3d(cs);
            if apart {
                out.inline_leaves.insert(idx);
            }
            if !inline {
                // Контейнер-элемент — только родитель (`NearestAncestorForElement`). У строчного нет ни
                // `perspective`, ни узла transform, и 3D-контекст он сбрасывает (Blink `NeedsPerspective`,
                // `UpdateTransform`, paint_property_tree_builder.cc:3465, :1785).
                let container = match &node.kind {
                    boxes::Kind::Element { idx: el, cs, inline_box: false, .. } if parent == Some(*el) => {
                        Some(transform::Container {
                            el: *el,
                            cs,
                            size: node.layout.size,
                        })
                    }
                    _ => None,
                };
                let past = position.is_out_of_flow() && out.past_surface(b.tree, idx, own.transform);
                if let Some(t) = transform::Transform::new(cs, l, container, apart, past, own.transform) {
                    inner.transformed |= t.moves;
                    out.transforms.insert(idx, t);
                    inner.transform = Some(idx);
                    g.transform = Some(idx);
                }
                // Любое преобразование делает бокс содержащим блоком `fixed`.
                inner.transformed |= child.claims.fixed && positioned::will_transform(cs);
            }
            if let Some(i) = images {
                if inner.transformed && i.background.iter().any(|l| l.fixed) {
                    out.unfixed.insert(idx);
                }
                out.images.insert(idx, i);
            }
            out.boxes.insert(idx, g);
            if position == taffy::Position::Sticky
                && let Some(st) = out.sticky_constraints(b.tree, idx, &child.style, own.sticky)
            {
                out.sticky.insert(idx, st);
                inner.sticky = Some(idx);
                if let Some(g) = out.boxes.get_mut(&idx) {
                    g.sticky = Some(idx);
                }
            }
            match position {
                taffy::Position::Static => {}
                taffy::Position::Sticky => {
                    let u = out.sticky.get(&idx).map(|s| s.style_insets());
                    out.insets.insert(idx, u.unwrap_or_default());
                }
                _ if Layout::is_pseudo(idx) => {}
                _ => {
                    let u = used_insets(b, node, origin, idx, &child.style, &g, out);
                    out.insets.insert(idx, u);
                }
            }
            if let taffy::DetailedLayoutInfo::Grid(info) = &child.grid
                && child.style.display == taffy::Display::Grid
            {
                out.grids.insert(idx, grid::tracks(info));
            }
        }
        let lines = chain.enter(b, c, b.is_out_of_flow(c));
        if child.lined
            && let boxes::Kind::Element { idx, pseudo, cs, .. } = &child.kind
            && let Some(own) = text_decoration::Own::of(cs)
        {
            if pseudo.is_some() {
                out.decorating_pseudo.insert(*idx);
            } else {
                out.decorating.insert(*idx, own);
            }
        }
        // Текст поля-листа (`form.rs`): внутри поля — его отсечение и прокрутка.
        if !locked
            && let boxes::Kind::Element { idx, pseudo: None, .. } = &child.kind
            && let Some(f) = b.field_text(c)
        {
            out.add_generated_text(*idx, Part::OWN, f.geom(offset, inner, &lines));
        }
        let inside = collect(b, c, offset, inner, out, locked, &lines);
        let o = child.style.overflow;
        // Область контейнера прокрутки уже посчитал `reach`.
        if let Some(e) = inside
            && !o.x.is_scroll_container()
            && !o.y.is_scroll_container()
            && let boxes::Kind::Element { idx, inline_box: false, pseudo: None, .. } = &child.kind
            && let Some(g) = out.boxes.get_mut(idx)
        {
            let s = &mut g.scroll_size;
            let (x, y) = visible_reach(child, e);
            s.width = s.width.max(unit(x));
            s.height = s.height.max(unit(y));
        }
        escaped = add_released(escaped, child, released_edges(b, c, || inside));
    }
    escaped
}

impl Layout {
    /// Жив ли ящик сирот потока, хранящего дерево боксов раскладки, — для тестов.
    #[doc(hidden)]
    pub fn retained_owner_alive_for_testing(&self) -> bool {
        self.retained.as_ref().is_some_and(|k| k.inbox.strong_count() > 0)
    }

    /// Боксов в сохранённом дереве и сколько из них потеряно: не в дереве и не свободны, — для
    /// тестов; `None` — дерево не сохранено или хранится другим потоком.
    #[doc(hidden)]
    pub fn retained_boxes_for_testing(&self) -> Option<(usize, usize)> {
        let k = self.retained.as_ref()?;
        RETAINED.with_borrow(|t| t.trees.get(&k.n).map(|r| r.census()))
    }

    /// Окно просмотра раскладки.
    pub fn viewport(&self) -> Viewport {
        self.viewport
    }

    /// Окно без места полос прокрутки и `scrollbar-gutter`: начальный содержащий блок.
    pub fn content_viewport(&self) -> Viewport {
        self.inner
    }

    /// Используемые дорожки grid-контейнера `el` (Blink `LayoutGrid::TrackSizesForComputedStyle`)
    /// — для `getComputedStyle` у `grid-template-rows`/`-columns`; `None` — элемент не
    /// grid-контейнер с боксом или у него нет детей (Taffy раскладывает его как лист).
    pub fn grid_tracks(&self, el: u32) -> Option<&GridTracks> {
        self.grids.get(&el)
    }

    /// Рамка бокса элемента в координатах документа (основа `getBoundingClientRect` до учёта
    /// прокрутки); `None` — бокса нет (`display: none` в цепочке, `display: contents`).
    pub fn border_box(&self, el: u32) -> Option<PhysicalRect> {
        self.boxes.get(&el).map(|g| g.rect)
    }

    /// `offsetLeft`/`offsetTop` (Blink `LayoutBoxModelObject::AdjustedPositionRelativeTo`): от
    /// края поля отступа `offsetParent`; у `body` в роли `offsetParent` — от рамки, у
    /// непозиционированного `body` — ещё и со смещением самого `body` в его контейнере. Без
    /// `offsetParent` — место в контейнере. У строчного бокса — угол первого фрагмента (Blink
    /// `LayoutInline::OffsetLeft`/`OffsetTop`). IDL-значение — `round()`.
    pub fn offset_position<T: LayoutTree>(&self, tree: &T, el: u32) -> PhysicalOffset {
        let Some(g) = self.boxes.get(&el) else {
            return PhysicalOffset::default();
        };
        if is_body(tree, el) {
            return PhysicalOffset::default();
        }
        let location = g.first - g.container;
        let Some(op) = self.offset_parent(tree, el) else {
            return location;
        };
        let Some(pg) = self.boxes.get(&op) else {
            return location;
        };
        let op_body = is_body(tree, op);
        let mut r = location;
        if !g.out_of_flow {
            // У строчного `offsetParent` — от первого фрагмента (`FirstLineBoxTopLeft`), а не от
            // объединения строк.
            r = g.first - if pg.inline { pg.first } else { pg.rect.offset };
            if op_body && !pg.positioned {
                r = r + (pg.rect.offset - pg.container);
            }
        }
        if pg.inline {
            // Строчный `offsetParent` — от первого фрагмента и у вынесенных из потока.
            r = g.first - pg.first;
        }
        if !op_body && !pg.inline {
            r = r - PhysicalOffset {
                left: pg.border_left,
                top: pg.border_top,
            };
        }
        r
    }

    /// `offsetWidth`/`offsetHeight`: размер рамки, у строчного бокса — объединения фрагментов;
    /// без бокса — 0. IDL-значение — `round()`.
    pub fn offset_size(&self, el: u32) -> PhysicalSize {
        self.boxes.get(&el).map(|g| g.rect.size).unwrap_or_default()
    }

    /// Размер замещаемого элемента `el` от его собственного размера не зависит (Blink
    /// `LayoutImage::NeedsLayoutOnNaturalSizeChange` ложно): ширина и высота — фиксированные
    /// длины, `min-width` — длина или `auto`, `max-width` — длина или `none`, бокс не элемент
    /// flex или grid, письмо горизонтальное. Смена собственного размера такого элемента
    /// раскладку не меняет; без бокса — ложь.
    pub fn sized_without_natural(&self, el: u32) -> bool {
        self.natural_free.contains(&el)
    }

    /// Полосы прокрутки `auto` окна и контейнеров после этой раскладки: подсказка следующей
    /// раскладки того же документа ([`layout_with_hint`]).
    pub fn scrollbar_hint(&self) -> &ScrollbarHint {
        &self.scrollbar_hint
    }

    /// Стили обновлены без раскладки: свои полосы элементов с новым стилем и окна пересчитываются
    /// (Blink `PaintLayerScrollableArea::UpdateAfterStyleChange`) в подсказке следующей раскладки.
    /// Дерево — нынешнее, стили сверены ([`Styles::update`]); `elements` — номера элементов этой
    /// раскладки в нём ([`Change::elements`]).
    pub fn restyle_bars<T: LayoutTree>(
        &mut self,
        tree: &T,
        styles: &mut Styles,
        elements: Option<&[Option<u32>]>,
    ) {
        if !styles.updated() {
            return;
        }
        for (&was, b) in &mut self.scrollbar_hint.elements {
            let now = elements.map_or(Some(was), |m| m.get(was as usize).copied().flatten());
            let Some(idx) = now else { continue };
            if b.custom && styles.restyled(idx) && scrollbar::custom(tree, styles, idx) {
                self.bars_moved |= b.restyle(tree, styles, idx);
            }
        }
        if let Some(was) = self.scrollbar_hint.window.filter(|w| w.custom)
            && let (Some(now), _) = window_bars(tree, styles, &self.scrollbar_hint)
        {
            self.bars_moved |= now.differs(&was);
            self.scrollbar_hint.window = Some(now);
        }
        styles.laid_out();
    }

    /// После раскладки [`Self::restyle_bars`] сменила полосы: раскладка устарела.
    pub fn bars_moved(&self) -> bool {
        self.bars_moved
    }

    /// Части своих полос (`::-webkit-scrollbar-*`), чьи стили читает Blink: элемент-хозяин и состояние,
    /// контейнеры — по порядку дерева, за ними окно. Стиль — [`untra_style::Styles::scrollbar_part`].
    pub fn scrollbar_parts(&self) -> Vec<(u32, untra_style::ScrollbarState)> {
        let mut boxes: Vec<&paint::CustomBars> = self.own_bars.values().collect();
        boxes.sort_unstable_by_key(|b| b.host());
        let bars = boxes.into_iter().chain(self.window_own_bars.as_deref());
        bars.flat_map(|b| b.asked().into_iter().map(|s| (b.host(), s))).collect()
    }

    /// `clientWidth`/`clientHeight` (CSSOM View §7): у элемента прокрутки окна (корень, в режиме
    /// quirks — `document.body`) — окно (`Viewport`, `SPEC.md`); иначе поле отступа без полос
    /// прокрутки; без бокса и у строчного бокса — 0. IDL-значение — [`Self::client_pixels`].
    pub fn client_size<T: LayoutTree>(&self, tree: &T, el: u32) -> PhysicalSize {
        if Self::shows_viewport(tree, el) {
            return self.client;
        }
        self.boxes
            .get(&el)
            .filter(|g| !g.inline)
            .map(|g| {
                let mut size = g.padding_box_size();
                if g.fieldset {
                    size.width += g.scrollbar.width;
                    size.height += g.scrollbar.height;
                }
                size
            })
            .unwrap_or_default()
    }

    /// `clientLeft`/`clientTop` (CSSOM View §7, Blink `LayoutBox::ClientLeft`/`ClientTop`): ширина
    /// левой и верхней рамки, у `direction: rtl` слева — ещё и вертикальная полоса прокрутки; без
    /// бокса и у строчного бокса — 0. IDL-значение — `round()`.
    pub fn client_position(&self, el: u32) -> PhysicalOffset {
        let Some(g) = self.boxes.get(&el).filter(|g| !g.inline) else {
            return PhysicalOffset::default();
        };
        if g.fieldset {
            return PhysicalOffset {
                left: g.border_left,
                top: g.border_top,
            };
        }
        PhysicalOffset {
            left: g.client_left(),
            top: g.client_top(),
        }
    }
}

impl Layout {
    /// Blink `Element::IsViewportScrollElement`.
    fn shows_viewport<T: LayoutTree>(tree: &T, el: u32) -> bool {
        let quirks = tree.quirks_mode() == QuirksMode::Quirks;
        Some(el) == if quirks { tree.body() } else { tree.document_element() }
    }

    /// Значения `clientWidth` и `clientHeight`: у прочих — `round()`, у окна — из целых точек экрана (`AdjustForAbsoluteZoom::AdjustInt`;
    /// 0,01 — допуск `RoundForImpreciseConversion`). Полоса усечена до 1/64 px; ровно половина точки — вниз: по CSS px точку не узнать.
    pub fn client_pixels<T: LayoutTree>(&self, tree: &T, el: u32) -> (i32, i32) {
        let PhysicalSize { width, height } = self.client_size(tree, el);
        if !Self::shows_viewport(tree, el) {
            return (width.round(), height.round());
        }
        let zoom = f64::from(self.zoom);
        let half = if zoom > 1.0 { 0.5 } else { 0.0 };
        let adjust = |v: LayoutUnit| (((v.to_f64() * zoom - zoom / 64.0).round() + half) / zoom + 0.01) as i32;
        (adjust(width), adjust(height))
    }

    /// `document.scrollingElement` (CSSOM View §7, Blink `Document::ScrollingElementNoLayout`):
    /// в режиме quirks — первый `body` корня `html`, если он не контейнер прокрутки, иначе
    /// корень.
    pub fn scrolling_element<T: LayoutTree>(&self, tree: &T) -> Option<u32> {
        if tree.quirks_mode() != QuirksMode::Quirks {
            return tree.document_element();
        }
        first_body(tree).filter(|b| !self.boxes.get(b).is_some_and(Geom::is_scroll_container))
    }

    /// Бокс — контейнер прокрутки (строчный им не бывает: `overflow` к нему не применяется).
    fn scroll_container(&self, el: u32) -> Option<&Geom> {
        self.boxes.get(&el).filter(|g| g.is_scroll_container())
    }

    /// Диапазон прокрутки окна (Blink `LayoutViewport`): размер содержимого минус окно, по обеим
    /// осям независимо от `overflow`.
    fn window_range(&self) -> ScrollRange {
        ScrollRange::new(
            self.document_size.width.round() - self.inner.width.round(),
            self.document_size.height.round() - self.inner.height.round(),
            self.view_origin,
        )
    }

    /// Область прокрутки окна (Blink `ScrollNode::ContentsRect`), координаты документа; `None` —
    /// пользователь его не прокручивает: содержимое помещается или `overflow` не даёт.
    pub fn window_scroll_area(&self) -> Option<PhysicalRect> {
        let r = self.window_range();
        let start = |v: i32| LayoutUnit::from_int(v);
        (self.user_scrolls && (r.x.0 < r.x.1 || r.y.0 < r.y.1)).then(|| PhysicalRect {
            offset: PhysicalOffset { left: start(r.x.0), top: start(r.y.0) },
            size: self.document_size,
        })
    }

    /// Смещение окна (`scrollX`/`scrollY`) в пределах текущего диапазона.
    pub fn window_scroll(&self, state: &ScrollState) -> ScrollOffset {
        self.window_range().clamp(state.window)
    }

    /// `scrollTo` окна: не заданная ось сохраняет смещение, значения — как у
    /// `ScrollRange::set`.
    pub fn scroll_window(&self, state: &mut ScrollState, x: Option<f64>, y: Option<f64>) {
        state.window = self.window_range().set(self.window_scroll(state), x, y);
    }

    fn element_scroll(&self, state: &ScrollState, el: u32) -> ScrollOffset {
        match self.scroll_container(el) {
            Some(g) => g
                .scroll_range()
                .clamp(state.elements.get(&el).copied().unwrap_or_default()),
            None => ScrollOffset::default(),
        }
    }

    /// `scrollLeft`/`scrollTop` (Blink `Element::scrollLeft`/`scrollTop`): у элемента прокрутки
    /// окна — смещение окна, у контейнера прокрутки — его смещение, иначе 0.
    pub fn scroll_offset<T: LayoutTree>(
        &self,
        tree: &T,
        state: &ScrollState,
        el: u32,
    ) -> ScrollOffset {
        if Some(el) == self.scrolling_element(tree) {
            return self.window_scroll(state);
        }
        self.element_scroll(state, el)
    }

    /// Установка `scrollLeft`/`scrollTop` (Blink `Element::setScrollLeft`/`setScrollTop`):
    /// у элемента прокрутки окна — `scrollTo` окна, у контейнера прокрутки — смещение с зажимом в
    /// диапазон (в том числе у `overflow: hidden`), иначе без действия. `None` — ось не задана.
    pub fn set_scroll_offset<T: LayoutTree>(
        &self,
        tree: &T,
        state: &mut ScrollState,
        el: u32,
        x: Option<f64>,
        y: Option<f64>,
    ) {
        if Some(el) == self.scrolling_element(tree) {
            self.scroll_window(state, x, y);
            return;
        }
        if let Some(g) = self.scroll_container(el) {
            let next = g.scroll_range().set(self.element_scroll(state, el), x, y);
            state.elements.insert(el, next);
        }
    }

    /// Зажим сохранённых смещений после раскладки. Смещение элемента, переставшего быть контейнером
    /// прокрутки, ждёт его возвращения (Blink `Element::SavedLayerScrollOffset`). Возврат — чьи
    /// смещения прижаты и какими были, по возрастанию номера; `None` — окно.
    pub fn clamp_scroll(&self, state: &mut ScrollState) -> Vec<(Option<u32>, ScrollOffset)> {
        let mut moved = Vec::new();
        let window = self.window_scroll(state);
        if window != state.window {
            moved.push((None, std::mem::replace(&mut state.window, window)));
        }
        for (&el, o) in &mut state.elements {
            if let Some(g) = self.scroll_container(el) {
                let to = g.scroll_range().clamp(*o);
                if to != *o {
                    moved.push((Some(el), std::mem::replace(o, to)));
                }
            }
        }
        moved.sort_unstable_by_key(|m| m.0);
        moved
    }

    /// `scrollWidth`/`scrollHeight` (Blink `Element::scrollWidth`/`scrollHeight`), целые px: у
    /// элемента прокрутки окна — размер содержимого окна; у бокса — область прокрутки, не меньше
    /// поля отступа; без бокса и у строчного бокса — 0.
    pub fn scroll_size<T: LayoutTree>(&self, tree: &T, el: u32) -> PhysicalSize {
        if Some(el) == self.scrolling_element(tree) {
            return self.document_size;
        }
        let Some(g) = self.boxes.get(&el).filter(|g| !g.inline) else {
            return PhysicalSize::default();
        };
        // Blink `Element::scrollWidth`: `AdjustLayoutUnit(box->ScrollWidth()).Round()`.
        PhysicalSize {
            width: LayoutUnit::from_int(g.scroll_size.width.round()),
            height: LayoutUnit::from_int(g.scroll_size.height.round()),
        }
    }

    /// Рамка в координатах окна до вычета прокрутки окна: со сдвигом прокруткой предков-
    /// контейнеров; у бокса, который окно не сдвигает (`fixed`), прокрутка окна прибавлена, как в
    /// абсолютных координатах Blink.
    fn absolute_rect(&self, state: &ScrollState, g: &Geom) -> PhysicalRect {
        self.scrolled(state, g.rect, g.scroll_parent, g.window_scrolled, g.sticky)
    }

    /// Прямоугольник `r` (координаты документа) со сдвигом прокруткой контейнеров с
    /// `scroll_parent`, `sticky`-боксами цепочки от `sticky` и (у не сдвигаемых окном) прокруткой
    /// окна.
    fn scrolled(
        &self,
        state: &ScrollState,
        mut r: PhysicalRect,
        scroll_parent: Option<u32>,
        window_scrolled: bool,
        sticky: Option<u32>,
    ) -> PhysicalRect {
        r.offset = r.offset + self.sticky_shift(state, sticky);
        let mut parent = scroll_parent;
        while let Some(p) = parent {
            let o = self.element_scroll(state, p);
            r.offset = r.offset - scroll_shift(o);
            parent = self.boxes.get(&p).and_then(|pg| pg.scroll_parent);
        }
        if !window_scrolled {
            r.offset = r.offset + scroll_shift(self.window_scroll(state));
        }
        r
    }

    /// Блочная модель бокса элемента (Blink `InspectorDOMAgent::getBoxModel`): рамка в
    /// координатах окна (у строчного — рамка первого фрагмента), ширины рамок, поля и внешние
    /// отступы. `None` — бокса нет.
    pub fn box_model(&self, state: &ScrollState, el: u32) -> Option<BoxModel> {
        let g = self.boxes.get(&el)?;
        let window = scroll_shift(self.window_scroll(state));
        let r = self.absolute_rects(state, el, g).first().copied()?;
        Some(BoxModel {
            border_box: PhysicalRect {
                offset: r.offset - window,
                size: r.size,
            },
            border: BoxEdges {
                top: g.border_top,
                right: g.border_right,
                bottom: g.border_bottom,
                left: g.border_left,
            },
            padding: g.padding,
            margin: g.margin,
        })
    }

    /// Бокс элемента не `LayoutBox` Blink, а `LayoutInline` (`display: inline` незамещённый): его
    /// `width`/`height` в `getComputedStyle` — вычисленные значения (`ComputedStyleUtils::
    /// IsLayoutDependent`: `layout_object->IsBox()`). Замещённые и `inline-block` — боксы.
    /// `false` и без бокса.
    pub fn is_inline_box(&self, el: u32) -> bool {
        self.boxes.get(&el).is_some_and(|g| g.inline)
    }

    /// Использованные вставки позиционированного бокса (Blink `ValueForPositionOffset`);
    /// `None` — бокса нет или он `static`. `relative`: заданная сторона — её значение (проценты
    /// от содержимого контейнера), `auto` — минус противоположная, обе `auto` — 0. `absolute`/
    /// `fixed`: заданная сторона — её значение от поля отступа содержащего блока, `auto` —
    /// расстояние от края поля отступа до края бокса с полями. `sticky`: стороны по ограничениям
    /// до их уменьшения; сторона без ограничения — `None` (вычисленное значение).
    pub fn used_insets(&self, el: u32) -> Option<UsedInsets> {
        self.insets.get(&el).copied()
    }

    /// Разрешённое значение `transform` бокса (Blink `ResolvedTransform`: список `transform`
    /// от рамки бокса, без `transform-origin` и отдельных свойств); `None` — бокса нет,
    /// `transform: none`. У строчного незамещённого рамка отсчёта пустая (проценты — 0).
    pub fn used_transform(&self, el: u32) -> Option<UsedTransform> {
        self.used_transforms.get(&el).copied()
    }

    fn inner_size(&self) -> PhysicalSize {
        PhysicalSize {
            width: self.inner.width,
            height: self.inner.height,
        }
    }

    /// Прямоугольники текстового узла `id` по строкам (Blink `LayoutText::AbsoluteQuads`): от
    /// начала первого до конца последнего отрезка узла в строке, высота — шрифт (подъём и
    /// спуск), координаты окна, описанные вокруг преобразованных. Нет текста в раскладке — пусто.
    pub fn text_rects(&self, state: &ScrollState, id: u32) -> Vec<PhysicalRect> {
        let (from, rects) = self.text_fragments(state, id);
        self.placed(state, from, rects)
    }

    fn text_fragments(&self, state: &ScrollState, id: u32) -> (Option<u32>, Vec<PhysicalRect>) {
        let Some(t) = self.texts.get(&id) else {
            return (None, Vec::new());
        };
        let (frags, s) = (&t.frags, &t.scrollers);
        let window = scroll_shift(self.window_scroll(state));
        let rects = frags
            .iter()
            .map(|&f| {
                let r = self.scrolled(state, f, s.element, s.window, s.sticky);
                PhysicalRect {
                    offset: r.offset - window,
                    size: r.size,
                }
            })
            .collect();
        (s.transform, rects)
    }

    /// Рамки элемента в координатах окна до преобразований и ближайший бокс с преобразованием.
    /// `br` — фрагмент разрыва (Blink `Element::ClientQuads`: у `IsBR()` —
    /// `LayoutText::AbsoluteQuads`, один прямоугольник нулевой ширины высотой в шрифт строки).
    fn local_rects(&self, state: &ScrollState, el: u32) -> (Option<u32>, Vec<PhysicalRect>) {
        let window = scroll_shift(self.window_scroll(state));
        let (from, mut rects) = match self.boxes.get(&el) {
            Some(g) => (g.transform, self.absolute_rects(state, el, g)),
            None => match self.breaks.get(&el) {
                Some((r, s)) => (
                    s.transform,
                    vec![self.scrolled(state, *r, s.element, s.window, s.sticky)],
                ),
                None => (None, Vec::new()),
            },
        };
        for r in &mut rects {
            r.offset = r.offset - window;
        }
        (from, rects)
    }

    /// `getBoundingClientRect` (CSSOM View §6.1, Blink `Element::GetBoundingClientRect`):
    /// объединение рамок `getClientRects` (`gfx::RectF::Union`); без бокса и у объединения из
    /// одних нулей (до вычета прокрутки окна) — нули. Преобразованное — с точностью
    /// `LayoutUnit`; точное — [`bounding_client_rect_f`](Self::bounding_client_rect_f).
    pub fn bounding_client_rect(&self, state: &ScrollState, el: u32) -> PhysicalRect {
        let (from, rects) = self.local_rects(state, el);
        self.bounding(state, &self.placed(state, from, rects))
    }

    fn bounding(&self, state: &ScrollState, rects: &[PhysicalRect]) -> PhysicalRect {
        let r = rects
            .iter()
            .copied()
            .reduce(union)
            .unwrap_or_default();
        let document = PhysicalRect {
            offset: r.offset + scroll_shift(self.window_scroll(state)),
            size: r.size,
        };
        if document == PhysicalRect::default() {
            return document;
        }
        r
    }

    /// [`bounding_client_rect`](Self::bounding_client_rect) в `f32`, как `DOMRect` Chrome.
    pub fn bounding_client_rect_f(&self, state: &ScrollState, el: u32) -> RectF {
        let (from, rects) = self.local_rects(state, el);
        if from.is_none() {
            return self.bounding(state, &rects).into();
        }
        self.quads(state, from, &rects)
            .into_iter()
            .map(RectF::bounding)
            .reduce(RectF::union)
            .unwrap_or_default()
    }

    /// `getClientRects` (CSSOM View §6.1, Blink `Element::getClientRects`): рамка бокса, у
    /// строчного бокса — по рамке на фрагмент в строке, за вычетом прокрутки окна и предков,
    /// описанная вокруг преобразованной; без бокса — пусто. Точность — как у
    /// [`bounding_client_rect`](Self::bounding_client_rect).
    pub fn client_rects(&self, state: &ScrollState, el: u32) -> Vec<PhysicalRect> {
        let (from, rects) = self.local_rects(state, el);
        self.placed(state, from, rects)
    }

    /// [`client_rects`](Self::client_rects) в `f32`, как `DOMRect` Chrome.
    pub fn client_rects_f(&self, state: &ScrollState, el: u32) -> Vec<RectF> {
        let quads = self.client_quads(state, el);
        quads.into_iter().map(RectF::bounding).collect()
    }

    /// Рамки [`client_rects`](Self::client_rects) — четырёхугольники (Blink
    /// `Element::ClientQuads`).
    pub fn client_quads(&self, state: &ScrollState, el: u32) -> Vec<Quad> {
        let (from, rects) = self.local_rects(state, el);
        self.quads(state, from, &rects)
    }

    /// Проверка попадания по списку (Blink `TreeScope::ElementsFromPoint`: `LayoutView::HitTest`
    /// с `kListBased | kPenetratingList`): элементы, чья рамка (у строчного бокса — фрагмент
    /// строки) содержит точку `x`, `y` в координатах окна, сверху вниз — в обратном порядке
    /// отрисовки ([`paint_order`](Self::paint_order)). Пропускаются боксы с `visibility` не
    /// `visible` и `pointer-events: none` (их потомки — нет) и части боксов вне поля отступа
    /// контейнеров прокрутки в цепочке содержащих блоков. Точка берётся через обратные
    /// преобразования; у вырожденного преобразования бокс не попадает. Точка вне окна
    /// (`PointInFrameContentIfVisible`: округлённая точка не в `[0, ширина) × [0, высота)`) — пусто.
    pub fn hit_test<T: LayoutTree>(
        &self,
        tree: &T,
        state: &ScrollState,
        x: f64,
        y: f64,
    ) -> Vec<u32> {
        // `gfx::ToRoundedPoint`: округление от нуля.
        let (rx, ry) = (x.round(), y.round());
        if !(rx >= 0.0
            && ry >= 0.0
            && rx < self.viewport.width.to_f64()
            && ry < self.viewport.height.to_f64())
        {
            return Vec::new();
        }
        let window = scroll_shift(self.window_scroll(state));
        let contains = |from: Option<u32>, r: &PhysicalRect, contour: &dyn Fn(f64, f64) -> bool| {
            let point = match self.plane(state, from) {
                Some(p) => p.unmap(x, y),
                None => Some((x, y)),
            };
            let Some((x, y)) = point else { return false };
            let (l, t) = (r.offset.left.to_f64(), r.offset.top.to_f64());
            let (w, h) = (r.size.width.to_f64(), r.size.height.to_f64());
            x >= l && x < l + w && y >= t && y < t + h && contour(x, y)
        };
        let mut hits = self.paint_order(tree);
        hits.reverse();
        let mut behind = Vec::new();
        hits.retain(|&el| {
            let Some(g) = self.boxes.get(&el).filter(|g| g.hit) else {
                return false;
            };
            // Обрезка полем отступа обрезающих предков (Blink `PaintLayerClipper`, `overflow`).
            let mut clip = g.clip_parent;
            while let Some(p) = clip {
                let Some(pg) = self.boxes.get(&p) else { break };
                let mut r = self.overflow_clip_rect(state, p, pg);
                r.offset = r.offset - window;
                let shift = self.absolute_rect(state, pg).offset - pg.rect.offset - window;
                if !contains(pg.transform, &r, &|x, y| self.inside_clip(p, pg, shift, x, y)) {
                    return false;
                }
                clip = pg.clip_parent;
            }
            let rects = self.absolute_rects(state, el, g);
            let hit = |opaque: bool| {
                rects.iter().enumerate().any(|(i, r)| {
                    let r = PhysicalRect {
                        offset: r.offset - window,
                        size: r.size,
                    };
                    self.is_opaque(el, i) == opaque
                        && contains(g.transform, &r, &|x, y| self.inside_contour(el, i, r, x, y))
                })
            };
            if hit(false) {
                return true;
            }
            let under = hit(true);
            if under {
                behind.push(el);
            }
            under
        });
        // На строке блока внутри строчного бокса под точкой — анонимная обёртка блока, её узел —
        // строчный бокс (Blink `LayoutBlockFlow::NodeForHitTest`): он ниже своих потомков.
        for el in behind {
            let inside = |h: u32| {
                std::iter::successors(top_layer::parent(tree, h), |&a| top_layer::parent(tree, a)).any(|a| a == el)
            };
            let at = hits.iter().position(|&h| h == el);
            let last = hits.iter().rposition(|&h| inside(h));
            if let (Some(at), Some(last)) = (at, last)
                && last > at
            {
                hits[at..=last].rotate_left(1);
            }
        }
        hits
    }

    /// Фрагмент `i` строчного бокса `el` — на строке блока внутри него. Номера записаны по мере
    /// добавления фрагментов — по возрастанию.
    fn is_opaque(&self, el: u32, i: usize) -> bool {
        self.opaque
            .get(&el)
            .is_some_and(|o| o.binary_search(&i).is_ok())
    }

    /// Рамка бокса (у строчного — его фрагменты) в координатах `absolute_rect`.
    fn absolute_rects(&self, state: &ScrollState, el: u32, g: &Geom) -> Vec<PhysicalRect> {
        let r = self.absolute_rect(state, g);
        match self.fragments.get(&el) {
            Some(frags) => {
                let shift = r.offset - g.rect.offset;
                frags
                    .iter()
                    .map(|f| PhysicalRect {
                        offset: f.offset + shift,
                        size: f.size,
                    })
                    .collect()
            }
            None => vec![r],
        }
    }
}

/// Наименьший прямоугольник, содержащий оба.
fn unite_even_if_empty(a: PhysicalRect, b: PhysicalRect) -> PhysicalRect {
    let left = a.offset.left.min(b.offset.left);
    let top = a.offset.top.min(b.offset.top);
    let right = (a.offset.left + a.size.width).max(b.offset.left + b.size.width);
    let bottom = (a.offset.top + a.size.height).max(b.offset.top + b.size.height);
    PhysicalRect {
        offset: PhysicalOffset { left, top },
        size: PhysicalSize {
            width: right - left,
            height: bottom - top,
        },
    }
}

/// `gfx::RectF::Union`: пустой результат заменяется, пустой добавляемый пропускается.
fn union(a: PhysicalRect, b: PhysicalRect) -> PhysicalRect {
    let empty =
        |r: &PhysicalRect| r.size.width <= LayoutUnit::ZERO || r.size.height <= LayoutUnit::ZERO;
    if empty(&a) {
        b
    } else if empty(&b) {
        a
    } else {
        unite_even_if_empty(a, b)
    }
}

/// `PhysicalRect::UniteIfNonZero`: прямоугольник нулевого размера не добавляется.
fn unite_if_non_zero(a: PhysicalRect, b: PhysicalRect) -> PhysicalRect {
    let zero = |r: &PhysicalRect| r.size == PhysicalSize::default();
    if zero(&b) {
        a
    } else if zero(&a) {
        b
    } else {
        unite_even_if_empty(a, b)
    }
}

/// Сдвиг содержимого прокруткой.
fn scroll_shift(o: ScrollOffset) -> PhysicalOffset {
    PhysicalOffset {
        left: LayoutUnit::from_int(o.x),
        top: LayoutUnit::from_int(o.y),
    }
}

/// Первый HTML-элемент `body` среди детей корня — HTML-элемента `html` (Blink
/// `Document::FirstBodyElement`, CSSOM View «the HTML `body` element»).
pub(crate) fn first_body<T: LayoutTree>(tree: &T) -> Option<u32> {
    let root = tree.document_element()?;
    if !tree.is_html_element(root) || tree.local_name(root) != "html" {
        return None;
    }
    tree.children(root).find_map(|c| match c {
        Child::Element(e) if is_body(tree, e) => Some(e),
        _ => None,
    })
}

/// HTML-элемент `body` (Blink `LayoutObject::IsBody`): любой, не только `document.body`.
fn is_body<T: LayoutTree>(tree: &T, el: u32) -> bool {
    tree.is_html_element(el) && tree.local_name(el) == "body"
}
