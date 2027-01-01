//! Дерево блоков для Taffy: бокс окна (начальный содержащий блок), боксы элементов и листы
//! текста. Реализует частичные трейты дерева Taffy; алгоритм выбирается по `display` бокса.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use selectors::context::QuirksMode;

use taffy::{
    AvailableSpace, Cache, CacheTree, CollapsibleMarginSet, DetailedGridInfo, DetailedLayoutInfo,
    Display, Layout, LayoutBlockContainer, LayoutContainingBlock, LayoutFlexboxContainer,
    LayoutGridContainer, LayoutInput, LayoutOutput, LayoutPartialTree, MaybeMath, MaybeResolve,
    NodeId, ResolveOrZero,
    Rect, RunMode, Size, Style, TraversePartialTree, compute_block_layout, compute_cached_layout,
    compute_grid_layout, compute_hidden_layout, compute_leaf_layout,
    compute_root_layout,
};
use untra_css::{PropertyId, Value, ValueId};
use untra_style::{ComputedStyle, Styles};

use crate::calc::resolve;
use crate::convert::{self, BoxKind};
use crate::form::{Control, Form};
use crate::generated::Part;
use crate::inline;
use crate::partial::Reuse;
use crate::positioned::CbStyle;
use crate::replaced::Replaced;
use crate::scrollbar::{self, Bars, Hold, Mode, Pin};
use crate::writing_mode::Frame;
use crate::{Child, LayoutTree, LayoutUnit, PhysicalRect, TextMeasure, Viewport};

/// Уровень бокса элемента в потоке блочного контейнера (CSS Display 3 §2.1).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Level {
    Block,
    /// Атомарный строчный бокс (`inline-block`, `inline-flex`, `inline-grid`).
    Atomic,
    /// Строчный бокс (`display: inline`): не `LayoutBox` Blink, его раскладывает строчный
    /// контекст корня (`inline.rs`).
    Inline,
}

pub(crate) enum Kind {
    View,
    Element {
        idx: u32,
        level: Level,
        /// `display: inline` в потоке блочного контейнера (Blink `LayoutInline`), в том числе
        /// ставший блочным с блочным ребёнком.
        inline_box: bool,
        cs: Arc<ComputedStyle>,
        /// Бокс псевдоэлемента хозяина `idx` (`pseudo_box`): геометрии элемента не даёт.
        pseudo: Option<Part>,
    },
    /// Анонимный блочный бокс (CSS 2 §9.2.1.1) со стилем родителя: наследуемые свойства у него
    /// те же.
    Anonymous {
        cs: Arc<ComputedStyle>,
    },
    /// HTML `br` (Blink `LayoutBR`: текст «\n») или `wbr` (`LayoutWordBreak`: возможность
    /// разрыва) со своим стилем.
    Break {
        wbr: bool,
        idx: u32,
        cs: Arc<ComputedStyle>,
    },
    /// Текст и стиль родительского элемента.
    Text {
        src: TextSrc,
        cs: Arc<ComputedStyle>,
    },
}

/// Источник текста бокса.
#[derive(Clone)]
pub(crate) enum TextSrc {
    /// Текстовый узел дерева.
    Node(u32),
    /// Сгенерированный текст элемента: надпись поля формы.
    Generated { el: u32, part: Part, text: Rc<str> },
    /// Символьный маркер `::marker` (`ListMarker::WidthOfSymbol`): рисуется графикой, текст
    /// шириной в пробелы заданного размера (`InlineNode::ShapeText`, `IsSymbolMarker`).
    Symbol { el: u32, part: Part, text: Rc<str> },
}

/// Дети элемента в блочной обёртке из тени UA.
enum Slot {
    /// Слот закрытого `details` (`content-visibility: hidden`).
    Locked(Vec<Child>),
    Shown(Vec<Child>),
}

/// Предыдущий бокс в потоке для решения о пробельном тексте (Blink
/// `Text::TextLayoutObjectIsNeeded`, `previous_in_flow`).
#[derive(Clone, Copy)]
pub(crate) enum Prev {
    Text { ends_ws: bool },
    Inline,
    Block,
}

const SVG_NS: &str = "http://www.w3.org/2000/svg";

/// Атрибут без пространства имён: есть, а при `value` — равен ему без учёта регистра ASCII.
fn has_attr<E: selectors::Element<Impl = untra_css::SelectorImpl>>(
    el: &E,
    name: &str,
    value: Option<&str>,
) -> bool {
    use selectors::attr::{AttrSelectorOperation, AttrSelectorOperator, CaseSensitivity};
    let v = value.map(untra_css::AttrValue::from);
    let op = match &v {
        None => AttrSelectorOperation::Exists,
        Some(v) => AttrSelectorOperation::WithValue {
            operator: AttrSelectorOperator::Equal,
            case_sensitivity: CaseSensitivity::AsciiCaseInsensitive,
            value: v,
        },
    };
    let ns = untra_css::Atom::from("");
    el.attr_matches(
        &selectors::attr::NamespaceConstraint::Specific(&ns),
        &untra_css::Atom::from(name),
        &op,
    )
}

/// Замещаемые элементы по умолчанию (`LayoutTree::replaced`), без загруженного содержимого:
/// `img` и `input type=image` (Blink `LayoutImage`, изображения нет — 0×0); `video` (без кадра и
/// постера — нет размеров), `audio` (0×0), `iframe`, `embed` с `src` или `type`, `object` без
/// запасного содержимого (Blink
/// `LayoutEmbeddedContent::GetNaturalDimensions` — нет размеров); `canvas` (размер холста по
/// умолчанию 300×150, HTML §4.12.5); внешний `svg` (Blink `LayoutSVGRoot`, без атрибутов
/// `width`/`height`/`viewBox` — нет размеров).
pub fn replaced_by_element<T: LayoutTree + ?Sized>(t: &T, idx: u32) -> Option<crate::NaturalSize> {
    use selectors::Element as _;
    let el = t.element(idx);
    let name = t.local_name(idx);
    if !t.is_html_element(idx) {
        let svg = untra_css::Atom::from(SVG_NS);
        let outer = name == "svg"
            && el.has_namespace(&svg)
            && !el.parent_element().is_some_and(|p| p.has_namespace(&svg));
        return outer.then_some(crate::NaturalSize::NONE);
    }
    match name {
        "img" => Some(crate::NaturalSize::fixed(0.0, 0.0)),
        "input" if has_attr(&el, "type", Some("image")) => {
            Some(crate::NaturalSize::fixed(0.0, 0.0))
        }
        "video" | "iframe" => Some(crate::NaturalSize::NONE),
        "embed" if has_attr(&el, "src", None) || has_attr(&el, "type", None) => {
            Some(crate::NaturalSize::NONE)
        }
        // `HTMLPlugInElement::CreateLayoutObject`: замещаемый, пока нет запасного содержимого
        // (`HTMLObjectElement::HasFallbackContent`: дети — только пробельный текст и `param`;
        // комментарий и иной не-текст — запасное содержимое). Дерево раскладки комментариев не
        // показывает (`Child` — текст или элемент), поэтому здесь умолчание для тестовых деревьев;
        // решает dom: `LayoutTree::replaced` у него отдаёт готовый признак из `ElementMeta`.
        "object" => {
            let fallback = t.children(idx).any(|c| match c {
                Child::Text(id) => !t.text(id).chars().all(is_ws),
                Child::Element(e) => !(t.is_html_element(e) && t.local_name(e) == "param"),
            });
            (!fallback).then_some(crate::NaturalSize::NONE)
        }
        // `LayoutMedia : LayoutImage` без изображения — 0×0.
        "audio" => Some(crate::NaturalSize::fixed(0.0, 0.0)),
        "canvas" => Some(crate::NaturalSize::fixed(300.0, 150.0)),
        _ => None,
    }
}

/// Пробел HTML (Blink `IsHTMLSpace`).
fn is_ws(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\x0B' | '\x0C' | '\r')
}

pub(crate) struct Node {
    pub kind: Kind,
    pub style: Style,
    pub order: i32,
    pub children: Vec<usize>,
    /// Боксы `absolute`/`fixed`, для которых бокс — содержащий блок (размещает Taffy).
    pub hoisted: Vec<NodeId>,
    cache: Cache,
    pub layout: Layout,
    /// Место в контейнере без сдвига `position: relative` — только для `reach` (inflow-bounds
    /// прямых детей окна и контейнеров прокрутки), не для `offset*`. Если проход без сдвигов
    /// был (см. `compute`), заполнено у всех боксов, и у сдвинутых, в том числе глубоких, оно
    /// отличается от `layout.location`; иначе везде равно `layout.location`.
    pub flow_location: taffy::Point<f32>,
    /// Нижнее поле после схлопывания с потомками (без собственного), из последней раскладки:
    /// конец «inflow-bounds» контейнера прокрутки (Blink `BoxFragmentBuilder`, end margin strut).
    pub end_margin: CollapsibleMarginSet,
    /// Базовые линии из последней раскладки (от верха рамки): последняя базовая линия
    /// блочного контейнера с блочными детьми (`block_last_baseline`).
    pub baselines: taffy::Baselines,
    /// Корень строчного контекста: блочный контейнер со строчными детьми.
    pub ifc: bool,
    /// Элементы строчного контекста корня (`inline.rs`): от стилей и текста, живут всю раскладку.
    pub prepared: Option<Rc<inline::Prepared>>,
    /// Раскладок без кэша (`PerformLayout`) в поддереве бокса, включая его самого
    /// ([`BoxTree::count_perform`]): чья раскладка потомков сейчас записана.
    pub performs: u32,
    /// `performs` при последней записи раскладки в кэш Taffy.
    stored: u32,
    /// Замер, выполненный раскладкой ([`BoxTree::measure_by_layout`]), до сброса кэшей.
    pub measured: Option<Box<Measured>>,
    /// Фрагменты строчного бокса по строкам от рамки корня его строчного контекста.
    pub fragments: Vec<PhysicalRect>,
    /// Номера «непрозрачных» фрагментов (`fragments`) — на строках блоков внутри строчного бокса
    /// (Blink `PhysicalBoxFragment::IsOpaque`): не рисуются.
    pub opaque: Vec<usize>,
    /// Дорожки и области grid-контейнера из последней раскладки: размеры дорожек для
    /// `getComputedStyle` и области сетки для вынесенных детей (`compute_oof_layout`).
    pub grid: DetailedLayoutInfo<String>,
    /// Дорожки подсетки от родительской сетки по подсеточным осям (Blink
    /// `CreateSubgridTrackCollection`): задаёт родитель перед раскладкой подсетки.
    subgrid: Option<Box<taffy::SubgridGeometry>>,
    /// Для каких вынесенных потомков бокс — содержащий блок (`positioned::claims`).
    pub claims: taffy::ContainingBlockClaims,
    /// Поддерево заблокировано (`content-visibility: hidden`, слот закрытого `details`): раскладка
    /// есть, отрисовки и попадания нет, собственные размеры содержимого 0 (Blink `DisplayLockContext`).
    pub locked: bool,
    /// Часть таблицы (`table.rs`): роль и свойства из стиля.
    pub table: Option<Box<crate::table::Part>>,
    pub replaced: Option<Box<Replaced>>,
    /// Поле формы (`form.rs`).
    pub form: Option<Box<Form>>,
    /// Элемент `fieldset` и его показанная легенда (`fieldset.rs`).
    pub fieldset: bool,
    pub legend: Option<usize>,
    /// Полосы прокрутки, занимающие место (`scrollbar.rs`).
    pub bars: Option<Bars>,
    /// Многоколоночный контейнер (`multicol.rs`).
    pub multicol: Option<Box<crate::multicol::Multicol>>,
    /// Строки корня строчного контекста из последней раскладки: верх от рамки и высота.
    pub lines: Vec<(crate::LayoutUnit, crate::LayoutUnit)>,
    /// Система координат содержимого (`writing_mode.rs`).
    pub frame: crate::writing_mode::Frame,
    /// Корень режима письма: стиль в своей системе (`writing_mode.rs`).
    pub boundary: Option<Box<crate::writing_mode::Boundary>>,
    /// Линии `text-decoration` — свои или предка ([`BoxTree::mark_lined`]): только здесь их и собирать.
    pub lined: bool,
    /// HTML-список: заводит счётчик `list-item` по имени тега (`Counters::list_item`).
    pub list: bool,
}

impl Node {
    fn new(kind: Kind, style: Style, order: i32) -> Node {
        Node {
            kind,
            style,
            order,
            children: Vec::new(),
            hoisted: Vec::new(),
            cache: Cache::new(),
            layout: Layout::with_order(0),
            flow_location: taffy::Point::ZERO,
            end_margin: CollapsibleMarginSet::ZERO,
            baselines: taffy::Baselines::NONE,
            ifc: false,
            prepared: None,
            performs: 0,
            stored: 0,
            measured: None,
            fragments: Vec::new(),
            opaque: Vec::new(),
            grid: DetailedLayoutInfo::None,
            subgrid: None,
            claims: taffy::ContainingBlockClaims {
                absolute: false,
                fixed: false,
            },
            locked: false,
            table: None,
            replaced: None,
            form: None,
            fieldset: false,
            legend: None,
            bars: None,
            multicol: None,
            lines: Vec::new(),
            frame: Default::default(),
            boundary: None,
            lined: false,
            list: false,
        }
    }
}

/// Значение `top`/`right`/`bottom`/`left` может сдвинуть `relative`-бокс: не `auto` и не нулевая
/// длина или процент; `calc()` (у него `value()` — указатель, не число) считается сдвигом.
fn may_shift(v: taffy::LengthPercentageAuto) -> bool {
    let raw = v.into_raw();
    if raw.is_plain_calc() {
        return !crate::calc::is_zero_percent(raw.calc_value());
    }
    !v.is_auto() && raw.value() != 0.0
}

/// Высота не длина и не `auto`: зависит от основы процентов (проценты, `calc()`, ключевые слова
/// размера).
fn relative_dim(v: taffy::Dimension) -> bool {
    !matches!(
        v.expand(),
        taffy::ExpandedDimension::Length(_) | taffy::ExpandedDimension::Auto
    )
}

/// То же для `min-height`, `max-height`, `top`, `bottom`.
fn relative_lpa(v: taffy::LengthPercentageAuto) -> bool {
    !matches!(
        v.expand(),
        taffy::ExpandedLengthPercentageAuto::Length(_) | taffy::ExpandedLengthPercentageAuto::Auto
    )
}

/// Замер блочного контейнера, выполненный раскладкой: вход раскладки, её результат и номер
/// раскладки бокса (`Node::performs`), после которой потомки разложены под этот результат.
pub(crate) struct Measured {
    input: LayoutInput,
    out: LayoutOutput,
    performs: u32,
    /// Наименьший размер от flex-контейнера ([`BoxTree::key_flex_min`]).
    flex_min: u32,
}

