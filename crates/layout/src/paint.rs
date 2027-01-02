//! Обход отрисовки (CSS 2 приложение E): команды в терминах раскладки — рамки боксов, отрезки
//! текста, отсечения `overflow`, группы непрозрачности — в порядке отрисовки; растр — у
//! вызывающего (`gfx`). Фон холста — CSS Backgrounds 3 §2.11.2.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use untra_css::{PropertyId as P, Value, ValueId as K};
use untra_gfx::{Blend, FilterOp};
use untra_style::{ComputedStyle, Styles};

use crate::background::Area;
use crate::{
    BoxEdges, Child, DocumentText, Geom, Layout, LayoutTree, LayoutUnit, PhysicalOffset, PhysicalRect,
    PhysicalSize, Repaint, ScrollState, TextGeom, convert, counts, first_body, inline, scroll_shift,
};

mod custom_bar;
mod decoration;
mod effects;
mod planes;
mod radius;
mod scene;
mod scrollbar;
mod shadow;
pub(crate) mod stacking;
mod transform;

pub(crate) use custom_bar::CustomBars;
pub use decoration::Decoration;
pub(crate) use effects::Effects;
pub use radius::{RoundedClip, inside_border_contour};
pub(crate) use radius::{flow_size, radii_of};
pub(crate) use scrollbar::BarStyle;
pub use scrollbar::{PaintScrollbars, ScrollbarAxis};
pub use shadow::Shadow;
pub use untra_gfx::{Radii, ScrollCorner};

use crate::generated::{Owner, What};
use crate::transform::SceneRole;
use planes::Scene;
use transform::Bracket;

/// Отрезок текста в координатах документа (без прокрутки контейнеров).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Run {
    chars: [u32; 2],
    bytes: [u32; 2],
    x: LayoutUnit,
    baseline: LayoutUnit,
    width: LayoutUnit,
}

impl Run {
    /// Весь `text` одним отрезком.
    pub(crate) fn whole(text: &str, x: LayoutUnit, baseline: LayoutUnit, width: LayoutUnit) -> Run {
        Run {
            chars: [0, text.chars().count() as u32],
            bytes: [0, text.len() as u32],
            x,
            baseline,
            width,
        }
    }
}

/// Текст узла и его отрезки от рамки корня строчного контекста в `origin` (координаты документа).
pub(crate) fn text_runs(nr: &inline::NodeRuns, origin: PhysicalOffset) -> (Box<str>, Vec<Run>) {
    let mut bytes: Vec<u32> = nr.text.char_indices().map(|(i, _)| i as u32).collect();
    bytes.push(nr.text.len() as u32);
    let runs = nr
        .runs
        .iter()
        .map(|r| Run {
            chars: [r.start, r.end],
            bytes: [bytes[r.start as usize], bytes[r.end as usize]],
            x: origin.left + r.x,
            baseline: origin.top + r.baseline,
            width: r.width,
        })
        .collect();
    (nr.text.as_str().into(), runs)
}

/// Схема под холстом корня со стилем `s`: у корня без бокса стиля в Blink нет (`ShouldStoreComputedStyle`),
/// и схему дают одни `<meta>`.
pub(crate) fn dark_root(s: &ComputedStyle, styles: &Styles) -> bool {
    if matches!(s.get(P::Display), Some(Value::Ident(K::None))) { styles.page_dark() } else { s.dark_scheme() }
}

/// Фон холста (CSS Backgrounds 3 §2.11.2): корня, если у него фон есть (`background-color` не
/// прозрачный или `background-image` не `none`), иначе первого HTML-`body` корня `html` с
/// боксом (Blink: фон переносит только `body` с `LayoutObject`), иначе корня. `None` — у корня
/// нет бокса.
pub(crate) fn canvas_background<T: LayoutTree>(
    tree: &T,
    mut style: impl FnMut(u32) -> Option<Arc<ComputedStyle>>,
    boxes: &HashMap<u32, Geom>,
) -> Option<CanvasBackground> {
    let root = tree.document_element().filter(|r| boxes.contains_key(r))?;
    let rs = style(root)?;
    let el = if convert::has_background(&rs) {
        root
    } else {
        first_body(tree)
            .filter(|b| boxes.contains_key(b))
            .unwrap_or(root)
    };
    let color = if el == root {
        convert::background_color(&rs)
    } else {
        convert::background_color(&*style(el)?)
    };
    Some(CanvasBackground { el, color })
}

/// Цвет sRGB: каналы 0–255, альфа 0–1 (как в вычисленном значении).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const TRANSPARENT: Color = Color {
        r: 0.0,
        g: 0.0,
        b: 0.0,
        a: 0.0,
    };
}

/// `border-*-style` (CSS Backgrounds 3 §3.2).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum BorderStyle {
    #[default]
    None,
    Hidden,
    Solid,
    Dashed,
    Dotted,
    Double,
    Groove,
    Ridge,
    Inset,
    Outset,
}

/// Сторона рамки: используемая ширина, стиль и цвет (`currentcolor` разрешён).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct BorderSide {
    pub width: LayoutUnit,
    pub style: BorderStyle,
    pub color: Color,
}

impl Default for BorderSide {
    fn default() -> Self {
        BorderSide {
            width: LayoutUnit::ZERO,
            style: BorderStyle::None,
            color: Color::TRANSPARENT,
        }
    }
}

/// Рамка по сторонам.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Border {
    pub top: BorderSide,
    pub right: BorderSide,
    pub bottom: BorderSide,
    pub left: BorderSide,
}

impl Border {
    /// Ширины сторон.
    pub fn widths(&self) -> BoxEdges {
        BoxEdges {
            top: self.top.width,
            right: self.right.width,
            bottom: self.bottom.width,
            left: self.left.width,
        }
    }
}

/// Фон холста: элемент, с которого он взят (его бокс свой фон не рисует), и цвет (`None` —
/// прозрачный: под ним базовый цвет окна, его выбирает вызывающий).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct CanvasBackground {
    pub el: u32,
    pub color: Option<Color>,
}

/// Фон, рамка и тени бокса (хранятся только у боксов, где есть что рисовать).
#[derive(Clone, Debug, Default)]
pub(crate) struct Decor {
    background: Option<Color>,
    /// `background-clip` нижнего слоя.
    clip: Area,
    pub(crate) border: Border,
    shadows: Box<[Shadow]>,
}