pub(crate) struct BoxTree<'a, T> {
    pub tree: &'a T,
    pub measure: &'a dyn TextMeasure,
    pub nodes: Vec<Node>,
    /// Элемент, чей `overflow` применяется к окну (Blink `Document::ViewportDefiningElement`):
    /// у него самого `overflow` — `visible`.
    viewport_defining: Option<u32>,
    /// Глубина рекурсии `element`.
    depth: usize,
    viewport: Viewport,
    /// Отрезки текстовых узлов по строкам из последней раскладки строчных контекстов
    /// (`inline.rs`), по номеру узла.
    pub runs: HashMap<usize, inline::NodeRuns>,
    /// Счётчики и кавычки сгенерированного содержимого (`pseudo_box`).
    pub(crate) pseudo_ctx: crate::pseudo_box::Generated,
    /// Вложенность раскладки в многоколоночный контейнер (`multicol.rs`): строки корней
    /// строчных контекстов (`Node::lines`) пишутся только внутри.
    pub(crate) in_multicol: usize,
    /// Открытые при сборке многоколоночные контейнеры: внутри них строчный бокс с блочным
    /// ребёнком — блочный ([`Self::close_box`]).
    pub(crate) columns: usize,
    /// При пересборке поддерева ([`Self::rebuild`]) — встреченные элементы верхнего слоя с боксом:
    /// их боксы — у окна и остаются прежними.
    pub(crate) met_top_layer: Option<Vec<u32>>,
    /// Сборка зависит от размера окна не только через бокс окна (quirks-высота `html`/`body`,
    /// запасной размер ортогональных корней): смена окна — сборка заново ([`Self::resize`]).
    pub(crate) viewport_bound: bool,
    /// Есть боксы, передающие предкам переполнение по `overflow-clip-margin`
    /// ([`crate::has_clip_margin`]); нет — обход за ним (`released_edges`) не выполняется.
    pub(crate) clip_margins: bool,
    /// Есть боксы со своими линиями `text-decoration`; нет — линии не собираются.
    pub(crate) decorated: bool,
    /// Контейнеры прокрутки после сборки: стиль Taffy и полосы до `settle`.
    scrollers: Vec<(usize, Style, Bars)>,
    /// Зависит ли раскладка потомков бокса от определённой высоты его самого
    /// ([`BoxTree::analyze`]); пусто — ещё не считалось.
    height_dep: Vec<bool>,
    width_only: Vec<bool>,
    /// Родитель бокса ([`BoxTree::analyze`]).
    pub(crate) parent: Vec<usize>,
    /// Номера мёртвых боксов — прежнего содержимого пересобранных ([`BoxTree::rebuild`]) и детей
    /// колонок таблицы: их берут новые боксы следующих правок.
    free: Vec<usize>,
    /// Боксы, снятые этой правкой: до её конца номера не заняты ([`BoxTree::graft`]).
    dropped: Vec<usize>,
    /// Боксы, собранные этой правкой; `None` — сборка всего дерева.
    built: Option<HashSet<usize>>,
    /// Что пересборка берёт прежним (`partial.rs`); `None` — собирается всё.
    pub(crate) keep: Option<crate::partial::Keep>,
    /// Выражений `calc()` после сборки: с ними сравнивается рост таблицы ([`Retained::crowded`]).
    built_exprs: usize,
    /// Пары «контейнер, потомок» по возрастанию: раскладка потомка зависит от контейнера помимо
    /// своего входа ([`BoxTree::start_pass`]).
    unkeyed: Vec<(usize, usize)>,
    /// Элементы, которым сборка не дала бокса из-за `display: none`; вложенных в них здесь нет.
    pub(crate) undisplayed: std::collections::HashSet<u32>,
    /// Полосы контейнеров прокрутки из прошлой раскладки (`scrollbar::ScrollbarHint`).
    hint: &'a scrollbar::ScrollbarHint,
}

/// Дерево боксов после раскладки без ссылок на документ: живёт в [`crate::Layout`] до
/// следующей раскладки ([`BoxTree::into_retained`], [`BoxTree::resume`]).
pub(crate) struct Retained {
    pub(crate) nodes: Vec<Node>,
    viewport_defining: Option<u32>,
    viewport: Viewport,
    runs: HashMap<usize, inline::NodeRuns>,
    pseudo_ctx: crate::pseudo_box::Generated,
    pub(crate) viewport_bound: bool,
    clip_margins: bool,
    decorated: bool,
    scrollers: Vec<(usize, Style, Bars)>,
    height_dep: Vec<bool>,
    width_only: Vec<bool>,
    pub(crate) parent: Vec<usize>,
    free: Vec<usize>,
    built_exprs: usize,
    undisplayed: std::collections::HashSet<u32>,
    /// Выражения `calc()`, на которые ссылаются стили `nodes`.
    exprs: Vec<crate::calc::Expr>,
}

impl Retained {
    /// Боксов всего и тех, что не стоят в дереве и не свободны: их номера потеряны.
    pub(crate) fn census(&self) -> (usize, usize) {
        let live = subtree(&self.nodes, VIEW).len();
        (self.nodes.len(), self.nodes.len() - live - self.free.len())
    }

    /// Мёртвых боксов или выражений `calc()` больше, чем живых (и запаса для малых документов):
    /// полная раскладка собирает их заново без мусора.
    pub(crate) fn crowded(&self) -> bool {
        const SLACK: usize = 256;
        2 * self.free.len() > self.nodes.len() + SLACK
            || self.exprs.len() > 2 * self.built_exprs + SLACK
    }
}

/// Бокс `n` и его потомки в порядке дерева.
pub(crate) fn subtree(nodes: &[Node], n: usize) -> Vec<usize> {
    let mut out = Vec::new();
    let mut stack = vec![n];
    while let Some(k) = stack.pop() {
        out.push(k);
        stack.extend(nodes[k].children.iter().rev());
    }
    out
}

/// Предел вложенности боксов: глубже элементы не раскладываются (рекурсия сборки, обхода и
/// Taffy не должна ронять процесс; парсер даёт не больше 512, `appendChild` предела не имеет).
pub(crate) const MAX_DEPTH: usize = 1024;

pub(crate) const VIEW: usize = 0;

/// Номер элемента или текста, которого в документе больше нет ([`BoxTree::renumber`]).
pub(crate) const GONE: u32 = u32::MAX;

impl Node {
    /// Контейнер ли это прокрутки (Blink `LayoutObject::IsScrollContainer`): кроме замещаемых, строк
    /// и групп таблицы (`RespectsCSSOverflow`).
    pub(crate) fn is_scroll_container(&self) -> bool {
        use crate::table::Role;
        let o = self.style.overflow;
        let role = self.table.as_deref().map(|t| t.role);
        o.x.is_scroll_container()
            && o.y.is_scroll_container()
            && self.replaced.is_none()
            && matches!(role, None | Some(Role::Table | Role::Cell | Role::Caption))
    }

    /// Сброс запомненных раскладок бокса.
    fn forget(&mut self) {
        self.cache.clear();
        self.measured = None;
        if let Some(m) = &mut self.multicol {
            m.forget_measured();
        }
    }
}

impl<'a, T: LayoutTree> BoxTree<'a, T> {
    pub fn build(
        tree: &'a T,
        styles: &mut Styles,
        viewport: Viewport,
        measure: &'a dyn TextMeasure,
        hint: &'a scrollbar::ScrollbarHint,
    ) -> Self {
        let _t = untra_gfx::stages::span(untra_gfx::stages::Stage::BoxTree);
        let propagation = ViewportPropagation::new(tree, styles);
        // Окно — контейнер прокрутки по обеим осям (Blink `ScrollableAxes` у `LayoutView`),
        // `direction` — от `body` или корня (`StyleResolver::PropagateStyleToViewport`).
        let view = Style {
            display: Display::FlowRoot,
            direction: propagation.direction,
            overflow: taffy::Point {
                x: taffy::Overflow::Scroll,
                y: taffy::Overflow::Scroll,
            },
            scrollbar_width: 0.0,
            scrollbar_height: 0.0,
            size: Size {
                width: taffy::Dimension::length(viewport.width.to_f32()),
                height: taffy::Dimension::length(viewport.height.to_f32()),
            },
            ..Style::DEFAULT
        };
        let mut b = BoxTree {
            tree,
            measure,
            nodes: Vec::new(),
            viewport_defining: propagation.overflow,
            depth: 0,
            viewport,
            runs: HashMap::new(),
            pseudo_ctx: Default::default(),
            in_multicol: 0,
            columns: 0,
            met_top_layer: None,
            unkeyed: Vec::new(),
            viewport_bound: false,
            clip_margins: false,
            decorated: false,
            scrollers: Vec::new(),
            height_dep: Vec::new(),
            width_only: Vec::new(),
            parent: Vec::new(),
            free: Vec::new(),
            dropped: Vec::new(),
            built: None,
            keep: None,
            built_exprs: 0,
            undisplayed: Default::default(),
            hint,
        };
        crate::counts::add(|c| c.builds += 1);
        b.push(Kind::View, view, 0);
        if let Some(root) = tree.document_element() {
            b.element(styles, root, VIEW, true, &mut None);
            // Стиль раскладки `html` получает `direction` окна (`HTMLHtmlElement::LayoutStyleForElement`),
            // режим письма — в `writing_mode::prepare`.
            if let Some(&html) = b.nodes[VIEW].children.first() {
                b.nodes[html].style.direction = propagation.direction;
            }
        }
        for n in 0..b.nodes.len() {
            b.mark_ifc(n);
        }
        crate::table::prepare(&mut b);
        crate::writing_mode::prepare(&mut b, viewport);
        // Подсетка ортогонального режима (Blink меняет её оси местами, `GridItemData`) не поддержана:
        // раскладывается независимой сеткой.
        for n in &mut b.nodes {
            if let Some(boundary) = &mut n.boundary
                && boundary.outer.vertical() != n.frame.vertical()
            {
                n.style.subgrid = taffy::Point { x: false, y: false };
                boundary.inner.subgrid = n.style.subgrid;
            }
        }
        if b.nodes.iter().any(|n| n.frame.vertical() || n.boundary.is_some()) {
            b.viewport_bound = true;
        }
        b.clip_margins = b.nodes.iter().any(|n| crate::has_clip_margin(&b, n));
        b.decorated = b.nodes.iter().any(crate::text_decoration::decorated);
        b.mark_lined();
        if !b.viewport_bound {
            b.scrollers = (0..b.nodes.len())
                .filter_map(|n| Some((n, b.nodes[n].style.clone(), b.nodes[n].bars?)))
                .collect();
        }
        b.built_exprs = crate::calc::len();
        b.release();
        b
    }

    /// Номера снятых боксов ([`Self::discard`]) — в свободные: новые боксы берут их с конца списка,
    /// по возрастанию, как при сборке.
    fn release(&mut self) {
        self.free.append(&mut self.dropped);
        self.free.sort_unstable_by(|a, b| b.cmp(a));
    }

    /// Корень ли бокс `n` строчного контекста — по его детям.
    fn mark_ifc(&mut self, n: usize) {
        let node = &self.nodes[n];
        let container = matches!(
            node.kind,
            Kind::Element {
                level: Level::Block | Level::Atomic,
                ..
            } | Kind::Anonymous { .. }
        ) && matches!(node.style.display, Display::Block | Display::FlowRoot);
        self.nodes[n].ifc = container && node.children.iter().any(|&c| self.inline_level(c));
    }

    /// То же дерево в окне `viewport` (полоса окна появилась): бокс окна нового размера, полосы
    /// контейнеров прокрутки — как после сборки, раскладка — заново; элементы строчных
    /// контекстов (`prepared`) остаются — они от стилей и текста. `false` — сборка зависела от
    /// окна ([`Self::viewport_bound`]), нужна новая.
    pub fn resize(&mut self, viewport: Viewport) -> bool {
        if self.viewport_bound {
            return false;
        }
        self.viewport = viewport;
        self.nodes[VIEW].style.size = Size {
            width: taffy::Dimension::length(viewport.width.to_f32()),
            height: taffy::Dimension::length(viewport.height.to_f32()),
        };
        for (n, style, bars) in &self.scrollers {
            self.nodes[*n].style = style.clone();
            self.nodes[*n].bars = Some(*bars);
        }
        self.runs.clear();
        self.reset_caches();
        true
    }

    /// Дерево после раскладки — основа следующей ([`Self::resume`]).
    pub fn into_retained(self) -> Retained {
        Retained {
            nodes: self.nodes,
            viewport_defining: self.viewport_defining,
            viewport: self.viewport,
            runs: self.runs,
            pseudo_ctx: self.pseudo_ctx,
            viewport_bound: self.viewport_bound,
            clip_margins: self.clip_margins,
            decorated: self.decorated,
            scrollers: self.scrollers,
            height_dep: self.height_dep,
            width_only: self.width_only,
            parent: self.parent,
            free: self.free,
            built_exprs: self.built_exprs,
            undisplayed: self.undisplayed,
            exprs: crate::calc::snapshot(),
        }
    }

    /// Сохранённое дерево того же документа (Blink: `LayoutObject` живут между раскладками) с
    /// его запомненными раскладками; выражения `calc()` его стилей снова текущие.
    pub fn resume(
        tree: &'a T,
        measure: &'a dyn TextMeasure,
        hint: &'a scrollbar::ScrollbarHint,
        r: Retained,
    ) -> Self {
        crate::calc::restore(r.exprs);
        BoxTree {
            tree,
            measure,
            nodes: r.nodes,
            viewport_defining: r.viewport_defining,
            depth: 0,
            viewport: r.viewport,
            runs: r.runs,
            pseudo_ctx: r.pseudo_ctx,
            in_multicol: 0,
            columns: 0,
            met_top_layer: None,
            unkeyed: Vec::new(),
            viewport_bound: r.viewport_bound,
            clip_margins: r.clip_margins,
            decorated: r.decorated,
            scrollers: r.scrollers,
            height_dep: r.height_dep,
            width_only: r.width_only,
            parent: r.parent,
            free: r.free,
            dropped: Vec::new(),
            built: None,
            keep: None,
            built_exprs: r.built_exprs,
            undisplayed: r.undisplayed,
            hint,
        }
    }

    /// Новые собственные размеры замещаемых элементов `changed` (Blink `LayoutImage::ImageChanged`
    /// → `SetNeedsLayoutAndIntrinsicWidthsRecalc`): у их боксов — новый `Replaced`, запомненные
    /// раскладки их и предков
    /// сбрасываются, остальные остаются. `false` — элемент стал или перестал быть замещаемым:
    /// нужна новая сборка.
    pub fn renatural(&mut self, changed: &[u32]) -> bool {
        if self.parent.len() != self.nodes.len() {
            return false;
        }
        let want: HashSet<u32> = changed.iter().copied().collect();
        let mut found = Vec::new();
        for (n, node) in self.nodes.iter().enumerate() {
            if let Kind::Element { idx, pseudo: None, cs, .. } = &node.kind
                && want.contains(idx)
            {
                found.push((n, *idx, cs.clone()));
            }
        }
        for (n, idx, cs) in found {
            let natural = self.tree.replaced(idx);
            let node = &self.nodes[n];
            let (Some(natural), Some(old)) = (natural, node.replaced.as_deref()) else {
                if natural.is_none() && node.replaced.is_none() {
                    continue;
                }
                return false;
            };
            let mut r = Replaced::new(natural, &cs, &self.nodes[self.parent[n]].style);
            r.flex_width = old.flex_width;
            self.nodes[n].replaced = Some(Box::new(r));
            self.dirty(n);
        }
        true
    }

    /// Начало следующей раскладки сохранённого дерева в окне `viewport`: полосы контейнеров
    /// прокрутки — как после сборки с подсказкой этого дерева (`hint`), изменившиеся сбрасывают
    /// запомненные раскладки. `false` — сборка зависела от окна, нужна новая.
    pub fn restart(&mut self, styles: &mut Styles, viewport: Viewport) -> bool {
        if self.viewport_bound {
            return false;
        }
        for i in 0..self.scrollers.len() {
            let (n, mut style, bars) = self.scrollers[i].clone();
            let mut bars = bars.fresh();
            // Снятый элемент ([`Self::renumber`]): бокс уйдёт при пересборке.
            if let Kind::Element { idx, pseudo: None, .. } = self.nodes[n].kind
                && idx != GONE
            {
                let restyled = styles.restyled(idx);
                bars.begin(self.tree, styles, idx, self.hint.elements.get(&idx), restyled);
            }
            bars.apply(&mut style);
            let node = &mut self.nodes[n];
            let same = node.style == style && node.bars.map(|b| b.on()) == Some(bars.on());
            node.bars = Some(bars);
            if !same {
                node.style = style.clone();
                self.dirty(n);
            }
            self.scrollers[i].1 = style;
            self.scrollers[i].2 = bars;
        }
        for node in &mut self.nodes {
            if let Some(b) = &mut node.bars {
                b.frozen = false;
            }
        }
        viewport == self.viewport || self.resize(viewport)
    }

    /// Сброс запомненных раскладок бокса `n` и его предков (Blink `MarkContainerChainForLayout`).
    /// Зависящее от данных вне ключа кэша сбрасывает [`Self::forget_unkeyed`].
    fn dirty(&mut self, n: usize) {
        let mut a = n;
        loop {
            let node = &mut self.nodes[a];
            node.forget();
            if a == VIEW {
                break;
            }
            a = self.parent[a];
        }
    }

    /// Номера документа после правки у боксов сохранённого дерева: таблицы «старый → новый»
    /// элементов и текстов, `None` вместо таблицы — номера прежние. Снятые и не названные
    /// таблицей получают [`GONE`]; номера боксов не меняются.
    pub fn renumber(&mut self, elements: Option<&[Option<u32>]>, texts: Option<&[Option<u32>]>) {
        fn map(t: Option<&[Option<u32>]>, i: &mut u32) {
            if let Some(t) = t {
                *i = t.get(*i as usize).copied().flatten().unwrap_or(GONE);
            }
        }
        if let Some(e) = &mut self.viewport_defining {
            map(elements, e);
        }
        if let Some(t) = elements {
            let new = |&i: &u32| t.get(i as usize).copied().flatten();
            self.undisplayed = self.undisplayed.iter().filter_map(new).collect();
        }
        for node in &mut self.nodes {
            match &mut node.kind {
                Kind::Element { idx, .. } | Kind::Break { idx, .. } => map(elements, idx),
                Kind::Text { src, .. } => match src {
                    TextSrc::Node(id) => map(texts, id),
                    TextSrc::Generated { el, .. } | TextSrc::Symbol { el, .. } => map(elements, el),
                },
                Kind::View | Kind::Anonymous { .. } => {}
            }
        }
    }

    /// Есть бокс снятого элемента или текста ([`Self::renumber`]): пересборка его не заменила.
    pub fn stale(&self) -> bool {
        self.nodes.iter().any(|n| match &n.kind {
            Kind::Element { idx, .. } | Kind::Break { idx, .. } => *idx == GONE,
            Kind::Text { src, .. } => match src {
                TextSrc::Node(i) => *i == GONE,
                TextSrc::Generated { el, .. } | TextSrc::Symbol { el, .. } => *el == GONE,
            },
            Kind::View | Kind::Anonymous { .. } => false,
        })
    }

    /// Бокс элемента `r` собран заново под прежним номером; боксы нетронутых элементов под ним —
    /// прежние вместе с запомненными раскладками ([`Self::reuse`]; Blink: `LayoutObject` живут,
    /// пока элемент не снят), остальное прежнее содержимое — мёртвое. `false` — у элемента бокса
    /// больше нет или его место среди соседей другое: собирать надо от родителя. До первой
    /// пересборки — [`Self::open`], после всех — [`Self::graft`]. `Err` — сменился состав боксов
    /// верхнего слоя.
    pub fn rebuild(&mut self, styles: &mut Styles, r: usize) -> Result<bool, crate::Refusal> {
        let Kind::Element { idx, .. } = self.nodes[r].kind else {
            return Ok(false);
        };
        if let Some(keep) = &mut self.keep {
            keep.taken.clear();
        }
        // Анонимная обёртка раскладывает детей потоком, как её контейнер: сборке они равны.
        let up = self.parent[r];
        let mut above = self.tree.parent(idx);
        self.depth = 0;
        while let Some(p) = above {
            self.depth += 1;
            above = self.tree.parent(p);
        }
        let kids = self.nodes[up].children.len();
        // Счётчики и кавычки зависят от порядка документа: поддеревья с ними не пересобираются
        // (`partial.rs`), состояние им не нужно.
        let ctx = std::mem::take(&mut self.pseudo_ctx);
        let backdrop = if up == VIEW { self.backdrop_of(r) } else { None };
        self.met_top_layer = Some(Vec::new());
        if up == VIEW {
            self.top_layer_boxes(styles, idx);
        } else {
            self.element(styles, idx, up, false, &mut None);
        }
        let met = self.met_top_layer.take().unwrap_or_default();
        self.pseudo_ctx = ctx;
        self.depth = 0;
        let new = self.nodes[up].children.split_off(kids);
        let fits = match (backdrop, &new[..]) {
            (None, &[m]) => self.same_place(r, m),
            (Some(_), &[_, m]) => self.same_place(r, m),
            _ => false,
        };
        if fits {
            for (old, &new) in backdrop.into_iter().chain([r]).zip(&new) {
                self.nodes.swap(old, new);
                self.compare(new, old);
            }
        }
        for n in new {
            self.discard(n);
        }
        if up == VIEW && !fits || !self.keeps_top_layer(idx, &met) {
            return Err(crate::Refusal::Root);
        }
        if fits {
            self.adopt(r);
        }
        Ok(fits)
    }

    /// Начало правки: `keep` — что при пересборке остаётся прежним.
    pub fn open(&mut self, keep: crate::partial::Keep) {
        self.keep = Some(keep);
        self.built = Some(HashSet::new());
    }

    /// Собран ли бокс `n` этой правкой.
    pub fn is_built(&self, n: usize) -> bool {
        self.built.as_ref().is_some_and(|b| b.contains(&n))
    }

    /// Сборка внутри многоколоночного контейнера ([`Self::columns`]).
    pub fn in_columns(&self) -> bool {
        self.columns > 0
    }

    /// Элемент бокса `n` или, у анонимного, — элемент, в боксе которого он стоит.
    pub fn host(&self, mut n: usize) -> Option<u32> {
        loop {
            match self.nodes[n].kind {
                Kind::Element { idx, pseudo: None, .. } => return Some(idx),
                Kind::Anonymous { .. } => n = *self.parent.get(n)?,
                _ => return None,
            }
        }
    }

    /// Родители боксов, собранных под `r`, и номера боксов их элементов: по ним судит следующая
    /// пересборка той же правки.
    fn adopt(&mut self, r: usize) {
        self.parent.resize(self.nodes.len(), VIEW);
        let mut stack = vec![r];
        while let Some(k) = stack.pop() {
            if let Kind::Element { idx, pseudo: None, .. } = self.nodes[k].kind
                && let Some(keep) = &mut self.keep
            {
                keep.at.set(idx, k);
            }
            for &c in &self.nodes[k].children {
                self.parent[c] = k;
                if self.built.as_ref().is_some_and(|b| b.contains(&c)) {
                    stack.push(c);
                }
            }
        }
    }

    /// Соседи и обёртки в родителе у бокса `new` те же, что у прежнего `old` того же элемента:
    /// уровень, выход из потока, `order`; оба — не части таблицы.
    fn same_place(&self, old: usize, new: usize) -> bool {
        let place = |n: usize| {
            let node = &self.nodes[n];
            let Kind::Element { level, pseudo: None, .. } = node.kind else {
                return None;
            };
            let float = node.style.float != taffy::Float::None;
            node.table
                .is_none()
                .then_some((level, self.is_out_of_flow(n), float, node.order))
        };
        place(old).is_some() && place(old) == place(new)
    }

    /// Бокс `n` с потомками, кроме взятых пересборкой прежними, больше не в дереве.
    pub(crate) fn discard(&mut self, n: usize) {
        let mut stack = vec![n];
        while let Some(k) = stack.pop() {
            if self.keep.as_ref().is_some_and(|keep| keep.taken.contains(&k)) {
                continue;
            }
            let old = std::mem::replace(&mut self.nodes[k], Node::new(Kind::View, Style::DEFAULT, 0));
            if let Some(keep) = &mut self.keep {
                keep.floats |= old.style.float != taffy::Float::None;
            }
            if let Some(built) = &mut self.built {
                built.remove(&k);
            }
            self.runs.remove(&k);
            self.dropped.push(k);
            stack.extend(old.children);
        }
    }

    /// Конец пересборки боксов `roots`: проходы конца [`Self::build`] по собранным боксам `fresh`,
    /// новые родители, сброс запомненного у предков (Blink `MarkContainerChainForLayout`).
    /// `floats` — сняты ли плавающие: участники их блочного контекста помнят раскладку рядом с
    /// ними, а [`Self::start_pass`] видит только новые.
    pub fn graft(&mut self, roots: &[usize], fresh: &[usize], floats: bool) {
        // От окна зависят `html` и `body` в quirks и вертикальное письмо: первые стиль не
        // меняли, второе отсекает `partial.rs`.
        debug_assert!(!self.viewport_bound, "пересборка зависит от окна");
        for &n in fresh {
            self.mark_ifc(n);
        }
        let mut new = vec![false; self.nodes.len()];
        for &n in fresh {
            new[n] = true;
        }
        if fresh.iter().any(|&n| self.nodes[n].table.is_some()) {
            // Проход идёт по всему дереву. Схлопнутые рамки прежних таблиц посчитаны, а рамки их
            // частей обнулены: на это время они — таблицы без схлопывания, у которых повторный
            // проход ничего не меняет.
            let mut done = Vec::new();
            for (n, node) in self.nodes.iter_mut().enumerate() {
                if !new[n]
                    && let Some(part) = &mut node.table
                    && std::mem::take(&mut part.collapse)
                {
                    done.push(n);
                }
            }
            crate::table::prepare(self);
            for n in done {
                if let Some(part) = &mut self.nodes[n].table {
                    part.collapse = true;
                }
            }
        }
        self.clip_margins |= fresh.iter().any(|&n| crate::has_clip_margin(self, &self.nodes[n]));
        self.decorated |= fresh.iter().any(|&n| crate::text_decoration::decorated(&self.nodes[n]));
        self.mark_lined();
        let nodes = &self.nodes;
        self.scrollers.retain(|(n, ..)| !new[*n] && nodes[*n].bars.is_some());
        self.scrollers
            .extend(fresh.iter().filter_map(|&n| Some((n, nodes[n].style.clone(), nodes[n].bars?))));
        self.height_dep.clear();
        self.analyze();
        if floats {
            // Собранный бокс мог войти во внешний контекст или выйти из него: сбрасываются оба.
            // Участник внешнего контекста своего не имеет, путь вверх идёт до пройденного бокса:
            // каждый бокс сбрасывается раз.
            let mut contexts = std::collections::BTreeSet::new();
            let mut seen = vec![false; self.nodes.len()];
            for &n in fresh {
                if !self.joins_outer(n) {
                    contexts.insert(n);
                }
                let mut a = self.parent[n];
                while !std::mem::replace(&mut seen[a], true) {
                    if !self.joins_outer(a) {
                        contexts.insert(a);
                        break;
                    }
                    a = self.parent[a];
                }
            }
            for a in contexts {
                for k in self.participants(a) {
                    crate::counts::add(|c| c.float_resets += 1);
                    self.nodes[k].forget();
                }
            }
        }
        self.keep = None;
        self.built = None;
        self.release();
        for &r in roots {
            self.dirty(r);
            let mut a = r;
            while a != VIEW {
                a = self.parent[a];
                // Отрезки строчного контекста держат метрики пересобранного атомарного бокса.
                self.nodes[a].prepared = None;
            }
        }
    }

    /// Заполняет [`Node::lined`].
    fn mark_lined(&mut self) {
        if !self.decorated {
            return;
        }
        let mut stack = vec![(VIEW, false)];
        while let Some((n, above)) = stack.pop() {
            let lined = above || crate::text_decoration::decorated(&self.nodes[n]);
            self.nodes[n].lined = lined;
            stack.extend(self.nodes[n].children.iter().map(|&c| (c, lined)));
        }
    }

    /// Содержимое бокса — свой контекст форматирования: плавающие снаружи его раскладку изнутри
    /// не меняют. С запасом: прочие боксы — участники внешнего блочного контекста.
    fn independent(&self, n: usize) -> bool {
        let node = &self.nodes[n];
        let s = &node.style;
        n == VIEW
            || s.display != Display::Block
            || s.float != taffy::Float::None
            || s.position.is_out_of_flow()
            || s.overflow.x.is_scroll_container()
            || s.overflow.y.is_scroll_container()
            || node.replaced.is_some()
            || matches!(
                self.nodes[self.parent[n]].style.display,
                Display::Flex | Display::Grid
            )
    }

    /// Полосы после раскладки — подсказка следующей: окна (`window`) и контейнеров прокрутки
    /// элементов, чьи полосы зависят от раскладки.
    pub fn scrollbar_hint(&self, window: Option<&Bars>) -> scrollbar::ScrollbarHint {
        let elements = self
            .nodes
            .iter()
            .filter_map(|n| match (&n.kind, n.bars) {
                (Kind::Element { idx, pseudo: None, .. }, Some(b)) if b.follows_layout() => Some((*idx, b.settled())),
                _ => None,
            })
            .collect();
        scrollbar::ScrollbarHint {
            window: window.map(Bars::settled),
            elements,
        }
    }

    pub(crate) fn push(&mut self, kind: Kind, style: Style, order: i32) -> usize {
        let claims = taffy::ContainingBlockClaims {
            absolute: style.position.is_positioned(),
            fixed: false,
        };
        let node = Node { claims, ..Node::new(kind, style, order) };
        let n = match self.free.pop() {
            Some(n) => {
                self.nodes[n] = node;
                n
            }
            None => {
                self.nodes.push(node);
                self.nodes.len() - 1
            }
        };
        if let Some(built) = &mut self.built {
            built.insert(n);
        }
        n
    }

    /// Бокс элемента `idx` (или его детей при `display: contents`) — в детей бокса `parent`:
    /// прежний, если пересборка его не касается ([`Self::reuse`]), или собранный заново;
    /// `prev` — предыдущий бокс в потоке `parent`.
    pub(crate) fn element(
        &mut self,
        styles: &mut Styles,
        idx: u32,
        parent: usize,
        root: bool,
        prev: &mut Option<Prev>,
    ) {
        let top = parent == VIEW && !root;
        if !top && crate::top_layer::contains(self.tree, idx) {
            return self.reach_top_layer(styles, idx);
        }
        match self.reuse(styles, idx, parent) {
            Reuse::Kept(n) => {
                self.nodes[parent].children.push(n);
                // Как в конце [`Self::close_box`].
                if self.class(n) != Class::FloatOrOof {
                    *prev = Some(match self.nodes[n].kind {
                        Kind::Element { level: Level::Block, .. } => Prev::Block,
                        _ => Prev::Inline,
                    });
                }
            }
            Reuse::Within => self.construct(styles, idx, parent, root, prev),
            Reuse::Nothing => {
                let keep = self.keep.take();
                self.construct(styles, idx, parent, root, prev);
                self.keep = keep;
            }
        }
    }

    /// Бокса у элемента нет при любом `display`; стиль не меняется.
    pub(crate) fn boxless(&self, idx: u32, top: bool) -> bool {
        self.tree.is_html_element(idx)
            && match self.tree.local_name(idx) {
                // `HTMLNoScriptElement::LayoutObjectIsNeeded`: сценарии выполняются (как в `inner_text` —
                // признака «скрипты выключены» у раскладки нет).
                "noscript" => true,
                // `HTMLEmbedElement::LayoutObjectIsNeeded` (html_embed_element.cc:182): без `src`/`type`
                // (или внутри медиа); признак «нужен» — замещаемость от `LayoutTree::replaced`.
                "embed" => self.tree.replaced(idx).is_none(),
                // Бокс — текст, а дети окна — только боксы (`LayoutView::IsChildAllowed`).
                "br" | "wbr" => top,
                _ => false,
            }
    }