impl Decor {
    /// Из стиля `s` и используемых ширин рамки; `inline_box` — бокс строчный
    /// ([`Layout::is_inline_box`]). `None` — нет ни фона, ни рамки, ни теней.
    pub(crate) fn of(s: &ComputedStyle, widths: BoxEdges, inline_box: bool) -> Option<Decor> {
        let background = convert::background_color(s);
        let side = |width: LayoutUnit, (style, color): (BorderStyle, Color)| BorderSide { width, style, color };
        let [t, r, b, l] = convert::border_sides(s);
        let border = Border {
            top: side(widths.top, t),
            right: side(widths.right, r),
            bottom: side(widths.bottom, b),
            left: side(widths.left, l),
        };
        let shadows = shadow::of(s, inline_box);
        (background.is_some() || border.widths() != BoxEdges::default() || !shadows.is_empty())
            .then_some(Decor {
                background,
                clip: radius::color_area(s),
                border,
                shadows,
            })
    }
}

/// Команда отрисовки. Координаты — документа в CSS px: прокрутка контейнеров учтена, прокрутка
/// окна — нет; у команд с `fixed` координаты от начала окна (их не сдвигает прокрутка окна).
#[derive(Clone, Debug)]
pub enum PaintItem<'a> {
    /// Собственная отрисовка бокса (фон, рамка); у строчного бокса — по команде на фрагмент.
    Box(PaintBox<'a>),
    /// Отрезок текста.
    Text(PaintText<'a>),
    /// Начало отсечения полем отступа контейнера прокрутки; вложенность — как у скобок.
    ClipBegin(PaintClip),
    ClipEnd,
    /// Начало отсечения многоугольником — частью разрезанной плоскости 3D-сцены — до
    /// [`PaintItem::ClipEnd`]; края без сглаживания. Только в [`Layout::paint_screen`].
    ClipPolygon {
        points: Box<[(f32, f32)]>,
        fixed: bool,
    },
    /// Начало группы непрозрачности стекового контекста элемента `el`; `opacity` 1 — только
    /// изоляция смешивания потомков (Blink `HasNonIsolatedDescendantWithBlendMode`).
    OpacityBegin {
        el: u32,
        opacity: f32,
        /// Группа вокруг 3D-сцены — поверхность viz.
        surface: bool,
    },
    OpacityEnd,
    /// Начало группы `el`, которая смешивается (`mix-blend-mode`) с тем, что под ней.
    BlendBegin {
        el: u32,
        opacity: f32,
        blend: Blend,
        /// Как у `OpacityBegin`.
        surface: bool,
        /// Скруглённое отсечение предка, действующее и на группу целиком, сверх того же внутри неё.
        clip: Option<Box<PaintClip>>,
    },
    BlendEnd,
    /// Начало группы `el` под `filter`, внутри групп непрозрачности и маски. Отсечения предков
    /// открыты снаружи: они режут результат фильтра, а не вход.
    FilterBegin {
        el: u32,
        filter: &'a Arc<[FilterOp]>,
    },
    FilterEnd,
    /// Фон холста внутри группы корня (Blink `ViewPainter::PaintRootElementGroup`): базовый цвет
    /// окна остаётся под группой. Без группы у корня команды нет, фон — у вызывающего.
    Canvas {
        rect: PhysicalRect,
        color: Color,
    },
    /// Начало преобразования содержимого бокса `el` до [`PaintItem::TransformEnd`]: матрица 3×3 по
    /// строкам поверх уже открытых, в координатах команд (у `fixed` — от начала окна). Под
    /// вырожденной содержимое не видно.
    TransformBegin {
        el: u32,
        matrix: Box<[f64; 9]>,
        /// Начало координат, в которых рисуется содержимое: начало бокса (Blink
        /// `PaintOffsetTranslation`), в координатах команд.
        origin: (f32, f32),
        /// Плоскость 3D-сцены: содержимое растрируется без матрицы.
        surface: Option<Box<PaintSurface>>,
        fixed: bool,
    },
    TransformEnd,
    /// Картинки бокса — сразу после его [`PaintItem::Box`] (того же фрагмента): слои
    /// `background-image`, затем содержимое замещаемого элемента.
    Images(PaintImages<'a>),
    /// Начало маски (`mask-image`) стекового контекста элемента `el`: всё до
    /// [`PaintItem::MaskEnd`] умножается на альфу слоёв маски (внутри группы непрозрачности).
    MaskBegin {
        el: u32,
    },
    /// Конец маски: слои `mask-image` бокса.
    MaskEnd(PaintImages<'a>),
    /// Полосы прокрутки бокса — после его [`PaintItem::Box`] и [`PaintItem::Images`], под
    /// содержимым (Blink `BoxFragmentPainter`: `PaintOverflowControls` в фазе фона бокса).
    Scrollbars(PaintScrollbars),
}

/// Поверхность плоскости 3D-сцены (cc `RenderSurfaceImpl`, у самого `preserve-3d` — слой), координаты
/// команд.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct PaintSurface {
    /// Масштаб матрицы 4×4 по осям и состоит ли она из одних масштаба и переноса; `None` — с
    /// перспективой.
    pub scale: Option<(f32, f32, bool)>,
    /// Начало сетки пикселей.
    pub origin: (f32, f32),
    /// Область содержимого.
    pub rect: crate::RectF,
    /// То же с запасом на знаки, выходящие за высоту шрифта.
    pub reach: crate::RectF,
    /// Слой cc, а не поверхность: viz кладёт его плитки.
    pub layer: bool,
}

/// Картинки бокса элемента `el` и его прямоугольники (рамка, поле отступа, поле содержимого);
/// геометрию слоёв даёт [`crate::ImageLayer::place`] при известных натуральных размерах.
#[derive(Clone, Copy, Debug)]
pub struct PaintImages<'a> {
    pub el: u32,
    pub border_box: PhysicalRect,
    pub padding_box: PhysicalRect,
    pub content_box: PhysicalRect,
    /// Радиусы углов `border_box`.
    pub radii: Radii,
    pub images: &'a crate::background::Images,
    /// Стороны, рамка которых закрывает фон; у маски и бокса из нескольких фрагментов — ни одной.
    pub obscured: [bool; 4],
    /// `background-attachment: fixed` действует как `scroll`: бокс под преобразованием.
    pub unfixed: bool,
    pub fixed: bool,
}

/// Собственная отрисовка бокса элемента `el`: внешние тени, фон, внутренние тени, рамка.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct PaintBox<'a> {
    pub el: u32,
    pub border_box: PhysicalRect,
    /// Радиусы углов `border_box` (внешний контур): CSS px, не сужены по размеру бокса.
    pub radii: Radii,
    pub padding_box: PhysicalRect,
    pub content_box: PhysicalRect,
    /// `background-color`; `None` — прозрачный или фон ушёл на холст
    /// ([`Layout::canvas_background`]).
    pub background: Option<Color>,
    /// Область `background` (`background-clip` нижнего слоя).
    pub background_clip: Area,
    /// Рамка по сторонам; у фрагмента строчного бокса левая — только в первом, правая — только
    /// в последнем.
    pub border: Border,
    /// `box-shadow` в порядке списка CSS.
    pub shadows: &'a [Shadow],
    /// Есть ли у фрагмента строчного бокса левый и правый край бокса (у прочих боксов — оба).
    pub edges: [bool; 2],
    /// Бокс не сдвигается прокруткой окна (`position: fixed` и всё внутри него).
    pub fixed: bool,
}

/// Отрезок текста в строке: текст одним замером ширины.
#[derive(Clone, Debug)]
pub struct PaintText<'a> {
    /// Текстовый узел или элемент со сгенерированным текстом.
    pub node: Child,
    /// Диапазон символов в тексте узла после обработки пробелов.
    pub chars: Range<u32>,
    /// Текст отрезка, как он замерялся.
    pub text: &'a str,
    /// Начало отрезка слева и базовая линия.
    pub x: LayoutUnit,
    pub baseline: LayoutUnit,
    /// Ширина по раскладке.
    pub width: LayoutUnit,
    /// Стиль, которым отрезок замерялся (`TextMeasure`): стиль родительского элемента текста;
    /// шрифты отрезков — [`crate::DocumentText::runs`] от него.
    pub style: &'a ComputedStyle,
    /// `color`.
    pub color: Color,
    /// Линии `text-decoration`, действующие на отрезок (свои и предков), от внешнего.
    pub decorations: Cow<'a, [Decoration]>,
    pub fixed: bool,
}

/// Отсечение полем отступа бокса `el`, обрезающего переполнение (контейнер прокрутки или
/// `overflow: clip`; по необрезаемой оси — без границ), то же, что в проверке попадания.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct PaintClip {
    pub el: u32,
    pub rect: PhysicalRect,
    /// Отсечение внутренним контуром рамки сверх `rect`.
    pub rounded: Option<RoundedClip>,
    pub fixed: bool,
}

/// Шаг порядка отрисовки.
enum Step {
    Box(u32),
    Text(u32),
    /// Сгенерированный текст элемента — место в [`Layout::generated`].
    Generated(u32, usize),
    /// Группа эффектов контекста; `leaf` — он лист 3D-сцены ([`Layout::scene_leaf`]).
    Group { el: u32, leaf: bool },
    End(u32),
    /// 3D-сцена корня: всё его содержимое до [`Step::SceneEnd`].
    Scene(u32),
    SceneEnd,
}

/// Фазы потока одного атомарного блока отрисовки (CSS 2 приложение E, шаги 4, 5, 7).
#[derive(Default)]
struct Phases {
    blocks: Vec<Step>,
    floats: Vec<Step>,
    inlines: Vec<Step>,
}

enum Layer {
    Context(u32),
    Positioned(Vec<Step>),
}

#[derive(Default)]
struct Layers {
    negative: Vec<(i32, u32)>,
    zero: Vec<Layer>,
    positive: Vec<(i32, u32)>,
}

/// Ребёнок в обходе отрисовки.
#[derive(Clone, Copy)]
enum Kid {
    Node(Child),
    /// Бокс псевдоэлемента.
    Pseudo(u32),
    Generated(u32, usize),
}

/// Элемент, чьи потомки обходятся ([`Layout::phase_walk`]).
struct Visit {
    kids: std::vec::IntoIter<Kid>,
    /// Элемент рисуется атомарно.
    atom: Option<Atom>,
}

/// Атомарная отрисовка `el`: бокс и фазы его потомков; позиционированные и контексты — в слоях
/// объемлющего контекста.
struct Atom {
    el: u32,
    place: Place,
    /// Фазы объемлющего блока, пока собираются свои.
    outer: Phases,
}

/// Куда идут шаги атомарного блока.
enum Place {
    Floats,
    Inlines,
    /// Место в `Layers::zero`, занятое до обхода потомков.
    Zero(usize),
}

impl Atom {
    /// Потомки обойдены, их фазы — в `ph`: шаги блока — на место, в `ph` снова фазы объемлющего.
    fn close(self, ph: &mut Phases, layers: &mut Layers) {
        let own = std::mem::replace(ph, self.outer);
        let mut steps = vec![Step::Box(self.el)];
        steps.extend(own.blocks);
        steps.extend(own.floats);
        steps.extend(own.inlines);
        match self.place {
            Place::Floats => ph.floats.extend(steps),
            Place::Inlines => ph.inlines.extend(steps),
            Place::Zero(at) => layers.zero[at] = Layer::Positioned(steps),
        }
    }
}

impl Layout {
    /// Фон холста (CSS Backgrounds 3 §2.11.2: корня, а при его прозрачном фоне без картинки —
    /// первого `body` корня `html`); у самого элемента фон тогда не рисуется. `None` — у корня
    /// нет бокса.
    pub fn canvas_background(&self) -> Option<CanvasBackground> {
        self.canvas
    }

    /// Используемая цветовая схема корневого элемента тёмная ([`dark_root`]): от неё базовый цвет окна
    /// под холстом (Blink `StyleEngine::UpdateColorSchemeBackground`).
    pub fn dark_root(&self) -> bool {
        self.dark_root
    }