    /// Новый бокс элемента ([`Self::element`]).
    fn construct(
        &mut self,
        styles: &mut Styles,
        idx: u32,
        parent: usize,
        root: bool,
        prev: &mut Option<Prev>,
    ) {
        let top = parent == VIEW && !root;
        let t = untra_gfx::stages::span(untra_gfx::stages::Stage::Style);
        let style = styles.resolve(self.tree, idx);
        drop(t);
        // Запасное содержимое изображения: бокс хозяина обычный, стиль — после `AdjustHostStyle`.
        let fallback = if root {
            None
        } else {
            self.tree.image_fallback(idx).map(|f| {
                crate::image_fallback::host(&style, &f, self.tree.quirks_mode() == QuirksMode::Quirks)
            })
        };
        let style = fallback.as_ref().map_or(style, |h| h.style.clone());
        let kind = convert::box_kind(&style, root);
        let kind = if top { crate::top_layer::box_kind(kind) } else { kind };
        // HTML `br`/`wbr` (Blink `HTMLBRElement`, `HTMLWBRElement::CreateLayoutObject`): бокс —
        // текст при любом `display`, кроме `none` и `contents`.
        let name = self.tree.local_name(idx);
        if !root && self.boxless(idx, top) {
            return;
        }
        if !root && self.tree.is_html_element(idx) && matches!(name, "br" | "wbr") {
            if let BoxKind::Box(_) = kind {
                let wbr = name == "wbr";
                let s = convert::text_style(&style);
                let n = self.push(
                    Kind::Break {
                        wbr,
                        idx,
                        cs: style.clone(),
                    },
                    s,
                    0,
                );
                self.nodes[parent].children.push(n);
                *prev = Some(Prev::Text { ends_ws: !wbr });
                let o = crate::pseudo_box::Origin::El(idx);
                self.pseudo_ctx.enter(self.tree, styles, o, &style, false);
                self.pseudo_ctx.leave(self.tree, o, &style);
            }
            return;
        }
        let replaced = if root || fallback.is_some() {
            None
        } else {
            self.tree.replaced(idx)
        };
        let mut form = match replaced {
            None if !root => self.tree.control(idx).map(|c| {
                Form::new(c, &style).with_placeholder(|| {
                    styles.resolve_pseudo(self.tree, idx, untra_style::Pseudo::InputPlaceholder)
                })
            }),
            _ => None,
        };
        // `input` и списки — блочные контейнеры при любом `display`.
        let flow = form
            .as_ref()
            .is_some_and(|f| !matches!(f.control, Control::NativeButton));
        let hides = form.as_ref().is_some_and(Form::hides_children);
        let label = form.as_ref().and_then(|f| f.text().map(Rc::from));
        // Подсказка `textarea` — стилем `::placeholder` (форма уходит в узел раньше надписи).
        let label_style = form.as_ref().and_then(|f| f.placeholder.clone());
        let group = match form.as_ref().map(|f| &f.control) {
            Some(Control::OptGroup(s)) => Some(Rc::from(s.as_str())),
            _ => None,
        };
        let html = |name| self.tree.is_html_element(idx) && self.tree.local_name(idx) == name;
        let fieldset = html("fieldset");
        // `LayoutFieldset::FindInFlowLegend` — первая в потоке.
        let legend = html("legend")
            && self.nodes[parent].fieldset
            && self.nodes[parent].legend.is_none();
        let mut level = Level::Block;
        let mut floats_or_oof = false;
        let target = match kind {
            BoxKind::None => {
                self.undisplayed.insert(idx);
                return;
            }
            // CSS Display 3, приложение B: у замещаемых `contents` ведёт себя как `none`.
            BoxKind::Contents
                if replaced.is_some() || form.as_ref().is_some_and(Form::no_contents) =>
            {
                return;
            }
            BoxKind::Contents => {
                // При пересборке (`rebuild`) элемент мог быть `none`.
                self.undisplayed.remove(&idx);
                self.pseudo_ctx.contents(idx);
                parent
            }
            BoxKind::Box(display) => {
                let mut s = convert::element_style(&style, display);
                if top {
                    crate::top_layer::position(&mut s);
                }
                floats_or_oof = s.position.is_out_of_flow() || s.float != taffy::Float::None;
                // CSS Display 3 §2.7, CSS 2.2 §9.7: у корня, вынесенных, плавающих и детей
                // flex/grid `display` блокифицируется — строчными боксы бывают только в потоке
                // блочного контейнера. Дети `-webkit-box` не блокифицируются (Blink
                // `ComputedStyle::BlockifiesChildren`), его бокс — блочный (`SPEC.md`).
                let in_inline_flow = !root
                    && !floats_or_oof
                    && matches!(
                        self.nodes[parent].style.display,
                        Display::Block | Display::FlowRoot
                    );
                let legend = legend && !floats_or_oof;
                let outer = if in_inline_flow && !legend {
                    match convert::outer_display(&style) {
                        // Замещаемый — `LayoutBox` (Blink `LayoutReplaced`): строчный бокс
                        // атомарный (`IsAtomicInlineLevel`).
                        // `LayoutFieldset` — блок всегда; `display: inline` у checkbox, radio,
                        // meter и progress остаётся строчным боксом только при `appearance: none`
                        // (иначе `LayoutTheme::AdjustStyle` уже сделал его `inline-block`).
                        convert::Outer::Inline
                            if replaced.is_some()
                                || fieldset
                                || form.as_ref().is_some_and(|f| !f.inline_when_none())
                                || fallback.as_ref().is_some_and(|h| !h.input) =>
                        {
                            convert::Outer::AtomicInline
                        }
                        convert::Outer::Inline
                            if crate::writing_mode::makes_atomic(
                                &style,
                                &self.nodes[parent].kind,
                            ) =>
                        {
                            convert::Outer::AtomicInline
                        }
                        o => o,
                    }
                } else {
                    convert::Outer::Block
                };
                let sized = replaced.map(|n| {
                    s.item_is_replaced = true;
                    // Размеры и соотношение — у `replaced.rs`, не у Taffy.
                    s.aspect_ratio = None;
                    if matches!(s.display, Display::Flex | Display::Grid) {
                        s.display = Display::FlowRoot;
                    }
                    Box::new(Replaced::new(n, &style, &self.nodes[parent].style))
                });
                // `LayoutBlockFlow::CreatesNewFormattingContext`.
                if (fieldset || legend || (fallback.is_some() && outer == convert::Outer::AtomicInline))
                    && s.display == Display::Block
                {
                    s.display = Display::FlowRoot;
                }
                if let Some(f) = &form {
                    if flow {
                        s.display = match s.display {
                            Display::None => Display::None,
                            _ => Display::FlowRoot,
                        };
                    }
                    // В блочном потоке `width: auto` поля — по содержимому; вынесенные и
                    // элементы flex и grid растягиваются.
                    if f.fits_content()
                        && s.size.width.is_auto()
                        && !s.position.is_out_of_flow()
                        && matches!(
                            self.nodes[parent].style.display,
                            Display::Block | Display::FlowRoot
                        )
                    {
                        s.size.width = taffy::Dimension::fit_content();
                    }
                }
                // Blink `FlexLayoutAlgorithm::ShouldApplyAutoMinSize`: при сдерживании размера
                // автоминимума нет (`min-*: auto` — 0).
                let flex = &self.nodes[parent].style;
                if flex.display == Display::Flex
                    && !floats_or_oof
                    && convert::size_containment(&style).1
                {
                    let min = if convert::is_row(flex.flex_direction) {
                        &mut s.min_size.width
                    } else {
                        &mut s.min_size.height
                    };
                    if min.is_auto() {
                        *min = taffy::LengthPercentageAuto::length(0.0);
                    }
                }
                if outer != convert::Outer::Inline {
                    convert::apply_containment(&mut s, &style);
                }
                if outer == convert::Outer::AtomicInline {
                    convert::shrink_to_fit(&mut s);
                }
                // Quirks: `html` и `body` с `height: auto` заполняют окно (Blink
                // `CalculateQuirkyBodyMarginBlockSum`); процентная высота потомков — «Остаток».
                if self.tree.quirks_mode() == QuirksMode::Quirks
                    && outer == convert::Outer::Block
                    && !floats_or_oof
                    && s.size.height.is_auto()
                {
                    let is_root = root;
                    let is_body =
                        !root && parent != VIEW && crate::first_body(self.tree) == Some(idx);
                    if is_root || is_body {
                        self.viewport_bound = true;
                        let vw = self.viewport.width.to_f32();
                        let vh = self.viewport.height.to_f32();
                        let margins = |s: &Style| {
                            let r = |v: taffy::LengthPercentageAuto| {
                                v.maybe_resolve(Some(vw), resolve).unwrap_or(0.0)
                            };
                            r(s.margin.top) + r(s.margin.bottom)
                        };
                        // Рамка и отступы по вертикали.
                        let extra = |s: &Style| {
                            let r = |v: taffy::LengthPercentage| {
                                v.maybe_resolve(Some(vw), resolve).unwrap_or(0.0)
                            };
                            r(s.border.top)
                                + r(s.border.bottom)
                                + r(s.padding.top)
                                + r(s.padding.bottom)
                        };
                        // Доступная высота — для всего бокса (`CalculateDefaultBlockSize`).
                        let mut h = if is_body {
                            let html = &self.nodes[parent].style;
                            match html.size.height.maybe_resolve(Some(vh), resolve) {
                                // У `html` задана высота — `body` заполняет её.
                                Some(hh) if html.box_sizing == taffy::BoxSizing::ContentBox => hh,
                                Some(hh) => hh - extra(html),
                                None => vh - margins(html) - extra(html),
                            }
                        } else {
                            vh
                        };
                        h -= margins(&s);
                        if s.box_sizing == taffy::BoxSizing::ContentBox {
                            h -= extra(&s);
                        }
                        let h = h.max(0.0);
                        // Заданный `min-height` — большее из двух.
                        let own = s.min_size.height.maybe_resolve(Some(vh), resolve);
                        s.min_size.height = taffy::LengthPercentageAuto::length(match own {
                            Some(m) => m.max(h),
                            None => h,
                        });
                    }
                }
                // `overflow` не применяется к строчному боксу (CSS Overflow 3 §3), у элемента,
                // определяющего окно, — переходит на окно (§3.3).
                if outer == convert::Outer::Inline || self.viewport_defining == Some(idx) {
                    s.overflow = taffy::Point {
                        x: taffy::Overflow::Visible,
                        y: taffy::Overflow::Visible,
                    };
                }
                level = match outer {
                    convert::Outer::Block => Level::Block,
                    convert::Outer::AtomicInline => Level::Atomic,
                    convert::Outer::Inline => Level::Inline,
                };
                let order = convert::order(&style);
                let cs = style.clone();
                let inline_box = level == Level::Inline;
                let claims = crate::positioned::claims(&style, s.position, inline_box, root);
                let n = self.push(
                    Kind::Element {
                        idx,
                        level,
                        inline_box,
                        cs,
                        pseudo: None,
                    },
                    s,
                    order,
                );
                self.nodes[n].claims = claims;
                self.nodes[n].list = self.tree.is_html_element(idx)
                    && matches!(name, "ol" | "ul" | "menu" | "dir");
                self.nodes[n].replaced = sized;
                self.nodes[n].form = form.take().map(Box::new);
                self.nodes[n].fieldset = fieldset;
                if fieldset {
                    // Сетка внутри `fieldset` — анонимный ящик, подсеткой он не бывает (Blink
                    // `GridItemData`: `node.IsGrid()`).
                    self.nodes[n].style.subgrid = taffy::Point { x: false, y: false };
                }
                if legend {
                    self.nodes[parent].legend = Some(n);
                }
                self.nodes[parent].children.push(n);
                // Части таблицы у корня, плавающих, вынесенных и детей flex/grid
                // блокифицируются (CSS 2.2 §9.7, CSS Display 3 §2.7); таблица остаётся таблицей.
                let role = convert::table_role(&style).filter(|&r| {
                    replaced.is_none() && !flow && r == crate::table::Role::Table
                        || !(root
                            || replaced.is_some()
                            || flow
                            || floats_or_oof
                            || matches!(
                                self.nodes[parent].style.display,
                                Display::Flex | Display::Grid
                            ))
                });
                if let Some(r) = role {
                    self.nodes[n].table = Some(crate::table::part(self.tree, idx, &style, r));
                }
                crate::multicol::attach(self, n);
                self.scrollbars(n, parent, &style, Some(styles));
                n
            }
        };
        let mut p = if target == parent { *prev } else { None };
        if self.depth >= MAX_DEPTH {
            return;
        }
        self.depth += 1;
        let counted = target != parent;
        let columns = usize::from(counted && self.nodes[target].multicol.is_some());
        self.columns += columns;
        let host = crate::pseudo_box::Origin::El(idx);
        if counted {
            let list = crate::pseudo_box::list_item(&style).is_some();
            self.pseudo_ctx.enter(self.tree, styles, host, &style, list);
        }
        // Псевдоэлементы — у хозяина, который может иметь детей (`CanHaveGeneratedChildren`).
        let pseudos = replaced.is_none() && !flow;
        // У замещаемого детей в дереве боксов нет (Blink `LayoutReplaced::CanHaveChildren`).
        let (children, slot) = if replaced.is_some() || hides || fallback.is_some() {
            (Vec::new(), None)
        } else {
            let shown = target == parent
                || level == Level::Inline
                || matches!(self.nodes[target].style.display, Display::Flex | Display::Grid);
            self.slotted_children(idx, shown)
        };
        if let Some(text) = label {
            self.generated(idx, text, label_style.as_ref().unwrap_or(&style), target);
        }
        if let Some(text) = group {
            // `::-internal-optgroup-label` (`html.css`): `padding: 0 2px 1px`, `min-height: 1.2em`.
            let a = self.anonymous(target, Vec::new());
            self.nodes[a].style.padding = taffy::Rect {
                left: taffy::LengthPercentage::length(2.0),
                right: taffy::LengthPercentage::length(2.0),
                top: taffy::LengthPercentage::length(0.0),
                bottom: taffy::LengthPercentage::length(1.0),
            };
            self.nodes[a].style.min_size.height =
                taffy::LengthPercentageAuto::length(1.2 * convert::font_size(&style));
            self.nodes[target].children.push(a);
            self.generated(idx, text, &style, a);
        }
        if pseudos {
            for ps in [untra_style::Pseudo::Marker, untra_style::Pseudo::Before] {
                self.pseudo_box(styles, idx, &style, ps, target, &mut p);
            }
        }
        if let Some(h) = &fallback {
            self.image_fallback_boxes(idx, h, target, &mut p);
        }
        for c in children {
            self.child(styles, c, &style, target, &mut p);
        }
        match slot {
            Some(Slot::Locked(hidden)) => {
                self.details_slot(styles, hidden, &style, target);
                // Слот — блок: пробельный `::after` и текст после него судят по нему, не по `summary`.
                p = Some(Prev::Block);
            }
            Some(Slot::Shown(kids)) => self.shadow_block(styles, idx, kids, &style, target, &mut p),
            None => {}
        }
        if pseudos {
            self.pseudo_box(
                styles,
                idx,
                &style,
                untra_style::Pseudo::After,
                target,
                &mut p,
            );
        }
        if counted {
            self.pseudo_ctx.leave(self.tree, host, &style);
        }
        self.depth -= 1;
        self.columns -= columns;
        if target == parent {
            *prev = p;
            return;
        }
        self.close_box(target, level, floats_or_oof, prev);
    }