    /// Фон, рамка и тени бокса `el` для команды отрисовки (фон холста — не у бокса).
    fn decor<'a>(&'a self, el: u32, fresh: Option<&'a Repaint>) -> (Option<Color>, Area, Border, &'a [Shadow]) {
        let d = match fresh.and_then(|f| f.decor.get(&el)) {
            Some(d) => d.as_ref(),
            None => self.decor.get(&el),
        };
        let Some(d) = d else {
            return (None, Area::Border, Border::default(), &[]);
        };
        let canvas = fresh.map_or(self.canvas, |f| f.canvas);
        let on_canvas = canvas.is_some_and(|c| c.el == el);
        (d.background.filter(|_| !on_canvas), d.clip, d.border, &d.shadows)
    }

    /// Картинки бокса `el` со слоями маски.
    fn mask(&self, el: u32) -> Option<&crate::background::Images> {
        self.images.get(&el).filter(|i| !i.mask.is_empty())
    }

    /// Команды отрисовки документа в порядке CSS 2 приложение E. В стековом контексте: корень,
    /// контексты с отрицательным `z-index`, блочные потомки в потоке по дереву, плавающие (каждый
    /// атомарно), строчное содержимое (фрагменты строчных боксов, текст, атомарные строчные —
    /// атомарно) по дереву, позиционированные с `z-index: auto` (атомарно) и контексты с 0 по
    /// дереву, контексты с положительным `z-index`. «Атомарно» — как стековый контекст, но
    /// позиционированные потомки и контексты уходят в объемлющий контекст. Бокс с `visibility`
    /// не `visible` себя не рисует (потомки — по своему значению); стековый контекст с
    /// `opacity` < 1 — в группе непрозрачности. Отсечения — поле отступа контейнеров прокрутки в
    /// цепочке содержащих блоков, вложены по скобкам; группа их не наследует (внутри открываются
    /// заново). Содержимое бокса с преобразованием — внутри скобок его матрицы; вокруг группы
    /// открыты матрицы её элемента с отсечениями снаружи них. Содержимое со скрытой обратной
    /// стороной — под нулевой матрицей: не видно, но команды текста нужны геометрии.
    pub fn paint<T: LayoutTree>(&self, tree: &T, state: &ScrollState) -> Vec<PaintItem<'_>> {
        self.emit(tree, state, None, None, false)
    }

    /// [`Self::paint`] для экрана, с частями `fresh` вместо взятых раскладкой из прежних стилей:
    /// плоскости 3D-сцен (`transform-style: preserve-3d`) — от дальней к ближней, пересекающиеся
    /// разрезаны, и команды такой плоскости повторяются под [`PaintItem::ClipPolygon`].
    pub fn paint_screen<'a, T: LayoutTree>(
        &'a self,
        tree: &T,
        state: &ScrollState,
        fresh: Option<&'a Repaint>,
    ) -> Vec<PaintItem<'a>> {
        self.emit(tree, state, fresh, None, true)
    }

    /// [`Self::paint_screen`] со шрифтами и масштабом устройства `text`: линии `text-decoration`
    /// входят в область текста на плоскости 3D-сцены.
    pub fn paint_screen_with<'a, T: LayoutTree>(
        &'a self,
        tree: &T,
        state: &ScrollState,
        fresh: Option<&'a Repaint>,
        text: Option<(&DocumentText<'_>, f32)>,
    ) -> Vec<PaintItem<'a>> {
        self.emit(tree, state, fresh, text, true)
    }

    fn emit<'a, T: LayoutTree>(
        &'a self,
        tree: &T,
        state: &ScrollState,
        fresh: Option<&'a Repaint>,
        text: Option<(&DocumentText<'_>, f32)>,
        by_depth: bool,
    ) -> Vec<PaintItem<'a>> {
        let mut steps = Vec::new();
        let root = tree
            .document_element()
            .filter(|r| self.boxes.contains_key(r));
        if let Some(root) = root {
            self.paint_context(tree, root, &mut steps);
        }
        for el in self.top_layer_contexts(tree) {
            self.paint_context(tree, el, &mut steps);
        }
        let escaped = self.escaped_groups(&steps);
        let mut e = Emitter {
            layout: self,
            fresh,
            state,
            text,
            out: Vec::with_capacity(steps.len()),
            frames: vec![Frame::default()],
            root,
            shifts: RefCell::default(),
            hidden: HashMap::new(),
            by_depth,
            scenes: Vec::new(),
            solids: Vec::new(),
            escaped,
        };
        for s in steps {
            e.step(s);
        }
        e.set_brackets(&[]);
        let mut out = e.out;
        if !self.pseudos.is_empty() || !tree.top_layer().is_empty() {
            self.name_hosts(&mut out);
        }
        out
    }

    /// Номера боксов псевдоэлементов в командах — на номера хозяев.
    fn name_hosts(&self, items: &mut [PaintItem<'_>]) {
        for item in items {
            match item {
                PaintItem::Box(PaintBox { el, .. })
                | PaintItem::Images(PaintImages { el, .. })
                | PaintItem::MaskEnd(PaintImages { el, .. })
                | PaintItem::ClipBegin(PaintClip { el, .. })
                | PaintItem::OpacityBegin { el, .. }
                | PaintItem::BlendBegin { el, .. }
                | PaintItem::FilterBegin { el, .. }
                | PaintItem::TransformBegin { el, .. }
                | PaintItem::MaskBegin { el } => *el = self.host(*el),
                PaintItem::Scrollbars(b) => b.el = b.el.map(|el| self.host(el)),
                PaintItem::Text(_)
                | PaintItem::ClipPolygon { .. }
                | PaintItem::ClipEnd
                | PaintItem::OpacityEnd
                | PaintItem::BlendEnd
                | PaintItem::FilterEnd
                | PaintItem::Canvas { .. }
                | PaintItem::TransformEnd => {}
            }
        }
    }

    /// Элементы с боксами в порядке отрисовки ([`paint`](Self::paint)): по командам их боксов —
    /// для проверки попадания (Blink `PaintLayerPaintOrderIterator` и фазы потока). Боксов
    /// псевдоэлементов нет: в `::backdrop` попадания не бывает, в прочие — долг.
    pub(crate) fn paint_order<T: LayoutTree>(&self, tree: &T) -> Vec<u32> {
        let mut steps = Vec::new();
        if let Some(root) = tree
            .document_element()
            .filter(|r| self.boxes.contains_key(r))
        {
            self.paint_context(tree, root, &mut steps);
        }
        for el in self.top_layer_contexts(tree) {
            self.paint_context(tree, el, &mut steps);
        }
        steps
            .into_iter()
            .filter_map(|s| match s {
                Step::Box(el) if !Layout::is_pseudo(el) && !crate::top_layer::is_backdrop(el) => Some(el),
                _ => None,
            })
            .collect()
    }

    fn paint_context<T: LayoutTree>(&self, tree: &T, root: u32, out: &mut Vec<Step>) {
        let mut layers = Layers::default();
        let mut ph = Phases::default();
        self.phase_walk(tree, root, &mut ph, &mut layers);
        // Номера бокса псевдоэлемента в дереве нет; замещённым он не бывает.
        let group = self.opacity.contains_key(&root)
            || (self.is_scaled(root) && (self.host(root) != root || tree.replaced(root).is_none()))
            || self.mask(root).is_some()
            || (!self.effects.is_empty()
                && (self.effects.contains_key(&root) || self.blends_inside(&layers)));
        let role = if self.transforms.is_empty() { SceneRole::None } else { self.scene_role(root) };
        // Внутри сцены группа изоляции свела бы плоскости в одну.
        let group = group && role != SceneRole::Inner;
        if group {
            let leaf = self.scene_leaf(tree, root);
            out.push(Step::Group { el: root, leaf });
        }
        // Без потомков слоёв у сцены нет (съёмка CfT 157: `blend-by-empty-scene` в `border_radius.tsv`).
        let scene = role == SceneRole::Root && self.has_element_child(tree, root);
        if scene {
            out.push(Step::Scene(root));
        }
        out.push(Step::Box(root));
        layers.negative.sort_by_key(|(z, _)| *z);
        layers.positive.sort_by_key(|(z, _)| *z);
        for (_, el) in layers.negative {
            self.paint_context(tree, el, out);
        }
        out.extend(ph.blocks);
        out.extend(ph.floats);
        out.extend(ph.inlines);
        for layer in layers.zero {
            match layer {
                Layer::Context(el) => self.paint_context(tree, el, out),
                Layer::Positioned(steps) => out.extend(steps),
            }
        }
        for (_, el) in layers.positive {
            self.paint_context(tree, el, out);
        }
        if scene {
            out.push(Step::SceneEnd);
        }
        if group {
            out.push(Step::End(root));
        }
    }

    /// Есть ребёнок с боксом — элемент или псевдоэлемент (картинка из `content` — бокс анонимный);
    /// `display: contents` — насквозь. Стек обхода — свой, как в [`phase_walk`](Self::phase_walk).
    fn has_element_child<T: LayoutTree>(&self, tree: &T, el: u32) -> bool {
        let mut left = vec![el];
        while let Some(el) = left.pop() {
            if self.generated_kids(el).any(|(.., g)| !g.part.item && matches!(g.what, What::Box(_))) {
                return true;
            }
            if self.host(el) != el {
                continue;
            }
            for c in tree.children(el) {
                match c {
                    Child::Element(c) if crate::top_layer::contains(tree, c) => {}
                    Child::Element(c) if self.boxes.contains_key(&c) => return true,
                    Child::Element(c) if !self.undisplayed.contains(&c) => left.push(c),
                    _ => {}
                }
            }
        }
        false
    }

    /// Среди контекстов прямо внутри (`layers`) есть смешивающийся с фоном.
    fn blends_inside(&self, layers: &Layers) -> bool {
        counts::add(|c| c.effects += 1);
        let blends = |el: &u32| self.effects.get(el).is_some_and(|e| e.blend.is_some());
        layers.negative.iter().chain(&layers.positive).any(|(_, el)| blends(el))
            || layers.zero.iter().any(|l| matches!(l, Layer::Context(el) if blends(el)))
    }

    /// Потомки `el` по дереву — в фазы `ph` и слои `layers`. Элемент без бокса
    /// (`display: contents`) пропускается, его дети — нет; поддерево `display: none` не обходится.
    /// Глубина дерева документа не ограничена, поэтому стек обхода — свой, а не потока.
    fn phase_walk<T: LayoutTree>(&self, tree: &T, el: u32, ph: &mut Phases, layers: &mut Layers) {
        let mut open = vec![Visit { kids: self.phase_kids(tree, el), atom: None }];
        while let Some(visit) = open.last_mut() {
            let Some(child) = visit.kids.next() else {
                if let Some(Visit { atom: Some(atom), .. }) = open.pop() {
                    atom.close(ph, layers);
                }
                continue;
            };
            let c = match child {
                Kid::Node(Child::Text(id)) => {
                    ph.inlines.push(Step::Text(id));
                    continue;
                }
                Kid::Generated(host, i) => {
                    ph.inlines.push(Step::Generated(host, i));
                    continue;
                }
                Kid::Node(Child::Element(c)) if crate::top_layer::contains(tree, c) => continue,
                Kid::Node(Child::Element(c)) | Kid::Pseudo(c) => c,
            };
            let mut place = None;
            if let Some(g) = self.boxes.get(&c) {
                match g.stack {
                    Some(z) => {
                        match z {
                            ..0 => layers.negative.push((z, c)),
                            0 => layers.zero.push(Layer::Context(c)),
                            _ => layers.positive.push((z, c)),
                        }
                        continue;
                    }
                    None if g.positioned => {
                        place = Some(Place::Zero(layers.zero.len()));
                        layers.zero.push(Layer::Positioned(Vec::new()));
                    }
                    None if g.float => place = Some(Place::Floats),
                    None if g.atomic => place = Some(Place::Inlines),
                    None if g.inline || self.fragments.contains_key(&c) => {
                        ph.inlines.push(Step::Box(c));
                    }
                    None => ph.blocks.push(Step::Box(c)),
                }
            } else if self.undisplayed.contains(&c) {
                continue;
            }
            let atom = place.map(|place| Atom { el: c, place, outer: std::mem::take(ph) });
            let kids = self.phase_kids(tree, c);
            open.push(Visit { kids, atom });
        }
    }

    /// Дети `el` — элемента или бокса псевдоэлемента — в порядке обхода.
    fn phase_kids<T: LayoutTree>(&self, tree: &T, el: u32) -> std::vec::IntoIter<Kid> {
        let mut kids: Vec<Kid> = Vec::new();
        let mut after = Vec::new();
        for (host, i, g) in self.generated_kids(el) {
            let kid = match g.what {
                What::Text(_) => Kid::Generated(host, i),
                What::Box(id) => Kid::Pseudo(id),
            };
            if g.part.owner == Owner::After { &mut after } else { &mut kids }.push(kid);
        }
        if !Layout::is_pseudo(el) && !crate::top_layer::is_backdrop(el) {
            kids.extend(tree.children(el).map(Kid::Node));
        }
        kids.append(&mut after);
        // Flexbox §5.4, Grid §9.5: элементы контейнера — в порядке `order` (стабильно).
        kids.sort_by_key(|k| match k {
            Kid::Node(Child::Element(c)) | Kid::Pseudo(c) => self.boxes.get(c).and_then(|g| g.item_order).unwrap_or(0),
            Kid::Node(Child::Text(_)) | Kid::Generated(..) => 0,
        });
        kids.into_iter()
    }

    /// Поле отступа (без полос прокрутки) и поле содержимого бокса `g` с рамкой `border_box`.
    fn inner_boxes(&self, g: &Geom, border_box: PhysicalRect) -> (PhysicalRect, PhysicalRect) {
        let padding_box = PhysicalRect {
            offset: border_box.offset
                + PhysicalOffset {
                    left: g.client_left(),
                    top: g.client_top(),
                },
            size: g.padding_box_size(),
        };
        (padding_box, inset(padding_box, g.padding))
    }

    /// Сдвиг прокруткой контейнеров с `scroll_parent` (без окна) и `sticky`-боксами цепочки от
    /// `sticky`.
    fn container_shift(
        &self,
        state: &ScrollState,
        scroll_parent: Option<u32>,
        sticky: Option<u32>,
    ) -> PhysicalOffset {
        let mut shift = self.sticky_shift(state, sticky);
        let mut parent = scroll_parent;
        while let Some(p) = parent {
            shift = shift - scroll_shift(self.element_scroll(state, p));
            parent = self.boxes.get(&p).and_then(|pg| pg.scroll_parent);
        }
        shift
    }
}

/// Скобки группы контекста: непрозрачности, смешивания, маски или фильтра.
#[derive(Default)]
struct Frame<'a> {
    /// Скобки, открытые снаружи группы, общие для всего её содержимого.
    base: Vec<Bracket>,
    open: Vec<Bracket>,
    /// Преобразование и отсечение, для которых открыты скобки `open` ([`Emitter::enter`]).
    at: Option<(Option<u32>, Option<u32>)>,
    /// Команда, закрывающая слой непрозрачности или смешивания.
    layer: Option<PaintItem<'a>>,
    /// Место команды, открывшей слой с непрозрачностью ещё не в поверхности viz.
    opacity_at: Option<usize>,
    filter: bool,
    /// Группа листа 3D-сцены.
    leaf: bool,
    /// Отсечение, в котором лежит группа.
    clip: Option<u32>,
    /// В группе уже есть свой слой cc: сцена, строчный лист или трёхмерная матрица.
    layered: bool,
    /// Место команды смешивания и отсечение, которое Blink повторит на ней ([`Emitter::repeated_clip`]).
    repeated: Option<(usize, Box<PaintClip>)>,
    /// Место команды своей матрицы, если под ней вся группа ([`Emitter::turned_group`]).
    turned: Option<usize>,
    /// Группа — узел cc ([`Frame::keep`]).
    kept: bool,
    /// Фильтр или маска внутри группы смешивания того же элемента: конец у них общий.
    nested: bool,
}