    /// Конец бокса элемента `target` после детей: части таблицы, строчный бокс с блочным
    /// ребёнком, анонимные обёртки; `prev` — предыдущий бокс в потоке родителя.
    pub(crate) fn close_box(
        &mut self,
        target: usize,
        mut level: Level,
        floats_or_oof: bool,
        prev: &mut Option<Prev>,
    ) {
        if crate::table::fixup(self, target) {
            if !floats_or_oof {
                *prev = Some(if level == Level::Block {
                    Prev::Block
                } else {
                    Prev::Inline
                });
            }
            return;
        }
        // Блочные дети строчного бокса — элементы его строчного контекста; в колонках бокс
        // становится блочным целиком (приближение, `SPEC.md`).
        if level == Level::Inline
            && self.nodes[target]
                .children
                .iter()
                .any(|&c| self.class(c) == Class::Block)
        {
            if self.columns == 0 {
                self.wrap_blocks_in_inline(target);
            } else {
                level = Level::Block;
                if let Kind::Element { level: l, .. } = &mut self.nodes[target].kind {
                    *l = Level::Block;
                }
            }
        }
        match self.nodes[target].style.display {
            Display::Block | Display::FlowRoot if level != Level::Inline => {
                self.wrap_inline_runs(target)
            }
            Display::Flex | Display::Grid => {
                self.wrap_text_runs(target);
                // CSS Display 3 §5.4: дети flex- и grid-контейнера — в порядке `order`.
                let mut kids = std::mem::take(&mut self.nodes[target].children);
                kids.sort_by_key(|&k| self.nodes[k].order);
                self.nodes[target].children = kids;
            }
            _ => {}
        }
        // Плавающие и вынесенные на соседний пробельный текст не влияют
        // (`AffectsWhitespaceSiblings`).
        if !floats_or_oof {
            *prev = Some(if level == Level::Block {
                Prev::Block
            } else {
                Prev::Inline
            });
        }
    }

    /// Сгенерированный текст элемента `el` — в детей бокса `parent`.
    fn generated(&mut self, el: u32, text: Rc<str>, cs: &Arc<ComputedStyle>, parent: usize) {
        let n = self.push(
            Kind::Text {
                src: TextSrc::Generated { el, part: Part::OWN, text },
                cs: cs.clone(),
            },
            convert::text_style(cs),
            0,
        );
        self.nodes[parent].children.push(n);
    }

    /// Полосы прокрутки бокса `n`, если он контейнер прокрутки; у самой таблицы их не бывает
    /// (`StyleAdjuster::AdjustOverflow` оставляет ей только `hidden`). `styles` — `None` у
    /// псевдоэлемента: своих полос (`::-webkit-scrollbar`) у него нет.
    pub(crate) fn scrollbars(&mut self, n: usize, parent: usize, style: &ComputedStyle, styles: Option<&mut Styles>) {
        let flex_item = {
            let p = &self.nodes[parent].style;
            (p.display == Display::Flex).then(|| convert::is_row(p.flex_direction))
        };
        let node = &mut self.nodes[n];
        if !node.is_scroll_container()
            || node.table.as_deref().is_some_and(|t| t.role == crate::table::Role::Table)
        {
            return;
        }
        let mode = convert::scrollbar_modes(style);
        let mut own = match (styles, &node.kind) {
            (Some(styles), &Kind::Element { idx, pseudo: None, .. }) => Some((styles, idx)),
            _ => None,
        };
        let custom = own.as_mut().is_some_and(|(styles, idx)| scrollbar::custom(self.tree, styles, *idx));
        node.bars = if custom {
            let resizer = !node.fieldset && convert::has_resizer(style);
            Some(Bars::new_custom(mode, style, resizer))
        } else {
            Bars::new(mode, style, scrollbar::theme(style, self.tree.scrollbars()))
        };
        if let (Some(b), Some((styles, idx))) = (&mut node.bars, own) {
            let restyled = styles.restyled(idx);
            b.begin(self.tree, styles, idx, self.hint.elements.get(&idx), restyled);
        }
        if let Some(b) = &mut node.bars {
            b.apply(&mut node.style);
            b.reserve_start(&mut node.style, flex_item);
        }
    }

    /// Раскладка с полосами: появилась или исчезла полоса `auto`, у своей сменилась толщина —
    /// раскладка заново (Blink `BlockNode::FinishLayout`). Коробка, у которой полоса появилась или
    /// исчезла, своих полос больше не убирает (`FreezeScrollbarsRootScope`), её потомки решают
    /// заново.
    pub fn settle(&mut self, styles: &mut Styles, viewport: Viewport) {
        /// Предел проходов: после первых `REMOVE` полосы только добавляются.
        const PASSES: usize = 16;
        const REMOVE: usize = 8;
        let mut pins: Vec<Pin> = Vec::new();
        self.compute(viewport);
        for pass in 0..PASSES {
            let mut changed = Vec::new();
            let mut switched = Vec::new();
            let mut pinned = Vec::new();
            for n in 0..self.nodes.len() {
                let node = &self.nodes[n];
                let Some(mut bars) = node.bars.filter(Bars::follows_layout) else {
                    continue;
                };
                let before = bars;
                let l = &node.layout;
                // Полосы физические, раскладка — в логических осях родителя, содержимое — своих.
                let client = node.outer_frame().size(Size {
                    width: l.size.width - l.border.left - l.border.right - l.scrollbar_size.width,
                    height: l.size.height
                        - l.border.top
                        - l.border.bottom
                        - l.scrollbar_size.height,
                });
                let (x, y) = crate::reach(self, n, &node.logical_area(), Frame::Horizontal);
                let reach = node.frame.size(Size { width: x, height: y });
                // Место `both-edges` уже в рамке Taffy.
                let falls = pass < REMOVE;
                if bars.update(client, (reach.width, reach.height), falls, falls) {
                    if let (true, &Kind::Element { idx, .. }) = (bars.custom, &node.kind) {
                        bars.refresh(self.tree, styles, idx, &before);
                    }
                    if !bars.differs(&before) {
                        self.nodes[n].bars = Some(bars);
                        continue;
                    }
                    bars.hold_appeared(&before);
                    if bars.on() != before.on() {
                        switched.push(n);
                    }
                    let horizontal = !node.frame.vertical() && !node.outer_frame().vertical();
                    let hold = (horizontal && bars.vertical_appeared(&before))
                        .then(|| scrollbar::hold(self, &self.parent, n))
                        .flatten()
                        .filter(|_| pins.iter().all(|p| p.node != n));
                    let node = &mut self.nodes[n];
                    node.apply_bars(&bars);
                    node.bars = Some(bars);
                    if let Some(hold) = hold {
                        let l = node.layout;
                        pinned.push(Pin::new(n, hold, &mut node.style, &l));
                    }
                    changed.push(n);
                }
            }
            // Горизонтальная полоса решена в прежней ширине: элемент flex-строки её отпускает.
            let mut stale = changed.clone();
            pins.retain(|p| {
                let keep = p.hold == Hold::Track;
                if !keep {
                    p.release(&mut self.nodes[p.node].style);
                    stale.push(p.node);
                }
                keep
            });
            pins.extend(pinned);
            if stale.is_empty() {
                return;
            }
            // Ранг 2 — у предка появилась полоса: `enabled` держится (`FreezeScrollbarsScope`), кроме `switched`.
            let mut inner: Vec<(usize, u8)> = Vec::new();
            for &n in &changed {
                let hold = self.nodes[n].bars.is_some_and(|b| b.held.x || b.held.y);
                inner.extend(self.nodes[n].children.iter().map(|&c| (c, 1 + u8::from(hold))));
            }
            let mut seen = vec![0; self.nodes.len()];
            for &n in &switched {
                if let Some(b) = &mut self.nodes[n].bars {
                    b.frozen = true;
                }
            }
            while let Some((n, rank)) = inner.pop() {
                if seen[n] >= rank {
                    continue;
                }
                seen[n] = rank;
                if let (false, Some(b)) = (rank == 2 && switched.contains(&n), &mut self.nodes[n].bars) {
                    b.frozen = false;
                    b.held = taffy::Point { x: rank == 2, y: rank == 2 };
                }
                inner.extend(self.nodes[n].children.iter().map(|&c| (c, rank)));
            }
            self.invalidate(&stale);
            self.compute(viewport);
        }
    }

    /// Нужен ли бокс тексту (Blink `Text::TextLayoutObjectIsNeeded`): непробельному — да;
    /// пробельному — по контейнеру `parent` и предыдущему боксу в потоке.
    fn text_needed(
        &self,
        text: &str,
        cs: &ComputedStyle,
        parent: usize,
        prev: Option<Prev>,
    ) -> bool {
        if text.is_empty() {
            return false;
        }
        if !text.chars().all(is_ws) {
            return true;
        }
        let breaks = convert::white_space_collapse(cs).preserves_breaks();
        // `CanHaveWhitespaceChildren`: у flex- и grid-контейнера и у частей таблицы, кроме ячейки
        // и подписи, — только после текста.
        if matches!(
            self.nodes[parent].style.display,
            Display::Flex | Display::Grid
        ) || self.nodes[parent].table.as_deref().is_some_and(|t| {
            !matches!(
                t.role,
                crate::table::Role::Cell | crate::table::Role::Caption
            )
        }) {
            return matches!(prev, Some(Prev::Text { ends_ws }) if breaks || !ends_ws);
        }
        if breaks {
            return true;
        }
        match prev {
            None => matches!(
                self.nodes[parent].kind,
                Kind::Element {
                    level: Level::Inline,
                    ..
                }
            ),
            Some(Prev::Text { ends_ws }) => !ends_ws,
            Some(Prev::Inline) => true,
            Some(Prev::Block) => false,
        }
    }

    fn class(&self, c: usize) -> Class {
        let node = &self.nodes[c];
        if self.is_out_of_flow(c) || node.style.float != taffy::Float::None {
            return Class::FloatOrOof;
        }
        if self.inline_level(c) {
            Class::Inline
        } else {
            Class::Block
        }
    }

    /// Строчный уровень: текст, `br`/`wbr`, строчный и атомарный строчный боксы.
    pub fn inline_level(&self, c: usize) -> bool {
        matches!(
            self.nodes[c].kind,
            Kind::Text { .. }
                | Kind::Break { .. }
                | Kind::Element {
                    level: Level::Atomic | Level::Inline,
                    ..
                }
        )
    }

    /// Дети, из которых строятся боксы, и дети блочной обёртки из тени UA. У HTML `details` в слоте
    /// содержимого всё, кроме первого `summary`-ребёнка (Blink `html_details_element.cc:77-100`,
    /// `ManuallyAssignSlots` `:131-146`, `:215`); бокс слота есть всегда (`:92-99`), у закрытого —
    /// с `content-visibility: hidden`: содержимое раскладывается, но размера не даёт. У `marquee`
    /// все дети — в `div` (`HTMLMarqueeElement::DidAddUserAgentShadowRoot`). `shown` — у самого
    /// элемента бокс строчный, flex, grid или его нет: тогда показанная обёртка строится. У блочного
    /// и табличного открытого `details` её нет, хотя она отличима (`SPEC.md`, долг).
    fn slotted_children(&self, idx: u32, shown: bool) -> (Vec<Child>, Option<Slot>) {
        let kids: Vec<Child> = self.tree.children(idx).collect();
        let name = if self.tree.is_html_element(idx) { self.tree.local_name(idx) } else { "" };
        let closed = name == "details" && self.tree.attribute(idx, "open").is_none();
        if !(closed || shown && matches!(name, "details" | "marquee")) {
            return (kids, None);
        }
        let is_summary = |c: &Child| {
            matches!(c, Child::Element(e) if self.tree.is_html_element(*e)
                && self.tree.local_name(*e) == "summary")
        };
        let first = kids.iter().position(is_summary).filter(|_| name == "details");
        let shown = first.map(|i| vec![kids[i]]).unwrap_or_default();
        let rest = kids
            .into_iter()
            .enumerate()
            .filter(|(i, _)| Some(*i) != first)
            .map(|(_, c)| c)
            .collect();
        (shown, Some(if closed { Slot::Locked(rest) } else { Slot::Shown(rest) }))
    }

    /// Показанная блочная обёртка детей `kids` из тени элемента `idx` со стилем `style`: внутри
    /// ruby — `inline-block`, как любой блок в потоке (`style`, `ShouldBeInlinified`), поэтому
    /// плавающие остаются в ней, а не в колонке.
    fn shadow_block(
        &mut self,
        styles: &mut Styles,
        idx: u32,
        kids: Vec<Child>,
        style: &Arc<ComputedStyle>,
        target: usize,
        prev: &mut Option<Prev>,
    ) {
        let mut s = ComputedStyle::inherit_from(style);
        let inlinified = style.inlinifies_children();
        let display = if inlinified { ValueId::InlineBlock } else { ValueId::Block };
        s.set(PropertyId::Display, Value::Ident(display));
        let s = Arc::new(s);
        let Some((n, level, floats)) = self.synthetic(idx, &s, false, target) else {
            return;
        };
        let mut p = None;
        for c in kids {
            self.child(styles, c, &s, n, &mut p);
        }
        self.close_box(n, level, floats, prev);
    }

    /// Ребёнок `c` бокса `target` (стиль хозяина `style`): элемент или текстовый узел.
    fn child(
        &mut self,
        styles: &mut Styles,
        c: Child,
        style: &Arc<ComputedStyle>,
        target: usize,
        p: &mut Option<Prev>,
    ) {
        match c {
            Child::Element(e) => self.element(styles, e, target, false, p),
            Child::Text(id) => {
                let text = self.tree.text(id);
                if !self.text_needed(text, style, target, *p) {
                    return;
                }
                let ends_ws = text.ends_with(is_ws);
                let n = self.push(
                    Kind::Text {
                        src: TextSrc::Node(id),
                        cs: style.clone(),
                    },
                    convert::text_style(style),
                    0,
                );
                self.nodes[target].children.push(n);
                *p = Some(Prev::Text { ends_ws });
            }
        }
    }

    /// Слот содержимого закрытого `details` (`content-visibility: hidden`): блок со своим
    /// контекстом форматирования, высотой 0 (сдерживание размера) и обрезкой (paint containment);
    /// дети разложены внутри обычным потоком, в высоту `details` и переполнение не входят.
    fn details_slot(
        &mut self,
        styles: &mut Styles,
        hidden: Vec<Child>,
        style: &Arc<ComputedStyle>,
        target: usize,
    ) {
        let slot = self.anonymous(target, Vec::new());
        let s = &mut self.nodes[slot].style;
        s.display = Display::FlowRoot;
        // `content-visibility: hidden` — сдерживание `layout paint size` (style в Taffy нет).
        s.contain = taffy::Contain::LAYOUT | taffy::Contain::PAINT;
        s.size.height = taffy::Dimension::length(0.0);
        s.overflow = taffy::Point {
            x: taffy::Overflow::Clip,
            y: taffy::Overflow::Clip,
        };
        // Сдерживание раскладки и отрисовки: слот — содержащий блок для `absolute` и `fixed`
        // потомков.
        self.nodes[slot].claims = taffy::ContainingBlockClaims {
            absolute: true,
            fixed: true,
        };
        self.nodes[slot].locked = true;
        self.nodes[target].children.push(slot);
        let mut sp = None;
        for c in hidden {
            self.child(styles, c, style, slot, &mut sp);
        }
        self.wrap_inline_runs(slot);
    }

    fn anonymous(&mut self, parent: usize, children: Vec<usize>) -> usize {
        let cs = match &self.nodes[parent].kind {
            Kind::Element { cs, .. } | Kind::Anonymous { cs } => cs.clone(),
            _ => unreachable!("анонимный блок только в блоке элемента"),
        };
        let style = Style {
            display: Display::Block,
            direction: self.nodes[parent].style.direction,
            ..Style::DEFAULT
        };
        let a = self.push(Kind::Anonymous { cs }, style, 0);
        self.nodes[a].children = children;
        a
    }