/// Сборка команд: отсечения и преобразования по скобкам внутри каждой группы непрозрачности.
struct Emitter<'a, 's> {
    layout: &'a Layout,
    fresh: Option<&'a Repaint>,
    state: &'s ScrollState,
    /// Шрифты и масштаб устройства.
    text: Option<(&'s DocumentText<'s>, f32)>,
    out: Vec<PaintItem<'a>>,
    /// Открытые скобки по группам (внешняя — первая).
    frames: Vec<Frame<'a>>,
    /// Элемент документа.
    root: Option<u32>,
    /// Сдвиги содержимого под преобразованиями боксов ([`Emitter::shift_in`]).
    shifts: RefCell<HashMap<u32, PhysicalOffset>>,
    /// Скрыто ли содержимое боксов с преобразованием обратной стороной.
    hidden: HashMap<u32, bool>,
    /// Упорядочивать ли плоскости 3D-сцен.
    by_depth: bool,
    /// Открытые 3D-сцены, внешняя — первая.
    scenes: Vec<Scene>,
    /// Начала команд открытых трёхмерных матриц.
    solids: Vec<usize>,
    /// Группы, из-под отсечения которых выходят потомки ([`Layout::escaped_groups`]).
    escaped: Vec<u32>,
}

impl<'a> Emitter<'a, '_> {
    fn step(&mut self, s: Step) {
        let l = self.layout;
        match s {
            Step::Group { el, leaf } => {
                let effects = self.fresh.and_then(|f| f.effects.get(&el)).or_else(|| l.effects.get(&el));
                let filter = effects.map(|e| &e.filter).filter(|f| !f.is_empty());
                let blend = effects.and_then(|e| e.blend);
                let mask = l.mask(el).is_some();
                let repeated = blend.and_then(|_| self.repeated_clip(el, leaf));
                let (base, clip) = match l.boxes.get(&el) {
                    Some(g) => {
                        let chain = self.chain(g.transform, g.clip_parent);
                        let escapes = self.escaped.contains(&el);
                        let escaped = !leaf && filter.is_none() && !mask && self.scenes.is_empty() && escapes;
                        let outer = self.frames.last().expect("внешняя группа");
                        match &repeated {
                            Some(c) => (transform::outside(&chain, c.el), g.clip_parent),
                            None if escaped && chain.starts_with(&outer.base) => (outer.base.clone(), outer.clip),
                            None if filter.is_some() => (chain, g.clip_parent),
                            None => (self.shared(el, chain, !escapes), g.clip_parent),
                        }
                    }
                    None => (Vec::new(), None),
                };
                if leaf {
                    self.split_plane();
                }
                self.set_brackets(&base);
                if leaf {
                    self.plane_leaf(el);
                }
                let fresh = self.fresh.and_then(|f| f.opacity.get(&el));
                let opacity = fresh.or_else(|| l.opacity.get(&el)).copied();
                let surface = leaf && self.by_depth;
                let opacity = opacity.map(|a| if surface { planes::surface_opacity(a) } else { a });
                let opacity_at = opacity.filter(|_| !surface).map(|_| self.out.len());
                let turned = blend.is_some() && self.is_turned(el, &base);
                let turned = turned.then(|| self.out.len() - 1);
                let nested = repeated.is_some() && (mask || filter.is_some());
                let repeated = repeated.map(|c| (self.out.len(), Box::new(c)));
                let after_layer = blend.is_some() && self.frames.last().is_some_and(|f| f.layered);
                let layer = if let Some(blend) = blend {
                    self.out.push(PaintItem::BlendBegin { el, opacity: opacity.unwrap_or(1.0), blend, surface: false, clip: None });
                    Some(PaintItem::BlendEnd)
                } else if opacity.is_some() || (!mask && filter.is_none()) {
                    self.out.push(PaintItem::OpacityBegin { el, opacity: opacity.unwrap_or(1.0), surface: false });
                    Some(PaintItem::OpacityEnd)
                } else {
                    None
                };
                let mut frame = Frame { base, layer, opacity_at, leaf, clip, repeated, turned, ..Frame::default() };
                if after_layer {
                    frame.keep(&mut self.out);
                }
                if nested && let Some(g) = l.boxes.get(&el) {
                    // Фильтр и маска — свои эффекты внутри смешивания, под матрицей элемента.
                    let chain = self.chain(g.transform, g.clip_parent);
                    let base = if filter.is_some() { chain } else { self.shared(el, chain, !self.escaped.contains(&el)) };
                    self.frames.push(frame);
                    self.set_brackets(&base);
                    frame = Frame { base, clip, nested, ..Frame::default() };
                }
                frame.filter = filter.is_some();
                if mask {
                    self.out.push(PaintItem::MaskBegin { el });
                }
                if let Some(filter) = filter {
                    self.out.push(PaintItem::FilterBegin { el, filter });
                }
                if self.root == Some(el) {
                    self.canvas(el);
                }
                self.frames.push(frame);
            }
            Step::Scene(el) => self.begin_scene(el),
            Step::SceneEnd => self.end_scene(),
            Step::End(el) => {
                self.close_from(0);
                let mut frame = self.frames.pop().expect("открытая группа");
                if frame.filter {
                    self.out.push(PaintItem::FilterEnd);
                }
                let images = l.mask(el).and_then(|_| self.images(el));
                if let (Some(images), Some(g)) = (images, l.boxes.get(&el)) {
                    let shift = l.container_shift(self.state, g.scroll_parent, g.sticky)
                        + self.shift_in(g.transform);
                    let border_box = PhysicalRect {
                        offset: g.rect.offset + shift,
                        size: g.rect.size,
                    };
                    let (padding_box, content_box) = l.inner_boxes(g, border_box);
                    self.out.push(PaintItem::MaskEnd(PaintImages {
                        el,
                        border_box,
                        padding_box,
                        content_box,
                        radii: l.radii(el),
                        images,
                        obscured: [false; 4],
                        unfixed: false,
                        fixed: !g.window_scrolled,
                    }));
                }
                self.out.extend(frame.layer.take());
                if frame.nested {
                    // Лист, поворот и повторённое отсечение — у внешней группы, смешивания.
                    self.close_from(0);
                    frame = self.frames.pop().expect("группа смешивания");
                    self.out.extend(frame.layer.take());
                }
                if let Some((at, _)) = frame.repeated {
                    self.lift_clips(at);
                }
                if let Some(start) = frame.turned.filter(|_| frame.kept) {
                    self.turned_group(el, start);
                }
                if frame.leaf {
                    self.split_plane();
                }
            }
            Step::Box(el) => {
                if self.by_depth && l.inline_leaves.contains(&el) {
                    self.surface_groups();
                }
                let Some(g) = l.boxes.get(&el).filter(|g| g.visible) else {
                    return;
                };
                let (background, background_clip, box_border, shadows) = l.decor(el, self.fresh);
                let PhysicalSize { width, height } = g.rect.size;
                let empty = width <= LayoutUnit::ZERO || height <= LayoutUnit::ZERO;
                // Пустой бокс без теней не рисует ничего, и трёхмерная матрица слоя ему не даёт.
                if empty && shadows.is_empty() && g.transform.is_some_and(|t| l.is_solid(t)) && !l.fragments.contains_key(&el) {
                    return;
                }
                self.enter(g.transform, g.clip_parent);
                let shift = l.container_shift(self.state, g.scroll_parent, g.sticky)
                    + self.shift_in(g.transform);
                let fixed = !g.window_scrolled;
                let box_radii = l.radii(el);
                let images = self
                    .images(el)
                    .filter(|i| !i.background.is_empty() || i.content.is_some());
                match l.fragments.get(&el) {
                    Some(frags) => {
                        let drawn: Vec<&PhysicalRect> = frags
                            .iter()
                            .enumerate()
                            .filter(|&(i, _)| !l.is_opaque(el, i))
                            .map(|(_, f)| f)
                            .collect();
                        for (i, f) in drawn.iter().enumerate() {
                            let (first, last) = (i == 0, i + 1 == drawn.len());
                            let mut border = box_border;
                            if !first {
                                border.left = BorderSide::default();
                            }
                            if !last {
                                border.right = BorderSide::default();
                            }
                            let radii = radius::fragment(box_radii, first, last);
                            let border_box = PhysicalRect {
                                offset: f.offset + shift,
                                size: f.size,
                            };
                            let padding_box = inset(border_box, border.widths());
                            let mut padding = g.padding;
                            if !first {
                                padding.left = LayoutUnit::ZERO;
                            }
                            if !last {
                                padding.right = LayoutUnit::ZERO;
                            }
                            let content_box = inset(padding_box, padding);
                            self.out.push(PaintItem::Box(PaintBox {
                                el,
                                border_box,
                                radii,
                                padding_box,
                                content_box,
                                background,
                                background_clip,
                                border,
                                shadows,
                                edges: [first, last],
                                fixed,
                            }));
                            if let Some(images) = images {
                                self.out.push(PaintItem::Images(PaintImages {
                                    el,
                                    border_box,
                                    padding_box,
                                    content_box,
                                    radii,
                                    images,
                                    obscured: if drawn.len() > 1 { [false; 4] } else { images.obscured },
                                    unfixed: l.unfixed.contains(&el),
                                    fixed,
                                }));
                            }
                        }
                    }
                    None => {
                        let border_box = PhysicalRect {
                            offset: g.rect.offset + shift,
                            size: g.rect.size,
                        };
                        let (padding_box, content_box) = l.inner_boxes(g, border_box);
                        self.out.push(PaintItem::Box(PaintBox {
                            el,
                            border_box,
                            radii: box_radii,
                            padding_box,
                            content_box,
                            background,
                            background_clip,
                            border: box_border,
                            shadows,
                            edges: [true; 2],
                            fixed,
                        }));
                        if let Some(images) = images {
                            self.out.push(PaintItem::Images(PaintImages {
                                el,
                                border_box,
                                padding_box,
                                content_box,
                                radii: box_radii,
                                images,
                                obscured: images.obscured,
                                unfixed: l.unfixed.contains(&el),
                                fixed,
                            }));
                        }
                        l.paint_scrollbars(el, g, shift, self.state, self.fresh, &mut self.out);
                    }
                }
            }
            Step::Text(id) => {
                if let Some(t) = l.texts.get(&id) {
                    let color = self.fresh.and_then(|f| f.texts.get(&id)).copied();
                    self.text(Child::Text(id), t, color);
                }
            }
            Step::Generated(el, i) => {
                if let What::Text(t) = &l.generated[&el][i].what {
                    let color = self.fresh.and_then(|f| f.generated.get(&el)).and_then(|c| c.get(i)).copied();
                    self.text(Child::Element(el), t, color);
                }
            }
        }
    }

    /// Картинки бокса `el`.
    fn images(&self, el: u32) -> Option<&'a crate::background::Images> {
        match self.fresh.and_then(|f| f.images.get(&el)) {
            Some(i) => i.as_ref(),
            None => self.layout.images.get(&el),
        }
    }

    /// Отрезки текста; `color` — новый цвет вместо цвета стиля замера.
    fn text(&mut self, node: Child, t: &'a TextGeom, color: Option<Color>) {
        if t.runs.is_empty() || !convert::visible(&t.style) {
            return;
        }
        let l = self.layout;
        let scroll_parent = t.scrollers.element;
        self.enter(t.scrollers.transform, t.scrollers.clip);
        let shift = l.container_shift(self.state, scroll_parent, t.scrollers.sticky)
            + self.shift_in(t.scrollers.transform);
        let color = color.unwrap_or_else(|| convert::color(&t.style, untra_css::PropertyId::Color));
        for r in &t.runs {
            self.out.push(PaintItem::Text(PaintText {
                node,
                chars: r.chars[0]..r.chars[1],
                text: &t.text[r.bytes[0] as usize..r.bytes[1] as usize],
                x: r.x + shift.left,
                baseline: r.baseline + shift.top,
                width: r.width,
                style: &t.style,
                color,
                decorations: decoration::of(t, r, self.fresh),
                fixed: !t.scrollers.window,
            }));
        }
    }

    /// Скобки содержимого под преобразованием `transform` и отсечением `clip`; у соседей по порядку
    /// отрисовки они обычно те же.
    fn enter(&mut self, transform: Option<u32>, clip: Option<u32>) {
        let at = Some((transform, clip));
        if self.frames.last().expect("внешняя группа").at == at {
            return;
        }
        let chain = self.chain(transform, clip);
        self.set_brackets(&chain);
        self.frames.last_mut().expect("внешняя группа").at = at;
    }

    /// Открытые скобки текущей группы — по `chain` (полной, вместе со скобками снаружи группы).
    fn set_brackets(&mut self, chain: &[Bracket]) {
        let frame = self.frames.last().expect("внешняя группа");
        let own = chain.strip_prefix(&frame.base[..]).unwrap_or_else(|| {
            let same = frame.base.iter().zip(chain).take_while(|(a, b)| a == b);
            &chain[same.count()..]
        });
        let common = frame
            .open
            .iter()
            .zip(own)
            .take_while(|(a, b)| a == b)
            .count();
        self.close_from(common);
        for &b in &own[common..] {
            self.open_plane(b);
            if self.by_depth && self.is_solid(b) {
                self.surface_groups();
                self.solids.push(self.out.len());
            }
            match b {
                Bracket::Clip(p) => self.begin_clip(p),
                Bracket::Transform(el) => self.begin_transform(el),
                Bracket::Hidden(el) => self.begin_hidden(el),
            }
            self.frames.last_mut().expect("внешняя группа").open.push(b);
        }
        self.frames.last_mut().expect("внешняя группа").at = None;
    }

    /// Фон холста в группе корня `el`: область — документ, без преобразования корня (Blink
    /// `PreTransform`, view_painter.cc:188): его матрица, открытая снаружи группы, снята
    /// [`begin_untransformed`](Self::begin_untransformed).
    fn canvas(&mut self, el: u32) {
        let l = self.layout;
        let canvas = self.fresh.map_or(l.canvas, |f| f.canvas);
        let Some(color) = canvas.and_then(|c| c.color) else { return };
        let inner = PhysicalSize { width: l.inner.width, height: l.inner.height };
        let rect = PhysicalRect { offset: l.view_origin.corner(inner, l.document_size), size: l.document_size };
        let transformed = l.boxes.get(&el).is_some_and(|g| g.transform.is_some());
        if transformed {
            self.begin_untransformed(el);
        }
        self.out.push(PaintItem::Canvas { rect, color });
        if transformed {
            self.out.push(PaintItem::TransformEnd);
        }
    }

    fn begin_clip(&mut self, p: u32) {
        let clip = self.clip(p);
        self.out.extend(clip.map(PaintItem::ClipBegin));
    }

    /// Отсечение содержимого бокса `p`.
    fn clip(&self, p: u32) -> Option<PaintClip> {
        let l = self.layout;
        let pg = l.boxes.get(&p)?;
        let shift = l.container_shift(self.state, pg.scroll_parent, pg.sticky)
            + self.shift_in(pg.transform);
        Some(PaintClip {
            el: p,
            rounded: l.rounded_clip(p, pg, shift),
            rect: l.clip_rect(
                p,
                PhysicalRect {
                    offset: pg.rect.offset
                        + shift
                        + PhysicalOffset {
                            left: pg.client_left(),
                            top: pg.client_top(),
                        },
                    size: pg.padding_box_size(),
                },
                pg,
            ),
            fixed: !pg.window_scrolled,
        })
    }

    /// Закрывает скобки текущей группы, кроме первых `keep`.
    fn close_from(&mut self, keep: usize) {
        let open = &mut self.frames.last_mut().expect("внешняя группа").open;
        let closed = open.split_off(keep);
        for (i, b) in closed.into_iter().enumerate().rev() {
            self.out.push(match b {
                Bracket::Clip(_) => PaintItem::ClipEnd,
                Bracket::Transform(_) | Bracket::Hidden(_) => PaintItem::TransformEnd,
            });
            self.close_plane(keep + i);
            if self.by_depth && self.is_solid(b) {
                self.end_layer(b);
            }
        }
    }
}

/// Прямоугольник без рамки `b` (размер не меньше 0).
fn inset(r: PhysicalRect, b: BoxEdges) -> PhysicalRect {
    PhysicalRect {
        offset: r.offset
            + PhysicalOffset {
                left: b.left,
                top: b.top,
            },
        size: PhysicalSize {
            width: (r.size.width - b.left - b.right).clamp_negative_to_zero(),
            height: (r.size.height - b.top - b.bottom).clamp_negative_to_zero(),
        },
    }
}