    /// Блочные дети строчного бокса `n` — в анонимных блоках, подряд идущие — в одном (Blink
    /// `LayoutInline::AddChildAsBlockInInline`); обёртка — элемент строчного контекста
    /// (`inline.rs`, `Ty::Block`).
    fn wrap_blocks_in_inline(&mut self, n: usize) {
        let kids = std::mem::take(&mut self.nodes[n].children);
        let text_align = self.nodes[n].style.text_align;
        let mut out = Vec::with_capacity(kids.len());
        let mut run: Option<usize> = None;
        for c in kids {
            if self.class(c) != Class::Block {
                run = None;
                out.push(c);
            } else if let Some(a) = run {
                self.nodes[a].children.push(c);
            } else {
                let a = self.anonymous(n, vec![c]);
                self.nodes[a].style.text_align = text_align;
                run = Some(a);
                out.push(a);
            }
        }
        self.nodes[n].children = out;
    }

    /// Дети блочного контейнера — либо все строчного уровня, либо все блочного: строчные
    /// заворачиваются в анонимные блоки (CSS 2 §9.2.1.1) как при поочерёдной вставке Blink
    /// (`LayoutBlockFlow::AddChild`, `MakeChildrenNonInline`, `GetInlineRun`).
    pub(crate) fn wrap_inline_runs(&mut self, n: usize) {
        let kids = std::mem::take(&mut self.nodes[n].children);
        let mut out: Vec<usize> = Vec::new();
        let mut inline_mode = true;
        for c in kids {
            let class = self.class(c);
            if inline_mode {
                if class == Class::Block {
                    // `GetInlineRun`: плавающие и вынесенные без строчных не заворачиваются.
                    if out.iter().any(|&k| self.class(k) == Class::Inline) {
                        let run = std::mem::take(&mut out);
                        out.push(self.anonymous(n, run));
                    }
                    inline_mode = false;
                }
                out.push(c);
                continue;
            }
            match out.last() {
                _ if class == Class::Block => out.push(c),
                Some(&last)
                    if matches!(self.nodes[last].kind, Kind::Anonymous { .. })
                        && self.nodes[last].table.is_none() =>
                {
                    self.nodes[last].children.push(c)
                }
                _ if class == Class::Inline => {
                    // `ReparentPrecedingFloatingOrOutOfFlow`: ровно один предшествующий
                    // плавающий или вынесенный сосед уходит в начало нового анонимного блока.
                    let mut run = vec![c];
                    if let Some(&p) = out.last()
                        && self.class(p) == Class::FloatOrOof
                    {
                        out.pop();
                        run.insert(0, p);
                    }
                    let a = self.anonymous(n, run);
                    out.push(a);
                }
                _ => out.push(c),
            }
        }
        self.nodes[n].children = out;
    }

    /// Текст в flex- и grid-контейнере — в анонимном блоке (CSS Flexbox 1 §4, CSS Grid 1 §6).
    fn wrap_text_runs(&mut self, n: usize) {
        let kids = std::mem::take(&mut self.nodes[n].children);
        let mut out: Vec<usize> = Vec::new();
        let mut run: Vec<usize> = Vec::new();
        for c in kids {
            if matches!(self.nodes[c].kind, Kind::Text { .. } | Kind::Break { .. }) {
                run.push(c);
                continue;
            }
            if !run.is_empty() {
                let r = std::mem::take(&mut run);
                out.push(self.anonymous(n, r));
            }
            out.push(c);
        }
        if !run.is_empty() {
            out.push(self.anonymous(n, run));
        }
        self.nodes[n].children = out;
    }

    pub fn compute(&mut self, viewport: Viewport) {
        // В осях окна: по этому размеру Taffy ставит вынесенных к окну.
        let (width, height) = if self.nodes[VIEW].frame.vertical() {
            (viewport.height, viewport.width)
        } else {
            (viewport.width, viewport.height)
        };
        let space = Size {
            width: AvailableSpace::Definite(width.to_f32()),
            height: AvailableSpace::Definite(height.to_f32()),
        };
        // Сдвиг `position: relative` Taffy применяет внутри каждого алгоритма (block, flex, grid,
        // с основой процентов по его правилам); исходное место рамки — из прохода без сдвигов,
        // чтобы вычесть ровно то, что применил Taffy. Нужно оно только `reach` — для прямых детей
        // окна и контейнеров прокрутки, — поэтому проход ленивый: только если такой ребёнок
        // сдвинут (`top: 0` и подобное сдвигом не считается).
        let shifted = |n: &Node| {
            n.style.position == taffy::Position::Relative && {
                let i = n.style.inset;
                [i.left, i.right, i.top, i.bottom]
                    .into_iter()
                    .any(may_shift)
            }
        };
        let needed = self.nodes.iter().enumerate().any(|(n, node)| {
            let o = node.style.overflow;
            (n == VIEW || o.x.is_scroll_container() || o.y.is_scroll_container())
                && node
                    .children
                    .iter()
                    .any(|&c| !self.is_out_of_flow(c) && shifted(&self.nodes[c]))
        });
        self.analyze();
        let mut flow = None;
        if needed {
            // Сдвиг применяет родитель: своя раскладка сдвинутого бокса от него не зависит.
            let moved: Vec<usize> = (0..self.nodes.len())
                .filter(|&n| shifted(&self.nodes[n]))
                .collect();
            let auto = taffy::LengthPercentageAuto::auto();
            let saved: Vec<_> = moved
                .iter()
                .map(|&n| {
                    let none = taffy::Rect {
                        left: auto,
                        right: auto,
                        top: auto,
                        bottom: auto,
                    };
                    std::mem::replace(&mut self.nodes[n].style.inset, none)
                })
                .collect();
            self.invalidate(&moved);
            self.pass(space);
            flow = Some(
                self.nodes
                    .iter()
                    .map(|n| n.layout.location)
                    .collect::<Vec<_>>(),
            );
            for (&n, inset) in moved.iter().zip(saved) {
                self.nodes[n].style.inset = inset;
            }
            self.invalidate(&moved);
        }
        crate::counts::add(|c| c.computes += 1);
        self.pass(space);
        for (i, n) in self.nodes.iter_mut().enumerate() {
            n.flow_location = flow.as_ref().map_or(n.layout.location, |f| f[i]);
        }
    }

    /// Перед новым проходом после смены стиля боксов `changed`: сбрасываются запомненные
    /// раскладки их и предков ([`Self::dirty`]). В вертикальном режиме письма — все: корень режима
    /// отвечает мимо кэша, со стилем и запасным размером из `boundary`. Пример, где точного
    /// сброса мало, не найден (SPEC, «Не доказано»).
    fn invalidate(&mut self, changed: &[usize]) {
        let vertical = |n: &Node| n.frame.vertical() || n.boundary.is_some();
        if self.nodes.iter().any(vertical) {
            self.reset_caches();
            return;
        }
        for &n in changed {
            self.dirty(n);
        }
    }

    /// Проход раскладки от окна по дереву с запомненными раскладками.
    fn pass(&mut self, space: Size<AvailableSpace>) {
        self.start_pass();
        let t = untra_gfx::stages::span(untra_gfx::stages::Stage::Flow);
        compute_root_layout(self, NodeId::from(VIEW), space);
        drop(t);
        // Вынесенных к окну Taffy размещает после раскладки окна: на неё они не влияют.
        let view = &mut self.nodes[VIEW];
        view.stored = view.performs;
    }

    /// Перед проходом: какие запомненные раскладки зависят от данных вне ключа кэша Taffy
    /// (`unkeyed`). Данные идут от контейнера, поэтому сбрасывает их он, раскладываясь заново
    /// ([`Self::forget_unkeyed`]); ответил из кэша — данные прежние.
    /// - Плавающие: участники их блочного контекста. Бокс со своим контекстом получает место
    ///   между плавающими входом и не сбрасывается.
    fn start_pass(&mut self) {
        if crate::counts::full_reset() {
            self.reset_caches();
        }
        let mut unkeyed = std::mem::take(&mut self.unkeyed);
        unkeyed.clear();
        let mut roots = std::collections::BTreeSet::new();
        for (n, node) in self.nodes.iter().enumerate().skip(1) {
            if node.style.float != taffy::Float::None {
                roots.insert(self.float_root(n));
            }
        }
        for a in roots {
            unkeyed.extend(self.participants(a).into_iter().map(|k| (a, k)));
        }
        unkeyed.sort_unstable();
        self.unkeyed = unkeyed;
    }

    /// Участвует ли бокс `n` в блочном контексте снаружи: места плавающих ему — не вход.
    fn joins_outer(&self, n: usize) -> bool {
        !self.independent(n) || matches!(self.nodes[n].kind, Kind::Element { level: Level::Inline, .. })
    }

    /// Корень блочного контекста, в котором стоит бокс `n`.
    fn float_root(&self, n: usize) -> usize {
        let mut a = self.parent[n];
        while self.joins_outer(a) {
            a = self.parent[a];
        }
        a
    }

    /// Потомки корня блочного контекста `a`, которые в нём участвуют.
    fn participants(&self, a: usize) -> Vec<usize> {
        let mut out = Vec::new();
        let mut stack = self.nodes[a].children.clone();
        while let Some(k) = stack.pop() {
            if self.joins_outer(k) {
                out.push(k);
                stack.extend(&self.nodes[k].children);
            }
        }
        out
    }

    /// Наименьший размер элемента flex с `aspect-ratio`, который на время раскладки ставит контейнер
    /// (`flex::compute`), — часть ключа запомненных раскладок элемента. Сбрасывать их нельзя: на
    /// каждом уровне вложенности число вычислений удваивалось бы.
    pub(crate) fn key_flex_min(&mut self, n: usize, min: Option<f32>) {
        self.nodes[n].cache.set_outer_key(min);
    }

    pub(crate) fn flex_min_key(&self, n: usize) -> u32 {
        self.nodes[n].cache.outer_key()
    }

    /// Бокс `n` раскладывается без кэша: сброс раскладок потомков, зависящих от него помимо своего
    /// входа ([`Self::start_pass`]). Каждый раз, а не раз за проход: раскладки контейнера одного
    /// прохода отличаются шириной, а с ней — местами плавающих.
    fn forget_unkeyed(&mut self, n: usize) {
        let from = self.unkeyed.partition_point(|&(a, ..)| a < n);
        for i in from..self.unkeyed.len() {
            let (a, k) = self.unkeyed[i];
            if a != n {
                break;
            }
            self.nodes[k].forget();
        }
    }

    /// Сброс всех запомненных раскладок: другое окно, вертикальный режим письма. Элементы строчных контекстов
    /// (`prepared`) остаются: они от стилей и текста, не от размеров (Blink `InlineNodeData`
    /// живёт до `NeedsCollectInlines`, смена ширины его не сбрасывает).
    fn reset_caches(&mut self) {
        for n in &mut self.nodes {
            n.forget();
            // Родитель отдаёт дорожки заново, если он ещё сетка.
            n.subgrid = None;
        }
    }

    /// Замер блочного контейнера `n` с известной шириной (высота по содержимому) выполняется его
    /// раскладкой, и её результат годится итоговой раскладке с той же шириной (Blink
    /// `FlexLayoutAlgorithm::BuildSpaceForLayout`, слот `kMeasure`, и `LayoutBox::SetCachedLayoutResult`,
    /// layout_box.cc:2512-2525: «when setting the "measure" result we also set the "layout"
    /// result»). Так меряют элементы flex и grid: без этого всё поддерево раскладывается дважды.
    /// Только независимый контекст (поля не схлопываются, нет внешних плавающих) и только если
    /// потомкам не важна определённая высота бокса ([`Self::analyze`]).
    fn measure_by_layout(&self, n: usize, i: &LayoutInput) -> bool {
        if i.run_mode != RunMode::ComputeSize
            || i.axis == taffy::RequestedAxis::Horizontal
            || i.known_dimensions.width.is_none()
            || i.known_dimensions.height.is_some()
            || i.vertical_margins_are_collapsible != taffy::Line::FALSE
        {
            return false;
        }
        let node = &self.nodes[n];
        let plain = matches!(node.kind, Kind::Element { .. } | Kind::Anonymous { .. })
            && matches!(node.style.display, Display::Block | Display::FlowRoot)
            && node.replaced.is_none()
            && node.form.is_none()
            && node.table.is_none()
            && node.legend.is_none()
            && !node.fieldset
            && node.multicol.is_none()
            && node.boundary.is_none()
            && !node.locked;
        plain && self.height_dep.get(n) == Some(&false)
    }

    /// Итоговая раскладка `n` по замеру раскладкой ([`Self::measure_by_layout`]): та же ширина и
    /// режим, высота — замеренная, и с тех пор в поддереве ничего не раскладывалось заново
    /// (потомки разложены под этот результат). Основа процентов по высоте важна, только если от
    /// неё зависит высота самого бокса.
    fn measured_layout(&self, n: usize, i: &LayoutInput) -> Option<LayoutOutput> {
        let out = self.measured_for(n, i)?;
        let hit = i.run_mode == RunMode::PerformLayout
            && i.known_dimensions.height.map(f32::to_bits) == Some(out.size.height.to_bits());
        hit.then(|| out.clone())
    }

    /// Раскладка из замера раскладкой, годная для входа `i` без высоты: та же ширина, основа
    /// процентов (по высоте — если от неё зависит высота бокса) и схлопывание полей, режим
    /// размера тот же или не важен (у бокса нет своих размеров, `min-*`, `max-*` и
    /// `aspect-ratio`), и с тех пор в поддереве ничего не раскладывалось. Доступное место не
    /// важно: ширина известна, детям блок отдаёт доступную высоту `max-content`.
    fn measured_for(&self, n: usize, i: &LayoutInput) -> Option<&LayoutOutput> {
        let node = &self.nodes[n];
        let m = node.measured.as_deref()?;
        let same = |a: Option<f32>, b: Option<f32>| a.map(f32::to_bits) == b.map(f32::to_bits);
        let s = &node.style;
        let auto = |v: taffy::Size<taffy::LengthPercentageAuto>| {
            v.width.is_auto() && v.height.is_auto()
        };
        let free = s.size.width.is_auto()
            && s.size.height.is_auto()
            && auto(s.min_size)
            && auto(s.max_size)
            && s.aspect_ratio.is_none();
        let hit = m.performs == node.performs
            && m.flex_min == node.cache.outer_key()
            && same(i.known_dimensions.width, m.input.known_dimensions.width)
            && i.known_dimensions_are_definite.width == m.input.known_dimensions_are_definite.width
            && same(i.parent_size.width, m.input.parent_size.width)
            && (same(i.parent_size.height, m.input.parent_size.height)
                || !(relative_dim(s.size.height)
                    || relative_lpa(s.min_size.height)
                    || relative_lpa(s.max_size.height)))
            && (i.sizing_mode == m.input.sizing_mode || free)
            && i.vertical_margins_are_collapsible == m.input.vertical_margins_are_collapsible;
        hit.then_some(&m.out)
    }

    /// Разбор дерева перед первым проходом: родители боксов (счёт раскладок поддерева,
    /// `Node::performs`) и зависит ли раскладка потомков `n` от того, определена ли его высота:
    /// у ребёнка в потоке высота, наименьшая или наибольшая высота, сдвиг по вертикали или
    /// основа flex-столбца — не длина и не `auto` (проценты, `calc()`, ключевые слова размера;
    /// Blink `DependsOnPercentageBlockSize`), или у ребёнка с высотой не длиной зависит его
    /// содержимое. Вынесенные дети не в счёт: их содержащий блок — бокс того же размера или выше
    /// по дереву. Вертикальный режим письма — всегда зависит. Считается до первого прохода
    /// (проход без сдвигов `relative` меняет `inset`).
    fn analyze(&mut self) {
        if !self.height_dep.is_empty() {
            return;
        }
        let mut parent = vec![VIEW; self.nodes.len()];
        let mut dep = vec![false; self.nodes.len()];
        let mut width_only = vec![false; self.nodes.len()];
        let mut stack = vec![(VIEW, false)];
        while let Some((k, done)) = stack.pop() {
            if !done {
                stack.push((k, true));
                for &c in &self.nodes[k].children {
                    parent[c] = k;
                    stack.push((c, false));
                }
                continue;
            }
            width_only[k] = height_keeps_width(&self.nodes[k])
                && self.nodes[k].children.iter().all(|&c| width_only[c]);
            let p = &self.nodes[k].style;
            let column = p.display == Display::Flex && !convert::is_row(p.flex_direction);
            dep[k] = self.nodes[k].children.iter().any(|&c| {
                let node = &self.nodes[c];
                let s = &node.style;
                if s.position.is_out_of_flow() {
                    return false;
                }
                let own = node.frame.vertical()
                    || node.boundary.is_some()
                    || percent_height(node)
                    || column && relative_dim(s.flex_basis)
                    || relative_lpa(s.inset.top)
                    || relative_lpa(s.inset.bottom);
                own || !matches!(s.size.height.expand(), taffy::ExpandedDimension::Length(_))
                    && dep[c]
            });
        }
        for n in 1..self.nodes.len() {
            if !percent_height(&self.nodes[n]) {
                continue;
            }
            // Через анонимные и строчные предки основа проходит как есть.
            let mut k = n;
            loop {
                self.nodes[k].cache.key_parent_height();
                k = parent[k];
                if !matches!(
                    self.nodes[k].kind,
                    Kind::Anonymous { .. } | Kind::Element { level: Level::Inline, .. }
                ) {
                    break;
                }
            }
        }
        self.parent = parent;
        self.height_dep = dep;
        self.width_only = width_only;
    }

    /// Раскладка бокса `n` без кэша: счёт раскладок его поддерева и всех предков растёт, их
    /// запомненные раскладки потомков больше не годятся ([`Self::measured_layout`], кэш Taffy).
    pub(crate) fn count_perform(&mut self, n: usize) {
        crate::counts::add(|c| c.performs += 1);
        let mut a = n;
        loop {
            self.nodes[a].performs = self.nodes[a].performs.wrapping_add(1);
            if a == VIEW || self.parent.is_empty() {
                break;
            }
            a = self.parent[a];
        }
    }

    pub fn is_out_of_flow(&self, n: usize) -> bool {
        self.nodes[n].style.position.is_out_of_flow()
    }

    pub fn compute_node(
        &mut self,
        id: NodeId,
        inputs: LayoutInput,
        block_ctx: Option<&mut taffy::BlockContext<'_>>,
    ) -> LayoutOutput {
        if inputs.run_mode == RunMode::PerformHiddenLayout {
            return compute_hidden_layout(self, id);
        }
        if self.nodes[usize::from(id)].boundary.is_some() {
            return crate::writing_mode::compute(self, id, inputs);
        }
        let inputs = snap_input(inputs);
        // Сдерживание размера слота `details`: собственная ширина содержимого — 0 (замер без
        // известной ширины: min-/max-content и ширина по содержимому), закрытый `details` не
        // шире `summary` (Blink `ShouldApplyInlineSizeContainment`).
        if self.nodes[usize::from(id)].locked
            && inputs.run_mode == RunMode::ComputeSize
            && inputs.known_dimensions.width.is_none()
        {
            return LayoutOutput::from_outer_size(taffy::Size {
                width: 0.0,
                height: inputs.known_dimensions.height.unwrap_or(0.0),
            });
        }
        // Без кэша: размер зависит и от ширины flex-контейнера (`flex_width`), в ключе её нет.
        let node = &self.nodes[usize::from(id)];
        if let Some(r) = &node.replaced {
            return snap_output(crate::replaced::compute(r, &node.style, &inputs));
        }
        let n = usize::from(id);
        if block_ctx.is_none() && self.measure_by_layout(n, &inputs) {
            if let Some(out) = self.nodes[n].cache.get(&inputs) {
                return out;
            }
            if let Some(out) = self.measured_for(n, &inputs) {
                // Тот же замер с другим доступным местом или режимом размера (flex-колонка:
                // основа и автоматический наименьший размер).
                let size = LayoutOutput {
                    oof_candidates: taffy::OofCandidates::new(),
                    ..out.clone()
                };
                crate::counts::add(|c| c.measured_hits += 1);
                self.nodes[n].cache.store(&inputs, size.clone());
                return size;
            }
            let perform = LayoutInput {
                run_mode: RunMode::PerformLayout,
                axis: taffy::RequestedAxis::Both,
                ..inputs
            };
            let out = self.compute_node(id, perform, None);
            crate::counts::add(|c| c.measures_by_layout += 1);
            // Вынесенные потомки — дело итоговой раскладки, замер их не поднимает.
            let size = LayoutOutput {
                oof_candidates: taffy::OofCandidates::new(),
                ..out.clone()
            };
            let node = &mut self.nodes[n];
            node.measured = Some(Box::new(Measured {
                input: perform,
                out,
                performs: node.performs,
                flex_min: node.cache.outer_key(),
            }));
            node.cache.store(&inputs, size.clone());
            return size;
        }
        if block_ctx.is_none()
            && let Some(out) = self.measured_layout(n, &inputs)
        {
            crate::counts::add(|c| c.measured_hits += 1);
            self.nodes[n].end_margin = out.bottom_margin;
            self.nodes[n].baselines = out.baselines;
            return out;
        }
        let out = compute_cached_layout(self, id, inputs, |t, id, inputs| {
            let n = usize::from(id);
            crate::counts::add(|c| c.uncached += 1);
            t.forget_unkeyed(n);
            if inputs.run_mode == RunMode::PerformLayout {
                t.count_perform(n);
            }
            let mut out = match t.nodes[n].legend {
                Some(l) if t.nodes[n].style.display != Display::None => {
                    crate::fieldset::compute(t, n, l, inputs)
                }
                _ => t.contents(n, inputs, block_ctx),
            };
            if inputs.run_mode == RunMode::PerformLayout {
                crate::table::finalize_cell(t, n, &mut out);
                if let Some(shift) = t.button_shift(n, inputs, &out) {
                    // Замер идёт без высоты кнопки — раскладка заново.
                    out = if t.nodes[n].ifc {
                        t.ifc(n, inputs, None)
                    } else {
                        t.block(n, inputs, None)
                    };
                    crate::table::move_content(t, n, &mut out, shift);
                }
                crate::positioned::layout_oof(t, id, &mut out);
            }
            // Сдерживание раскладки: базовых линий у бокса нет, кроме ячейки таблицы (Blink
            // `PhysicalBoxFragment`, `allow_baseline`, physical_box_fragment.cc:442) — алгоритмы,
            // кроме блочного Taffy, свои базовые линии ставят сами (`block_last_baseline`, `ifc`).
            let node = &t.nodes[n];
            if node.style.contain.suppresses_baseline()
                && !node.table.as_deref().is_some_and(|p| p.role == crate::table::Role::Cell)
            {
                out.baselines = taffy::Baselines::NONE;
            }
            snap_output(out)
        });
        if inputs.run_mode == RunMode::PerformLayout {
            self.nodes[usize::from(id)].end_margin = out.bottom_margin;
            self.nodes[usize::from(id)].baselines = out.baselines;
        }
        out
    }

    /// Раскладка содержимого бокса `n` по его `display`.
    pub(crate) fn contents(
        &mut self,
        n: usize,
        inputs: LayoutInput,
        block_ctx: Option<&mut taffy::BlockContext<'_>>,
    ) -> LayoutOutput {
        let t = self;
        let id = NodeId::from(n);
        let has_children = !t.nodes[n].children.is_empty();
        let display = t.nodes[n].style.display;
        let table = t.nodes[n]
            .table
            .as_deref()
            .is_some_and(|p| p.role == crate::table::Role::Table);
        let form = t.nodes[n].form.as_deref();
        let leaf = form.is_some_and(Form::is_leaf);
        let boxed = form.is_some_and(|f| {
            matches!(f.control, Control::TextArea { .. } | Control::List { .. })
        });
        match (display, has_children) {
            (Display::None, _) => compute_hidden_layout(t, id),
            _ if leaf => t.form_leaf(n, inputs),
            _ if boxed => t.form_box(n, inputs),
            _ if table => crate::table::compute(t, n, inputs),
            (_, true) if t.nodes[n].multicol.is_some() => crate::multicol::compute(t, n, inputs),
            (Display::Block, true) if t.nodes[n].ifc => t.ifc(n, inputs, block_ctx),
            (Display::FlowRoot, true) if t.nodes[n].ifc => t.ifc(n, inputs, None),
            (Display::Block | Display::FlowRoot, true) => t.block(n, inputs, block_ctx),
            // Пустой flex/grid-контейнер — тоже контейнер: явные дорожки сетки задают
            // размер и без элементов (Blink `GridLayoutAlgorithm` у пустой сетки).
            (Display::Flex, _) => crate::flex::compute(t, n, inputs),
            (Display::Grid, _) => compute_grid_layout(t, id, inputs),
            (_, false) => t.leaf(n, inputs),
        }
    }

    /// Блочный контейнер с блочными детьми: в контексте родителя (`block_ctx`) или корень
    /// своего; последняя базовая линия — по детям (`block_last_baseline`).
    fn block(
        &mut self,
        n: usize,
        inputs: LayoutInput,
        block_ctx: Option<&mut taffy::BlockContext<'_>>,
    ) -> LayoutOutput {
        let mut out = match block_ctx {
            Some(ctx) if self.nodes[n].style.display == Display::Block => {
                compute_block_layout(self, NodeId::from(n), inputs, Some(ctx))
            }
            _ => self.block_root(n, inputs),
        };
        if inputs.run_mode == RunMode::PerformLayout {
            out.baselines.last = self.block_last_baseline(n, &inputs);
        }
        out
    }

    /// Последняя базовая линия блочного контейнера — последнего ребёнка в потоке, у которого
    /// она есть (Blink `PropagateBaselineFromBlockChild`, block_layout_algorithm.cc:3813, для
    /// алгоритма `kInlineBlock` — единственного, кто её читает, `inline.rs`): таблица не даёт
    /// базовой линии, блочный ребёнок — свою последнюю (`UseLastBaselineForInlineBaseline`),
    /// прочие — первую; блочный ребёнок — контейнер прокрутки по блочной оси (`hidden`, `auto`,
    /// `scroll`: `IsOverflowValueScrollableBlock`) — нижний край поля
    /// (`ForceInlineBaselineSynthesis`). Сдвиг ребёнка `position: relative` вычитается: базовая
    /// линия — по месту в потоке, как у первой в Taffy (block.rs:1699).
    fn block_last_baseline(&self, n: usize, inputs: &LayoutInput) -> Option<f32> {
        let s = &self.nodes[n].style;
        let basis = inputs.parent_size.width;
        let bp = s.padding.resolve_or_zero(basis, resolve)
            + s.border.resolve_or_zero(basis, resolve);
        let inner_h = inputs.known_dimensions.height.map(|h| h - bp.top - bp.bottom);
        let mut last = None;
        for &c in &self.nodes[n].children {
            let node = &self.nodes[c];
            let cs = &node.style;
            if cs.display == Display::None
                || cs.position.is_out_of_flow()
                || cs.float != taffy::Float::None
                || node.table.as_deref().is_some_and(|p| p.role == crate::table::Role::Table)
            {
                continue;
            }
            let l = &node.layout;
            let block = matches!(cs.display, Display::Block | Display::FlowRoot);
            let scroll = block
                && cs.overflow.y.is_scroll_container()
                && !node.form.as_deref().is_some_and(|f| f.ignores_overflow());
            let b = if scroll {
                Some(l.size.height + l.margin.bottom)
            } else if block {
                node.baselines.last.or(node.baselines.first)
            } else {
                node.baselines.first
            };
            let Some(b) = b else { continue };
            let inset = if cs.position == taffy::Position::Relative {
                let r = |v: taffy::LengthPercentageAuto| v.maybe_resolve(inner_h, resolve);
                r(cs.inset.top).or(r(cs.inset.bottom).map(|v| -v)).unwrap_or(0.0)
            } else {
                0.0
            };
            last = Some(l.location.y - inset + b);
        }
        last
    }

    /// Корень контекста блочного форматирования. Taffy сравнивает низ плавающих (от верха
    /// рамки) с высотой рамки, в которую уже вошли нижние отступ и рамка (`compute_inner`:
    /// block.rs:663 против :1820). CSS 2.2 §10.6.7 и Blink (`BlockLayoutAlgorithm::FinishLayout`
    /// — `intrinsic_block_size_` не меньше `ExclusionSpace().ClearanceOffset(kBoth)`, затем
    /// `BorderScrollbarPadding().block_end`): плавающие продлевают поле содержимого, нижние
    /// отступ и рамка — после.
    fn block_root(&mut self, n: usize, inputs: LayoutInput) -> LayoutOutput {
        let mut bfc = taffy::BlockFormattingContext::new();
        let mut ctx = bfc.root_block_context();
        let mut out = compute_block_layout(self, NodeId::from(n), inputs, Some(&mut ctx));
        let floats = ctx.floated_content_height_contribution();
        if !floats.is_finite() || inputs.known_dimensions.height.is_some() {
            return out;
        }
        let s = &self.nodes[n].style;
        let inherent = inputs.sizing_mode == taffy::SizingMode::InherentSize;
        let ph = inputs.parent_size.height;
        let basis = inputs.parent_size.width.or(Some(out.size.width));
        let padding = s.padding.resolve_or_zero(basis, resolve);
        let border = s.border.resolve_or_zero(basis, resolve);
        let bp = padding.top + padding.bottom + border.top + border.bottom;
        let outer = |d: taffy::Dimension| {
            let v = d.maybe_resolve(ph, resolve)?;
            Some(match s.box_sizing {
                taffy::BoxSizing::ContentBox => v + bp,
                taffy::BoxSizing::BorderBox => v.max(bp),
            })
        };
        if inherent && (outer(s.size.height).is_some() || s.aspect_ratio.is_some()) {
            return out;
        }
        let mut h = floats + padding.bottom + border.bottom;
        if inherent {
            h = h
                .maybe_min(outer(s.max_size.height.into()))
                .maybe_max(outer(s.min_size.height.into()));
        }
        out.size.height = out.size.height.max(h);
        out
    }

    /// Лист: бокс без детей с нулевым содержимым.
    fn leaf(&self, n: usize, inputs: LayoutInput) -> LayoutOutput {
        compute_leaf_layout(inputs, &self.nodes[n].style, resolve, |known, _| Size {
            width: known.width.unwrap_or(0.0),
            height: known.height.unwrap_or(0.0),
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Block,
    Inline,
    FloatOrOof,
}

pub(crate) struct ChildIter<'b>(std::slice::Iter<'b, usize>);

impl Iterator for ChildIter<'_> {
    type Item = NodeId;
    fn next(&mut self) -> Option<NodeId> {
        self.0.next().map(|&c| NodeId::from(c))
    }
}

// Граница Taffy (ADR 040): Taffy считает в `f32`, бокс видит только `LayoutUnit`. Длины стиля
// уже в `LayoutUnit` с отбрасыванием (`calc::lp`, `calc::resolve`), а сложение и вычитание кратных
// 1/64 в `f32` точны, так что дробь вне сетки дают только деления внутри алгоритмов Taffy (доли
// flex и `fr`, центрирование). Blink делит свободное место в `LayoutUnit` без потери суммы: flex —
// `FromDoubleRound` с остатком последнему (`LineFlexer`, line_flexer.cc:146-157), `fr` —
// отбрасывание с переносом дроби на следующий набор (`ExpandFlexibleTracks`,
// grid_track_sizing_algorithm.cc:1288-1308). Ближе всего к обоим — округление доли Taffy до 1/64:
// отбрасывание теряет 1/64 на каждом элементе.
fn snap(v: f32) -> f32 {
    LayoutUnit::from_f32_round(v).to_f32()
}

fn snap_opt(v: Option<f32>) -> Option<f32> {
    v.map(snap)
}

fn snap_size(s: Size<f32>) -> Size<f32> {
    s.map(snap)
}

fn snap_rect(r: Rect<f32>) -> Rect<f32> {
    r.map(snap)
}

fn snap_input(mut i: LayoutInput) -> LayoutInput {
    i.known_dimensions = i.known_dimensions.map(snap_opt);
    i.parent_size = i.parent_size.map(snap_opt);
    i.available_space = i.available_space.map(|a| match a {
        AvailableSpace::Definite(v) => AvailableSpace::Definite(snap(v)),
        a => a,
    });
    i
}

fn snap_output(mut o: LayoutOutput) -> LayoutOutput {
    o.size = snap_size(o.size);
    o.scrollable_overflow_rect = snap_rect(o.scrollable_overflow_rect);
    o.baselines.first = snap_opt(o.baselines.first);
    o.baselines.last = snap_opt(o.baselines.last);
    o
}

fn snap_layout(l: &Layout) -> Layout {
    Layout {
        location: l.location.map(snap),
        size: snap_size(l.size),
        scrollable_overflow_rect: snap_rect(l.scrollable_overflow_rect),
        scrollbar_size: snap_size(l.scrollbar_size),
        border: snap_rect(l.border),
        padding: snap_rect(l.padding),
        margin: snap_rect(l.margin),
        ..*l
    }
}

impl<T: LayoutTree> TraversePartialTree for BoxTree<'_, T> {
    type ChildIter<'b>
        = ChildIter<'b>
    where
        Self: 'b;
    fn child_ids(&self, id: NodeId) -> ChildIter<'_> {
        ChildIter(self.nodes[usize::from(id)].children.iter())
    }
    fn child_count(&self, id: NodeId) -> usize {
        self.nodes[usize::from(id)].children.len()
    }
    fn get_child_id(&self, id: NodeId, index: usize) -> NodeId {
        NodeId::from(self.nodes[usize::from(id)].children[index])
    }
}

impl<T: LayoutTree> LayoutPartialTree for BoxTree<'_, T> {
    type CoreContainerStyle<'b>
        = CbStyle<'b>
    where
        Self: 'b;
    type CustomIdent = String;

    fn get_core_container_style(&self, id: NodeId) -> CbStyle<'_> {
        let n = &self.nodes[usize::from(id)];
        CbStyle {
            style: &n.style,
            claims: n.claims,
        }
    }
    fn set_unrounded_layout(&mut self, id: NodeId, layout: &Layout) {
        self.nodes[usize::from(id)].layout = snap_layout(layout);
    }
    fn resolve_calc_value(&self, val: *const (), basis: f32) -> f32 {
        resolve(val, basis)
    }
    fn compute_child_layout(&mut self, id: NodeId, inputs: LayoutInput) -> LayoutOutput {
        self.compute_node(id, inputs, None)
    }
}

impl<T: LayoutTree> LayoutContainingBlock for BoxTree<'_, T> {
    type OofItemStyle<'b>
        = &'b Style
    where
        Self: 'b;
    fn get_oof_item_style(&self, id: NodeId) -> &Style {
        &self.nodes[usize::from(id)].style
    }
    fn clear_hoisted_children(&mut self, id: NodeId) {
        self.nodes[usize::from(id)].hoisted.clear();
    }
    fn add_hoisted_children(&mut self, id: NodeId, hoisted: &[NodeId]) {
        self.nodes[usize::from(id)]
            .hoisted
            .extend_from_slice(hoisted);
    }
    fn get_detailed_layout_info(&self, id: NodeId) -> &DetailedLayoutInfo<String> {
        &self.nodes[usize::from(id)].grid
    }
}

impl<T: LayoutTree> CacheTree for BoxTree<'_, T> {
    /// Запомненная раскладка годна, только пока в поддереве ничего не раскладывалось заново:
    /// иначе раскладки потомков в дереве уже от другого входа (замер раскладкой,
    /// [`BoxTree::measure_by_layout`], и атомарные боксы строк раскладываются и при замере).
    fn cache_get(&mut self, id: NodeId, input: &LayoutInput) -> Option<LayoutOutput> {
        let node = &mut self.nodes[usize::from(id)];
        if input.run_mode == RunMode::PerformLayout && node.stored != node.performs {
            return None;
        }
        node.cache.get(input)
    }
    fn cache_store(&mut self, id: NodeId, input: &LayoutInput, output: LayoutOutput) {
        let node = &mut self.nodes[usize::from(id)];
        if input.run_mode == RunMode::PerformLayout {
            node.stored = node.performs;
        }
        node.cache.store(input, output);
    }
    fn cache_clear(&mut self, id: NodeId) {
        let node = &mut self.nodes[usize::from(id)];
        node.cache.clear();
        node.measured = None;
    }
}

impl<T: LayoutTree> LayoutBlockContainer for BoxTree<'_, T> {
    type BlockContainerStyle<'b>
        = &'b Style
    where
        Self: 'b;
    type BlockItemStyle<'b>
        = &'b Style
    where
        Self: 'b;
    fn get_block_container_style(&self, id: NodeId) -> &Style {
        &self.nodes[usize::from(id)].style
    }
    fn get_block_child_style(&self, id: NodeId) -> &Style {
        &self.nodes[usize::from(id)].style
    }
    fn compute_block_child_layout(
        &mut self,
        id: NodeId,
        inputs: LayoutInput,
        block_ctx: Option<&mut taffy::BlockContext<'_>>,
    ) -> LayoutOutput {
        self.compute_node(id, inputs, block_ctx)
    }
}

impl<T: LayoutTree> LayoutFlexboxContainer for BoxTree<'_, T> {
    type FlexboxContainerStyle<'b>
        = &'b Style
    where
        Self: 'b;
    type FlexboxItemStyle<'b>
        = &'b Style
    where
        Self: 'b;
    fn get_flexbox_container_style(&self, id: NodeId) -> &Style {
        &self.nodes[usize::from(id)].style
    }
    fn get_flexbox_child_style(&self, id: NodeId) -> &Style {
        &self.nodes[usize::from(id)].style
    }
}

impl<T: LayoutTree> LayoutGridContainer for BoxTree<'_, T> {
    type GridContainerStyle<'b>
        = CbStyle<'b>
    where
        Self: 'b;
    type GridItemStyle<'b>
        = &'b Style
    where
        Self: 'b;
    fn get_grid_container_style(&self, id: NodeId) -> CbStyle<'_> {
        self.get_core_container_style(id)
    }
    fn get_grid_child_style(&self, id: NodeId) -> &Style {
        &self.nodes[usize::from(id)].style
    }
    fn set_detailed_grid_info(&mut self, id: NodeId, info: DetailedGridInfo<String>) {
        self.nodes[usize::from(id)].grid = DetailedLayoutInfo::Grid(Box::new(info));
    }
    fn subgrid_geometry(&self, id: NodeId) -> Option<taffy::SubgridGeometry> {
        self.nodes[usize::from(id)].subgrid.as_deref().cloned()
    }
    fn width_ignores_height(&self, id: NodeId) -> bool {
        self.width_only.get(usize::from(id)) == Some(&true)
    }
    /// Раскладка подсетки зависит от дорожек родителя: при их смене запомненная раскладка негодна.
    fn set_subgrid_geometry(&mut self, id: NodeId, geometry: Option<taffy::SubgridGeometry>) {
        let geometry = geometry.map(Box::new);
        if self.nodes[usize::from(id)].subgrid != geometry {
            self.nodes[usize::from(id)].subgrid = geometry;
            self.cache_clear(id);
        }
    }
}

/// Что переходит с корня и `body` на окно.
struct ViewportPropagation {
    /// `Document::ViewportDefiningElement`: корень, если его `overflow` не `visible` по обеим
    /// осям, иначе первый `body` корня `html`, если у него `display` не `none`. Сдерживание
    /// (`contain`) не поддержано.
    overflow: Option<u32>,
    /// `direction` окна: от первого `body`, если у корня и `body` есть боксы, иначе от корня.
    direction: taffy::Direction,
    /// Вертикальное ли письмо окна: от того же элемента, что `direction`.
    vertical: bool,
}

impl ViewportPropagation {
    fn new<T: LayoutTree>(tree: &T, styles: &mut Styles) -> Self {
        let mut p = ViewportPropagation {
            overflow: None,
            direction: taffy::Direction::Ltr,
            vertical: false,
        };
        let Some(root) = tree.document_element() else {
            return p;
        };
        let root_style = styles.resolve(tree, root);
        if convert::box_kind(&root_style, true) == BoxKind::None {
            return p;
        }
        p.overflow = Some(root);
        p.direction = convert::direction(&root_style);
        p.vertical = convert::vertical_writing(&root_style);
        let Some(body) = crate::first_body(tree) else {
            return p;
        };
        let body_style = styles.resolve(tree, body);
        let body_kind = convert::box_kind(&body_style, false);
        let o = convert::overflow(&root_style);
        if o.x == taffy::Overflow::Visible
            && o.y == taffy::Overflow::Visible
            && body_kind != BoxKind::None
        {
            p.overflow = Some(body);
        }
        if matches!(body_kind, BoxKind::Box(_)) {
            p.direction = convert::direction(&body_style);
            p.vertical = convert::vertical_writing(&body_style);
        }
        p
    }
}

/// Окно прокручивает пользователь: `overflow` элемента, определяющего окно, хотя бы по одной оси не
/// `hidden` и не `clip` (Blink `PaintLayerScrollableArea::UserInputScrollable`).
pub(crate) fn window_user_scrolls<T: LayoutTree>(tree: &T, styles: &mut Styles) -> bool {
    let free = |o| !matches!(o, taffy::Overflow::Hidden | taffy::Overflow::Clip);
    ViewportPropagation::new(tree, styles).overflow.is_none_or(|el| {
        let o = convert::overflow(&styles.resolve(tree, el));
        free(o.x) || free(o.y)
    })
}

/// Полосы окна: `overflow` — от элемента, определяющего окно (Blink
/// `LayoutView::CalculateScrollbarModes`), `scrollbar-width` и `scrollbar-gutter` — от корня
/// (`StyleResolver::PropagateStyleToViewport`), `::-webkit-scrollbar` — от `body` с боксом, иначе
/// от корня, если у корня не заданы `scrollbar-width` и `scrollbar-color` (`ScrollbarStyleSource`,
/// paint_layer_scrollable_area.cc:1576).
pub(crate) fn window_bars<T: LayoutTree>(tree: &T, styles: &mut Styles) -> Option<Bars> {
    if !tree.window_scrollbars() {
        return None;
    }
    let root = tree.document_element()?;
    let mut mode = taffy::Point {
        x: Mode::Auto,
        y: Mode::Auto,
    };
    let from = ViewportPropagation::new(tree, styles);
    if let Some(el) = from.overflow {
        let s = styles.resolve(tree, el);
        let o = convert::overflow(&s);
        let m = convert::scrollbar_modes(&s);
        if o.x != taffy::Overflow::Visible {
            mode.x = m.x;
        }
        if o.y != taffy::Overflow::Visible {
            mode.y = m.y;
        }
    }
    let style = styles.resolve(tree, root);
    let bars = match window_bar_source(tree, styles) {
        Some(idx) => {
            let mut own = Bars::new_custom(mode, &style, false);
            own.body = idx != root;
            Some(own)
        }
        None => Bars::new(mode, &style, scrollbar::theme(&style, tree.scrollbars())),
    };
    bars.map(|b| b.written(from.vertical))
}

/// Элемент, чьи `::-webkit-scrollbar` у полос окна; `None` — полосы темы (см. [`window_bars`]).
pub(crate) fn window_bar_source<T: LayoutTree>(tree: &T, styles: &mut Styles) -> Option<u32> {
    let root = tree.document_element()?;
    let standard = styles.resolve(tree, root).uses_standard_scrollbar_style();
    let own_body = crate::first_body(tree).filter(|&body| {
        let s = styles.resolve(tree, body);
        !standard
            && matches!(convert::box_kind(&s, false), BoxKind::Box(_))
            && convert::outer_display(&s) != convert::Outer::Inline
            && scrollbar::custom(tree, styles, body)
    });
    own_body.or_else(|| scrollbar::custom(tree, styles, root).then_some(root))
}

/// Ставил ли Blink окну стиль после прошлой раскладки (`StyleResolver::PropagateStyleToViewport`): при
/// своих полосах у элемента, определяющего `overflow`, — каждым обновлением стилей, иначе — только
/// когда сменилось переходящее с корня и `body` (здесь — любая смена их стиля).
pub(crate) fn window_restyled<T: LayoutTree>(tree: &T, styles: &mut Styles) -> bool {
    let Some(root) = tree.document_element().filter(|_| styles.updated()) else {
        return false;
    };
    let from = ViewportPropagation::new(tree, styles).overflow.unwrap_or(root);
    scrollbar::custom(tree, styles, from)
        || styles.restyled(root)
        || crate::first_body(tree).is_some_and(|body| styles.restyled(body))
}

/// Вертикальная полоса окна слева (Blink `LayoutView::ShouldPlaceBlockDirectionScrollbarOnLogicalLeft`):
/// не в основном окне (`PlaceRTLScrollbarsOnLeftSideInMainFrame` по умолчанию выключено) и при
/// `direction: rtl` и горизонтальном режиме письма у бокса `body` (`computed_style.h:2364`).
pub(crate) fn window_bar_left<T: LayoutTree>(tree: &T, styles: &mut Styles) -> bool {
    if tree.outermost_main_frame() {
        return false;
    }
    let Some(body) = crate::first_body(tree) else {
        return false;
    };
    let s = styles.resolve(tree, body);
    matches!(convert::box_kind(&s, false), BoxKind::Box(_))
        && convert::direction(&s) == taffy::Direction::Rtl
        && !convert::vertical_writing(&s)
}

/// Данная боксу высота заведомо не меняет его ширину по содержимому (дети проверяются отдельно):
/// блок, сетка или flex без переноса, без пропорций, высоты от основы процентов и своего способа
/// раскладки. В сомнении — `false`: тогда ширина лишь меряется ещё раз.
fn height_keeps_width(node: &Node) -> bool {
    let s = &node.style;
    if matches!(node.kind, Kind::Text { .. } | Kind::Break { .. }) {
        return true;
    }
    let flow = match s.display {
        Display::Block => true,
        Display::Flex => s.flex_wrap == taffy::FlexWrap::NoWrap && !relative_dim(s.flex_basis),
        Display::Grid => !s.grid_template_rows.iter().any(|t| t.is_auto_repetition()),
        _ => false,
    };
    flow && s.aspect_ratio.is_none()
        && !percent_height(node)
        && !relative_lpa(s.inset.top)
        && !relative_lpa(s.inset.bottom)
        && !node.frame.vertical()
        && node.boundary.is_none()
        && node.replaced.is_none()
        && node.form.is_none()
        && node.table.is_none()
        && node.multicol.is_none()
        && !node.fieldset
}

/// Высота бокса — от высоты основы процентов; у таблицы — из `Part` (`table::prepare`).
fn percent_height(node: &Node) -> bool {
    let s = &node.style;
    relative_dim(s.size.height)
        || relative_lpa(s.min_size.height)
        || relative_lpa(s.max_size.height)
        || node.table.as_deref().is_some_and(crate::table::Part::percent_height)
}

#[cfg(test)]
mod tests {
    use super::may_shift;
    use taffy::LengthPercentageAuto as L;

    #[test]
    fn zero_and_auto_do_not_shift_calc_does() {
        assert!(!may_shift(L::auto()));
        assert!(!may_shift(L::length(0.0)));
        assert!(!may_shift(L::percent(0.0)));
        assert!(may_shift(L::length(1.0)));
        assert!(may_shift(L::percent(0.1)));
        // `calc()` — непрозрачный указатель; не разыменовывается, в том числе `calc(0px)`.
        assert!(may_shift(L::calc(0x1000 as *const ())));
    }
}
