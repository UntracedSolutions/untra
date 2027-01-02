//! Раскладка на дереве-заглушке: блоки и поля, flex, grid, `display: none`/`contents`, текст,
//! `offsetParent`, `offset*`, `client*`, `scroll*`, `getBoundingClientRect`/`getClientRects`.
//! Ожидания — по CSS 2/Flexbox/Grid, CSS Overflow 3 и CSSOM View (поведение Blink).

#[path = "../../gfx/src/testfonts.rs"]
mod testfonts;

use selectors::OpaqueElement;
use selectors::attr::{AttrSelectorOperation, CaseSensitivity, NamespaceConstraint};
use selectors::bloom::BloomFilter;
use selectors::context::QuirksMode;
use selectors::matching::{ElementSelectorFlags, MatchingContext};
use untra_css::{
    Atom, AttrValue, Context, DeclarationBlock, PropertyId, PseudoClass, PseudoElement,
    SelectorImpl,
};
use untra_layout::{Control, DatePart, control_by_element, 
    Child, Layout, LayoutTree, LayoutUnit, NaturalSize, NoTextShaping, PhysicalOffset,
    PhysicalRect, PhysicalSize, ScrollOffset, ScrollState, ScrollbarWidths, Viewport, layout,
    replaced_by_element,
};
use untra_style::{Media, StyleTree, Styles};

#[path = "layout/block_in_inline.rs"]
mod block_in_inline;
#[path = "layout/border_radius.rs"]
mod border_radius;
#[path = "layout/clearance.rs"]
mod clearance;
#[path = "layout/containment.rs"]
mod containment;
#[path = "layout/content_image.rs"]
mod content_image;
#[path = "layout/embed.rs"]
mod embed;
#[path = "layout/text_decoration.rs"]
mod text_decoration;
#[path = "layout/text_transform.rs"]
mod text_transform;
#[path = "layout/paint_effects.rs"]
mod paint_effects;
#[path = "layout/scene_pairs.rs"]
mod scene_pairs;
#[path = "layout/transform_paint.rs"]
mod transform_paint;
#[path = "layout/paint_walk.rs"]
mod paint_walk;
#[path = "layout/forms.rs"]
mod forms;
#[path = "layout/field_text.rs"]
mod field_text;
#[path = "layout/grid_baseline.rs"]
mod grid_baseline;
#[path = "layout/legacy_center.rs"]
mod legacy_center;
#[path = "layout/multicol.rs"]
mod multicol;
#[path = "layout/writing_mode.rs"]
mod writing_mode;

#[path = "layout/noscript.rs"]
mod noscript;
#[path = "layout/oof_reparent.rs"]
mod oof_reparent;
#[path = "layout/pseudo.rs"]
mod pseudo;
#[path = "layout/top_layer.rs"]
mod top_layer;
#[path = "layout/replaced_percent.rs"]
mod replaced_percent;
#[path = "layout/ruby.rs"]
mod ruby;
#[path = "layout/custom_scrollbar.rs"]
mod custom_scrollbar;
#[path = "layout/scrollbar_axes.rs"]
mod scrollbar_axes;
#[path = "layout/scrollbar_intrinsic.rs"]
mod scrollbar_intrinsic;
#[path = "layout/scrollbar_paint.rs"]
mod scrollbar_paint;
#[path = "layout/shy_hyphen.rs"]
mod shy_hyphen;
#[path = "layout/line_breaks.rs"]
mod line_breaks;
#[path = "layout/subgrid_baseline.rs"]
mod subgrid_baseline;
#[path = "layout/subgrid_debts.rs"]
mod subgrid_debts;
#[path = "layout/used_values.rs"]
mod used_values;
#[path = "layout/text_cost.rs"]
mod text_cost;
#[path = "layout/relayout_cost.rs"]
mod relayout_cost;
#[path = "layout/measure_cache.rs"]
mod measure_cache;

fn off(_: &str) -> bool {
    false
}
const CTX: Context = Context {
    enabled: &off,
    ua_sheet: false,
    quirks: false,
};

/// Атрибут `style`: `prop: value; …`.
fn block(css: &str) -> DeclarationBlock {
    let mut b = DeclarationBlock::new();
    for d in css.split(';').map(str::trim).filter(|d| !d.is_empty()) {
        let (p, v) = d.split_once(':').unwrap();
        let id = PropertyId::from_name(p.trim()).unwrap_or_else(|| panic!("{p}"));
        assert!(b.set(id, v.trim(), false, &CTX), "{d}");
    }
    b
}

struct Node {
    parent: Option<u32>,
    tag: &'static str,
    style: DeclarationBlock,
    kids: Vec<Child>,
    attrs: Vec<(&'static str, &'static str)>,
    /// В пространстве имён SVG, иначе HTML.
    svg: bool,
}

/// Документ: элементы по индексу, тексты отдельно; корень — элемент 0.
struct Tree {
    nodes: Vec<Node>,
    texts: Vec<&'static str>,
    quirks: QuirksMode,
    /// `colspan` и `rowspan` ячеек.
    spans: std::collections::HashMap<u32, (u32, u32)>,
    bars: ScrollbarWidths,
    /// Документ — кадр (`LayoutTree::outermost_main_frame` = false).
    frame: bool,
    /// Собственные размеры замещаемых (`LayoutTree::replaced`) вместо умолчания.
    natural: std::collections::HashMap<u32, NaturalSize>,
    /// Размеры изображений `url()` стиля по тексту адреса (`LayoutTree::style_image`).
    images: std::collections::HashMap<&'static str, NaturalSize>,
    /// Презентационные подсказки атрибутов (у `dom` — `presentational_hints`).
    hints: std::collections::HashMap<u32, DeclarationBlock>,
    /// Язык профиля (`LayoutTree::language`); пусто — по умолчанию.
    lang: &'static str,
    /// Верхний слой (`LayoutTree::top_layer`).
    top: Vec<u32>,
}

impl Tree {
    fn new(root_css: &str) -> Self {
        let root = Node {
            parent: None,
            tag: "html",
            style: block(root_css),
            kids: Vec::new(),
            attrs: Vec::new(),
            svg: false,
        };
        Tree {
            nodes: vec![root],
            texts: Vec::new(),
            quirks: QuirksMode::NoQuirks,
            spans: std::collections::HashMap::new(),
            bars: ScrollbarWidths::default(),
            frame: false,
            natural: std::collections::HashMap::new(),
            images: std::collections::HashMap::new(),
            hints: std::collections::HashMap::new(),
            lang: "",
            top: Vec::new(),
        }
    }
    fn el(&mut self, parent: u32, tag: &'static str, css: &str) -> u32 {
        let idx = self.nodes.len() as u32;
        self.nodes.push(Node {
            parent: Some(parent),
            tag,
            style: block(css),
            kids: Vec::new(),
            attrs: Vec::new(),
            svg: false,
        });
        self.nodes[parent as usize].kids.push(Child::Element(idx));
        idx
    }
    fn attr(&mut self, el: u32, name: &'static str, value: &'static str) {
        self.nodes[el as usize].attrs.push((name, value));
    }
    fn add_text(&mut self, parent: u32, data: &'static str) {
        self.nodes[parent as usize]
            .kids
            .push(Child::Text(self.texts.len() as u32));
        self.texts.push(data);
    }
    fn elements(&self, parent: Option<u32>) -> impl Iterator<Item = u32> + '_ {
        (0..self.nodes.len() as u32).filter(move |&i| self.nodes[i as usize].parent == parent)
    }
}

#[derive(Clone, Copy)]
struct El<'a>(&'a Tree, u32);

impl std::fmt::Debug for El<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "El({})", self.1)
    }
}

impl<'a> El<'a> {
    fn node(&self) -> &'a Node {
        &self.0.nodes[self.1 as usize]
    }
    fn sibling(&self, next: bool) -> Option<Self> {
        let s = self.0.elements(self.node().parent);
        if next {
            s.skip_while(|&i| i != self.1).nth(1).map(|i| El(self.0, i))
        } else {
            s.take_while(|&i| i != self.1).last().map(|i| El(self.0, i))
        }
    }
}

impl selectors::Element for El<'_> {
    type Impl = SelectorImpl;
    fn opaque(&self) -> OpaqueElement {
        OpaqueElement::new(self.node())
    }
    fn parent_element(&self) -> Option<Self> {
        self.node().parent.map(|p| El(self.0, p))
    }
    fn parent_node_is_shadow_root(&self) -> bool {
        false
    }
    fn containing_shadow_host(&self) -> Option<Self> {
        None
    }
    fn is_pseudo_element(&self) -> bool {
        false
    }
    fn prev_sibling_element(&self) -> Option<Self> {
        self.sibling(false)
    }
    fn next_sibling_element(&self) -> Option<Self> {
        self.sibling(true)
    }
    fn first_element_child(&self) -> Option<Self> {
        self.0.elements(Some(self.1)).next().map(|i| El(self.0, i))
    }
    fn is_html_element_in_html_document(&self) -> bool {
        true
    }
    fn has_local_name(&self, name: &Atom) -> bool {
        self.node().tag == name.as_str()
    }
    fn has_namespace(&self, ns: &Atom) -> bool {
        ns.as_str()
            == if self.node().svg {
                "http://www.w3.org/2000/svg"
            } else {
                "http://www.w3.org/1999/xhtml"
            }
    }
    fn is_same_type(&self, other: &Self) -> bool {
        self.node().tag == other.node().tag
    }
    fn attr_matches(
        &self,
        ns: &NamespaceConstraint<&Atom>,
        name: &Atom,
        op: &AttrSelectorOperation<&AttrValue>,
    ) -> bool {
        let ns_ok = match ns {
            NamespaceConstraint::Any => true,
            NamespaceConstraint::Specific(ns) => ns.as_str().is_empty(),
        };
        ns_ok
            && self
                .node()
                .attrs
                .iter()
                .any(|(n, v)| *n == name.as_str() && op.eval_str(v))
    }
    fn match_non_ts_pseudo_class(
        &self,
        pc: &PseudoClass,
        _: &mut MatchingContext<'_, SelectorImpl>,
    ) -> bool {
        // `kPseudoListBox`: `select` с `!HTMLSelectElement::UsesMenuList()` — у `multiple` меню
        // только при `size` = 1, у остальных при `size` <= 1 (ошибка разбора — 0).
        if *pc != PseudoClass::ListBox || self.node().tag != "select" {
            return false;
        }
        let attr = |n| StyleTree::attribute(self.0, self.1, n);
        // `ParseHTMLNonNegativeInteger`: пробелы, знак, цифры до первого нецифрового знака.
        let size = attr("size").map(|v| {
            let t = v.trim_start().trim_start_matches('+');
            let d = t.bytes().take_while(u8::is_ascii_digit).count();
            t[..d].parse::<u32>().unwrap_or(0)
        });
        let menu = if attr("multiple").is_some() { size == Some(1) } else { size.unwrap_or(0) <= 1 };
        !menu
    }
    fn match_pseudo_element(
        &self,
        _: &PseudoElement,
        _: &mut MatchingContext<'_, SelectorImpl>,
    ) -> bool {
        false
    }
    fn apply_selector_flags(&self, _: ElementSelectorFlags) {}
    fn is_link(&self) -> bool {
        false
    }
    fn is_html_slot_element(&self) -> bool {
        false
    }
    fn has_id(&self, id: &Atom, case: CaseSensitivity) -> bool {
        StyleTree::attribute(self.0, self.1, "id")
            .is_some_and(|v| case.eq(v.as_bytes(), id.as_str().as_bytes()))
    }
    fn has_class(&self, name: &Atom, case: CaseSensitivity) -> bool {
        StyleTree::attribute(self.0, self.1, "class").is_some_and(|v| {
            v.split_ascii_whitespace()
                .any(|c| case.eq(c.as_bytes(), name.as_str().as_bytes()))
        })
    }
    fn has_custom_state(&self, _: &Atom) -> bool {
        false
    }
    fn imported_part(&self, _: &Atom) -> Option<Atom> {
        None
    }
    fn is_part(&self, _: &Atom) -> bool {
        false
    }
    fn is_empty(&self) -> bool {
        self.node().kids.is_empty()
    }
    fn is_root(&self) -> bool {
        self.node().parent.is_none()
    }
    fn add_element_unique_hashes(&self, _: &mut BloomFilter) -> bool {
        false
    }
}

impl StyleTree for Tree {
    type Element<'a> = El<'a>;
    fn element(&self, idx: u32) -> El<'_> {
        El(self, idx)
    }
    fn local_name(&self, idx: u32) -> &str {
        self.nodes[idx as usize].tag
    }
    fn id(&self, idx: u32) -> Option<&str> {
        StyleTree::attribute(self, idx, "id")
    }
    fn class_attribute(&self, idx: u32) -> Option<&str> {
        StyleTree::attribute(self, idx, "class")
    }
    fn parent(&self, idx: u32) -> Option<u32> {
        self.nodes[idx as usize].parent
    }
    fn style_attribute(&self, idx: u32) -> Option<&DeclarationBlock> {
        Some(&self.nodes[idx as usize].style)
    }
    fn presentational_hints(&self, idx: u32) -> Option<&DeclarationBlock> {
        self.hints.get(&idx)
    }
    fn attribute(&self, idx: u32, name: &str) -> Option<&str> {
        self.nodes[idx as usize]
            .attrs
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| *v)
    }
    fn quirks_mode(&self) -> QuirksMode {
        self.quirks
    }
}

impl LayoutTree for Tree {
    fn language(&self) -> &str {
        if self.lang.is_empty() { "en-US" } else { self.lang }
    }
    fn scrollbars(&self) -> ScrollbarWidths {
        self.bars
    }
    fn outermost_main_frame(&self) -> bool {
        !self.frame
    }
    fn replaced(&self, idx: u32) -> Option<NaturalSize> {
        match self.natural.get(&idx) {
            Some(n) => Some(*n),
            None => replaced_by_element(self, idx),
        }
    }
    fn style_image(&self, _host: u32, url: &str) -> Option<NaturalSize> {
        self.images.get(url).copied()
    }
    fn document_element(&self) -> Option<u32> {
        Some(0)
    }
    fn body(&self) -> Option<u32> {
        self.elements(Some(0))
            .find(|&i| self.nodes[i as usize].tag == "body")
    }
    fn is_html_element(&self, idx: u32) -> bool {
        !self.nodes[idx as usize].svg
    }
    fn children(&self, idx: u32) -> impl Iterator<Item = Child> + '_ {
        self.nodes[idx as usize].kids.iter().copied()
    }
    fn top_layer(&self) -> &[u32] {
        &self.top
    }
    fn text(&self, id: u32) -> &str {
        self.texts[id as usize]
    }
    fn colspan(&self, idx: u32) -> u32 {
        self.spans.get(&idx).map_or(1, |s| s.0)
    }
    fn rowspan(&self, idx: u32) -> u32 {
        self.spans.get(&idx).map_or(1, |s| s.1)
    }
    fn col_span(&self, idx: u32) -> u32 {
        self.spans.get(&idx).map_or(1, |s| s.0)
    }
}

fn px(v: f32) -> LayoutUnit {
    LayoutUnit::from_f32(v)
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> PhysicalRect {
    PhysicalRect {
        offset: PhysicalOffset {
            left: px(x),
            top: px(y),
        },
        size: PhysicalSize {
            width: px(w),
            height: px(h),
        },
    }
}

/// Окно 800×600, строка текста — 20 px.
fn run(t: &Tree) -> Layout {
    run_with(t, |_| {})
}

fn run_with(t: &Tree, setup: impl FnOnce(&mut Styles)) -> Layout {
    let mut styles = Styles::new(
        vec![],
        Media {
            viewport_width: 800.0,
            viewport_height: 600.0,
            default_font_size: 16.0,
        },
    );
    setup(&mut styles);
    let viewport = Viewport {
        width: px(800.0),
        height: px(600.0),
    };
    layout(
        t,
        &mut styles,
        viewport,
        &NoTextShaping {
            line_height: px(20.0),
        },
    )
}

fn bx(l: &Layout, el: u32) -> PhysicalRect {
    l.border_box(el)
        .unwrap_or_else(|| panic!("нет бокса у {el}"))
}

/// Документ `html > body` с полем `body` 8 px, как в таблице UA.
fn doc() -> (Tree, u32) {
    let mut t = Tree::new("display: block");
    let body = t.el(0, "body", "display: block; margin: 8px");
    (t, body)
}

#[test]
fn blocks_stack_and_fill_width() {
    let (mut t, body) = doc();
    let a = t.el(body, "div", "display: block; height: 50px");
    let b = t.el(
        body,
        "div",
        "display: block; height: 30px; padding: 5px; border: 2px solid",
    );
    let c = t.el(
        body,
        "div",
        "display: block; width: 50%; height: 10px; box-sizing: border-box; padding: 0 10px",
    );
    let l = run(&t);
    assert_eq!(bx(&l, 0), rect(0.0, 0.0, 800.0, 120.0));
    assert_eq!(bx(&l, body), rect(8.0, 8.0, 784.0, 104.0));
    assert_eq!(bx(&l, a), rect(8.0, 8.0, 784.0, 50.0));
    assert_eq!(bx(&l, b), rect(8.0, 58.0, 784.0, 44.0));
    assert_eq!(bx(&l, c), rect(8.0, 102.0, 392.0, 10.0));
}

#[test]
fn margins_collapse_and_center() {
    let (mut t, body) = doc();
    let a = t.el(
        body,
        "div",
        "display: block; height: 10px; margin-top: 30px; margin-bottom: 10px",
    );
    let b = t.el(
        body,
        "div",
        "display: block; height: 10px; margin-top: 20px",
    );
    let c = t.el(
        body,
        "div",
        "display: block; width: 200px; height: 10px; margin: 0 auto",
    );
    let l = run(&t);
    // Верхнее поле первого ребёнка схлопывается с полем `body`: max(8, 30).
    assert_eq!(bx(&l, body), rect(8.0, 30.0, 784.0, 50.0));
    assert_eq!(bx(&l, a), rect(8.0, 30.0, 784.0, 10.0));
    // Соседние поля: max(10, 20).
    assert_eq!(bx(&l, b), rect(8.0, 60.0, 784.0, 10.0));
    assert_eq!(bx(&l, c), rect(300.0, 70.0, 200.0, 10.0));
}

#[test]
fn flex_row_grows_and_orders() {
    let (mut t, body) = doc();
    let f = t.el(body, "div", "display: flex; width: 300px; height: 100px");
    let a = t.el(f, "div", "display: block; width: 50px");
    let b = t.el(f, "div", "display: block; flex-grow: 1");
    let c = t.el(f, "div", "display: block; width: 50px; order: -1");
    let l = run(&t);
    assert_eq!(bx(&l, c), rect(8.0, 8.0, 50.0, 100.0));
    assert_eq!(bx(&l, a), rect(58.0, 8.0, 50.0, 100.0));
    assert_eq!(bx(&l, b), rect(108.0, 8.0, 200.0, 100.0));
}

#[test]
fn flex_column_justify_and_align() {
    let (mut t, body) = doc();
    let f = t.el(
        body,
        "div",
        "display: flex; flex-direction: column; height: 200px; justify-content: flex-end; align-items: center; row-gap: 10px",
    );
    let a = t.el(f, "div", "display: block; width: 40px; height: 50px");
    let b = t.el(
        f,
        "div",
        "display: block; width: 60px; height: 50px; align-self: flex-start",
    );
    let l = run(&t);
    assert_eq!(bx(&l, f), rect(8.0, 8.0, 784.0, 200.0));
    assert_eq!(bx(&l, a), rect(380.0, 98.0, 40.0, 50.0));
    assert_eq!(bx(&l, b), rect(8.0, 158.0, 60.0, 50.0));
}

#[test]
fn flex_wrap_with_basis() {
    let (mut t, body) = doc();
    let f = t.el(
        body,
        "div",
        "display: flex; flex-wrap: wrap; width: 200px; column-gap: 20px",
    );
    let a = t.el(f, "div", "display: block; flex: 0 0 120px; height: 10px");
    let b = t.el(f, "div", "display: block; flex: 0 0 120px; height: 10px");
    let l = run(&t);
    assert_eq!(bx(&l, a), rect(8.0, 8.0, 120.0, 10.0));
    assert_eq!(bx(&l, b), rect(8.0, 18.0, 120.0, 10.0));
    assert_eq!(bx(&l, f).size.height, px(20.0));
}

#[test]
fn grid_implicit_rows_and_columns() {
    let (mut t, body) = doc();
    let g = t.el(body, "div", "display: grid; row-gap: 5px");
    let rows: Vec<u32> = (0..3)
        .map(|_| t.el(g, "div", "display: block; height: 20px"))
        .collect();
    let g2 = t.el(
        body,
        "div",
        "display: grid; grid-auto-flow: column; column-gap: 10px; width: 320px",
    );
    let cols: Vec<u32> = (0..3)
        .map(|_| t.el(g2, "div", "display: block; width: 50px; height: 10px"))
        .collect();
    let l = run(&t);
    for (i, &r) in rows.iter().enumerate() {
        assert_eq!(bx(&l, r), rect(8.0, 8.0 + 25.0 * i as f32, 784.0, 20.0));
    }
    assert_eq!(bx(&l, g), rect(8.0, 8.0, 784.0, 70.0));
    // Свободное место делится между `auto`-дорожками поровну: по 100 px.
    for (i, &c) in cols.iter().enumerate() {
        assert_eq!(bx(&l, c), rect(8.0 + 110.0 * i as f32, 78.0, 50.0, 10.0));
    }
}

#[test]
fn display_none_and_contents() {
    let (mut t, body) = doc();
    let none = t.el(body, "div", "display: none; height: 50px");
    let inner = t.el(none, "div", "display: block; height: 50px");
    let f = t.el(body, "div", "display: flex; width: 100px");
    let contents = t.el(f, "div", "display: contents; width: 500px");
    let a = t.el(
        contents,
        "div",
        "display: block; flex-grow: 1; height: 10px",
    );
    let b = t.el(
        contents,
        "div",
        "display: block; flex-grow: 1; height: 10px",
    );
    let l = run(&t);
    assert_eq!(l.border_box(none), None);
    assert_eq!(l.border_box(inner), None);
    assert_eq!(l.border_box(contents), None);
    assert_eq!(l.offset_size(none), PhysicalSize::default());
    assert_eq!(l.offset_parent(&t, inner), None);
    // Дети `contents` — flex-элементы контейнера.
    assert_eq!(bx(&l, a), rect(8.0, 8.0, 50.0, 10.0));
    assert_eq!(bx(&l, b), rect(58.0, 8.0, 50.0, 10.0));
}

#[test]
fn root_display_none_and_contents() {
    let mut t = Tree::new("display: none");
    let body = t.el(0, "body", "display: block");
    assert_eq!(run(&t).border_box(body), None);
    // `contents` у корня — блок (CSS Display 3 §2.5).
    let t = Tree::new("display: contents; height: 10px");
    assert_eq!(bx(&run(&t), 0), rect(0.0, 0.0, 800.0, 10.0));
}

#[test]
fn text_leaves_use_measure() {
    let (mut t, body) = doc();
    let a = t.el(body, "div", "display: block");
    t.add_text(a, "hello");
    let b = t.el(body, "div", "display: block");
    t.add_text(b, " \n\t ");
    let c = t.el(
        body,
        "div",
        "display: block; white-space-collapse: preserve",
    );
    t.add_text(c, " ");
    let l = run(&t);
    assert_eq!(bx(&l, a).size.height, px(20.0));
    assert_eq!(bx(&l, b).size.height, px(0.0));
    assert_eq!(bx(&l, c).size.height, px(20.0));
}

#[test]
fn offset_parent_rules() {
    let (mut t, body) = doc();
    let rel = t.el(
        body,
        "div",
        "display: block; position: relative; margin-left: 20px; border: 5px solid; padding: 3px",
    );
    let c = t.el(rel, "div", "display: block; margin-left: 7px; height: 10px");
    let abs = t.el(
        rel,
        "div",
        "display: block; position: absolute; left: 15px; top: 4px; width: 10px; height: 10px",
    );
    let stat = t.el(body, "div", "display: block; margin-top: 6px; height: 10px");
    let fixed = t.el(
        body,
        "div",
        "display: block; position: fixed; left: 1px; top: 2px",
    );
    let table = t.el(body, "table", "display: block; border: 4px solid");
    let td = t.el(
        table,
        "td",
        "display: block; padding: 2px; border: 1px solid",
    );
    let in_td = t.el(td, "span", "display: block");
    let pos_in_td = t.el(td, "span", "display: block; position: relative");
    let l = run(&t);

    assert_eq!(l.offset_parent(&t, 0), None);
    assert_eq!(l.offset_parent(&t, body), None);
    assert_eq!(l.offset_parent(&t, fixed), None);
    assert_eq!(l.offset_parent(&t, rel), Some(body));
    assert_eq!(l.offset_parent(&t, c), Some(rel));
    assert_eq!(l.offset_parent(&t, abs), Some(rel));
    assert_eq!(l.offset_parent(&t, stat), Some(body));
    assert_eq!(l.offset_parent(&t, td), Some(table));
    assert_eq!(l.offset_parent(&t, in_td), Some(td));
    assert_eq!(l.offset_parent(&t, pos_in_td), Some(body));

    let at = |x: f32, y: f32| PhysicalOffset {
        left: px(x),
        top: px(y),
    };
    // От края поля отступа `offsetParent`.
    assert_eq!(l.offset_position(&t, c), at(10.0, 3.0));
    assert_eq!(l.offset_position(&t, abs), at(15.0, 4.0));
    // `body` в роли `offsetParent`: от начала документа.
    assert_eq!(l.offset_position(&t, rel), at(28.0, 8.0));
    assert_eq!(l.offset_position(&t, stat), at(8.0, 40.0));
    assert_eq!(l.offset_position(&t, in_td), at(2.0, 2.0));
    assert_eq!(l.offset_position(&t, body), at(0.0, 0.0));
    // Без `offsetParent`: место в контейнере (у `fixed` — в окне).
    assert_eq!(l.offset_position(&t, fixed), at(1.0, 2.0));
    assert_eq!(bx(&l, fixed).offset, at(1.0, 2.0));
}

#[test]
fn client_size() {
    let (mut t, body) = doc();
    let a = t.el(
        body,
        "div",
        "display: block; width: 100px; height: 40px; padding: 10px; border: 3px solid",
    );
    let none = t.el(body, "div", "display: none");
    let l = run(&t);
    assert_eq!(
        l.offset_size(a),
        PhysicalSize {
            width: px(126.0),
            height: px(66.0)
        }
    );
    assert_eq!(
        l.client_size(&t, a),
        PhysicalSize {
            width: px(120.0),
            height: px(60.0)
        }
    );
    assert_eq!(l.client_size(&t, none), PhysicalSize::default());
    // Элемент прокрутки окна — корень; в режиме quirks — `body`.
    let view = PhysicalSize {
        width: px(800.0),
        height: px(600.0),
    };
    assert_eq!(l.client_size(&t, 0), view);
    assert_eq!(l.client_size(&t, body).width, px(784.0));
    t.quirks = QuirksMode::Quirks;
    let l = run(&t);
    assert_eq!(l.client_size(&t, body), view);
    assert_eq!(l.client_size(&t, 0).width, px(800.0));
}

#[test]
fn offset_parent_any_body_element() {
    // Blink `IsBody`: любой HTML-элемент `body`, не только `document.body`.
    let (mut t, body) = doc();
    let div = t.el(
        body,
        "div",
        "display: block; margin-left: 5px; padding-top: 1px",
    );
    // Место вложенного `body` в контейнере не нулевое: 0 у `offsetLeft`/`offsetTop` — от `IsBody`.
    let inner = t.el(
        div,
        "body",
        "display: block; margin: 3px 0 0 7px; border: 2px solid",
    );
    let c = t.el(
        inner,
        "div",
        "display: block; margin-left: 4px; height: 10px",
    );
    let l = run(&t);
    assert_eq!(t.body(), Some(body));
    assert_eq!(l.offset_parent(&t, div), Some(body));
    assert_eq!(l.offset_parent(&t, inner), None);
    assert_eq!(l.offset_position(&t, inner), PhysicalOffset::default());
    assert_eq!(l.offset_parent(&t, c), Some(inner));
    assert_eq!(bx(&l, inner).offset - bx(&l, div).offset, off2(7.0, 4.0));
    // `body` в роли `offsetParent`: без вычета рамки, со смещением непозиционированного `body`.
    assert_eq!(l.offset_position(&t, c), off2(13.0, 6.0));
}

#[test]
fn inline_box_client_is_zero() {
    let (mut t, body) = doc();
    let span = t.el(
        body,
        "span",
        "display: inline; border: 2px solid; padding: 3px; height: 10px",
    );
    let flex = t.el(body, "div", "display: flex");
    let item = t.el(
        flex,
        "span",
        "display: inline; border: 2px solid; height: 10px",
    );
    let b = t.el(
        body,
        "div",
        "display: block; border: 3px solid; border-left-width: 4px",
    );
    let l = run(&t);
    // CSSOM View §7: у строчного бокса `client*` — 0; `offset*` — по фрагменту: поле
    // содержимого шрифта (20 над базовой линией) плюс рамки и отступы, `height` не применяется.
    assert_eq!(l.client_size(&t, span), PhysicalSize::default());
    assert_eq!(l.client_position(span), PhysicalOffset::default());
    assert_eq!(l.offset_size(span), size(10.0, 30.0));
    assert_eq!(l.offset_position(&t, span), off2(8.0, 3.0));
    // Ребёнок flex-контейнера блокифицирован (CSS Display 3 §2.7): бокс не строчный.
    assert_eq!(l.client_size(&t, item).height, px(10.0));
    assert_eq!(
        l.client_position(item),
        PhysicalOffset {
            left: px(2.0),
            top: px(2.0)
        }
    );
    assert_eq!(
        l.client_position(b),
        PhysicalOffset {
            left: px(4.0),
            top: px(3.0)
        }
    );
}

#[test]
fn inline_block_shrinks_to_fit() {
    let (mut t, body) = doc();
    let ib = t.el(
        body,
        "div",
        "display: inline-block; padding: 5px; margin: 0 auto",
    );
    t.el(ib, "div", "display: block; width: 50px; height: 10px");
    let wide = t.el(body, "div", "display: inline-block");
    t.el(wide, "div", "display: block; width: 900px; height: 10px");
    let l = run(&t);
    // CSS 2.2 §10.3.9: ширина — shrink-to-fit, `auto` у полей — 0.
    assert_eq!(bx(&l, ib), rect(8.0, 8.0, 60.0, 20.0));
    assert_eq!(bx(&l, wide).size.width, px(900.0));
}

#[test]
fn inline_flex_shrinks_to_fit() {
    let (mut t, body) = doc();
    let f = t.el(body, "div", "display: inline-flex");
    t.el(f, "div", "display: block; width: 30px; height: 10px");
    t.el(f, "div", "display: block; width: 20px; height: 10px");
    // min-content 500, max-content 1000, доступно 784: shrink-to-fit — 784.
    let wrap = t.el(body, "div", "display: inline-flex; flex-wrap: wrap");
    t.el(
        wrap,
        "div",
        "display: block; width: 500px; height: 10px; flex-shrink: 0",
    );
    t.el(
        wrap,
        "div",
        "display: block; width: 500px; height: 10px; flex-shrink: 0",
    );
    let l = run(&t);
    // На базовой линии: у flex — первой базовой линии ребёнка (низ рамки 10), над ней «strut» 20.
    assert_eq!(bx(&l, f), rect(8.0, 18.0, 50.0, 10.0));
    assert_eq!(bx(&l, wrap).size.width, px(784.0));
}

/// Внутренние размеры строки flex (Blink `ComputeMinMaxSizeOfRowContainer`): max-content — сумма
/// max-content вкладов, min-content — сумма min-content вкладов (при переносе — наибольший);
/// shrink-to-fit — min(max(min, доступно), max). Элемент с текстом «aaaa bbbb»: 40 и 90.
#[test]
fn flex_row_intrinsic_sizes_shrink_to_fit() {
    let (mut t, body) = doc();
    let item = |t: &mut Tree, f: u32| {
        let i = t.el(f, "div", "display: block");
        t.add_text(i, "aaaa bbbb");
    };
    let narrow = t.el(body, "div", "display: block; width: 100px");
    let float = t.el(narrow, "div", "display: flex; float: left");
    item(&mut t, float);
    item(&mut t, float);
    let narrower = t.el(body, "div", "display: block; width: 50px; clear: both");
    let wrap = t.el(narrower, "div", "display: inline-flex; flex-wrap: wrap");
    item(&mut t, wrap);
    item(&mut t, wrap);
    let rel = t.el(
        body,
        "div",
        "display: block; position: relative; width: 100px",
    );
    let abs = t.el(rel, "div", "display: flex; position: absolute");
    item(&mut t, abs);
    item(&mut t, abs);
    let wide = t.el(body, "div", "display: block; width: 300px");
    let fit = t.el(wide, "div", "display: inline-flex");
    item(&mut t, fit);
    item(&mut t, fit);
    // `flex: 0 0 50px` — элемент «неподвижен»: вклад — гипотетический размер 50, а не 90.
    let fixed = t.el(wide, "div", "display: inline-flex");
    for _ in 0..2 {
        let i = t.el(fixed, "div", "display: block; flex: 0 0 50px");
        t.add_text(i, "aaaa bbbb");
    }
    let l = run_mono(&t);
    assert_eq!(bx(&l, fixed).size.width, px(100.0));
    assert_eq!(bx(&l, float).size.width, px(100.0));
    assert_eq!(bx(&l, wrap).size.width, px(50.0));
    assert_eq!(bx(&l, abs).size.width, px(100.0));
    assert_eq!(bx(&l, fit).size.width, px(180.0));
}

#[test]
fn inline_grid_shrinks_to_fit() {
    let (mut t, body) = doc();
    let g = t.el(body, "div", "display: inline-grid; border: 1px solid");
    t.el(g, "div", "display: block; width: 40px; height: 10px");
    let l = run(&t);
    // Базовая линия grid — низ рамки ребёнка (1 + 10), над ней «strut» 20.
    assert_eq!(bx(&l, g), rect(8.0, 17.0, 42.0, 12.0));
}

#[test]
fn blockified_inline_level_boxes_do_not_shrink() {
    let (mut t, body) = doc();
    let col = t.el(
        body,
        "div",
        "display: flex; flex-direction: column; width: 300px",
    );
    let item = t.el(col, "div", "display: inline-block");
    t.el(item, "div", "display: block; width: 50px; height: 10px");
    let rel = t.el(
        body,
        "div",
        "display: block; position: relative; width: 200px; height: 30px",
    );
    let abs = t.el(
        rel,
        "div",
        "display: inline-flex; position: absolute; left: 0; right: 0; top: 0",
    );
    t.el(abs, "div", "display: block; width: 50px; height: 10px");
    let fl = t.el(body, "div", "display: inline-grid; float: left");
    t.el(fl, "div", "display: block; width: 70px; height: 10px");
    let l = run(&t);
    // Ребёнок flex растягивается (`align-items: normal`), вынесенный — по `left`/`right`
    // (CSS 2.2 §10.3.7), плавающий — shrink-to-fit по правилам `float`.
    assert_eq!(bx(&l, item).size.width, px(300.0));
    assert_eq!(bx(&l, abs).size.width, px(200.0));
    assert_eq!(bx(&l, fl).size.width, px(70.0));
}

fn off2(x: f32, y: f32) -> PhysicalOffset {
    PhysicalOffset {
        left: px(x),
        top: px(y),
    }
}

fn size(w: f32, h: f32) -> PhysicalSize {
    PhysicalSize {
        width: px(w),
        height: px(h),
    }
}

fn so(x: i32, y: i32) -> ScrollOffset {
    ScrollOffset { x, y }
}

#[test]
fn webkit_box_children_keep_inline_display() {
    // Blink `ComputedStyle::BlockifiesChildren` не включает `-webkit-box`: строчный ребёнок
    // остаётся `LayoutInline` (в анонимном блоке), `client*` у него 0.
    let (mut t, body) = doc();
    for d in ["-webkit-box", "-webkit-inline-box"] {
        let wb = t.el(body, "div", &format!("display: {d}"));
        let span = t.el(
            wb,
            "span",
            "display: inline; border: 2px solid; height: 10px",
        );
        let l = run(&t);
        assert_eq!(l.client_size(&t, span), PhysicalSize::default(), "{d}");
        assert_eq!(l.client_position(span), PhysicalOffset::default(), "{d}");
    }
}

#[test]
fn root_inline_block_is_blockified() {
    // CSS Display 3 §2.7: `display` корня блокифицируется — ширина окна, не по содержимому.
    let mut t = Tree::new("display: inline-block; padding: 5px");
    let body = t.el(
        0,
        "body",
        "display: block; margin: 8px; width: 100px; height: 10px",
    );
    let l = run(&t);
    assert_eq!(bx(&l, 0), rect(0.0, 0.0, 800.0, 36.0));
    assert_eq!(bx(&l, body), rect(13.0, 13.0, 100.0, 10.0));
    assert_eq!(l.client_size(&t, body), size(100.0, 10.0));
}

#[test]
fn element_scroll_clamps_and_rounds() {
    let mk = |w: &str| {
        let (mut t, body) = doc();
        let sc = t.el(
            body,
            "div",
            "display: block; width: 100px; height: 50px; overflow-x: auto; overflow-y: auto; \
             border: 1px solid",
        );
        let child = t.el(
            sc,
            "div",
            &format!("display: block; width: {w}; height: 200px"),
        );
        let plain = t.el(body, "div", "display: block; height: 10px");
        (t, sc, child, plain)
    };
    let (t, sc, child, plain) = mk("300px");
    let l = run(&t);
    let mut s = ScrollState::default();
    assert_eq!(l.scroll_size(&t, sc), size(300.0, 200.0));
    assert_eq!(l.client_size(&t, sc), size(100.0, 50.0));
    assert_eq!(l.scroll_offset(&t, &s, sc), so(0, 0));
    // Зажим в [0, 200]×[0, 150], округление от нуля.
    l.set_scroll_offset(&t, &mut s, sc, Some(50.5), Some(1e9));
    assert_eq!(l.scroll_offset(&t, &s, sc), so(51, 150));
    l.set_scroll_offset(&t, &mut s, sc, Some(-3.0), None);
    assert_eq!(l.scroll_offset(&t, &s, sc), so(0, 150));
    l.set_scroll_offset(&t, &mut s, sc, Some(f64::NAN), Some(f64::INFINITY));
    assert_eq!(l.scroll_offset(&t, &s, sc), so(0, 0));
    l.set_scroll_offset(&t, &mut s, sc, Some(199.4), Some(10.0));
    assert_eq!(l.scroll_offset(&t, &s, sc), so(199, 10));
    // Прокрутка сдвигает потомков, не сам контейнер.
    let moved = rect(9.0 - 199.0, 9.0 - 10.0, 300.0, 200.0);
    assert_eq!(l.bounding_client_rect(&s, child), moved);
    assert_eq!(l.client_rects(&s, child), vec![moved]);
    assert_eq!(l.bounding_client_rect(&s, sc), rect(8.0, 8.0, 102.0, 52.0));
    // Не контейнер прокрутки: 0, установка без действия.
    l.set_scroll_offset(&t, &mut s, plain, Some(5.0), Some(5.0));
    assert_eq!(l.scroll_offset(&t, &s, plain), so(0, 0));
    assert_eq!(l.window_scroll(&s), so(0, 0));
    // После раскладки с меньшей областью прокрутки — зажим в новый диапазон.
    let (t2, sc2, _, _) = mk("150px");
    let l2 = run(&t2);
    l2.clamp_scroll(&mut s);
    assert_eq!(l2.scroll_offset(&t2, &s, sc2), so(50, 10));
}

#[test]
fn scroll_size_counts_end_margin_and_padding() {
    let (mut t, body) = doc();
    let sc = t.el(
        body,
        "div",
        "display: block; width: 100px; height: 50px; padding: 10px; overflow-x: hidden; \
         overflow-y: hidden",
    );
    t.el(
        sc,
        "div",
        "display: block; width: 300px; height: 20px; margin: 5px 7px 30px 0",
    );
    let vis = t.el(body, "div", "display: block; width: 100px; height: 50px");
    t.el(
        vis,
        "div",
        "display: block; width: 300px; height: 80px; margin: 0 7px 9px 0",
    );
    let span = t.el(body, "span", "display: inline");
    t.el(span, "div", "display: block; width: 900px; height: 900px");
    let none = t.el(body, "div", "display: none");
    let l = run(&t);
    let mut s = ScrollState::default();
    // Контейнер прокрутки: рамка ребёнка с конечными полями плюс конечный отступ.
    assert_eq!(l.scroll_size(&t, sc), size(327.0, 75.0));
    // `overflow: hidden` прокручивается программно: диапазон [0, 207]×[0, 5].
    l.set_scroll_offset(&t, &mut s, sc, Some(1000.0), Some(1000.0));
    assert_eq!(l.scroll_offset(&t, &s, sc), so(207, 5));
    // Не контейнер: прокручиваемое переполнение без полей ребёнка.
    assert_eq!(l.scroll_size(&t, vis), size(300.0, 80.0));
    assert_eq!(l.scroll_size(&t, span), PhysicalSize::default());
    assert_eq!(l.scroll_size(&t, none), PhysicalSize::default());
}

#[test]
fn scroll_size_inflow_bounds_ignore_relative_offset() {
    let (mut t, body) = doc();
    let sc = t.el(
        body,
        "div",
        "display: block; width: 100px; height: 50px; padding: 10px; overflow-x: hidden; \
         overflow-y: hidden",
    );
    t.el(
        sc,
        "div",
        "display: block; position: relative; left: 40px; top: 5px; width: 300px; height: 20px; \
         margin: 0 7px 0 0",
    );
    let l = run(&t);
    // Сдвинутая рамка: правый край 10 + 40 + 300, конечное поле и отступ — от исходного места
    // (10 + 300 + 7 + 10 = 327); нижний край меньше поля отступа 70.
    assert_eq!(l.scroll_size(&t, sc), size(350.0, 70.0));
}

fn relative_scroll_size(parent: &str, child: &str) -> PhysicalSize {
    let (mut t, body) = doc();
    let sc = t.el(
        body,
        "div",
        &format!(
            "{parent}; width: 100px; height: 50px; padding: 10px; overflow-x: hidden; \
             overflow-y: hidden"
        ),
    );
    t.el(
        sc,
        "div",
        &format!("display: block; {child}; position: relative; width: 300px; height: 100px"),
    );
    run(&t).scroll_size(&t, sc)
}

#[test]
fn relative_percent_insets_resolve_like_taffy() {
    // Проценты: `left` — от ширины поля содержимого (100), `top` — от заданной высоты (50).
    // Сдвинутая рамка 10 + 10 + 300 = 320 меньше конца inflow (327), по высоте 10 + 25 + 100.
    let got = relative_scroll_size("display: block", "left: 10%; top: 50%; margin: 0 7px 0 0");
    assert_eq!(got, size(327.0, 135.0));
    // Grid: проценты — от области сетки (300), а не от поля содержимого: 10 + 30 + 300.
    let got = relative_scroll_size("display: grid", "left: 10%; top: 20px");
    assert_eq!(got, size(340.0, 130.0));
}

/// Разбиений строк за раскладку: второй проход (исходное место `relative`) их удваивает.
fn measures(child: &str, parent: &str) -> u64 {
    let (mut t, body) = doc();
    let sc = t.el(body, "div", parent);
    let c = t.el(sc, "div", &format!("{child}; position: relative"));
    t.add_text(c, "text");
    let before = untra_layout::layout_counts_for_testing();
    run(&t);
    untra_layout::layout_counts_for_testing()
        .since(before)
        .line_layouts
}

#[test]
fn relative_flow_pass_is_lazy() {
    let scroll =
        "display: block; overflow-x: hidden; overflow-y: hidden; width: 50px; height: 50px";
    let plain = "display: block; width: 50px; height: 50px";
    let base = measures("display: block", scroll);
    assert!(base > 0);
    // Нулевые inset и не контейнер прокрутки — без второго прохода.
    assert_eq!(measures("display: block; top: 0; left: 0%", scroll), base);
    assert_eq!(measures("display: block; top: 5px", plain), base);
    // Сдвиг у прямого ребёнка контейнера прокрутки — нужен проход.
    assert_eq!(measures("display: block; top: 5px", scroll), 2 * base);
}

#[test]
fn relative_zero_inset_and_deep_shift_scroll_size() {
    let block = "display: block";
    // `top: 0; left: 0%` — как без inset.
    assert_eq!(
        relative_scroll_size(block, "top: 0; left: 0%; margin: 0 7px 0 0"),
        relative_scroll_size(block, "margin: 0 7px 0 0")
    );
    // Глубокий сдвинутый потомок: размер тот же с проходом без сдвигов (сдвинутый нулевой
    // сосед — прямой ребёнок контейнера прокрутки) и без него.
    let build = |forcing: bool| {
        let (mut t, body) = doc();
        let sc = t.el(
            body,
            "div",
            "display: block; width: 100px; height: 50px; padding: 10px; overflow-x: hidden; \
             overflow-y: hidden",
        );
        if forcing {
            t.el(
                sc,
                "div",
                "position: relative; top: 1px; width: 0; height: 0",
            );
        }
        let mid = t.el(sc, "div", "display: block; width: 300px; height: 20px");
        t.el(
            mid,
            "div",
            "display: block; position: relative; left: 30px; width: 300px; height: 20px",
        );
        run(&t).scroll_size(&t, sc)
    };
    assert_eq!(build(false), build(true));
    assert_eq!(build(false), size(340.0, 70.0));
}

#[test]
fn relative_conflicting_insets_follow_direction() {
    // LTR: `left` главнее `right`, сдвиг +30: 10 + 30 + 300.
    let got = relative_scroll_size(
        "display: block",
        "left: 30px; right: 50px; margin: 0 7px 0 0",
    );
    assert_eq!(got, size(340.0, 120.0));
    // RTL: `right` главнее, сдвиг -50: левый край -197 - 50, от начала справа 120 + 247.
    let got = relative_scroll_size(
        "display: block; direction: rtl",
        "left: 30px; right: 50px; margin: 0 7px 0 0",
    );
    assert_eq!(got, size(367.0, 120.0));
}

#[test]
fn rtl_scroll_origin_is_right() {
    let (mut t, body) = doc();
    let sc = t.el(
        body,
        "div",
        "display: block; direction: rtl; width: 100px; height: 50px; overflow-x: auto; \
         overflow-y: auto",
    );
    let child = t.el(sc, "div", "display: block; width: 300px; height: 10px");
    let l = run(&t);
    let mut s = ScrollState::default();
    assert_eq!(bx(&l, child).offset.left, px(-192.0));
    assert_eq!(l.scroll_size(&t, sc), size(300.0, 50.0));
    // Диапазон по горизонтали — [-200, 0].
    l.set_scroll_offset(&t, &mut s, sc, Some(-50.0), None);
    assert_eq!(l.scroll_offset(&t, &s, sc), so(-50, 0));
    assert_eq!(
        l.bounding_client_rect(&s, child),
        rect(-142.0, 8.0, 300.0, 10.0)
    );
    l.set_scroll_offset(&t, &mut s, sc, Some(20.0), None);
    assert_eq!(l.scroll_offset(&t, &s, sc), so(0, 0));
    l.set_scroll_offset(&t, &mut s, sc, Some(-1000.0), None);
    assert_eq!(l.scroll_offset(&t, &s, sc), so(-200, 0));
}

#[test]
fn overflow_axes_are_adjusted() {
    // Blink `StyleAdjuster::AdjustOverflow`.
    let (mut t, body) = doc();
    const WIDE: &str = "width: 300px; height: 100px";
    // Таблица растёт по содержимому: переполнение — от сдвинутого `relative` ребёнка ячейки.
    const SHIFTED: &str = "width: 100px; height: 50px; position: relative; left: 200px; top: 50px";
    let mut add = |css: &str, child: &str| {
        let el = t.el(
            body,
            "div",
            &format!("display: block; width: 100px; height: 50px; {css}"),
        );
        t.el(el, "div", &format!("display: block; {child}"));
        el
    };
    // `visible` при прокручиваемой другой оси — `auto`.
    let auto_x = add("overflow-y: hidden", WIDE);
    // `clip` при прокручиваемой другой оси — `hidden` (style, `AdjustOverflow` без
    // `SingleAxisScrollContainers`): ось прокручивается программно.
    let clip_x = add("overflow-x: clip; overflow-y: auto", WIDE);
    // Таблица: всё, кроме `hidden`, — `visible`; при расхождении осей обе `visible`.
    let table_auto = add(
        "display: table; overflow-x: auto; overflow-y: auto",
        SHIFTED,
    );
    let table_hidden = add(
        "display: table; overflow-x: hidden; overflow-y: hidden",
        SHIFTED,
    );
    let table_mixed = add(
        "display: table; overflow-x: hidden; overflow-y: auto",
        SHIFTED,
    );
    let l = run(&t);
    let mut s = ScrollState::default();
    for el in [auto_x, clip_x, table_auto, table_hidden, table_mixed] {
        l.set_scroll_offset(&t, &mut s, el, Some(500.0), Some(500.0));
    }
    assert_eq!(l.scroll_offset(&t, &s, auto_x), so(200, 50));
    assert_eq!(l.scroll_offset(&t, &s, clip_x), so(200, 50));
    assert_eq!(l.scroll_offset(&t, &s, table_auto), so(0, 0));
    assert_eq!(l.scroll_offset(&t, &s, table_hidden), so(200, 50));
    assert_eq!(l.scroll_offset(&t, &s, table_mixed), so(0, 0));
    // `SingleAxisScrollContainers` (stable в Chrome 157): `clip` остаётся `clip`.
    let l = run_with(&t, |st| {
        st.set_features(|f| f == "SingleAxisScrollContainers")
    });
    let mut s = ScrollState::default();
    l.set_scroll_offset(&t, &mut s, clip_x, Some(500.0), Some(500.0));
    assert_eq!(l.scroll_offset(&t, &s, clip_x), so(0, 50));
}

#[test]
fn window_scroll_and_client_rects() {
    let (mut t, body) = doc();
    let big = t.el(body, "div", "display: block; width: 2000px; height: 1000px");
    let fixed = t.el(
        body,
        "div",
        "position: fixed; left: 10px; top: 20px; width: 5px; height: 5px",
    );
    let in_fixed = t.el(fixed, "div", "display: block; height: 2px");
    let zero = t.el(
        body,
        "div",
        "position: absolute; left: 0; top: 0; width: 0; height: 0",
    );
    let none = t.el(body, "div", "display: none");
    let l = run(&t);
    let mut s = ScrollState::default();
    assert_eq!(l.scrolling_element(&t), Some(0));
    // Размер содержимого окна: переполнение `body` (8 + 2000) и высота корня с полями `body`.
    assert_eq!(l.scroll_size(&t, 0), size(2008.0, 1016.0));
    assert_eq!(l.scroll_size(&t, body), size(2000.0, 1000.0));
    // `scrollTop` элемента прокрутки окна — прокрутка окна, зажим в [0, 1208]×[0, 416].
    l.set_scroll_offset(&t, &mut s, 0, Some(5000.0), Some(100.4));
    assert_eq!(l.window_scroll(&s), so(1208, 100));
    assert_eq!(l.scroll_offset(&t, &s, 0), so(1208, 100));
    assert_eq!(l.scroll_offset(&t, &s, body), so(0, 0));
    l.set_scroll_offset(&t, &mut s, body, Some(0.0), Some(0.0));
    assert_eq!(l.window_scroll(&s), so(1208, 100));
    l.scroll_window(&mut s, None, Some(1e9));
    assert_eq!(l.window_scroll(&s), so(1208, 416));
    l.scroll_window(&mut s, None, Some(100.0));
    assert_eq!(
        l.bounding_client_rect(&s, big),
        rect(-1200.0, -92.0, 2000.0, 1000.0)
    );
    // `fixed` и его потомков прокрутка окна не сдвигает.
    assert_eq!(
        l.bounding_client_rect(&s, fixed),
        rect(10.0, 20.0, 5.0, 5.0)
    );
    assert_eq!(
        l.client_rects(&s, in_fixed),
        vec![rect(10.0, 20.0, 5.0, 2.0)]
    );
    // Рамка из одних нулей — нули без вычета прокрутки; у `getClientRects` вычет есть.
    assert_eq!(l.bounding_client_rect(&s, zero), PhysicalRect::default());
    assert_eq!(
        l.client_rects(&s, zero),
        vec![rect(-1208.0, -100.0, 0.0, 0.0)]
    );
    assert_eq!(l.bounding_client_rect(&s, none), PhysicalRect::default());
    assert!(l.client_rects(&s, none).is_empty());
}

#[test]
fn document_size_ignores_fixed_and_counts_absolute() {
    let (mut t, body) = doc();
    t.el(
        body,
        "div",
        "position: fixed; left: 3000px; top: 2000px; width: 10px; height: 10px",
    );
    t.el(
        body,
        "div",
        "position: absolute; left: 0; top: 700px; width: 10px; height: 10px",
    );
    let l = run(&t);
    assert_eq!(l.scroll_size(&t, 0), size(800.0, 710.0));
}

#[test]
fn ancestor_scroll_moves_descendants_in_containing_block_chain() {
    let (mut t, body) = doc();
    let outer = t.el(
        body,
        "div",
        "display: block; position: relative; width: 200px; height: 100px; overflow-x: auto; \
         overflow-y: auto",
    );
    let inner = t.el(
        outer,
        "div",
        "display: block; width: 100px; height: 50px; overflow-x: auto; overflow-y: auto",
    );
    let deep = t.el(inner, "div", "display: block; width: 400px; height: 400px");
    // Содержащий блок — `outer`: прокрутка `inner` его не сдвигает.
    let abs = t.el(
        inner,
        "div",
        "position: absolute; left: 0; top: 0; width: 10px; height: 10px",
    );
    t.el(
        outer,
        "div",
        "display: block; width: 1000px; height: 1000px",
    );
    t.el(body, "div", "display: block; width: 2000px; height: 2000px");
    let l = run(&t);
    let mut s = ScrollState::default();
    l.set_scroll_offset(&t, &mut s, outer, Some(30.0), Some(40.0));
    l.set_scroll_offset(&t, &mut s, inner, Some(5.0), Some(6.0));
    l.scroll_window(&mut s, Some(1.0), Some(2.0));
    assert_eq!(
        l.bounding_client_rect(&s, inner),
        rect(8.0 - 30.0 - 1.0, 8.0 - 40.0 - 2.0, 100.0, 50.0)
    );
    assert_eq!(
        l.bounding_client_rect(&s, deep),
        rect(8.0 - 35.0 - 1.0, 8.0 - 46.0 - 2.0, 400.0, 400.0)
    );
    assert_eq!(
        l.bounding_client_rect(&s, abs),
        rect(8.0 - 30.0 - 1.0, 8.0 - 40.0 - 2.0, 10.0, 10.0)
    );
}

/// Моноширинный замер: 10 px на символ, `ascent` 16, `descent` 4, `line_spacing` 20.
struct Mono;

impl untra_layout::TextMeasure for Mono {
    fn width(&self, text: &str, _: &untra_style::ComputedStyle) -> LayoutUnit {
        px(10.0 * text.chars().count() as f32)
    }
    fn metrics(&self, _: &untra_style::ComputedStyle) -> untra_layout::FontMetrics {
        untra_layout::FontMetrics {
            ascent: px(16.0),
            descent: px(4.0),
            line_spacing: px(20.0),
        }
    }
}

fn run_mono(t: &Tree) -> Layout {
    let mut styles = Styles::new(
        vec![],
        Media {
            viewport_width: 800.0,
            viewport_height: 600.0,
            default_font_size: 16.0,
        },
    );
    let viewport = Viewport {
        width: px(800.0),
        height: px(600.0),
    };
    layout(t, &mut styles, viewport, &Mono)
}

#[test]
fn inline_box_has_fragment_per_line() {
    let (mut t, body) = doc();
    let div = t.el(body, "div", "display: block; width: 100px");
    t.add_text(div, "aa ");
    let span = t.el(div, "span", "display: inline");
    t.add_text(span, "bbb ccc ddd");
    t.add_text(div, " e");
    let contents = t.el(body, "div", "display: contents");
    let l = run_mono(&t);
    let s = ScrollState::default();
    // «aa bbb ccc» — ровно 100 px, «ddd e» — на второй строке.
    assert_eq!(bx(&l, div), rect(8.0, 8.0, 100.0, 40.0));
    let frags = vec![rect(38.0, 8.0, 70.0, 20.0), rect(8.0, 28.0, 30.0, 20.0)];
    assert_eq!(l.client_rects(&s, span), frags);
    assert_eq!(
        l.bounding_client_rect(&s, span),
        rect(8.0, 8.0, 100.0, 40.0)
    );
    assert_eq!(l.offset_size(span), size(100.0, 40.0));
    // `offsetLeft`/`Top` — от первого фрагмента.
    assert_eq!(l.offset_position(&t, span), off2(38.0, 8.0));
    assert_eq!(l.client_size(&t, span), PhysicalSize::default());
    assert!(l.client_rects(&s, contents).is_empty());
}

/// Мягкий перенос (UAX #14 BA, `Character::TreatAsZeroWidthSpace`): без разрыва ширины нет, строка
/// рвётся после него, если рядом с дефисом (`Hyphen`, 10 px у `Mono`) хватает места, и дефис
/// входит в ширину отрезка строки.
#[test]
fn soft_hyphen_breaks_with_hyphen_width() {
    let build = |width: u32| {
        let (mut t, body) = doc();
        let div = t.el(body, "div", &format!("display: block; width: {width}px"));
        let span = t.el(div, "span", "display: inline");
        t.add_text(span, "ab\u{ad}cd\u{ad}ef");
        (t, div, span)
    };
    let (t, div, span) = build(100);
    let l = run_mono(&t);
    assert_eq!(bx(&l, div), rect(8.0, 8.0, 100.0, 20.0));
    assert_eq!(
        l.client_rects(&ScrollState::default(), span),
        vec![rect(8.0, 8.0, 60.0, 20.0)]
    );
    // «abcd» без дефиса влезло бы в 45, с ним — нет: разрыв после «ab».
    let (t, div, span) = build(45);
    let l = run_mono(&t);
    assert_eq!(bx(&l, div), rect(8.0, 8.0, 45.0, 40.0));
    assert_eq!(
        l.client_rects(&ScrollState::default(), span),
        vec![rect(8.0, 8.0, 30.0, 20.0), rect(8.0, 28.0, 40.0, 20.0)]
    );
    // «abcd-» ровно в 50.
    let (t, _, span) = build(50);
    let l = run_mono(&t);
    assert_eq!(
        l.client_rects(&ScrollState::default(), span),
        vec![rect(8.0, 8.0, 50.0, 20.0), rect(8.0, 28.0, 20.0, 20.0)]
    );
}

/// `hyphens: none` отключает мягкий перенос: разрыва нет (`EnableSoftHyphen(false)`).
#[test]
fn soft_hyphen_off_with_hyphens_none() {
    let (mut t, body) = doc();
    let div = t.el(body, "div", "display: block; width: 45px; hyphens: none");
    let span = t.el(div, "span", "display: inline");
    t.add_text(span, "ab\u{ad}cd\u{ad}ef");
    let l = run_mono(&t);
    assert_eq!(bx(&l, div), rect(8.0, 8.0, 45.0, 20.0));
    assert_eq!(
        l.client_rects(&ScrollState::default(), span),
        vec![rect(8.0, 8.0, 60.0, 20.0)]
    );
}

/// Закрывающий тег перед разрывом не отменяет дефис: место под него учитывается и там.
#[test]
fn soft_hyphen_before_close_tag_reserves_hyphen() {
    let (mut t, body) = doc();
    let div = t.el(body, "div", "display: block; width: 45px");
    let span = t.el(div, "span", "display: inline");
    t.add_text(span, "ab\u{ad}cd\u{ad}");
    t.add_text(div, "ef");
    let l = run_mono(&t);
    assert_eq!(bx(&l, div), rect(8.0, 8.0, 45.0, 40.0));
    assert_eq!(
        l.client_rects(&ScrollState::default(), span),
        vec![rect(8.0, 8.0, 30.0, 20.0), rect(8.0, 28.0, 20.0, 20.0)]
    );
}

#[test]
fn inline_box_fragment_edges() {
    let (mut t, body) = doc();
    let div = t.el(body, "div", "display: block; width: 300px");
    t.add_text(div, "x");
    let span = t.el(
        div,
        "span",
        "display: inline; margin-left: 5px; border: 2px solid; padding: 3px",
    );
    t.add_text(span, "ab");
    let l = run_mono(&t);
    let s = ScrollState::default();
    // Строка 20, базовая линия 16. Фрагмент — поле содержимого шрифта (16 + 4) плюс рамки и
    // отступы, по горизонтали — после «x» и поля 5; высоту строки он не меняет.
    assert_eq!(bx(&l, div).size.height, px(20.0));
    assert_eq!(
        l.client_rects(&s, span),
        vec![rect(8.0 + 10.0 + 5.0, 8.0 + 16.0 - 16.0 - 5.0, 30.0, 30.0)]
    );
    assert_eq!(l.offset_size(span), size(30.0, 30.0));
}

#[test]
fn whitespace_collapses_and_text_align() {
    let (mut t, body) = doc();
    let div = t.el(
        body,
        "div",
        "display: block; width: 100px; text-align: center",
    );
    t.add_text(div, "  x \n\t ");
    let span = t.el(div, "span", "display: inline");
    t.add_text(span, "ab");
    t.add_text(div, "   ");
    let right = t.el(
        body,
        "div",
        "display: block; width: 100px; text-align: right",
    );
    let r = t.el(right, "span", "display: inline");
    t.add_text(r, "abc   ");
    let l = run_mono(&t);
    let s = ScrollState::default();
    // «x ab» — 40 px, по центру: сдвиг 30.
    assert_eq!(
        l.client_rects(&s, span),
        vec![rect(8.0 + 50.0, 8.0, 20.0, 20.0)]
    );
    // Конечный пробел удалён: «abc» у правого края.
    assert_eq!(
        l.client_rects(&s, r),
        vec![rect(8.0 + 70.0, 28.0, 30.0, 20.0)]
    );
}

#[test]
fn preserved_whitespace_and_breaks() {
    let (mut t, body) = doc();
    let pre = t.el(
        body,
        "div",
        "display: block; white-space-collapse: preserve; text-wrap-mode: nowrap",
    );
    t.add_text(pre, "a\n\nb");
    let br = t.el(body, "div", "display: block");
    t.add_text(br, "ab");
    t.el(br, "br", "display: inline");
    t.add_text(br, "cd");
    let nowrap = t.el(
        body,
        "div",
        "display: block; width: 20px; text-wrap-mode: nowrap",
    );
    t.add_text(nowrap, "aaa bbb");
    let l = run_mono(&t);
    // Сохранённые переводы строк: три строки.
    assert_eq!(bx(&l, pre).size.height, px(60.0));
    assert_eq!(bx(&l, br).size.height, px(40.0));
    // Без переносов — одна строка, переполнение вправо.
    assert_eq!(bx(&l, nowrap).size.height, px(20.0));
    assert_eq!(l.scroll_size(&t, nowrap), size(70.0, 20.0));
}

#[test]
fn atomic_inline_sits_on_baseline() {
    let (mut t, body) = doc();
    let div = t.el(body, "div", "display: block");
    t.add_text(div, "a");
    let ib = t.el(
        div,
        "div",
        "display: inline-block; width: 30px; height: 50px",
    );
    let ib2 = t.el(div, "div", "display: inline-block; margin-left: 4px");
    t.add_text(ib2, "xy");
    let l = run_mono(&t);
    // Без строк базовая линия — нижний край поля: 50 над базовой линией, под ней — 4 strut.
    assert_eq!(bx(&l, div).size.height, px(54.0));
    assert_eq!(bx(&l, ib), rect(18.0, 8.0, 30.0, 50.0));
    // С текстом — базовая линия его строки (16 от верха).
    assert_eq!(
        bx(&l, ib2),
        rect(8.0 + 10.0 + 30.0 + 4.0, 8.0 + 50.0 - 16.0, 20.0, 20.0)
    );
}

/// Базовая линия `inline-block` по последнему блочному ребёнку (Blink
/// `PropagateBaselineFromBlockChild`): у ребёнка с `overflow: hidden` — нижний край его поля
/// (`ForceInlineBaselineSynthesis`, `IsOverflowValueScrollableBlock`), иначе — его последняя строка.
#[test]
fn inline_block_baseline_from_block_child() {
    for (overflow, line) in [("hidden", 35.0_f32), ("visible", 16.0)] {
        let (mut t, body) = doc();
        let div = t.el(body, "div", "display: block");
        t.add_text(div, "a");
        let ib = t.el(div, "div", "display: inline-block");
        let inner = t.el(
            ib,
            "div",
            &format!("display: block; height: 30px; margin-bottom: 5px; overflow: {overflow}"),
        );
        t.add_text(inner, "xy");
        let l = run_mono(&t);
        // Бокс 35 высотой, верх на верху строки; базовая линия строки — `line` от верха,
        // под ней — остаток бокса или 4 strut.
        assert_eq!(bx(&l, ib), rect(18.0, 8.0, 20.0, 35.0), "{overflow}");
        let below = (35.0 - line).max(4.0);
        assert_eq!(bx(&l, div).size.height, px(line + below), "{overflow}");
    }
}

#[test]
fn mixed_children_get_anonymous_blocks() {
    let (mut t, body) = doc();
    let div = t.el(body, "div", "display: block; width: 200px");
    t.add_text(div, "ab");
    let block = t.el(div, "div", "display: block; height: 7px");
    let span = t.el(div, "span", "display: inline");
    t.add_text(span, "cd");
    let l = run_mono(&t);
    let s = ScrollState::default();
    // Строка, блок, строка (CSS 2 §9.2.1.1).
    assert_eq!(bx(&l, block), rect(8.0, 28.0, 200.0, 7.0));
    assert_eq!(l.client_rects(&s, span), vec![rect(8.0, 35.0, 20.0, 20.0)]);
    assert_eq!(bx(&l, div).size.height, px(47.0));
}

#[test]
fn inline_block_width_from_lines() {
    let (mut t, body) = doc();
    let ib = t.el(body, "div", "display: inline-block");
    t.add_text(ib, "aaa bb");
    let narrow = t.el(body, "div", "display: block; width: 30px");
    let ib2 = t.el(narrow, "div", "display: inline-block");
    t.add_text(ib2, "aaa bb");
    let l = run_mono(&t);
    // max-content — 60; в 30 px — min-content 30, две строки.
    assert_eq!(bx(&l, ib).size, size(60.0, 20.0));
    assert_eq!(bx(&l, ib2).size, size(30.0, 40.0));
}

#[test]
fn overflow_propagates_to_viewport() {
    // Standards: `overflow` корня `visible` — `body` определяет окно и не прокручивается.
    let mk = |root: &str| {
        let mut t = Tree::new(root);
        let body = t.el(
            0,
            "body",
            "display: block; margin: 8px; height: 50px; overflow-x: hidden; overflow-y: hidden",
        );
        t.el(body, "div", "display: block; width: 2000px; height: 1000px");
        (t, body)
    };
    let (t, body) = mk("display: block");
    let l = run(&t);
    let mut s = ScrollState::default();
    l.set_scroll_offset(&t, &mut s, body, Some(10.0), Some(10.0));
    assert_eq!(l.scroll_offset(&t, &s, body), so(0, 0));
    assert_eq!(l.scroll_size(&t, body), size(2000.0, 1000.0));
    // Окно прокручивается и при `overflow: hidden` у него.
    assert_eq!(l.scroll_size(&t, 0), size(2008.0, 1008.0));
    l.set_scroll_offset(&t, &mut s, 0, Some(10.0), Some(10.0));
    assert_eq!(l.window_scroll(&s), so(10, 10));
    // `overflow` корня не `visible`: окно определяет корень, `body` — контейнер прокрутки.
    let (t, body) = mk("display: block; overflow-x: hidden; overflow-y: hidden");
    let l = run(&t);
    let mut s = ScrollState::default();
    l.set_scroll_offset(&t, &mut s, body, Some(5000.0), Some(5000.0));
    assert_eq!(l.scroll_offset(&t, &s, body), so(1216, 950));
    assert_eq!(l.scroll_size(&t, 0), size(800.0, 600.0));
    l.set_scroll_offset(&t, &mut s, 0, Some(10.0), Some(10.0));
    assert_eq!(l.window_scroll(&s), so(0, 0));
}

#[test]
fn rtl_viewport_from_body() {
    // `direction` окна — от `body` (Blink `PropagateStyleToViewport`); начало прокрутки справа.
    let mut t = Tree::new("display: block; direction: rtl");
    let body = t.el(0, "body", "display: block; margin: 8px");
    let big = t.el(body, "div", "display: block; width: 2000px; height: 10px");
    let l = run(&t);
    let mut s = ScrollState::default();
    assert_eq!(bx(&l, big).offset.left, px(-1208.0));
    assert_eq!(l.scroll_size(&t, 0).width, px(2008.0));
    l.scroll_window(&mut s, Some(-5000.0), None);
    assert_eq!(l.window_scroll(&s), so(-1208, 0));
    assert_eq!(l.bounding_client_rect(&s, big).offset.left, px(0.0));
    l.scroll_window(&mut s, Some(5.0), None);
    assert_eq!(l.window_scroll(&s), so(0, 0));
}

#[test]
fn quirks_scrolling_element_is_body() {
    let mk = |body_css: &str| {
        let mut t = Tree::new("display: block; overflow-x: hidden; overflow-y: hidden");
        let body = t.el(0, "body", body_css);
        t.el(body, "div", "display: block; width: 100px; height: 2000px");
        t.quirks = QuirksMode::Quirks;
        (t, body)
    };
    let (t, body) = mk("display: block; margin: 8px");
    let l = run(&t);
    let mut s = ScrollState::default();
    assert_eq!(l.scrolling_element(&t), Some(body));
    l.set_scroll_offset(&t, &mut s, body, None, Some(100.0));
    assert_eq!(l.window_scroll(&s), so(0, 100));
    assert_eq!(l.scroll_offset(&t, &s, body), so(0, 100));
    // Корень не элемент прокрутки окна и не контейнер прокрутки (определяет окно).
    assert_eq!(l.scroll_offset(&t, &s, 0), so(0, 0));
    assert_eq!(l.scroll_size(&t, body), size(800.0, 2016.0));
    // `body` — контейнер прокрутки: элемента прокрутки окна нет.
    let (t, body) = mk("display: block; margin: 8px; height: 50px; overflow-y: auto");
    let l = run(&t);
    assert_eq!(l.scrolling_element(&t), None);
    let mut s = ScrollState::default();
    l.set_scroll_offset(&t, &mut s, body, None, Some(10.0));
    assert_eq!(l.scroll_offset(&t, &s, body), so(0, 10));
    assert_eq!(l.window_scroll(&s), so(0, 0));
}

// --- Сетка: ожидания — по алгоритму Blink 157 (`GridPlacement`, `GridTrackSizingAlgorithm`,
// `GridLayoutAlgorithm`, `CalculateAutomaticRepetitions`, `LayoutGrid::TrackSizesForComputedStyle`).

/// Grid-контейнер в `body` (ширина содержимого 784 px, начало — (8, 8)) и его дети.
fn grid(css: &str, items: &[&str]) -> (Tree, u32, Vec<u32>) {
    let (mut t, body) = doc();
    let g = t.el(body, "div", css);
    let items = items.iter().map(|c| t.el(g, "div", c)).collect();
    (t, g, items)
}

fn units(v: &[f32]) -> Vec<LayoutUnit> {
    v.iter().map(|&v| px(v)).collect()
}

#[test]
fn grid_explicit_tracks_fr_minmax_and_gaps() {
    let (t, g, it) = grid(
        "display: grid; grid-template-columns: 100px 1fr 2fr; \
         grid-template-rows: 50px minmax(30px, auto); column-gap: 10px; row-gap: 5px",
        &["display: block"; 6],
    );
    let l = run(&t);
    // Свободное место 784 − 100 − 2·10 = 664: 1 fr = 664/3. Blink (`ExpandFlexibleTracks`)
    // переводит долю в `LayoutUnit` с отбрасыванием и переносит остаток на следующий набор:
    // 14165.33 → 14165/64 = 221.328125, 28330.67 + 0.33 → 28331/64 = 442.671875.
    let (c1, c2) = (14165.0 / 64.0, 28331.0 / 64.0);
    let x = [8.0, 118.0, 118.0 + c1 + 10.0];
    let w = [100.0, c1, c2];
    for (i, &e) in it.iter().enumerate() {
        let (col, row) = (i % 3, i / 3);
        // `minmax(30px, auto)` без содержимого: база 30, предел роста — max-content 0 → 30.
        let (y, h) = if row == 0 { (8.0, 50.0) } else { (63.0, 30.0) };
        assert_eq!(bx(&l, e), rect(x[col], y, w[col], h), "{i}");
    }
    assert_eq!(bx(&l, g), rect(8.0, 8.0, 784.0, 85.0));
    let tracks = l.grid_tracks(g).unwrap();
    assert_eq!(tracks.columns.sizes, units(&[100.0, c1, c2]));
    assert_eq!(tracks.rows.sizes, units(&[50.0, 30.0]));
    assert_eq!(
        (tracks.columns.explicit_start, tracks.columns.explicit_count),
        (0, 3)
    );
    assert_eq!(
        (tracks.rows.explicit_start, tracks.rows.explicit_count),
        (0, 2)
    );
    // Не grid-контейнер — дорожек нет.
    assert_eq!(l.grid_tracks(it[0]), None);
}

#[test]
fn subgrid_stretches_and_insets_tracks_by_mbp() {
    // WPT css-grid/subgrid/alignment-in-subgridded-axes-001: подсетка растянута по обеим
    // подсеточным осям, `align-self`/`justify-self` не действуют; её дорожки — дорожки
    // родителя без поля, рамки и отступа (10 + 10 + 10): элемент 40×40 в 30 от угла ячейки.
    let (mut t, g, subs) = grid(
        "display: grid; grid-auto-rows: 100px; grid-template-columns: 100px; width: 100px",
        &[
            "display: grid; grid-template: subgrid / subgrid; margin: 10px; padding: 10px; \
             border: solid 10px; align-self: start; justify-self: start",
            "display: grid; grid-template: subgrid / subgrid; margin: 10px; padding: 10px; \
             border: solid 10px; align-self: end; justify-self: center",
        ],
    );
    let items: Vec<u32> = subs.iter().map(|&s| t.el(s, "div", "")).collect();
    let l = run(&t);
    assert_eq!(bx(&l, items[0]), rect(38.0, 38.0, 40.0, 40.0));
    assert_eq!(bx(&l, items[1]), rect(38.0, 138.0, 40.0, 40.0));
    assert_eq!(bx(&l, subs[1]), rect(18.0, 118.0, 80.0, 80.0));
    assert_eq!(bx(&l, g), rect(8.0, 8.0, 100.0, 200.0));
}

#[test]
fn subgrid_items_size_parent_intrinsic_tracks() {
    // CSS Grid 2 §9: элементы подсетки участвуют в размере дорожек родителя по подсеточной
    // оси с «лишним полем» края подсетки (Blink `StartExtraMargin`): первая колонка —
    // 50 + 10 (отступ подсетки), вторая — 80. Строки подсетки свои (без `subgrid`): 10.
    let (mut t, g, it) = grid(
        "display: grid; grid-template-columns: auto auto; justify-content: start",
        &[
            "display: grid; grid-column: span 2; grid-template-columns: subgrid; \
             padding-left: 10px",
            "height: 5px",
            "height: 5px",
        ],
    );
    let a = t.el(it[0], "div", "width: 50px; height: 10px");
    let b = t.el(it[0], "div", "width: 80px; height: 10px");
    let l = run(&t);
    assert_eq!(bx(&l, it[0]), rect(8.0, 8.0, 140.0, 10.0));
    assert_eq!(bx(&l, a), rect(18.0, 8.0, 50.0, 10.0));
    assert_eq!(bx(&l, b), rect(68.0, 8.0, 80.0, 10.0));
    assert_eq!(bx(&l, it[1]), rect(8.0, 18.0, 60.0, 5.0));
    assert_eq!(bx(&l, it[2]), rect(68.0, 18.0, 80.0, 5.0));
    let tracks = l.grid_tracks(g).unwrap();
    assert_eq!(tracks.columns.sizes, units(&[60.0, 80.0]));
}

#[test]
fn subgrid_own_gap_shifts_tracks_by_half_difference() {
    // CSS Grid 2 §9.4: свой `column-gap` подсетки (10 против 20 у родителя) — разница поровну
    // по сторонам промежутка: дорожки подсетки 100 + 5, линии по центру промежутка родителя.
    // `normal` — промежуток родителя.
    let (mut t, _, it) = grid(
        "display: grid; grid-template-columns: 100px 100px; column-gap: 20px",
        &[
            "display: grid; grid-column: span 2; grid-template-columns: subgrid; column-gap: 10px",
            "display: grid; grid-column: span 2; grid-template-columns: subgrid",
        ],
    );
    let own: Vec<u32> = (0..2).map(|_| t.el(it[0], "div", "height: 10px")).collect();
    let normal: Vec<u32> = (0..2).map(|_| t.el(it[1], "div", "height: 10px")).collect();
    let l = run(&t);
    assert_eq!(bx(&l, own[0]), rect(8.0, 8.0, 105.0, 10.0));
    assert_eq!(bx(&l, own[1]), rect(123.0, 8.0, 105.0, 10.0));
    assert_eq!(bx(&l, normal[0]), rect(8.0, 18.0, 100.0, 10.0));
    assert_eq!(bx(&l, normal[1]), rect(128.0, 18.0, 100.0, 10.0));
}

/// Рамки `ids` от угла `body` (поле 8) сверяются с Chrome 157: `[x, y, w, h]`.
#[track_caller]
fn assert_boxes(l: &Layout, ids: &[u32], want: &[[f32; 4]]) {
    assert_eq!(ids.len(), want.len());
    for (i, (&id, &[x, y, w, h])) in ids.iter().zip(want).enumerate() {
        assert_eq!(bx(l, id), rect(x + 8.0, y + 8.0, w, h), "бокс {i}");
    }
}

#[test]
fn subgrid_rows_are_sized_at_final_column_widths() {
    // Подсетка только по строкам: вклад её элементов в строки родителя меряется при их
    // итоговой ширине, а не при min-content (карточки с текстом). Четыре по 50 в ширину 190 —
    // две строки по 10, в 100 — две, в min-content (50) было бы четыре. Числа — Chrome 157.
    let (mut t, g, it) = grid(
        "display: grid; width: 400px; grid-template-columns: 200px 200px; \
         grid-template-rows: auto auto",
        &[
            "display: grid; grid-row: span 2; grid-template-rows: subgrid; padding: 5px",
            "display: grid; grid-row: span 2; grid-template-rows: subgrid; \
             grid-template-columns: 100px 1fr",
        ],
    );
    let mut wrap = |p: u32| {
        let f = t.el(p, "div", "display: flex; flex-wrap: wrap");
        for _ in 0..4 {
            t.el(f, "div", "width: 50px; height: 10px");
        }
        f
    };
    let (a, b) = (wrap(it[0]), wrap(it[1]));
    let c = t.el(it[0], "div", "height: 10px");
    let l = run(&t);
    assert_boxes(
        &l,
        &[g, it[0], a, c, it[1], b],
        &[
            [0.0, 0.0, 400.0, 40.0],
            [0.0, 0.0, 200.0, 40.0],
            [5.0, 5.0, 190.0, 20.0],
            [5.0, 25.0, 190.0, 10.0],
            [200.0, 0.0, 200.0, 40.0],
            [200.0, 0.0, 100.0, 25.0],
        ],
    );
}

#[test]
fn subgrid_inherits_line_names_and_areas() {
    // CSS Grid 2 §9.2: имена линий родителя видны в подсетке (WPT subgrid/line-names-001).
    let (mut t, _, it) = grid(
        "display: grid; width: 400px; grid-template-columns: [full-start] 50px [content-start] \
         1fr 1fr [content-end] 50px [full-end]",
        &["display: grid; grid-column: full; grid-template-columns: subgrid"],
    );
    let items = ["content", "full-start", "content-end / full-end"]
        .map(|c| t.el(it[0], "div", &format!("height: 10px; grid-column: {c}")));
    assert_boxes(
        &run(&t),
        &items,
        &[
            [50.0, 0.0, 300.0, 10.0],
            [0.0, 10.0, 50.0, 10.0],
            [350.0, 10.0, 50.0, 10.0],
        ],
    );
    // Области родителя обрезаны охватом подсетки (WPT subgrid/subgridded-areas).
    let (mut t, _, it) = grid(
        "display: grid; width: 400px; grid-template: 'h h h h' 20px 'n m m a' 40px \
         'f f f f' 20px / 50px 1fr 1fr 50px",
        &["display: grid; grid-area: 1 / 2 / -1 / 4; grid-template: subgrid / subgrid"],
    );
    let items =
        ["h", "m", "f"].map(|a| t.el(it[0], "div", &format!("height: 10px; grid-area: {a}")));
    assert_boxes(
        &run(&t),
        &items,
        &[
            [50.0, 0.0, 300.0, 10.0],
            [50.0, 20.0, 300.0, 10.0],
            [50.0, 60.0, 300.0, 10.0],
        ],
    );
}

#[test]
fn subgrid_auto_fill_line_names() {
    // `subgrid repeat(auto-fill, …)`: повторов столько, сколько вмещает охват; наборы вокруг —
    // вне повтора. Числа — Chrome 157.
    let (mut t, _, it) = grid(
        "display: grid; width: 400px; grid-template-columns: repeat(8, 50px)",
        &[
            "display: grid; grid-column: 1 / -1; \
             grid-template-columns: subgrid repeat(auto-fill, [a] [b])",
            "display: grid; grid-column: 2 / -2; \
             grid-template-columns: subgrid [s] repeat(auto-fill, [a]) [e]",
        ],
    );
    let mut item = |p: u32, c: &str| t.el(p, "div", &format!("height: 10px; grid-column: {c}"));
    let items = [
        item(it[0], "a 2 / b 3"),
        item(it[0], "b 4"),
        item(it[0], "b / span a 2"),
        item(it[1], "s / a 3"),
        item(it[1], "a 2 / e"),
    ];
    assert_boxes(
        &run(&t),
        &items,
        &[
            [100.0, 0.0, 150.0, 10.0],
            [350.0, 0.0, 50.0, 10.0],
            [50.0, 10.0, 150.0, 10.0],
            [50.0, 20.0, 150.0, 10.0],
            [150.0, 30.0, 200.0, 10.0],
        ],
    );
}

#[test]
fn subgrid_ignores_own_size_in_subgridded_axes() {
    // CSS Grid 2 §9: по подсеточной оси подсетка всегда растянута, `width`, `max-width`,
    // `justify-self` и `auto`-поля не действуют (WPT subgrid/subgrid-stretch), а соотношение
    // сторон переносит её размер на другую ось.
    let (mut t, _, it) = grid(
        "display: grid; width: 400px; grid-template-columns: 100px 100px; align-items: start",
        &[
            "display: grid; grid-column: span 2; grid-template-columns: subgrid; width: 50px; \
             max-width: 30px; margin: 0 auto; justify-self: end; height: 10px",
            "display: grid; grid-column: span 2; grid-template-columns: subgrid; aspect-ratio: 4",
        ],
    );
    let child = t.el(it[0], "div", "grid-column: 2");
    assert_boxes(
        &run(&t),
        &[it[0], child, it[1]],
        &[
            [0.0, 0.0, 200.0, 10.0],
            [100.0, 0.0, 100.0, 10.0],
            [0.0, 10.0, 200.0, 50.0],
        ],
    );
}

#[test]
fn subgrid_in_rtl_grid() {
    // Отступ подсетки `rtl`-сетки слева — у её последней дорожки; `ltr`-подсетка видит дорожки
    // в обратном порядке (WPT subgrid/writing-directions-001). Числа — Chrome 157.
    let (mut t, _, it) = grid(
        "display: grid; direction: rtl; width: 400px; grid-template-columns: 50px 100px 70px",
        &[
            "display: grid; grid-column: span 3; grid-template-columns: subgrid; \
             padding-left: 20px",
            "display: grid; direction: ltr; grid-column: span 3; \
             grid-template-columns: subgrid; padding-left: 20px",
        ],
    );
    let items: Vec<u32> = [it[0], it[0], it[0], it[1], it[1], it[1]]
        .iter()
        .map(|&p| t.el(p, "div", "height: 10px"))
        .collect();
    assert_boxes(
        &run(&t),
        &items,
        &[
            [350.0, 0.0, 50.0, 10.0],
            [250.0, 0.0, 100.0, 10.0],
            [200.0, 0.0, 50.0, 10.0],
            [200.0, 10.0, 50.0, 10.0],
            [250.0, 10.0, 100.0, 10.0],
            [350.0, 10.0, 50.0, 10.0],
        ],
    );
}

#[test]
fn subgrid_clamps_items_before_auto_placement() {
    // Элементы зажаты в охват подсетки до авторазмещения: остальные обтекают уже зажатые места
    // (Blink `RunAutoPlacementAlgorithm`, шаг 4). Числа — Chrome 157.
    let (mut t, _, it) = grid(
        "display: grid; width: 400px; grid-template-columns: 100px 100px 100px",
        &["display: grid; grid-column: 1 / span 2; grid-template-columns: subgrid"],
    );
    let items: Vec<u32> = ["-5 / span 2", "span 5", "auto", "7", "auto"]
        .iter()
        .map(|c| t.el(it[0], "div", &format!("height: 10px; grid-column: {c}")))
        .collect();
    assert_boxes(
        &run(&t),
        &items,
        &[
            [0.0, 0.0, 100.0, 10.0],
            [0.0, 10.0, 200.0, 10.0],
            [0.0, 20.0, 100.0, 10.0],
            [100.0, 20.0, 100.0, 10.0],
            [100.0, 20.0, 100.0, 10.0],
        ],
    );
}

#[test]
fn subgrid_percentages_resolve_against_its_area() {
    // `gap` в процентах — от содержимого подсетки, поля и отступы — от ширины её области, а не
    // всей сетки. Числа — Chrome 157.
    let (mut t, _, it) = grid(
        "display: grid; width: 400px; grid-template-columns: 100px 100px 100px",
        &[
            "display: grid; grid-column: span 2; grid-template-columns: subgrid; column-gap: 10%",
            "display: grid; grid-column: 2 / span 2; grid-template-columns: subgrid; \
             padding: 0 10%; margin-left: 5%",
        ],
    );
    let items: Vec<u32> = [it[0], it[0], it[1], it[1]]
        .iter()
        .map(|&p| t.el(p, "div", "height: 10px"))
        .collect();
    assert_boxes(
        &run(&t),
        &items,
        &[
            [0.0, 0.0, 90.0, 10.0],
            [110.0, 0.0, 90.0, 10.0],
            [130.0, 10.0, 70.0, 10.0],
            [200.0, 10.0, 80.0, 10.0],
        ],
    );
}

#[test]
fn subgrid_gap_larger_than_tracks() {
    // Дорожка подсетки меньше нуля, если половины разницы промежутков её съедают: линии стоят
    // раньше, нулём ограничена только область элемента (WPT subgrid/grid-gap-010, -011).
    let (mut t, _, it) = grid(
        "display: grid; width: 300px; grid-template-columns: 100px 100px 100px",
        &["display: grid; grid-column: span 3; grid-template-columns: subgrid; gap: 150px"],
    );
    let items = [
        t.el(it[0], "div", "width: 100px; height: 10px; grid-column: 2"),
        t.el(it[0], "div", "width: 100px; height: 10px; grid-column: 3"),
        t.el(it[0], "div", "height: 10px; grid-column: 2; grid-row: 2"),
    ];
    assert_boxes(
        &run(&t),
        &items,
        &[
            [175.0, 0.0, 100.0, 10.0],
            [275.0, 0.0, 100.0, 10.0],
            [175.0, 160.0, 0.0, 10.0],
        ],
    );
}

#[test]
fn subgrid_ratio_does_not_replace_stretch() {
    // Высота от строк родителя переносится через `aspect-ratio` в ширину, только если по ширине
    // подсетка не растянута. Числа — Chrome 157.
    let (t, _, it) = grid(
        "display: grid; width: 600px; grid-template: 60px / 300px 300px",
        &[
            "display: grid; grid-template-rows: subgrid; aspect-ratio: 3",
            "display: grid; grid-template-rows: subgrid; aspect-ratio: 3; justify-self: start",
        ],
    );
    assert_boxes(
        &run(&t),
        &it,
        &[[0.0, 0.0, 300.0, 60.0], [300.0, 0.0, 180.0, 60.0]],
    );
}

#[test]
fn subgrid_columns_keep_baseline_alignment() {
    // Подсетка только по колонкам выравнивается в строке по базовой линии, как обычный элемент
    // (WPT subgrid/subgrid-baseline-010).
    let (mut t, _, it) = grid(
        "display: grid; width: 100px; grid-template-columns: 50px 50px; align-items: baseline",
        &["display: grid; grid-template-columns: subgrid"; 2],
    );
    t.el(it[0], "div", "height: 10px");
    t.el(it[1], "div", "height: 30px");
    assert_boxes(
        &run(&t),
        &it,
        &[[0.0, 20.0, 50.0, 10.0], [50.0, 0.0, 50.0, 30.0]],
    );
}

#[test]
fn fieldset_is_not_a_subgrid() {
    // Сетка в `fieldset` — анонимный бокс (WPT subgrid/independent-formatting-context-fieldset): две
    // неявные строки делят высоту поровну, а не берут 0 и 100 у родителя.
    let (mut t, g, _) = grid(
        "display: grid; width: 100px; grid-template-rows: 0px 100px",
        &[],
    );
    let f = t.el(
        g,
        "fieldset",
        "display: grid; margin: 0; border: 0; padding: 0; height: 100px; \
         grid-row: span 2; grid-template-rows: subgrid",
    );
    let second = t.el(f, "div", "grid-row: 2");
    assert_boxes(&run(&t), &[second], &[[0.0, 50.0, 100.0, 50.0]]);
}

#[test]
fn grid_intrinsic_tracks_and_maximize() {
    // `auto` — max-content вклад (80), `1fr` — остаток 220.
    let (t, _, it) = grid(
        "display: grid; grid-template-columns: auto 1fr; width: 300px",
        &[
            "display: block; width: 80px; height: 10px",
            "display: block",
        ],
    );
    let l = run(&t);
    assert_eq!(bx(&l, it[0]), rect(8.0, 8.0, 80.0, 10.0));
    assert_eq!(bx(&l, it[1]), rect(88.0, 8.0, 220.0, 10.0));
    // Базы 100 и 50; «Maximize Tracks» доводит первую до предела 200 (у гибкой предел — база),
    // затем 1 fr = 400 − 200 = 200 ≥ 50.
    let (t, g, it) = grid(
        "display: grid; grid-template-columns: minmax(100px, 200px) minmax(50px, 1fr); \
         width: 400px; grid-auto-rows: 10px",
        &["display: block"; 2],
    );
    let l = run(&t);
    assert_eq!(bx(&l, it[0]), rect(8.0, 8.0, 200.0, 10.0));
    assert_eq!(bx(&l, it[1]), rect(208.0, 8.0, 200.0, 10.0));
    assert_eq!(
        l.grid_tracks(g).unwrap().columns.sizes,
        units(&[200.0, 200.0])
    );
    // `fit-content(50px)`: max-content 120 ограничен 50, база — min-content 120 (ширина задана).
    let (t, _, it) = grid(
        "display: grid; grid-template-columns: fit-content(50px) fit-content(200px) 1fr; \
         width: 400px",
        &[
            "display: block; width: 120px; height: 10px",
            "display: block; width: 30px; height: 10px",
            "display: block; height: 10px",
        ],
    );
    let l = run(&t);
    assert_eq!(bx(&l, it[0]), rect(8.0, 8.0, 120.0, 10.0));
    assert_eq!(bx(&l, it[1]), rect(128.0, 8.0, 30.0, 10.0));
    assert_eq!(bx(&l, it[2]), rect(158.0, 8.0, 250.0, 10.0));
}

#[test]
fn grid_auto_fill_and_auto_fit() {
    // `CalculateAutomaticRepetitions`: ⌊(350 + 10) / (100 + 10)⌋ = 3 повтора.
    let css = |kw: &str| {
        format!(
            "display: grid; grid-template-columns: repeat({kw}, 100px); column-gap: 10px; \
             width: 350px; justify-content: center; grid-auto-rows: 10px"
        )
    };
    let (t, g, it) = grid(&css("auto-fill"), &["display: block"; 2]);
    let l = run(&t);
    // Три дорожки: 3·100 + 2·10 = 320, по центру — сдвиг 15.
    assert_eq!(bx(&l, it[0]), rect(23.0, 8.0, 100.0, 10.0));
    assert_eq!(bx(&l, it[1]), rect(133.0, 8.0, 100.0, 10.0));
    let tracks = l.grid_tracks(g).unwrap();
    assert_eq!(tracks.columns.sizes, units(&[100.0, 100.0, 100.0]));
    assert_eq!(tracks.columns.explicit_count, 3);
    // `auto-fit`: пустая третья дорожка свёрнута вместе с промежутком — 210, сдвиг 70.
    let (t, g, it) = grid(&css("auto-fit"), &["display: block"; 2]);
    let l = run(&t);
    assert_eq!(bx(&l, it[0]), rect(78.0, 8.0, 100.0, 10.0));
    assert_eq!(bx(&l, it[1]), rect(188.0, 8.0, 100.0, 10.0));
    assert_eq!(
        l.grid_tracks(g).unwrap().columns.sizes,
        units(&[100.0, 100.0, 0.0])
    );
    // Неявные дорожки после повтора: `auto-fill` по `minmax(120px, 1fr)` в 784 — 6 дорожек
    // (⌊784 / 120⌋), по 1 fr = 784/6; седьмой элемент — во второй строке.
    let (t, g, it) = grid(
        "display: grid; grid-template-columns: repeat(auto-fill, minmax(120px, 1fr)); \
         grid-auto-rows: 10px",
        &["display: block"; 7],
    );
    let l = run(&t);
    let tracks = l.grid_tracks(g).unwrap();
    assert_eq!(tracks.columns.explicit_count, 6);
    assert_eq!(
        bx(&l, it[6]).offset,
        PhysicalOffset {
            left: px(8.0),
            top: px(18.0)
        }
    );
}

#[test]
fn grid_line_placement() {
    let (t, _, it) = grid(
        "display: grid; grid-template-columns: [a] 50px [b] 50px [c] 50px; \
         grid-template-rows: 20px 20px",
        &[
            "display: block; grid-column: b / span 2; grid-row: 2",
            "display: block; grid-column: -2",
            "display: block",
        ],
    );
    let l = run(&t);
    // Определённая позиция по обеим осям — первым; затем по курсору: столбец 3 в строке 1,
    // затем первая свободная ячейка — строка 2, столбец 1.
    assert_eq!(bx(&l, it[0]), rect(58.0, 28.0, 100.0, 20.0));
    assert_eq!(bx(&l, it[1]), rect(108.0, 8.0, 50.0, 20.0));
    assert_eq!(bx(&l, it[2]), rect(8.0, 28.0, 50.0, 20.0));
    // Отрицательная линия за пределами явной сетки создаёт неявную дорожку перед ней.
    let (t, g, it) = grid(
        "display: grid; grid-template-columns: 50px; grid-auto-columns: 30px; \
         grid-auto-rows: 10px",
        &[
            "display: block; grid-column: -3",
            "display: block; grid-column: 1",
        ],
    );
    let l = run(&t);
    assert_eq!(bx(&l, it[0]), rect(8.0, 8.0, 30.0, 10.0));
    assert_eq!(bx(&l, it[1]), rect(38.0, 8.0, 50.0, 10.0));
    let tracks = l.grid_tracks(g).unwrap();
    assert_eq!(tracks.columns.sizes, units(&[30.0, 50.0]));
    assert_eq!(tracks.columns.explicit_start, 1);
    // Имена в повторе: второе `x` — линия 2; `y` — линия 3, за ней неявная дорожка `auto`.
    let (t, _, it) = grid(
        "display: grid; grid-template-columns: repeat(2, [x] 30px) [y]; \
         grid-auto-columns: 20px; grid-auto-rows: 10px",
        &[
            "display: block; grid-column: x 2",
            "display: block; grid-column: y; grid-row: 1",
        ],
    );
    let l = run(&t);
    assert_eq!(bx(&l, it[0]), rect(38.0, 8.0, 30.0, 10.0));
    assert_eq!(bx(&l, it[1]), rect(68.0, 8.0, 20.0, 10.0));
}

#[test]
fn grid_template_areas() {
    let (t, _, it) = grid(
        "display: grid; grid-template-areas: \"head head\" \"side main\"; \
         grid-template-columns: 100px 1fr; grid-template-rows: 30px 40px",
        &[
            "display: block; grid-area: main",
            "display: block; grid-area: head",
            "display: block; grid-row: side-start; grid-column: side-start / side-end",
        ],
    );
    let l = run(&t);
    assert_eq!(bx(&l, it[0]), rect(108.0, 38.0, 684.0, 40.0));
    assert_eq!(bx(&l, it[1]), rect(8.0, 8.0, 784.0, 30.0));
    assert_eq!(bx(&l, it[2]), rect(8.0, 38.0, 100.0, 40.0));
}

#[test]
fn grid_auto_flow_dense_and_column() {
    let items = [
        "display: block; grid-column: span 2; height: 10px",
        "display: block; grid-column: span 2; height: 10px",
        "display: block; height: 10px",
    ];
    let css = |flow: &str| {
        format!("display: grid; grid-template-columns: 50px 50px 50px; grid-auto-flow: {flow}")
    };
    // Без `dense` курсор не возвращается: третий — после второго, в строке 2.
    let (t, _, it) = grid(&css("row"), &items);
    let l = run(&t);
    assert_eq!(bx(&l, it[1]), rect(8.0, 18.0, 100.0, 10.0));
    assert_eq!(bx(&l, it[2]), rect(108.0, 18.0, 50.0, 10.0));
    // `dense` — первая свободная ячейка с начала: строка 1, столбец 3.
    let (t, _, it) = grid(&css("row dense"), &items);
    let l = run(&t);
    assert_eq!(bx(&l, it[2]), rect(108.0, 8.0, 50.0, 10.0));
    // `column`: по столбцам в двух явных строках; неявные столбцы `auto` делят ширину.
    let (t, _, it) = grid(
        "display: grid; grid-auto-flow: column; grid-template-rows: 10px 10px",
        &["display: block"; 3],
    );
    let l = run(&t);
    assert_eq!(bx(&l, it[0]), rect(8.0, 8.0, 392.0, 10.0));
    assert_eq!(bx(&l, it[1]), rect(8.0, 18.0, 392.0, 10.0));
    assert_eq!(bx(&l, it[2]), rect(400.0, 8.0, 392.0, 10.0));
}

#[test]
fn grid_alignment() {
    let (t, _, it) = grid(
        "display: grid; grid-template-columns: 100px 100px; grid-template-rows: 40px 40px; \
         width: 300px; height: 200px; justify-content: space-between; \
         align-content: space-between; justify-items: center; align-items: end",
        &[
            "display: block; width: 20px; height: 10px",
            "display: block; width: 20px; height: 10px; grid-area: 2 / 2; \
             justify-self: end; align-self: start",
            "display: block; grid-area: 2 / 1; justify-self: stretch; align-self: stretch",
        ],
    );
    let l = run(&t);
    // Свободное место 100 по ширине и 120 по высоте уходит в промежуток между дорожками.
    assert_eq!(bx(&l, it[0]), rect(48.0, 38.0, 20.0, 10.0));
    assert_eq!(bx(&l, it[1]), rect(288.0, 168.0, 20.0, 10.0));
    assert_eq!(bx(&l, it[2]), rect(8.0, 168.0, 100.0, 40.0));
    // `normal` у `align-content`/`justify-content` сетки — `stretch`: дорожки `auto` растут.
    let (t, _, it) = grid(
        "display: grid; grid-template-columns: auto auto; height: 100px; \
         grid-template-rows: auto 20px",
        &["display: block; width: 10px; height: 10px"],
    );
    let l = run(&t);
    // Столбцы: (784 − 2·10)/2 = 392 сверху; строка `auto`: 100 − 20 = 80; элемент — у начала.
    assert_eq!(bx(&l, it[0]), rect(8.0, 8.0, 10.0, 10.0));
}

#[test]
fn grid_out_of_flow_child_uses_grid_area() {
    let (t, _, it) = grid(
        "display: grid; position: relative; grid-template-columns: 100px 100px; \
         grid-template-rows: 50px 50px; padding: 5px",
        &[
            "position: absolute; grid-column: 2; grid-row: 2; left: 0; top: 0; \
             width: 10px; height: 10px",
            "position: absolute; left: 0; top: 0; width: 10px; height: 10px",
            "position: absolute; grid-column: 1 / 3; grid-row: 1; left: 0; right: 0; \
             top: 0; bottom: 0",
        ],
    );
    let l = run(&t);
    // Содержащий блок — область сетки (CSS Grid 1 §9.1); `auto`-линия (здесь и у
    // `grid-row: 1` — конец) даёт край поля отступа: низ третьего — 8 + 110.
    assert_eq!(bx(&l, it[0]), rect(113.0, 63.0, 10.0, 10.0));
    assert_eq!(bx(&l, it[1]), rect(8.0, 8.0, 10.0, 10.0));
    assert_eq!(bx(&l, it[2]), rect(13.0, 13.0, 200.0, 105.0));
}

#[test]
fn grid_percent_row_gap_with_auto_height() {
    // Blink: `CalculateGutterSize` при неопределённой высоте даёт 0, высота — 2·20 = 40;
    // затем `NeedsAdditionalLayoutPass` (процент в `row-gap`) повторяет разметку с высотой
    // 40: промежуток 4, высота контейнера остаётся 40. Столбцы: 25% · 784 = 196.
    let (t, g, it) = grid(
        "display: grid; row-gap: 10%; column-gap: 25%; grid-template-columns: 100px 100px; \
         grid-auto-rows: 20px",
        &["display: block"; 3],
    );
    let l = run(&t);
    assert_eq!(bx(&l, it[1]), rect(304.0, 8.0, 100.0, 20.0));
    assert_eq!(bx(&l, it[2]), rect(8.0, 32.0, 100.0, 20.0));
    assert_eq!(bx(&l, g), rect(8.0, 8.0, 784.0, 40.0));
}

#[test]
fn grid_without_items_sizes_explicit_tracks() {
    // Пустая сетка: явные дорожки есть и без элементов (Blink — высота 50 + 5 + 20).
    let (t, g, _) = grid(
        "display: grid; grid-template-rows: 50px 20px; row-gap: 5px; \
         grid-template-columns: 100px 1fr",
        &[],
    );
    let l = run(&t);
    assert_eq!(bx(&l, g), rect(8.0, 8.0, 784.0, 75.0));
    let tracks = l.grid_tracks(g).unwrap();
    assert_eq!(tracks.columns.sizes, units(&[100.0, 684.0]));
    assert_eq!(tracks.rows.sizes, units(&[50.0, 20.0]));
    // Пустой flex-контейнер: размер — как у блока без содержимого.
    let (t, g, _) = grid("display: flex; padding: 3px", &[]);
    assert_eq!(bx(&run(&t), g), rect(8.0, 8.0, 784.0, 6.0));
}

/// Ширина 4.01 px на символ с округлением вверх до 1/64, как `SnappedWidth`.
struct Fractional;

impl untra_layout::TextMeasure for Fractional {
    fn width(&self, text: &str, _: &untra_style::ComputedStyle) -> LayoutUnit {
        LayoutUnit::from_f32_ceil(4.01 * text.chars().count() as f32)
    }
    fn metrics(&self, style: &untra_style::ComputedStyle) -> untra_layout::FontMetrics {
        NoTextShaping {
            line_height: px(20.0),
        }
        .metrics(style)
    }
}

#[test]
fn line_width_is_snapped_once_per_text_element() {
    let (mut t, body) = doc();
    let ib = t.el(body, "span", "display: inline-block");
    t.add_text(ib, "a b c d");
    let mut styles = Styles::new(
        vec![],
        Media {
            viewport_width: 800.0,
            viewport_height: 600.0,
            default_font_size: 16.0,
        },
    );
    let viewport = Viewport {
        width: px(800.0),
        height: px(600.0),
    };
    let l = layout(&t, &mut styles, viewport, &Fractional);
    // ceil64(7 * 4.01), а не сумма ceil64 по семи отрезкам (1799/64).
    assert_eq!(bx(&l, ib).size.width, LayoutUnit::from_f32_ceil(4.01 * 7.0));
    // Разрыв по той же ширине: последнее слово не переносится, строка одна.
    assert_eq!(bx(&l, ib).size.height, px(20.0));
}

#[test]
fn very_deep_tree_does_not_overflow_stack() {
    let h = std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(|| {
            let (mut t, body) = doc();
            let mut p = body;
            for _ in 0..20_000 {
                p = t.el(p, "div", "display: block");
            }
            let l = run(&t);
            assert!(l.border_box(body).is_some());
        })
        .unwrap();
    h.join().unwrap();
}

#[test]
fn scroll_size_and_range_ignore_document_position() {
    let (mut t, body) = doc();
    let sc = t.el(
        body,
        "div",
        "display: block; margin-left: 0.5px; width: 100px; height: 50px; overflow: hidden",
    );
    t.el(sc, "div", "display: block; width: 150.5px; height: 10px");
    let l = run(&t);
    assert_eq!(l.scroll_size(&t, sc).width, LayoutUnit::from_int(151));
    let mut s = ScrollState::default();
    l.set_scroll_offset(&t, &mut s, sc, Some(500.0), None);
    assert_eq!(l.scroll_offset(&t, &s, sc), so(51, 0));
}

#[test]
fn inline_offset_parent_measures_from_first_fragment() {
    let (mut t, body) = doc();
    let d = t.el(body, "div", "display: block; width: 120px");
    t.add_text(d, "xxxx ");
    let span = t.el(d, "span", "display: inline; position: relative");
    t.add_text(span, "aaa");
    t.el(span, "br", "");
    let b = t.el(span, "b", "display: inline");
    t.add_text(b, "c");
    let mut styles = Styles::new(
        vec![],
        Media {
            viewport_width: 800.0,
            viewport_height: 600.0,
            default_font_size: 16.0,
        },
    );
    let viewport = Viewport {
        width: px(800.0),
        height: px(600.0),
    };
    let l = layout(&t, &mut styles, viewport, &Fractional);
    assert_eq!(l.offset_parent(&t, b), Some(span));
    let first = l.client_rects(&ScrollState::default(), span)[0];
    let bl = l.client_rects(&ScrollState::default(), b)[0];
    assert!(first.offset.left > bl.offset.left);
    assert_eq!(
        l.offset_position(&t, b).left,
        bl.offset.left - first.offset.left
    );
}

#[test]
fn br_has_line_break_fragment() {
    let (mut t, body) = doc();
    let d = t.el(body, "div", "display: block; width: 300px");
    t.add_text(d, "aa ");
    let br1 = t.el(d, "br", "");
    let br2 = t.el(d, "br", "");
    t.add_text(d, "c");
    let wbr = t.el(d, "wbr", "");
    let mut styles = Styles::new(
        vec![],
        Media {
            viewport_width: 800.0,
            viewport_height: 600.0,
            default_font_size: 16.0,
        },
    );
    let viewport = Viewport {
        width: px(800.0),
        height: px(600.0),
    };
    let l = layout(&t, &mut styles, viewport, &Fractional);
    let s = ScrollState::default();
    // Blink `LayoutBR`: фрагмент «\n» нулевой ширины в конце строки (пробел перед ним схлопнут),
    // высота — шрифт строки; второй `br` — один на своей строке.
    let aa = l.text_rects(&s, 0)[0];
    let end = aa.offset.left + aa.size.width;
    assert_eq!(
        l.bounding_client_rect(&s, br1),
        rect(end.to_f32(), 8.0, 0.0, 20.0)
    );
    assert_eq!(l.client_rects(&s, br2), vec![rect(8.0, 28.0, 0.0, 20.0)]);
    assert_eq!(bx(&l, d).size.height, px(60.0));
    // Не `LayoutBoxModelObject`: `offset*` — 0, `offsetParent` — по предкам.
    assert_eq!(l.offset_parent(&t, br1), Some(body));
    assert_eq!(l.offset_size(br1), PhysicalSize::default());
    assert_eq!(l.border_box(br1), None);
    // `wbr` (`LayoutWordBreak`) в `Element::ClientQuads` не входит.
    assert!(l.client_rects(&s, wbr).is_empty());
}

#[test]
fn quirks_html_and_body_fill_window() {
    let (mut t, body) = doc();
    t.el(body, "div", "display: block; height: 10px");
    let l = run(&t);
    assert_eq!(bx(&l, body).size.height, px(10.0));
    t.quirks = QuirksMode::Quirks;
    let l = run(&t);
    assert_eq!(bx(&l, body).size.height, px(584.0));
    assert_eq!(bx(&l, 0).size.height, px(600.0));
}

#[test]
fn inline_offset_parent_applies_to_out_of_flow_and_skips_border() {
    let (mut t, body) = doc();
    let d = t.el(body, "div", "display: block; width: 120px");
    t.add_text(d, "xxxx ");
    let span = t.el(
        d,
        "span",
        "display: inline; position: relative; border-left: 3px solid",
    );
    t.add_text(span, "aaa");
    t.el(span, "br", "");
    let abs = t.el(
        span,
        "div",
        "position: absolute; left: 5px; top: 7px; width: 4px; height: 4px",
    );
    let l = run(&t);
    assert_eq!(l.offset_parent(&t, abs), Some(span));
    let first = l.client_rects(&ScrollState::default(), span)[0];
    let a = bx(&l, abs);
    assert_eq!(
        l.offset_position(&t, abs).left,
        a.offset.left - first.offset.left
    );
    assert_eq!(
        l.offset_position(&t, abs).top,
        a.offset.top - first.offset.top
    );
}

/// Вынесенный потомок позиционированного строчного бокса: содержащий блок — поле отступа
/// бокса по фрагментам (Blink `ComputeInlineContainerGeometry`), CSS Position 3 §3.1.
#[test]
fn abspos_in_relative_inline_uses_fragment_box() {
    let (mut t, body) = doc();
    let div = t.el(body, "div", "display: block; width: 300px");
    t.add_text(div, "xxxx ");
    let span = t.el(div, "span", "display: inline; position: relative");
    t.add_text(span, "aaa");
    let abs = t.el(
        span,
        "div",
        "position: absolute; left: 0; top: 100%; width: 4px; height: 4px",
    );
    let l = run_mono(&t);
    // Фрагмент: x 8 + 50, строка 8..28; `top: 100%` — от высоты бокса (20).
    assert_eq!(bx(&l, span), rect(58.0, 8.0, 30.0, 20.0));
    assert_eq!(bx(&l, abs), rect(58.0, 28.0, 4.0, 4.0));
}

#[test]
fn abspos_in_inline_spanning_lines_runs_from_first_to_last_fragment() {
    let (mut t, body) = doc();
    let div = t.el(body, "div", "display: block; width: 100px");
    t.add_text(div, "aa ");
    let span = t.el(div, "span", "display: inline; position: relative");
    t.add_text(span, "bbb ccc ddd");
    let a = t.el(
        span,
        "div",
        "position: absolute; left: 0; top: 0; width: 5px; height: 5px",
    );
    let b = t.el(
        span,
        "div",
        "position: absolute; right: 0; bottom: 0; width: 5px; height: 5px",
    );
    let l = run_mono(&t);
    let frags = l.client_rects(&ScrollState::default(), span);
    assert_eq!(frags, vec![rect(38.0, 8.0, 70.0, 20.0), rect(8.0, 28.0, 30.0, 20.0)]);
    // Начало — левый верх первого фрагмента.
    assert_eq!(bx(&l, a), rect(38.0, 8.0, 5.0, 5.0));
    // Конец — правый низ последнего (38, 48); ширина между краями отрицательна — нулевая, от
    // начала (38), поэтому правый край — 38.
    assert_eq!(bx(&l, b), rect(33.0, 43.0, 5.0, 5.0));
}

#[test]
fn abspos_in_inline_uses_padding_box() {
    let (mut t, body) = doc();
    let div = t.el(body, "div", "display: block; width: 300px");
    t.add_text(div, "x");
    let span = t.el(
        div,
        "span",
        "display: inline; position: relative; border: 2px solid; padding: 3px",
    );
    t.add_text(span, "ab");
    let a = t.el(
        span,
        "div",
        "position: absolute; left: 0; top: 0; width: 4px; height: 4px",
    );
    let b = t.el(
        span,
        "div",
        "position: absolute; right: 0; bottom: 0; width: 4px; height: 4px",
    );
    let l = run_mono(&t);
    assert_eq!(bx(&l, span), rect(18.0, 3.0, 30.0, 30.0));
    // Рамка 2 px отнимается с каждой стороны.
    assert_eq!(bx(&l, a), rect(20.0, 5.0, 4.0, 4.0));
    assert_eq!(bx(&l, b), rect(42.0, 27.0, 4.0, 4.0));
}

#[test]
fn abspos_in_static_inline_goes_past_it() {
    let (mut t, body) = doc();
    let div = t.el(body, "div", "display: block; width: 300px");
    t.add_text(div, "xxxx ");
    let span = t.el(div, "span", "display: inline");
    t.add_text(span, "aaa");
    let abs = t.el(
        span,
        "div",
        "position: absolute; left: 0; top: 0; width: 4px; height: 4px",
    );
    let l = run_mono(&t);
    assert_eq!(bx(&l, abs), rect(0.0, 0.0, 4.0, 4.0));
}

#[test]
fn transform_does_not_make_inline_a_container() {
    let (mut t, body) = doc();
    let div = t.el(body, "div", "display: block; width: 300px");
    t.add_text(div, "xxxx ");
    let span = t.el(div, "span", "display: inline; transform: translateX(1px)");
    t.add_text(span, "aaa");
    let abs = t.el(
        span,
        "div",
        "position: absolute; left: 0; top: 0; width: 4px; height: 4px",
    );
    let l = run_mono(&t);
    assert_eq!(bx(&l, abs), rect(0.0, 0.0, 4.0, 4.0));
}

#[test]
fn fixed_in_filtered_inline_uses_its_box() {
    let (mut t, body) = doc();
    let div = t.el(body, "div", "display: block; width: 300px");
    t.add_text(div, "xxxx ");
    let span = t.el(div, "span", "display: inline; filter: blur(1px)");
    t.add_text(span, "aaa");
    let fixed = t.el(
        span,
        "div",
        "position: fixed; left: 0; top: 0; width: 4px; height: 4px",
    );
    let abs = t.el(
        span,
        "div",
        "position: absolute; left: 0; top: 0; width: 4px; height: 4px",
    );
    let l = run_mono(&t);
    assert_eq!(bx(&l, fixed), rect(58.0, 8.0, 4.0, 4.0));
    // `filter` делает строчный бокс содержащим блоком и для `absolute`.
    assert_eq!(bx(&l, abs), rect(58.0, 8.0, 4.0, 4.0));
}

#[test]
fn abspos_in_nested_inlines_goes_to_nearest_container() {
    let (mut t, body) = doc();
    let div = t.el(body, "div", "display: block; width: 300px");
    t.add_text(div, "xxxx ");
    let outer = t.el(div, "span", "display: inline; position: relative");
    t.add_text(outer, "aa");
    let inner = t.el(outer, "span", "display: inline; position: relative");
    t.add_text(inner, "bb");
    let abs_inner = t.el(
        inner,
        "div",
        "position: absolute; left: 0; top: 100%; width: 4px; height: 4px",
    );
    let plain = t.el(outer, "span", "display: inline");
    t.add_text(plain, "cc");
    let abs_plain = t.el(
        plain,
        "div",
        "position: absolute; left: 0; top: 0; width: 4px; height: 4px",
    );
    let l = run_mono(&t);
    // Внешний: x 58, 3 отрезка по 20 — 60; внутренний начинается после «aa».
    assert_eq!(bx(&l, outer), rect(58.0, 8.0, 60.0, 20.0));
    assert_eq!(bx(&l, inner), rect(78.0, 8.0, 20.0, 20.0));
    assert_eq!(bx(&l, abs_inner), rect(78.0, 28.0, 4.0, 4.0));
    // Бокс без позиционирования не содержащий блок: берётся внешний.
    assert_eq!(bx(&l, abs_plain), rect(58.0, 8.0, 4.0, 4.0));
}

#[test]
fn abspos_in_rtl_inline_uses_physical_insets_of_padding_box() {
    let (mut t, body) = doc();
    let div = t.el(body, "div", "display: block; width: 300px; direction: rtl");
    t.add_text(div, "x");
    let span = t.el(
        div,
        "span",
        "display: inline; position: relative; border: 2px solid",
    );
    t.add_text(span, "ab");
    let a = t.el(
        span,
        "div",
        "position: absolute; left: 0; top: 0; width: 4px; height: 4px",
    );
    let b = t.el(
        span,
        "div",
        "position: absolute; right: 0; top: 0; width: 4px; height: 4px",
    );
    let l = run_mono(&t);
    let f = l.client_rects(&ScrollState::default(), span)[0];
    let (left, top) = (f.offset.left.to_f32() + 2.0, f.offset.top.to_f32() + 2.0);
    let right = (f.offset.left + f.size.width).to_f32() - 2.0;
    assert_eq!(bx(&l, a), rect(left, top, 4.0, 4.0));
    assert_eq!(bx(&l, b), rect(right - 4.0, top, 4.0, 4.0));
}

#[test]
fn rtl_inline_overflow_reaches_ltr_scroller() {
    let (mut t, body) = doc();
    let div = t.el(
        body,
        "div",
        "display: block; width: 100px; height: 50px; overflow: auto",
    );
    t.add_text(div, "xxxx ");
    let span = t.el(
        div,
        "span",
        "display: inline; position: relative; direction: rtl",
    );
    t.add_text(span, "aaa");
    t.el(
        span,
        "div",
        "position: absolute; left: 0; top: 0; width: 200px; height: 4px",
    );
    let l = run_mono(&t);
    // Левый край вынесенного — левый край бокса (58), правый — 258; от поля отступа (8) — 250.
    assert_eq!(l.scroll_size(&t, div).width, px(250.0));
}

#[test]
fn quirks_fill_accounts_for_padding_border_and_html_height() {
    let (mut t, body) = doc();
    t.quirks = QuirksMode::Quirks;
    // Заданный `min-height` меньше окна — берётся окно; padding/border вычитаются (content-box).
    t.nodes[body as usize].style = block(
        "display: block; margin: 8px; padding: 5px 0; border-top: 2px solid; min-height: 10px",
    );
    let l = run(&t);
    // Вся рамка заполняет окно: 600 − 16 поля.
    assert_eq!(bx(&l, body).size.height, px(584.0));
    // Заданный `min-height` больше — он.
    t.nodes[body as usize].style = block("display: block; margin: 8px; min-height: 900px");
    let l = run(&t);
    assert_eq!(bx(&l, body).size.height, px(900.0));
    // `html` с высотой: `body` заполняет её, а не окно; padding у `html` вычитается.
    t.nodes[0].style = block("display: block; height: 300px; padding: 10px 0");
    t.nodes[body as usize].style = block("display: block; margin: 8px");
    let l = run(&t);
    assert_eq!(bx(&l, body).size.height, px(284.0));
}

/// Инертный бокс и его потомок с `interactivity: auto` попадание пропускают
/// (`UsedPointerEvents`): под ними находится лежащий ниже.
#[test]
fn hit_test_passes_through_inert() {
    let (mut t, body) = doc();
    let under = t.el(body, "div", "display: block; height: 50px");
    let inert = t.el(body, "div", "display: block; height: 50px; margin-top: -50px; interactivity: inert");
    let auto = t.el(inert, "div", "display: block; height: 20px; interactivity: auto; pointer-events: auto");
    let l = run(&t);
    assert!(l.border_box(auto).is_some());
    assert_eq!(l.hit_test(&t, &ScrollState::default(), 20.0, 20.0), vec![under, body, 0]);
}

#[test]
fn hit_test_paint_order_and_skips() {
    let (mut t, body) = doc();
    let a = t.el(body, "div", "display: block; height: 50px");
    let over = t.el(
        body,
        "div",
        "display: block; height: 50px; margin-top: -40px",
    );
    let pos = t.el(
        body,
        "div",
        "display: block; position: relative; height: 20px",
    );
    let neg = t.el(
        body,
        "div",
        "display: block; position: absolute; z-index: -1; top: 0; left: 0; width: 100px; height: 300px",
    );
    let up = t.el(
        pos,
        "div",
        "display: block; position: absolute; z-index: 2; top: 0; width: 10px; height: 10px",
    );
    let hidden = t.el(
        body,
        "div",
        "display: block; height: 20px; visibility: hidden",
    );
    let shown = t.el(
        hidden,
        "span",
        "display: block; height: 10px; visibility: visible",
    );
    let none = t.el(
        body,
        "div",
        "display: block; height: 20px; pointer-events: none",
    );
    let l = run(&t);
    let s = ScrollState::default();
    // Перекрытие в потоке: позже по дереву — выше; контекст с z < 0 — ниже потока.
    assert_eq!(l.hit_test(&t, &s, 20.0, 20.0), vec![over, a, body, neg, 0]);
    assert_eq!(l.hit_test(&t, &s, 9.0, 70.0), vec![up, pos, body, neg, 0]);
    assert_eq!(l.hit_test(&t, &s, 200.0, 92.0), vec![shown, body, 0]);
    assert_eq!(l.hit_test(&t, &s, 200.0, 105.0), vec![body, 0]);
    assert!(l.border_box(none).is_some());
    assert_eq!(l.hit_test(&t, &s, 200.0, 115.0), vec![body, 0]);
    // Вне окна (800×600) — пусто; округление точки от нуля.
    assert!(l.hit_test(&t, &s, -0.6, 10.0).is_empty());
    assert!(l.hit_test(&t, &s, 799.5, 10.0).is_empty());
    assert_eq!(l.hit_test(&t, &s, 799.4, 10.0).last(), Some(&0));
}

#[test]
fn hit_test_scroll_and_clip() {
    let (mut t, body) = doc();
    let sc = t.el(
        body,
        "div",
        "display: block; height: 100px; overflow: hidden",
    );
    let inner = t.el(sc, "div", "display: block; height: 300px");
    let gap = t.el(inner, "div", "display: block; height: 150px");
    let deep = t.el(inner, "div", "display: block; height: 10px");
    let tall = t.el(body, "div", "display: block; height: 2000px");
    let l = run(&t);
    let mut s = ScrollState::default();
    assert_eq!(
        l.hit_test(&t, &s, 20.0, 50.0),
        vec![gap, inner, sc, body, 0]
    );
    // Вне поля отступа контейнера: потомок обрезан.
    assert_eq!(l.hit_test(&t, &s, 20.0, 160.0), vec![tall, body, 0]);
    l.set_scroll_offset(&t, &mut s, sc, None, Some(100.0));
    assert_eq!(
        l.hit_test(&t, &s, 20.0, 60.0),
        vec![deep, inner, sc, body, 0]
    );
    l.scroll_window(&mut s, None, Some(50.0));
    assert_eq!(
        l.hit_test(&t, &s, 20.0, 10.0),
        vec![deep, inner, sc, body, 0]
    );
}

/// Текстовый узел — по прямоугольнику на строку от первого до последнего отрезка узла;
/// блочная модель — рамка в окне, ширины рамок, полей и внешних отступов.
#[test]
fn text_rects_and_box_model() {
    let (mut t, body) = doc();
    let p = t.el(body, "p", "display: block; width: 100px; margin: 0");
    let span = t.el(p, "span", "display: inline");
    t.add_text(span, "ab");
    t.add_text(p, "cd efghij");
    let b = t.el(
        body,
        "div",
        "display: block; width: 50px; height: 10px; border: 2px solid; padding: 3px; margin: 5px 7px",
    );
    let mut styles = Styles::new(
        vec![],
        Media {
            viewport_width: 800.0,
            viewport_height: 600.0,
            default_font_size: 16.0,
        },
    );
    let viewport = Viewport {
        width: px(800.0),
        height: px(600.0),
    };
    let l = layout(&t, &mut styles, viewport, &Mono);
    let s = ScrollState::default();
    // «ab» — текст 0 внутри `span`, «cd efghij» — текст 1: «cd» в первой строке после «ab»,
    // «efghij» не помещается (40 + 30 + 60 > 100) — вторая строка; пробел в конце строки снят.
    assert_eq!(l.text_rects(&s, 0), vec![rect(8.0, 8.0, 20.0, 20.0)]);
    assert_eq!(
        l.text_rects(&s, 1),
        vec![rect(28.0, 8.0, 20.0, 20.0), rect(8.0, 28.0, 60.0, 20.0)]
    );
    let m = l.box_model(&s, b).expect("бокс");
    assert_eq!(m.border_box, rect(15.0, 53.0, 60.0, 20.0));
    let e = |t: f32, r: f32, b: f32, l: f32| untra_layout::BoxEdges {
        top: px(t),
        right: px(r),
        bottom: px(b),
        left: px(l),
    };
    assert_eq!(m.border, e(2.0, 2.0, 2.0, 2.0));
    assert_eq!(m.padding, e(3.0, 3.0, 3.0, 3.0));
    assert_eq!(m.margin.left, px(7.0));
    assert_eq!(m.margin.top, px(5.0));
    assert!(l.box_model(&s, span).is_some());
    assert_eq!(l.text_rects(&s, 7), Vec::new());
}

/// Команды отрисовки кратко: `B<el>` — бокс, `T<id>` — отрезок текста, `C<el>`/`c` — отсечение,
/// `P<n>` — отсечение многоугольником из `n` точек, `O<el>`/`o` — группа непрозрачности, `L<el>`/`l` — смешивания, `F<el>`/`f` — фильтра, `G` — фон
/// холста.
fn paint_seq(l: &Layout, t: &Tree, s: &ScrollState) -> Vec<String> {
    names(&l.paint(t, s))
}

fn names(items: &[untra_layout::PaintItem<'_>]) -> Vec<String> {
    use untra_layout::PaintItem as I;
    items
        .iter()
        .map(|i| match i {
            I::Box(b) => format!("B{}", b.el),
            I::Text(x) => match x.node {
                untra_layout::Child::Text(n) => format!("T{n}"),
                untra_layout::Child::Element(e) => format!("TE{e}"),
            },
            I::ClipBegin(c) => format!("C{}", c.el),
            I::ClipPolygon { points, .. } => format!("P{}", points.len()),
            I::ClipEnd => "c".into(),
            I::OpacityBegin { el, .. } => format!("O{el}"),
            I::OpacityEnd => "o".into(),
            I::BlendBegin { el, .. } => format!("L{el}"),
            I::BlendEnd => "l".into(),
            I::FilterBegin { el, .. } => format!("F{el}"),
            I::FilterEnd => "f".into(),
            I::Canvas { .. } => "G".into(),
            I::TransformBegin { el, .. } => format!("X{el}"),
            I::TransformEnd => "x".into(),
            I::Images(p) => format!("I{}", p.el),
            I::MaskBegin { el } => format!("M{el}"),
            I::MaskEnd(p) => format!("m{}", p.el),
            I::Scrollbars(b) => b.el.map_or("SW".into(), |e| format!("S{e}")),
        })
        .collect()
}

fn seq(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

/// Порядок CSS 2 приложение E: корень, контексты z < 0, блоки, плавающие, строчное содержимое,
/// позиционированные с `z-index: auto` (с потомками) и z = 0 по дереву, z > 0.
#[test]
fn paint_order_phases() {
    let (mut t, body) = doc();
    let a = t.el(body, "div", "display: block; height: 20px");
    let f = t.el(
        body,
        "div",
        "display: block; float: left; width: 10px; height: 10px",
    );
    let p = t.el(body, "div", "display: block");
    t.add_text(p, "x ");
    let span = t.el(p, "span", "display: inline");
    t.add_text(span, "y");
    let ib = t.el(p, "div", "display: inline-block; width: 10px; height: 10px");
    let pos = t.el(
        body,
        "div",
        "display: block; position: relative; height: 10px",
    );
    let inner = t.el(pos, "div", "display: block; height: 5px");
    let up = t.el(
        body,
        "div",
        "display: block; position: absolute; z-index: 2; width: 5px; height: 5px",
    );
    let zero = t.el(
        body,
        "div",
        "display: block; position: relative; z-index: 0",
    );
    let neg = t.el(
        body,
        "div",
        "display: block; position: absolute; z-index: -1; width: 5px; height: 5px",
    );
    let l = run_mono(&t);
    let s = ScrollState::default();
    let b = |e: u32| format!("B{e}");
    let expect: Vec<String> = vec![
        b(0),
        b(neg),
        b(body),
        b(a),
        b(p),
        b(f),
        "T0".into(),
        b(span),
        "T1".into(),
        b(ib),
        b(pos),
        b(inner),
        b(zero),
        b(up),
    ];
    assert_eq!(paint_seq(&l, &t, &s), expect);
    // Проверка попадания своим порядком не изменилась.
    assert_eq!(l.hit_test(&t, &s, 9.0, 9.0).last(), Some(&0));
}

/// `opacity` < 1 — стековый контекст и группа: вложенные группы вложены, контекст рисуется в слое
/// z = 0 по дереву (после блоков потока, до `z-index` > 0); `opacity: 0` участвует в раскладке и
/// проверке попадания.
#[test]
fn paint_opacity_groups() {
    let (mut t, body) = doc();
    let a = t.el(body, "div", "display: block; height: 20px; opacity: 0.5");
    let a2 = t.el(a, "div", "display: block; height: 10px; opacity: 25%");
    let top = t.el(
        body,
        "div",
        "display: block; position: relative; z-index: 1; height: 10px",
    );
    let c = t.el(body, "div", "display: block; height: 10px; opacity: 0");
    let d = t.el(body, "div", "display: block; height: 10px; opacity: 1");
    let l = run_mono(&t);
    let s = ScrollState::default();
    let b = |e: u32| format!("B{e}");
    let expect: Vec<String> = vec![
        b(0),
        b(body),
        b(d),
        format!("O{a}"),
        b(a),
        format!("O{a2}"),
        b(a2),
        "o".into(),
        "o".into(),
        format!("O{c}"),
        b(c),
        "o".into(),
        b(top),
    ];
    assert_eq!(paint_seq(&l, &t, &s), expect);
    let ops: Vec<f32> = l
        .paint(&t, &s)
        .iter()
        .filter_map(|i| match i {
            untra_layout::PaintItem::OpacityBegin { opacity, .. } => Some(*opacity),
            _ => None,
        })
        .collect();
    assert_eq!(ops, vec![0.5, 0.25, 0.0]);
    // Прозрачный элемент занимает место и ловит попадание.
    assert!(l.hit_test(&t, &s, 10.0, 43.0).contains(&c));
}

/// Картинки фона — сразу после бокса (`I<el>`); `mask-image` — стековый контекст, его
/// отрисовка с потомками — между `M<el>` и `m<el>` (слои маски — в конце).
#[test]
fn paint_images_and_mask() {
    let (mut t, body) = doc();
    let a = t.el(
        body,
        "div",
        "display: block; height: 20px; background-image: url(a.png), none, url(b.png); \
         background-repeat: no-repeat, repeat-x; background-size: 10px auto, cover",
    );
    let m = t.el(body, "div", "display: block; height: 10px; mask-image: url(m.svg)");
    let m2 = t.el(m, "div", "display: block; height: 5px");
    let after = t.el(body, "div", "display: block; height: 10px");
    let l = run_mono(&t);
    let s = ScrollState::default();
    let expect: Vec<String> = [
        "B0".to_owned(),
        format!("B{body}"),
        format!("B{a}"),
        format!("I{a}"),
        format!("B{after}"),
        format!("M{m}"),
        format!("B{m}"),
        format!("B{m2}"),
        format!("m{m}"),
    ]
    .into();
    assert_eq!(paint_seq(&l, &t, &s), expect);
    let items = l.paint(&t, &s);
    let Some(untra_layout::PaintItem::Images(p)) = items.iter().find(|i| matches!(i, untra_layout::PaintItem::Images(_))) else {
        panic!("нет картинок");
    };
    let bg = &p.images.background;
    assert_eq!(bg.len(), 2);
    let ends = |i: usize, name: &str| matches!(&bg[i].source, untra_layout::LayerSource::Url(u) if u.ends_with(name));
    assert!(ends(0, "a.png") && ends(1, "b.png"));
    use untra_layout::ImageRepeat as R;
    assert_eq!(bg[0].repeat, (R::NoRepeat, R::NoRepeat));
    // Списки короче числа слоёв повторяются: третий слой берёт первое значение.
    assert_eq!(bg[1].repeat, (R::NoRepeat, R::NoRepeat));
    assert!(p.images.mask.is_empty());
}

/// Плавающий рисуется атомарно: его блочные потомки — вместе с ним, после блоков потока;
/// позиционированный потомок плавающего — в слое объемлющего контекста.
#[test]
fn paint_float_atomic() {
    let (mut t, body) = doc();
    let f = t.el(body, "div", "display: block; float: left; width: 50px");
    let fin = t.el(f, "div", "display: block; height: 10px");
    let fpos = t.el(f, "div", "display: block; position: relative; height: 10px");
    let after = t.el(body, "div", "display: block; height: 30px");
    let l = run_mono(&t);
    let s = ScrollState::default();
    let b = |e: u32| format!("B{e}");
    assert_eq!(
        paint_seq(&l, &t, &s),
        vec![b(0), b(body), b(after), b(f), b(fin), b(fpos)]
    );
}

/// Элементы flex без `z-index` рисуются атомарно, как `inline-block`, в порядке `order`: их
/// фон и текст — в строчной фазе, после блоков потока (отрицательные поля — перекрытие).
#[test]
fn paint_flex_items_atomic_in_order() {
    let (mut t, body) = doc();
    let fl = t.el(body, "div", "display: flex");
    let i1 = t.el(
        fl,
        "div",
        "display: block; order: 2; width: 20px; height: 10px",
    );
    let c1 = t.el(i1, "div", "display: block; height: 5px");
    let i2 = t.el(
        fl,
        "div",
        "display: block; order: 1; width: 20px; height: 10px; margin-left: -10px",
    );
    let after = t.el(body, "div", "display: block; height: 30px");
    let l = run_mono(&t);
    let b = |e: u32| format!("B{e}");
    assert_eq!(
        paint_seq(&l, &t, &ScrollState::default()),
        vec![b(0), b(body), b(fl), b(after), b(i2), b(i1), b(c1)]
    );
}

/// Пустой строчный бокс (без фрагментов) — в строчной фазе, а не среди блоков.
#[test]
fn paint_empty_inline_in_inline_phase() {
    let (mut t, body) = doc();
    let p = t.el(body, "div", "display: block");
    let e = t.el(p, "span", "display: inline");
    let after = t.el(body, "div", "display: block; height: 30px");
    let l = run_mono(&t);
    let b = |e: u32| format!("B{e}");
    assert_eq!(
        paint_seq(&l, &t, &ScrollState::default()),
        vec![b(0), b(body), b(p), b(after), b(e)]
    );
}

/// Отрезки текста: строки, перенос, строчный элемент внутри строки, схлопнутые пробелы.
#[test]
fn paint_text_runs() {
    let (mut t, body) = doc();
    let p = t.el(body, "p", "display: block; width: 100px; margin: 0");
    let span = t.el(
        p,
        "span",
        "display: inline; border: 2px solid; padding: 1px",
    );
    t.add_text(span, "ab");
    t.add_text(p, "cd   efghij");
    let l = run_mono(&t);
    let s = ScrollState::default();
    let items = l.paint(&t, &s);
    let runs: Vec<_> = items
        .iter()
        .filter_map(|i| match i {
            untra_layout::PaintItem::Text(x) => Some((
                x.node,
                x.chars.clone(),
                x.text.to_string(),
                x.x,
                x.baseline,
                x.width,
            )),
            _ => None,
        })
        .collect();
    // «ab» в `span` (поле начала 3 px), «cd» после него (поле конца 3 px); «efghij» не помещается
    // (8 + 3 + 20 + 3 + 20 + 10 + 60 > 108) — вторая строка; серия пробелов — один, в конце
    // строки снят. Базовая линия — верх строки + подъём 16.
    assert_eq!(
        runs,
        vec![
            (untra_layout::Child::Text(0), 0..2, "ab".to_string(), px(11.0), px(24.0), px(20.0)),
            (untra_layout::Child::Text(1), 0..2, "cd".to_string(), px(34.0), px(24.0), px(20.0)),
            (untra_layout::Child::Text(1), 3..9, "efghij".to_string(), px(8.0), px(44.0), px(60.0)),
        ]
    );
    // Фрагмент строчного бокса с рамкой: рамка и поле отступа.
    let sb: Vec<_> = items
        .iter()
        .filter_map(|i| match i {
            untra_layout::PaintItem::Box(b) if b.el == span => Some(*b),
            _ => None,
        })
        .collect();
    assert_eq!(sb.len(), 1);
    assert_eq!(sb[0].border_box, rect(8.0, 5.0, 26.0, 26.0));
    assert_eq!(sb[0].padding_box, rect(10.0, 7.0, 22.0, 22.0));
    assert_eq!(sb[0].border.left.width, px(2.0));
    assert_eq!(sb[0].border.right.width, px(2.0));
}

/// Строчный бокс на двух строках: левая рамка — у первого фрагмента, правая — у последнего.
#[test]
fn paint_inline_fragments_slice_borders() {
    let (mut t, body) = doc();
    let p = t.el(body, "p", "display: block; width: 60px; margin: 0");
    let span = t.el(p, "span", "display: inline; border: 2px solid");
    t.add_text(span, "abc defg");
    let l = run_mono(&t);
    let s = ScrollState::default();
    let frags: Vec<_> = l
        .paint(&t, &s)
        .into_iter()
        .filter_map(|i| match i {
            untra_layout::PaintItem::Box(b) if b.el == span => Some(b),
            _ => None,
        })
        .collect();
    assert_eq!(frags.len(), 2);
    let w = |b: &untra_layout::PaintBox| (b.border.left.width, b.border.right.width);
    assert_eq!(w(&frags[0]), (px(2.0), px(0.0)));
    assert_eq!(w(&frags[1]), (px(0.0), px(2.0)));
    assert_eq!(frags[1].border.top.width, px(2.0));
    assert_eq!(frags[1].border.left.style, untra_layout::BorderStyle::None);
    assert_eq!(
        frags[1].border.right.style,
        untra_layout::BorderStyle::Solid
    );
}

fn rgba(r: f32, g: f32, b: f32, a: f32) -> untra_layout::Color {
    untra_layout::Color { r, g, b, a }
}

/// Фон и рамка по сторонам: стиль, используемая ширина, цвет (`currentcolor` — `color`);
/// цвет текста.
#[test]
fn paint_background_border_and_text_color() {
    use untra_layout::BorderStyle as S;
    let (mut t, body) = doc();
    let d = t.el(
        body,
        "div",
        "display: block; height: 10px; color: rgb(1, 2, 3); background-color: rgba(10, 20, 30, 0.6); \
         border-top: 1px dashed red; border-right: 2px dotted; border-bottom: 3px double blue; \
         border-left: 4px none green",
    );
    t.add_text(d, "x");
    let l = run_mono(&t);
    let items = l.paint(&t, &ScrollState::default());
    let b = items
        .iter()
        .find_map(|i| match i {
            untra_layout::PaintItem::Box(b) if b.el == d => Some(*b),
            _ => None,
        })
        .unwrap();
    // Альфа — байтом, как в разборе `css`.
    assert_eq!(
        b.background,
        Some(rgba(10.0, 20.0, 30.0, (153.0_f64 / 255.0) as f32))
    );
    let side = |s: untra_layout::BorderSide| (s.width, s.style, s.color);
    assert_eq!(
        side(b.border.top),
        (px(1.0), S::Dashed, rgba(255.0, 0.0, 0.0, 1.0))
    );
    assert_eq!(
        side(b.border.right),
        (px(2.0), S::Dotted, rgba(1.0, 2.0, 3.0, 1.0))
    );
    assert_eq!(
        side(b.border.bottom),
        (px(3.0), S::Double, rgba(0.0, 0.0, 255.0, 1.0))
    );
    assert_eq!(b.border.left.width, px(0.0));
    assert_eq!(b.border.left.style, S::None);
    assert_eq!(b.padding_box, rect(8.0, 9.0, 782.0, 10.0));
    let text = items
        .iter()
        .find_map(|i| match i {
            untra_layout::PaintItem::Text(x) => Some(x.color),
            _ => None,
        })
        .unwrap();
    assert_eq!(text, rgba(1.0, 2.0, 3.0, 1.0));
    // Без фона и рамки — бокс без украшений; прозрачный фон — `None`.
    let body_box = items
        .iter()
        .find_map(|i| match i {
            untra_layout::PaintItem::Box(b) if b.el == body => Some(*b),
            _ => None,
        })
        .unwrap();
    assert_eq!(body_box.background, None);
    assert_eq!(body_box.border, untra_layout::Border::default());
}

/// Отсечение полем отступа контейнера прокрутки и сдвиг его прокруткой; вынесенный потомок с
/// содержащим блоком вне контейнера не отсекается.
#[test]
fn paint_overflow_clip() {
    let (mut t, body) = doc();
    let sc = t.el(
        body,
        "div",
        "display: block; height: 100px; overflow: hidden; border: 5px solid",
    );
    let inner = t.el(sc, "div", "display: block; height: 300px");
    let out = t.el(
        sc,
        "div",
        "display: block; position: absolute; width: 5px; height: 5px",
    );
    let l = run_mono(&t);
    let mut s = ScrollState::default();
    l.set_scroll_offset(&t, &mut s, sc, None, Some(30.0));
    let items = l.paint(&t, &s);
    let b = |e: u32| format!("B{e}");
    assert_eq!(
        paint_seq(&l, &t, &s),
        vec![
            b(0),
            b(body),
            b(sc),
            format!("C{sc}"),
            b(inner),
            "c".into(),
            b(out)
        ]
    );
    let clip = items
        .iter()
        .find_map(|i| match i {
            untra_layout::PaintItem::ClipBegin(c) => Some(*c),
            _ => None,
        })
        .unwrap();
    assert_eq!(clip.rect, rect(13.0, 13.0, 774.0, 100.0));
    let ib = items
        .iter()
        .find_map(|i| match i {
            untra_layout::PaintItem::Box(x) if x.el == inner => Some(*x),
            _ => None,
        })
        .unwrap();
    assert_eq!(ib.border_box, rect(13.0, -17.0, 774.0, 300.0));
}

/// `visibility: hidden`: бокс и его текст не рисуются, потомок с `visible` — рисуется.
#[test]
fn paint_visibility() {
    let (mut t, body) = doc();
    let hidden = t.el(body, "div", "display: block; visibility: hidden");
    t.add_text(hidden, "x");
    let shown = t.el(hidden, "div", "display: block; visibility: visible");
    t.add_text(shown, "y");
    let l = run_mono(&t);
    let s = ScrollState::default();
    assert_eq!(
        paint_seq(&l, &t, &s),
        seq(&["B0", &format!("B{body}"), &format!("B{shown}"), "T1"])
    );
}

/// `position: fixed` помечен: прокрутка окна его координаты не меняет, остальных — тоже (её
/// учитывает вызывающий).
#[test]
fn paint_fixed_flag() {
    let (mut t, body) = doc();
    let fx = t.el(
        body,
        "div",
        "display: block; position: fixed; top: 10px; left: 0; width: 5px; height: 5px",
    );
    let tall = t.el(body, "div", "display: block; height: 2000px");
    let l = run_mono(&t);
    let mut s = ScrollState::default();
    l.scroll_window(&mut s, None, Some(100.0));
    let boxes: Vec<_> = l
        .paint(&t, &s)
        .into_iter()
        .filter_map(|i| match i {
            untra_layout::PaintItem::Box(b) => Some((b.el, b.border_box.offset.top, b.fixed)),
            _ => None,
        })
        .collect();
    assert!(boxes.contains(&(fx, px(10.0), true)));
    assert!(boxes.contains(&(tall, px(8.0), false)));
}

/// Фон холста (CSS Backgrounds 3 §2.11.2): корень с фоном, иначе первый `body` корня `html`.
#[test]
fn canvas_background_propagation() {
    let (mut t, body) = doc();
    let red = Some(rgba(255.0, 0.0, 0.0, 1.0));
    let canvas = |l: &Layout| l.canvas_background().map(|c| (c.el, c.color));
    t.nodes[body as usize].style = block("display: block; background-color: red");
    let l = run(&t);
    assert_eq!(canvas(&l), Some((body, red)));
    // Фон ушёл на холст — у бокса `body` его нет.
    let body_bg = l
        .paint(&t, &ScrollState::default())
        .iter()
        .find_map(|i| match i {
            untra_layout::PaintItem::Box(b) if b.el == body => Some(b.background),
            _ => None,
        });
    assert_eq!(body_bg, Some(None));
    t.nodes[0].style = block("display: block; background-color: blue");
    let l = run(&t);
    assert_eq!(canvas(&l), Some((0, Some(rgba(0.0, 0.0, 255.0, 1.0)))));
    // Фон корня на холсте, `body` рисует свой.
    let body_bg = l
        .paint(&t, &ScrollState::default())
        .iter()
        .find_map(|i| match i {
            untra_layout::PaintItem::Box(b) if b.el == body => Some(b.background),
            _ => None,
        });
    assert_eq!(body_bg, Some(red));
    // Прозрачны оба — источник `body` (фон корня прозрачен).
    let (t, body) = doc();
    assert_eq!(canvas(&run(&t)), Some((body, None)));
    let (mut t, body) = doc();
    t.nodes[body as usize].style = block("display: none; background-color: red");
    assert_eq!(canvas(&run(&t)), Some((0, None)));
    let t = Tree::new("display: none");
    assert_eq!(canvas(&run(&t)), None);
}

/// Строки с высотой в процентах в таблице 100px: шаг 1 `DistributeExcessBlockSizeToRows` доводит
/// их до процентов и прибавляет добавленное к `total_block_size`, шаг 5 делит остаток
/// пропорционально уже новым размерам (table_layout_utils.cc). Пустые строки без этого давали
/// деление на ноль.
#[test]
fn percent_rows_share_the_rest_by_grown_size() {
    for content in [0.0, 10.0] {
        for (rows, want) in [
            (&["50%"][..], &[(0., 100.)][..]),
            (&["20%", "30%"], &[(0., 40.), (40., 60.)]),
        ] {
            let mut t = Tree::new("display: block");
            let body = t.el(0, "body", "display: block; margin: 0");
            let table = t.el(body, "table", "display: table; height: 100px; border-spacing: 0");
            let group = t.el(table, "tbody", "display: table-row-group");
            let ids: Vec<u32> = rows
                .iter()
                .map(|h| {
                    let row = t.el(group, "tr", &format!("display: table-row; height: {h}"));
                    let cell = t.el(row, "td", "display: table-cell; padding: 0");
                    let css = format!("display: block; width: 10px; height: {content}px");
                    t.el(cell, "div", &css);
                    row
                })
                .collect();
            let l = run(&t);
            for (&row, &(top, height)) in ids.iter().zip(want) {
                assert_eq!(bx(&l, row), rect(0., top, 10., height), "{rows:?}, {content}");
            }
        }
    }
}

/// Таблица `display: table` с одной строкой; ячейки — по стилям.
fn table_row(
    t: &mut Tree,
    parent: u32,
    table_css: &str,
    cells: &[&str],
) -> (u32, u32, u32, Vec<u32>) {
    let table = t.el(parent, "table", table_css);
    let body = t.el(table, "tbody", "display: table-row-group");
    let row = t.el(body, "tr", "display: table-row");
    let cells = cells
        .iter()
        .map(|c| t.el(row, "td", &format!("display: table-cell; {c}")))
        .collect();
    (table, body, row, cells)
}

#[test]
fn table_fixed_cells_and_spacing() {
    let (mut t, body) = doc();
    let (table, tbody, row, cells) = table_row(
        &mut t,
        body,
        "display: table; -webkit-border-horizontal-spacing: 2px; -webkit-border-vertical-spacing: 2px; border: 1px solid",
        &[
            "width: 50px; height: 20px; padding: 1px",
            "width: 30px; height: 10px; padding: 1px",
        ],
    );
    let l = run(&t);
    // 1 + 2 + 52 + 2 + 32 + 2 + 1; строка — по высокой ячейке.
    assert_eq!(bx(&l, table), rect(8.0, 8.0, 92.0, 28.0));
    assert_eq!(bx(&l, tbody), rect(11.0, 11.0, 86.0, 22.0));
    assert_eq!(bx(&l, row), rect(11.0, 11.0, 86.0, 22.0));
    assert_eq!(bx(&l, cells[0]), rect(11.0, 11.0, 52.0, 22.0));
    assert_eq!(bx(&l, cells[1]), rect(65.0, 11.0, 32.0, 22.0));
}

/// `col` и `colgroup` без фрагментов: прямоугольник из `ColumnGeometriesBuilder` и
/// `LayoutTableColumn::ForAllSynthesizedFragments` — колонки по `column_locations`, высота —
/// размах секций, начало — рамка и промежуток таблицы; `col` — по своей ширине в группе.
#[test]
fn table_column_boxes_span_sections() {
    let (mut t, body) = doc();
    let table = t.el(
        body,
        "table",
        "display: table; -webkit-border-horizontal-spacing: 2px; -webkit-border-vertical-spacing: 2px; border: 1px solid",
    );
    let group = t.el(table, "colgroup", "display: table-column-group");
    let c0 = t.el(group, "col", "display: table-column");
    let c1 = t.el(group, "col", "display: table-column");
    let lone = t.el(table, "col", "display: table-column");
    let tbody = t.el(table, "tbody", "display: table-row-group");
    let row = t.el(tbody, "tr", "display: table-row");
    for css in [
        "width: 50px; height: 20px; padding: 1px",
        "width: 30px; height: 10px; padding: 1px",
        "width: 20px",
    ] {
        t.el(row, "td", &format!("display: table-cell; {css}"));
    }
    let l = run(&t);
    assert_eq!(bx(&l, table), rect(8.0, 8.0, 114.0, 28.0));
    // Колонки 52 и 32, промежуток 2: группа — от первой до последней; начало 8 + 1 + 2.
    assert_eq!(bx(&l, group), rect(11.0, 11.0, 86.0, 22.0));
    assert_eq!(bx(&l, c0), rect(11.0, 11.0, 52.0, 22.0));
    assert_eq!(bx(&l, c1), rect(65.0, 11.0, 32.0, 22.0));
    assert_eq!(bx(&l, lone), rect(99.0, 11.0, 20.0, 22.0));
}

/// `col span=2` занимает две колонки; в `rtl` колонки отсчитываются от правого края таблицы.
#[test]
fn table_column_boxes_span_and_rtl() {
    for rtl in [false, true] {
        let (mut t, body) = doc();
        let dir = if rtl { "; direction: rtl" } else { "" };
        let table = t.el(
            body,
            "table",
            &format!("display: table; border-spacing: 0; width: 60px{dir}"),
        );
        let wide = t.el(table, "col", "display: table-column");
        t.spans.insert(wide, (2, 1));
        let lone = t.el(table, "col", "display: table-column");
        let tbody = t.el(table, "tbody", "display: table-row-group");
        let row = t.el(tbody, "tr", "display: table-row");
        for _ in 0..3 {
            t.el(row, "td", "display: table-cell; width: 20px; height: 10px; padding: 0");
        }
        let l = run(&t);
        let (w, o) = (bx(&l, wide), bx(&l, lone));
        assert_eq!((w.size.width, o.size.width), (px(40.0), px(20.0)), "rtl={rtl}");
        if rtl {
            assert_eq!(w.offset.left, px(8.0 + 60.0 - 40.0), "rtl");
            assert_eq!(o.offset.left, px(8.0 + 60.0 - 60.0), "rtl");
        } else {
            assert_eq!((w.offset.left, o.offset.left), (px(8.0), px(48.0)));
        }
    }
}

/// Статическая позиция вынесенного бокса определяется исходным `display` (до блокификации):
/// `position: absolute` у `inline` остаётся строчным (`IsOriginalDisplayInlineType`,
/// `InlineLayoutAlgorithm`: точка в строке), у `block` — под строкой с содержимым.
#[test]
fn abspos_static_position_uses_original_display() {
    let (mut t, body) = doc();
    let p = t.el(body, "div", "display: block");
    t.add_text(p, "text");
    let inline = t.el(p, "span", "display: inline; position: absolute");
    let block = t.el(p, "div", "display: block; position: absolute");
    let l = run(&t);
    assert_eq!(bx(&l, inline).offset.top, px(8.0));
    assert_eq!(bx(&l, block).offset.top, px(28.0));
}

#[test]
fn table_width_distributes_to_auto_columns() {
    let (mut t, body) = doc();
    let (table, _, _, cells) = table_row(
        &mut t,
        body,
        "display: table; width: 200px; height: 30px",
        &["", ""],
    );
    let l = run(&t);
    assert_eq!(bx(&l, table), rect(8.0, 8.0, 200.0, 30.0));
    assert_eq!(bx(&l, cells[0]), rect(8.0, 8.0, 100.0, 30.0));
    assert_eq!(bx(&l, cells[1]), rect(108.0, 8.0, 100.0, 30.0));
}

#[test]
fn table_anonymous_wrappers() {
    let (mut t, body) = doc();
    let a = t.el(
        body,
        "div",
        "display: table-cell; width: 40px; height: 10px",
    );
    let b = t.el(
        body,
        "div",
        "display: table-cell; width: 30px; height: 20px",
    );
    let after = t.el(body, "div", "display: block; height: 5px");
    let l = run(&t);
    assert_eq!(bx(&l, a), rect(8.0, 8.0, 40.0, 20.0));
    assert_eq!(bx(&l, b), rect(48.0, 8.0, 30.0, 20.0));
    assert_eq!(bx(&l, after), rect(8.0, 28.0, 784.0, 5.0));
}

#[test]
fn table_cell_vertical_align_and_caption() {
    let (mut t, body) = doc();
    let table = t.el(body, "table", "display: table");
    let cap = t.el(table, "caption", "display: table-caption; height: 10px");
    let foot = t.el(
        table,
        "caption",
        "display: table-caption; caption-side: bottom; height: 5px",
    );
    let tbody = t.el(table, "tbody", "display: table-row-group");
    let row = t.el(tbody, "tr", "display: table-row");
    let tall = t.el(row, "td", "display: table-cell; width: 60px; height: 40px");
    let mid = t.el(row, "td", "display: table-cell; vertical-align: middle");
    let inner = t.el(mid, "div", "display: block; width: 20px; height: 10px");
    let low = t.el(row, "td", "display: table-cell; vertical-align: bottom");
    let inner2 = t.el(low, "div", "display: block; width: 10px; height: 4px");
    let l = run(&t);
    // Подпись шириной таблицы над сеткой, нижняя — под ней.
    assert_eq!(bx(&l, table), rect(8.0, 8.0, 90.0, 55.0));
    assert_eq!(bx(&l, cap), rect(8.0, 8.0, 90.0, 10.0));
    assert_eq!(bx(&l, tall), rect(8.0, 18.0, 60.0, 40.0));
    assert_eq!(bx(&l, mid), rect(68.0, 18.0, 20.0, 40.0));
    assert_eq!(bx(&l, inner), rect(68.0, 33.0, 20.0, 10.0));
    assert_eq!(bx(&l, low), rect(88.0, 18.0, 10.0, 40.0));
    assert_eq!(bx(&l, inner2), rect(88.0, 54.0, 10.0, 4.0));
    assert_eq!(bx(&l, foot), rect(8.0, 58.0, 90.0, 5.0));
}

/// Выравнивание сдвигает содержимое ячейки (Blink `MoveChildrenInBlockDirection`): строки,
/// фрагменты строчных боксов и статическое место вынесенного; вынесенный с `top: 0` стоит от
/// поля отступа ячейки и не сдвигается.
#[test]
fn table_cell_alignment_moves_lines_and_static_positions() {
    let (mut t, body) = doc();
    let table = t.el(body, "table", "display: table");
    let row = t.el(table, "tr", "display: table-row");
    t.el(row, "td", "display: table-cell; width: 30px; height: 60px");
    let cell = t.el(
        row,
        "td",
        "display: table-cell; vertical-align: bottom; position: relative",
    );
    let span = t.el(cell, "span", "display: inline");
    t.add_text(span, "ab");
    let stat = t.el(
        cell,
        "div",
        "display: block; position: absolute; width: 5px; height: 5px",
    );
    let top = t.el(
        cell,
        "div",
        "display: block; position: absolute; top: 0; width: 5px; height: 5px",
    );
    let l = run_mono(&t);
    let s = ScrollState::default();
    // Строка высотой 20 в ячейке высотой 60 — сдвиг 40.
    assert_eq!(bx(&l, cell), rect(38.0, 8.0, 20.0, 60.0));
    assert_eq!(l.text_rects(&s, 0), vec![rect(38.0, 48.0, 20.0, 20.0)]);
    assert_eq!(bx(&l, span), rect(38.0, 48.0, 20.0, 20.0));
    // Блочный по исходному `display` после содержимого строки — с начала следующей строки.
    assert_eq!(bx(&l, stat), rect(38.0, 68.0, 5.0, 5.0));
    assert_eq!(bx(&l, top), rect(38.0, 8.0, 5.0, 5.0));
}

#[test]
fn table_collapsed_borders() {
    let (mut t, body) = doc();
    let (table, _, _, cells) = table_row(
        &mut t,
        body,
        "display: table; border-collapse: collapse; border: 4px solid; padding: 5px",
        &[
            "width: 50px; height: 20px; border: 2px solid",
            "width: 50px; height: 20px; border: 2px solid",
        ],
    );
    let l = run(&t);
    // Таблице — половины внешних краёв (4 / 2), ячейкам — половины общих краёв; отступы
    // таблицы при схлопнутых рамках не действуют.
    assert_eq!(bx(&l, table), rect(8.0, 8.0, 110.0, 28.0));
    assert_eq!(bx(&l, cells[0]), rect(10.0, 10.0, 53.0, 24.0));
    assert_eq!(bx(&l, cells[1]), rect(63.0, 10.0, 53.0, 24.0));
}

#[test]
fn table_collapsed_hidden_border_wins() {
    let (mut t, body) = doc();
    let (table, _, _, cells) = table_row(
        &mut t,
        body,
        "display: table; border-collapse: collapse; border: 6px solid",
        &["width: 40px; height: 10px; border-left: 2px hidden"],
    );
    let l = run(&t);
    // `hidden` у ячейки гасит край слева; остальные — по рамке таблицы.
    assert_eq!(bx(&l, table), rect(8.0, 8.0, 46.0, 22.0));
    assert_eq!(bx(&l, cells[0]), rect(8.0, 11.0, 43.0, 16.0));
}

#[test]
fn table_colspan_and_rowspan() {
    let (mut t, body) = doc();
    let table = t.el(body, "table", "display: table");
    let tbody = t.el(table, "tbody", "display: table-row-group");
    let r1 = t.el(tbody, "tr", "display: table-row");
    let a = t.el(r1, "td", "display: table-cell; height: 10px");
    t.spans.insert(a, (2, 1));
    let r2 = t.el(tbody, "tr", "display: table-row");
    let b = t.el(r2, "td", "display: table-cell; width: 30px; height: 10px");
    let c = t.el(r2, "td", "display: table-cell; width: 50px; height: 10px");
    let r3 = t.el(tbody, "tr", "display: table-row");
    let d = t.el(r3, "td", "display: table-cell; width: 30px; height: 30px");
    t.spans.insert(d, (1, 2));
    let e = t.el(r3, "td", "display: table-cell; height: 10px");
    let r4 = t.el(tbody, "tr", "display: table-row");
    let f = t.el(r4, "td", "display: table-cell; height: 10px");
    let l = run(&t);
    assert_eq!(bx(&l, a), rect(8.0, 8.0, 80.0, 10.0));
    assert_eq!(bx(&l, b), rect(8.0, 18.0, 30.0, 10.0));
    assert_eq!(bx(&l, c), rect(38.0, 18.0, 50.0, 10.0));
    // Ячейка с `rowspan` занимает обе строки; `f` — во второй колонке под `e`.
    assert_eq!(bx(&l, d), rect(8.0, 28.0, 30.0, 30.0));
    assert_eq!(bx(&l, e).offset.left, px(38.0));
    assert_eq!(bx(&l, f).offset.left, px(38.0));
    assert_eq!(bx(&l, table), rect(8.0, 8.0, 80.0, 50.0));
}

#[test]
fn vertical_align_shifts_boxes_and_line_height() {
    let (mut t, body) = doc();
    let d1 = t.el(body, "div", "display: block; width: 300px");
    t.add_text(d1, "a");
    let sub = t.el(d1, "span", "display: inline; vertical-align: sub");
    t.add_text(sub, "b");
    let sup = t.el(d1, "span", "display: inline; vertical-align: super");
    t.add_text(sup, "c");
    let len = t.el(d1, "span", "display: inline; vertical-align: 10px");
    t.add_text(len, "d");
    let d2 = t.el(body, "div", "display: block; width: 300px");
    t.add_text(d2, "x");
    let top = t.el(
        d2,
        "span",
        "display: inline-block; width: 10px; height: 40px; vertical-align: top",
    );
    let text_top = t.el(
        d2,
        "span",
        "display: inline-block; width: 10px; height: 10px; vertical-align: text-top",
    );
    let bottom = t.el(
        d2,
        "span",
        "display: inline-block; width: 10px; height: 10px; vertical-align: bottom",
    );
    let l = run_mono(&t);
    let s = ScrollState::default();
    // Blink `ApplyBaselineShift`: `sub` — вниз на размер шрифта родителя / 5 + 1 (в единицах
    // раскладки: 1024 / 5 = 204 → 3.1875 + 1), `super` — вверх на / 3 + 1 (5.328125 + 1), длина
    // — вверх. Строка — объединение сдвинутых метрик: над базовой линией 16 + 10, под ней
    // 4 + 4.1875.
    assert_eq!(bx(&l, d1).size.height, px(34.1875));
    let base = 8.0 + 26.0;
    assert_eq!(
        l.bounding_client_rect(&s, sub).offset.top,
        px(base + 4.1875 - 16.0)
    );
    assert_eq!(
        l.bounding_client_rect(&s, sup).offset.top,
        px(base - 6.328125 - 16.0)
    );
    assert_eq!(
        l.bounding_client_rect(&s, len).offset.top,
        px(base - 10.0 - 16.0)
    );
    // `text-top` — к верху шрифта родителя; `top` и `bottom` — к краям строки после остальных:
    // строка растёт до 40 вниз от базовой линии строки (16 над ней).
    let y2 = 8.0 + 34.1875;
    assert_eq!(bx(&l, d2).size.height, px(40.0));
    assert_eq!(bx(&l, top).offset.top, px(y2));
    assert_eq!(bx(&l, text_top).offset.top, px(y2));
    assert_eq!(bx(&l, bottom).offset.top, px(y2 + 30.0));
}

/// Строки обходят плавающие контекста блочного форматирования (Blink `LayoutOpportunity`):
/// рядом с плавающим строка уже, слово, которое рядом не помещается, опускается под него.
#[test]
fn lines_flow_around_floats() {
    let (mut t, body) = doc();
    let d1 = t.el(body, "div", "display: block; width: 200px");
    t.el(
        d1,
        "div",
        "display: block; float: left; width: 50px; height: 30px",
    );
    let words: Vec<_> = ["aaaaaaaaaa", "bbbbbbbbbb", "cccccccccc"]
        .iter()
        .enumerate()
        .map(|(i, w)| {
            if i > 0 {
                t.add_text(d1, " ");
            }
            let s = t.el(d1, "span", "display: inline");
            t.add_text(s, w);
            s
        })
        .collect();
    let d2 = t.el(body, "div", "display: block; width: 200px");
    t.el(
        d2,
        "div",
        "display: block; float: right; width: 50px; height: 30px",
    );
    let wide = t.el(d2, "span", "display: inline");
    t.add_text(wide, "aaaaaaaaaaaaaaaa");
    let l = run_mono(&t);
    let s = ScrollState::default();
    let at = |n| {
        let r = l.bounding_client_rect(&s, n).offset;
        (r.left, r.top)
    };
    // Две строки по 20 px начинаются выше низа плавающего (30) и сдвинуты на его ширину.
    assert_eq!(at(words[0]), (px(58.0), px(8.0)));
    assert_eq!(at(words[1]), (px(58.0), px(28.0)));
    assert_eq!(at(words[2]), (px(8.0), px(48.0)));
    assert_eq!(bx(&l, d1).size.height, px(60.0));
    // 160 px не помещаются в 150 рядом с плавающим — строка под ним.
    assert_eq!(at(wide), (px(8.0), px(68.0 + 30.0)));
    assert_eq!(bx(&l, d2).size.height, px(50.0));
}

/// `overflow-wrap: break-word` рвёт слово между графемами, только если до переполнения нет
/// возможности разрыва; `word-break: break-all` — разрыв между любыми буквами.
#[test]
fn overflow_wrap_and_break_all_split_words() {
    let (mut t, body) = doc();
    let bw = t.el(
        body,
        "div",
        "display: block; width: 100px; overflow-wrap: break-word",
    );
    t.add_text(bw, "aaaaaaaaaaaaaaaaaaaaaaaaa next");
    let all = t.el(
        body,
        "div",
        "display: block; width: 100px; word-break: break-all",
    );
    t.add_text(all, "aaaaaaaaaaaaaaa next");
    let normal = t.el(body, "div", "display: block; width: 100px");
    t.add_text(normal, "bb aaaaaaaaaaaaaaaaaaaaaaaaa");
    let l = run_mono(&t);
    // 10 + 10 + «aaaaa next».
    assert_eq!(bx(&l, bw).size.height, px(60.0));
    // 10 + «aaaaa next».
    assert_eq!(bx(&l, all).size.height, px(40.0));
    // Без `overflow-wrap` длинное слово переполняет свою строку.
    assert_eq!(bx(&l, normal).size.height, px(40.0));
}

/// Замещаемые (Blink `LayoutReplaced`): строчные — атомарные, без собственных размеров —
/// 300×150 (`ComputeDefaultNaturalSize`), у `canvas` — 300×150 с соотношением 2:1; дети в
/// дерево боксов не входят.
#[test]
fn replaced_elements_are_atomic_with_natural_size() {
    let (mut t, body) = doc();
    let d = t.el(body, "div", "display: block");
    let video = t.el(d, "video", "display: inline");
    t.add_text(video, "fallback");
    let iframe = t.el(d, "iframe", "display: inline");
    let canvas = t.el(d, "canvas", "display: inline");
    let embed = t.el(d, "embed", "display: inline");
    t.attr(embed, "src", "a.swf");
    let object = t.el(d, "object", "display: inline");
    t.attr(object, "data", "a.html");
    let svg = t.el(d, "svg", "display: inline");
    t.nodes[svg as usize].svg = true;
    let l = run(&t);
    // Строка — от базовой линии атомарных (нижний край 150 над ней, «strut» 20 под ней — 0).
    assert_eq!(bx(&l, video), rect(8.0, 8.0, 300.0, 150.0));
    for el in [iframe, canvas, embed, object, svg] {
        assert_eq!(bx(&l, el).size, size(300.0, 150.0), "{el}");
    }
    assert!(l.text_rects(&ScrollState::default(), 0).is_empty());
}

/// `auto` при заданной другой стороне: с соотношением (`canvas`) — от неё, без соотношения
/// (`iframe`) — собственный размер по умолчанию; блочный замещаемый не растягивается; поля
/// содержимого — внутри `border-box`.
#[test]
fn replaced_auto_size_uses_ratio_or_default() {
    let (mut t, body) = doc();
    let canvas = t.el(body, "canvas", "display: block; width: 600px");
    let iframe = t.el(body, "iframe", "display: block; width: 600px");
    let tall = t.el(body, "canvas", "display: block; height: 30px");
    let video = t.el(
        body,
        "video",
        "display: block; box-sizing: border-box; padding: 5px",
    );
    let l = run(&t);
    assert_eq!(bx(&l, canvas).size, size(600.0, 300.0));
    assert_eq!(bx(&l, iframe).size, size(600.0, 150.0));
    assert_eq!(bx(&l, tall).size, size(60.0, 30.0));
    assert_eq!(bx(&l, video).size, size(310.0, 160.0));
}

/// CSS `aspect-ratio` (CSS Sizing 4 §5.1): высота блока с `auto` — от ширины; вырожденное
/// соотношение — `auto`; у замещаемого `<ratio>` заменяет собственное, а `auto <ratio>` —
/// собственное, если оно есть (`canvas` — 2:1, `video` — без соотношения).
#[test]
fn aspect_ratio_sizes_auto_side() {
    let (mut t, body) = doc();
    let slash = t.el(
        body,
        "div",
        "display: block; width: 200px; aspect-ratio: 4 / 1",
    );
    let number = t.el(body, "div", "display: block; width: 100px; aspect-ratio: 2");
    let degenerate = t.el(
        body,
        "div",
        "display: block; width: 100px; aspect-ratio: 0 / 1",
    );
    let css = t.el(body, "canvas", "display: block; aspect-ratio: 1");
    let natural = t.el(body, "canvas", "display: block; aspect-ratio: auto 1 / 1");
    let fallback = t.el(
        body,
        "video",
        "display: block; width: 100px; aspect-ratio: auto 1 / 1",
    );
    let l = run(&t);
    assert_eq!(bx(&l, slash).size, size(200.0, 50.0));
    assert_eq!(bx(&l, number).size, size(100.0, 50.0));
    assert_eq!(bx(&l, degenerate).size, size(100.0, 0.0));
    assert_eq!(bx(&l, css).size, size(300.0, 300.0));
    assert_eq!(bx(&l, natural).size, size(300.0, 150.0));
    assert_eq!(bx(&l, fallback).size, size(100.0, 100.0));
}

/// Замещаемость по атрибутам: `input type=image` (без учёта регистра) — атомарный 0×0
/// (изображения нет), `embed` без `src`/`type` и `object` с запасным содержимым — не
/// замещаемые; `object` без запасного содержимого (пробелы и `param`) — замещаемый и без `data`
/// (Blink `HTMLObjectElement::HasFallbackContent`); `audio` — атомарный (`LayoutMedia`);
/// `display: contents` у замещаемого — как `none`.
#[test]
fn replaced_by_attributes_and_contents() {
    let (mut t, body) = doc();
    let d = t.el(body, "div", "display: block");
    let input = t.el(d, "input", "display: inline; width: 40px; height: 10px");
    t.attr(input, "type", "IMAGE");
    let embed = t.el(d, "embed", "display: inline; width: 40px");
    let object = t.el(d, "object", "display: inline");
    t.add_text(object, "fallback");
    let bare = t.el(d, "object", "display: inline; width: 60px; height: 30px");
    t.add_text(bare, " \n ");
    t.el(bare, "param", "display: none");
    let audio = t.el(d, "audio", "display: inline; width: 300px; height: 54px");
    let video = t.el(body, "video", "display: contents");
    t.add_text(video, "x");
    let l = run(&t);
    let s = ScrollState::default();
    // Атомарный: заданные размеры действуют.
    assert_eq!(bx(&l, input).size, size(40.0, 10.0));
    assert_eq!(l.offset_size(embed).width, px(0.0));
    assert_eq!(bx(&l, bare).size, size(60.0, 30.0));
    assert_eq!(bx(&l, audio).size, size(300.0, 54.0));
    assert!(!l.text_rects(&s, 0).is_empty());
    assert_eq!(l.border_box(video), None);
    assert!(l.text_rects(&s, 2).is_empty());
}

/// `Mono` с высотой x 7.
struct MonoX;

impl untra_layout::TextMeasure for MonoX {
    fn width(&self, text: &str, s: &untra_style::ComputedStyle) -> LayoutUnit {
        untra_layout::TextMeasure::width(&Mono, text, s)
    }
    fn metrics(&self, s: &untra_style::ComputedStyle) -> untra_layout::FontMetrics {
        untra_layout::TextMeasure::metrics(&Mono, s)
    }
    fn x_height(&self, _: &untra_style::ComputedStyle) -> Option<f32> {
        Some(7.0)
    }
}

/// `vertical-align: middle` (Blink `ComputeAlignmentBaselineShift`): базовая линия ниже на
/// (ascent − descent) / 2 − половина высоты x шрифта родителя.
#[test]
fn vertical_align_middle_uses_x_height() {
    let (mut t, body) = doc();
    let d = t.el(body, "div", "display: block; width: 300px");
    t.add_text(d, "x");
    let b = t.el(
        d,
        "span",
        "display: inline-block; width: 10px; height: 10px; vertical-align: middle",
    );
    let mut styles = Styles::new(
        vec![],
        Media {
            viewport_width: 800.0,
            viewport_height: 600.0,
            default_font_size: 16.0,
        },
    );
    let viewport = Viewport {
        width: px(800.0),
        height: px(600.0),
    };
    // Базовая линия строки — 8 + 16; без высоты x сдвиг 10 / 2 = 5, с ней 5 − 3.5 = 1.5.
    let no_x = run_mono(&t);
    assert_eq!(bx(&no_x, b).offset.top, px(24.0 + 5.0 - 10.0));
    let with_x = layout(&t, &mut styles, viewport, &MonoX);
    assert_eq!(bx(&with_x, b).offset.top, px(24.0 + 1.5 - 10.0));
}

/// Ячейка с `vertical-align: baseline` без детей в потоке не сдвигается к базовой линии строки
/// (Blink `FinalizeTableCellLayout`, `has_inflow_children`): вынесенный стоит у её верха.
#[test]
fn table_baseline_cell_with_only_out_of_flow_stays() {
    let (mut t, body) = doc();
    let table = t.el(body, "table", "display: table");
    let row = t.el(table, "tr", "display: table-row");
    let text = t.el(row, "td", "display: table-cell; padding-top: 30px");
    t.add_text(text, "ab");
    let cell = t.el(
        row,
        "td",
        "display: table-cell; vertical-align: baseline; position: relative; width: 10px",
    );
    let abs = t.el(
        cell,
        "div",
        "display: block; position: absolute; width: 5px; height: 5px",
    );
    let l = run(&t);
    assert!(bx(&l, cell).size.height >= px(50.0));
    assert_eq!(bx(&l, abs).offset, bx(&l, cell).offset);
}

/// Quirks: у ячейки с атрибутом `nowrap` минимум колонки не меньше заданной ширины (Quirks
/// §3.11, `CreateCellInlineConstraint`); без атрибута или без quirks — по содержимому.
#[test]
fn table_cell_nowrap_quirk_min_width() {
    let build = |quirks: bool, nowrap: bool| {
        let (mut t, body) = doc();
        if quirks {
            t.quirks = QuirksMode::Quirks;
        }
        let table = t.el(body, "table", "display: table; width: 50px");
        let row = t.el(table, "tr", "display: table-row");
        let cell = t.el(row, "td", "display: table-cell; width: 100px");
        if nowrap {
            t.attr(cell, "nowrap", "");
        }
        t.add_text(cell, "a");
        let other = t.el(row, "td", "display: table-cell");
        t.add_text(other, "b");
        let l = run(&t);
        bx(&l, cell).size.width
    };
    assert_eq!(build(true, true), px(100.0));
    assert!(build(true, false) < px(100.0));
    assert!(build(false, true) < px(100.0));
}

/// Замещаемый flex-элемент: `aspect-ratio: auto 1 / 1` и `auto` — собственное соотношение
/// (холст 2:1), `1 / 1` — заданное.
#[test]
fn replaced_flex_item_uses_natural_ratio() {
    let (mut t, body) = doc();
    let flex = t.el(body, "div", "display: flex; align-items: flex-start");
    let auto_ratio = t.el(flex, "canvas", "width: 100px; aspect-ratio: auto 1 / 1");
    let auto = t.el(flex, "canvas", "width: 100px");
    let css = t.el(flex, "canvas", "width: 100px; aspect-ratio: 1 / 1");
    let l = run(&t);
    assert_eq!(bx(&l, auto_ratio).size, size(100.0, 50.0));
    assert_eq!(bx(&l, auto).size, size(100.0, 50.0));
    assert_eq!(bx(&l, css).size, size(100.0, 100.0));
}

/// Замещаемые без размеров во flex (Blink `ComputeReplacedSize`): собственный размер; растяжение
/// `stretch` на определённую высоту строки — ширина по соотношению, на `auto` и при переносе —
/// ширина собственная; `max-width` уменьшает высоту по соотношению.
#[test]
fn replaced_flex_items_auto_size() {
    let (mut t, body) = doc();
    let start = t.el(body, "div", "display: flex; align-items: flex-start");
    let canvas = t.el(start, "canvas", "");
    let svg = t.el(start, "iframe", "");
    let img = t.el(start, "img", "");
    let small = t.el(start, "canvas", "max-width: 100px");
    let low = t.el(start, "canvas", "max-height: 50px");
    let fixed = t.el(body, "div", "display: flex; height: 200px");
    let wide = t.el(fixed, "canvas", "");
    let wrap = t.el(body, "div", "display: flex; flex-wrap: wrap; height: 200px");
    let wrapped = t.el(wrap, "canvas", "");
    let auto = t.el(body, "div", "display: flex");
    let stretched = t.el(auto, "canvas", "");
    t.el(auto, "div", "width: 10px; height: 180px");
    let column = t.el(
        body,
        "div",
        "display: flex; flex-direction: column; width: 100px",
    );
    let filled = t.el(column, "canvas", "");
    let left = t.el(column, "canvas", "align-self: flex-start");
    let inline = t.el(body, "div", "display: inline-flex; height: 100px");
    let in_inline = t.el(inline, "canvas", "");
    let l = run(&t);
    assert_eq!(bx(&l, canvas).size, size(300.0, 150.0));
    assert_eq!(bx(&l, svg).size, size(300.0, 150.0));
    assert_eq!(bx(&l, img).size, size(0.0, 0.0));
    assert_eq!(bx(&l, small).size, size(100.0, 50.0));
    assert_eq!(bx(&l, low).size, size(100.0, 50.0));
    assert_eq!(bx(&l, wide).size, size(400.0, 200.0));
    assert_eq!(bx(&l, wrapped).size, size(300.0, 200.0));
    assert_eq!(bx(&l, stretched).size, size(300.0, 180.0));
    assert_eq!(bx(&l, filled).size, size(100.0, 50.0));
    assert_eq!(bx(&l, left).size, size(300.0, 150.0));
    assert_eq!(bx(&l, in_inline).size, size(200.0, 100.0));
    assert_eq!(bx(&l, inline).size, size(200.0, 100.0));
}

/// Замещаемые в сетке: `normal` — как `start` (CSS Grid §6.2), `stretch` по одной оси — другая по
/// соотношению, по обеим — область.
#[test]
fn replaced_grid_items_auto_size() {
    let (mut t, body) = doc();
    let grid = t.el(
        body,
        "div",
        "display: grid; width: 400px; grid-template-columns: 400px; grid-template-rows: 160px 300px 100px auto",
    );
    let normal = t.el(grid, "canvas", "");
    let wide = t.el(grid, "canvas", "justify-self: stretch");
    let both = t.el(grid, "canvas", "justify-self: stretch; align-self: stretch");
    let pct = t.el(grid, "canvas", "max-width: 50%");
    let l = run(&t);
    assert_eq!(bx(&l, normal).size, size(300.0, 150.0));
    assert_eq!(bx(&l, wide).size, size(400.0, 200.0));
    assert_eq!(bx(&l, both).size, size(400.0, 100.0));
    assert_eq!(bx(&l, pct).size, size(200.0, 100.0));
    assert_eq!(bx(&l, grid).size.height, px(660.0));
}

/// CSS 2.2 §10.4 в потоке и у вынесенных; соотношение `auto` при `border-box` — у содержимого.
#[test]
fn replaced_min_max_keep_ratio() {
    let (mut t, body) = doc();
    let block = t.el(body, "canvas", "display: block; max-width: 100px");
    let atomic = t.el(body, "canvas", "display: inline; max-height: 50px");
    let both = t.el(
        body,
        "canvas",
        "display: block; min-width: 400px; max-height: 100px",
    );
    let abs = t.el(body, "canvas", "position: absolute; max-width: 100px");
    let padded = t.el(
        body,
        "canvas",
        "display: block; box-sizing: border-box; width: 120px; padding: 10px",
    );
    let l = run(&t);
    assert_eq!(bx(&l, block).size, size(100.0, 50.0));
    assert_eq!(bx(&l, atomic).size, size(100.0, 50.0));
    assert_eq!(bx(&l, both).size, size(400.0, 100.0));
    assert_eq!(bx(&l, abs).size, size(100.0, 50.0));
    assert_eq!(bx(&l, padded).size, size(120.0, 70.0));
}

/// `GetReplacedAspectRatio`: сдерживание размера отбрасывает собственное соотношение и размеры,
/// CSS-соотношение остаётся.
#[test]
fn replaced_size_containment() {
    let (mut t, body) = doc();
    let none = t.el(body, "canvas", "display: block; contain: size");
    let width = t.el(
        body,
        "canvas",
        "display: block; contain: size; width: 100px",
    );
    let css = t.el(
        body,
        "canvas",
        "display: block; contain: size; width: 100px; aspect-ratio: auto 1 / 1",
    );
    let inline = t.el(body, "canvas", "display: block; contain: inline-size");
    let l = run(&t);
    assert_eq!(bx(&l, none).size, size(0.0, 0.0));
    assert_eq!(bx(&l, width).size, size(100.0, 0.0));
    assert_eq!(bx(&l, css).size, size(100.0, 100.0));
    assert_eq!(bx(&l, inline).size, size(0.0, 150.0));
}

/// Автоминимум в самой раскладке (Blink `ShouldApplyAutoMinSize`, `content_size_suggestion`):
/// при `contain: size` элемент сжимается до нуля, с `aspect-ratio` — не меньше размера по
/// соотношению.
#[test]
fn flex_layout_auto_min() {
    let (mut t, body) = doc();
    let row = t.el(body, "div", "display: flex; width: 100px");
    let contained = t.el(row, "div", "flex: 1 1 0px; contain: size; height: 5px");
    t.el(contained, "div", "display: block; width: 80px; height: 1px");
    t.el(row, "div", "flex: 0 0 90px; height: 5px");
    let row = t.el(body, "div", "display: flex; width: 100px");
    let ratio = t.el(row, "div", "height: 50px; aspect-ratio: 2 / 1");
    t.el(row, "div", "flex: 0 0 90px; height: 5px");
    let row = t.el(body, "div", "display: flex; width: 100px");
    let basis = t.el(
        row,
        "div",
        "flex: 0 1 10px; height: 50px; aspect-ratio: 1 / 1",
    );
    let l = run(&t);
    assert_eq!(bx(&l, contained).size.width, px(10.0));
    assert_eq!(bx(&l, ratio).size.width, px(100.0));
    assert_eq!(bx(&l, basis).size.width, px(50.0));
}

/// Автоминимум «неподвижного» элемента во внутренней ширине строки flex (CSS Flexbox §4.5):
/// у незамещаемого с соотношением — не меньше ширины из высоты, при `contain: size` — нет.
#[test]
fn flex_auto_min_aspect_ratio_and_size_containment() {
    let (mut t, body) = doc();
    let a = t.el(body, "div", "display: flex; float: left");
    t.el(
        a,
        "div",
        "flex: 0 1 10px; height: 50px; aspect-ratio: 1 / 1",
    );
    let b = t.el(body, "div", "display: flex; float: left");
    let contained = t.el(b, "div", "flex: 0 0 10px; contain: size");
    t.el(contained, "div", "display: block; width: 80px; height: 1px");
    let l = run(&t);
    assert_eq!(bx(&l, a).size.width, px(50.0));
    assert_eq!(bx(&l, b).size.width, px(10.0));
}

/// Авто-поля подписи — в `LayoutUnit` с отбрасыванием (`ResolveInlineAutoMargins`).
#[test]
fn caption_auto_margins_in_layout_units() {
    let (mut t, body) = doc();
    let table = t.el(body, "table", "display: table; width: 100px");
    let cap = t.el(
        table,
        "caption",
        "display: table-caption; width: 10.01px; height: 5px; margin-left: auto; margin-right: auto",
    );
    let row = t.el(table, "tr", "display: table-row");
    t.el(row, "td", "display: table-cell; width: 10px; height: 5px");
    let l = run(&t);
    assert_eq!(bx(&l, cap), rect(53.0, 8.0, 10.0, 5.0));
}

/// Chrome 157.0.8103.78 (linux64, headless, `getBoundingClientRect`): длина, процент, `calc()`,
/// `min()`/`max()`/`clamp()` и суммы — в `LayoutUnit` с отбрасыванием дроби.
#[test]
fn lengths_truncate_to_layout_units() {
    let (mut t, body) = doc();
    let a = t.el(body, "div", "display: block; width: 127.246px; height: 5px");
    let w = t.el(body, "div", "display: block; width: 1000px");
    let mut el = |css: &str| t.el(w, "div", &format!("display: block; height: 5px; {css}"));
    let cases = [
        (el("width: 66.67%"), 8.0, 666.6875),
        (el("width: calc(33.33% + 10.3px)"), 8.0, 343.59375),
        (el("width: min(50%, 400px)"), 8.0, 400.0),
        (el("width: max(50%, 400px)"), 8.0, 500.0),
        (el("width: clamp(100px, 20%, 150px)"), 8.0, 150.0),
        (el("width: 10px; padding-left: calc(1% + 3px)"), 8.0, 23.0),
        (
            el("width: 20px; margin-left: calc(100% - 300px)"),
            708.0,
            20.0,
        ),
        (
            el("width: 100.01px; padding: 0 3.33px; margin-left: 2.49px"),
            10.484375,
            106.65625,
        ),
        (el("float: left; width: 33.333%"), 8.0, 333.0 + 21.0 / 64.0),
        (
            el("float: left; width: 33.333%"),
            341.0 + 21.0 / 64.0,
            333.0 + 21.0 / 64.0,
        ),
        (
            el("float: left; width: 33.333%"),
            674.65625,
            333.0 + 21.0 / 64.0,
        ),
    ];
    let tall = t.el(w, "div", "display: block; clear: both; height: 200px");
    let h = t.el(tall, "div", "display: block; height: calc(100% - 20px)");
    let f = t.el(w, "div", "display: flex");
    let fi = t.el(f, "div", "display: block; flex: 0 0 calc(50% - 10px)");
    let g = t.el(
        w,
        "div",
        "display: grid; grid-template-columns: calc(30% + 5px) 1fr",
    );
    let gi = t.el(g, "div", "display: block; height: 5px");
    let l = run(&t);
    assert_eq!(bx(&l, a).size.width, px(127.234375));
    for (i, (el, x, w)) in cases.into_iter().enumerate() {
        let r = bx(&l, el);
        assert_eq!((r.offset.left, r.size.width), (px(x), px(w)), "случай {i}");
    }
    assert_eq!(bx(&l, h).size.height, px(180.0));
    assert_eq!(bx(&l, fi).size.width, px(490.0));
    assert_eq!(bx(&l, gi).size.width, px(305.0));
}

/// Толщина полос Chrome 157 linux64 (`auto`, `thin`): в layout её даёт вызывающий.
const LINUX_BARS: ScrollbarWidths = ScrollbarWidths {
    auto: LayoutUnit::from_raw(15 * 64),
    thin: LayoutUnit::from_raw(10 * 64),
};

/// Chrome 157.0.8103.78 (linux64, headless; `getBoundingClientRect`, `client*`, `scroll*`):
/// контейнеры прокрутки с полосами, занимающими место.
#[test]
fn scrollbars_take_space() {
    /// Стиль контейнера и ребёнка; размер, место и ширина ребёнка, `clientLeft`,
    /// `clientWidth`/`Height`, `scrollWidth`/`Height`.
    type Case = (
        &'static str,
        &'static str,
        (f32, f32),
        (f32, f32, f32, f32),
        (f32, f32, f32),
        (f32, f32),
    );
    const B: &str = "width: 100px; height: 60px";
    let t200 = "height: 200px";
    #[rustfmt::skip]
    let cases: [Case; 13] = [
        ("overflow: scroll", "height: 20px", (100., 60.), (0., 0., 85., 20.), (0., 85., 45.), (85., 45.)),
        ("overflow: auto", "height: 20px", (100., 60.), (0., 0., 100., 20.), (0., 100., 60.), (100., 60.)),
        ("overflow: auto", t200, (100., 60.), (0., 0., 85., 200.), (0., 85., 60.), (85., 200.)),
        ("overflow: auto", "height: 20px; width: 300px", (100., 60.), (0., 0., 300., 20.), (0., 100., 45.), (300., 45.)),
        ("overflow: auto", "height: 60px; width: 101px", (100., 60.), (0., 0., 101., 60.), (0., 85., 45.), (101., 60.)),
        ("overflow: hidden; scrollbar-gutter: stable", t200, (100., 60.), (0., 0., 85., 200.), (0., 85., 60.), (85., 200.)),
        ("overflow: auto; scrollbar-width: thin", t200, (100., 60.), (0., 0., 90., 200.), (0., 90., 60.), (90., 200.)),
        ("overflow: auto; scrollbar-width: none", t200, (100., 60.), (0., 0., 100., 200.), (0., 100., 60.), (100., 200.)),
        ("overflow: auto; direction: rtl", t200, (100., 60.), (15., 0., 85., 200.), (15., 85., 60.), (85., 200.)),
        ("overflow: auto; float: left; width: auto", "width: 50px; height: 200px", (65., 60.), (0., 0., 50., 200.), (0., 50., 60.), (50., 200.)),
        ("overflow: auto; box-sizing: border-box; border: 2px solid; padding: 3px", t200, (100., 60.), (5., 5., 75., 200.), (2., 81., 56.), (81., 206.)),
        ("overflow: auto; position: relative", "height: 200px; position: absolute; right: 0; bottom: 0; width: 100%", (100., 60.), (0., -140., 100., 200.), (0., 100., 60.), (100., 60.)),
        // Полоса не убирается, когда с ней содержимое помещается.
        ("overflow: auto; height: 100px", "width: 100%; aspect-ratio: 100/101", (100., 100.), (0., 0., 85., 85.84375), (0., 85., 100.), (85., 100.)),
    ];
    for (i, (css, child, size, ch, client, scroll)) in cases.into_iter().enumerate() {
        let (mut t, body) = doc();
        t.bars = LINUX_BARS;
        let e = t.el(body, "div", &format!("display: block; {B}; {css}"));
        let c = t.el(e, "i", &format!("display: block; {child}"));
        let l = run(&t);
        let (r, s) = (bx(&l, e), bx(&l, c));
        assert_eq!(r.size, rect(0.0, 0.0, size.0, size.1).size, "случай {i}");
        assert_eq!(
            PhysicalRect {
                offset: s.offset - r.offset,
                size: s.size
            },
            rect(ch.0, ch.1, ch.2, ch.3),
            "случай {i}: ребёнок"
        );
        let cs = l.client_size(&t, e);
        assert_eq!(
            (l.client_position(e).left, cs.width, cs.height),
            (px(client.0), px(client.1), px(client.2)),
            "случай {i}: client"
        );
        let ss = l.scroll_size(&t, e);
        assert_eq!(
            (ss.width, ss.height),
            (px(scroll.0), px(scroll.1)),
            "случай {i}: scroll"
        );
    }
}

/// Chrome 157.0.8103.78 (linux64, headless, окно 800×400): полосы окна — `clientWidth`/`Height`
/// и `scrollWidth`/`Height` корня, блок в `body` и фиксированный бокс в правом нижнем углу.
#[test]
fn window_scrollbars_take_space() {
    type Rect4 = (f32, f32, f32, f32);
    /// Стили `html`, `body` и блока; `client*`, `scroll*`, блок, фиксированный бокс.
    type Case = (
        &'static str,
        &'static str,
        &'static str,
        (f32, f32),
        (f32, f32),
        Rect4,
        Rect4,
    );
    #[rustfmt::skip]
    let cases: [Case; 7] = [
        ("", "", "height: 2000px", (785., 400.), (785., 2000.), (0., 0., 785., 2000.), (775., 390., 10., 10.)),
        ("", "", "height: 10px; width: 2000px", (800., 385.), (2000., 385.), (0., 0., 2000., 10.), (790., 375., 10., 10.)),
        ("", "", "height: 2000px; width: 800px", (785., 385.), (800., 2000.), (0., 0., 800., 2000.), (775., 375., 10., 10.)),
        ("overflow: scroll", "", "height: 10px", (785., 385.), (785., 385.), (0., 0., 785., 10.), (775., 375., 10., 10.)),
        ("", "overflow: hidden", "height: 2000px", (800., 400.), (800., 2000.), (0., 0., 800., 2000.), (790., 390., 10., 10.)),
        ("direction: rtl", "", "height: 2000px", (785., 400.), (785., 2000.), (0., 0., 785., 2000.), (775., 390., 10., 10.)),
        ("scrollbar-width: thin", "", "height: 2000px", (790., 400.), (790., 2000.), (0., 0., 790., 2000.), (780., 390., 10., 10.)),
    ];
    for (i, (html, body, a, client, scroll, ar, xr)) in cases.into_iter().enumerate() {
        let mut t = Tree::new(&format!("display: block; {html}"));
        t.bars = LINUX_BARS;
        let body = t.el(0, "body", &format!("display: block; margin: 0; {body}"));
        let a = t.el(body, "div", &format!("display: block; {a}"));
        let x = t.el(
            body,
            "div",
            "display: block; position: fixed; right: 0; bottom: 0; width: 10px; height: 10px",
        );
        let mut styles = Styles::new(
            vec![],
            Media {
                viewport_width: 800.0,
                viewport_height: 400.0,
                default_font_size: 16.0,
            },
        );
        let viewport = Viewport {
            width: px(800.0),
            height: px(400.0),
        };
        let text = NoTextShaping {
            line_height: px(20.0),
        };
        let l = layout(&t, &mut styles, viewport, &text);
        let (cs, ss) = (l.client_size(&t, 0), l.scroll_size(&t, 0));
        assert_eq!(
            (cs.width, cs.height),
            (px(client.0), px(client.1)),
            "случай {i}"
        );
        assert_eq!(
            (ss.width, ss.height),
            (px(scroll.0), px(scroll.1)),
            "случай {i}"
        );
        assert_eq!(bx(&l, a), rect(ar.0, ar.1, ar.2, ar.3), "случай {i}");
        assert_eq!(bx(&l, x), rect(xr.0, xr.1, xr.2, xr.3), "случай {i}");
    }
}

/// Chrome 157.0.8103.78 (linux64, headless; `getBoundingClientRect`, `client*`): у контейнера
/// прокрутки `overflow: auto` с содержимым 50×200 появляется вертикальная полоса. Ширину,
/// заданную раскладкой родителя (flex-строка, дорожка grid, столбец таблицы), Blink держит, и
/// горизонтальная полоса решается в ней; ширину по содержимому предок пересчитывает и полосу
/// решает заново (`BlockNode::Layout`, `AddScrollbarFreeze`, `FreezeScrollbarsScope`).
#[test]
fn vertical_bar_in_held_width() {
    /// Цепочка обёрток (стиль каждой), стиль контейнера, соседа после него; рамка и `client*`.
    type Case = (&'static [&'static str], &'static str, &'static str, (f32, f32), (f32, f32));
    const H: &str = "overflow: auto; height: 60px";
    const TABLE: &[&str] = &[
        "display: table; border-spacing: 0",
        "display: table-row-group",
        "display: table-row",
        "display: table-cell; padding: 0",
    ];
    #[rustfmt::skip]
    let cases: [Case; 19] = [
        (&["display: flex; height: 60px; width: 300px"], "overflow: auto", "", (65., 60.), (50., 45.)),
        (&["display: flex; flex-direction: column; height: 60px; width: 300px"], "overflow: auto", "", (300., 60.), (285., 60.)),
        (&["display: flex; height: 60px; width: 300px; align-items: flex-start"], H, "", (65., 60.), (50., 45.)),
        (&["width: 300px; height: 60px"], "overflow: auto; float: left; height: 60px", "", (65., 60.), (50., 60.)),
        (&["display: grid; grid-template-columns: auto 1fr; height: 60px; width: 300px"], "overflow: auto", "", (50., 60.), (35., 45.)),
        (TABLE, H, "", (50., 60.), (35., 45.)),
        (&[], "overflow: auto; height: 60px; display: inline-block", "", (65., 60.), (50., 60.)),
        (&["position: relative; height: 60px"], "overflow: auto; height: 60px; position: absolute", "", (65., 60.), (50., 60.)),
        (&["display: flex; width: 300px; height: 60px"], "overflow: auto; flex: 0 0 auto", "", (65., 60.), (50., 45.)),
        (&["display: flex; width: 300px; height: 60px"], "overflow-y: auto; overflow-x: hidden", "", (65., 60.), (50., 60.)),
        (&["display: flex; width: 300px; height: 60px"], "overflow: auto; width: 50px", "", (50., 60.), (35., 45.)),
        (&["display: inline-flex; height: 60px"], "overflow: auto", "", (65., 60.), (50., 60.)),
        (&["float: left"], H, "", (65., 60.), (50., 60.)),
        (&["display: grid; grid-template-columns: auto 1fr; width: 300px", "display: block"], H, "", (50., 60.), (35., 45.)),
        (&["display: flex; width: 300px", "display: block"], H, "", (65., 60.), (50., 45.)),
        (&["display: flex; flex-direction: column; width: 300px; align-items: flex-start"], H, "", (65., 60.), (50., 60.)),
        (&["display: inline-grid"], H, "", (65., 60.), (50., 60.)),
        (&["width: max-content"], H, "", (65., 60.), (50., 60.)),
        (&["display: flex; width: 300px; height: 60px"], "overflow: auto; flex: 1 1 30px; min-width: 0", "flex: 0 0 200px", (100., 60.), (85., 60.)),
    ];
    let mut bad = Vec::new();
    for (i, (chain, css, sibling, size, client)) in cases.into_iter().enumerate() {
        let (mut t, body) = doc();
        t.bars = LINUX_BARS;
        let mut p = body;
        for w in chain {
            let display = if w.contains("display:") { "" } else { "display: block; " };
            p = t.el(p, "div", &format!("{display}{w}"));
        }
        let display = if css.contains("display:") { "" } else { "display: block; " };
        let e = t.el(p, "div", &format!("{display}{css}"));
        t.el(e, "i", "display: block; width: 50px; height: 200px");
        if !sibling.is_empty() {
            t.el(p, "div", &format!("display: block; {sibling}"));
        }
        let l = run(&t);
        let (s, c) = (bx(&l, e).size, l.client_size(&t, e));
        let got = ((s.width, s.height), (c.width, c.height));
        let want = ((px(size.0), px(size.1)), (px(client.0), px(client.1)));
        if got != want {
            bad.push(format!("случай {i}: {got:?} вместо {want:?}"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// Раскладка по очереди в окнах ширины `widths` с одним `Styles`.
fn run_widths(t: &Tree, widths: &[f32]) -> Vec<Layout> {
    let media = |w| Media {
        viewport_width: w,
        viewport_height: 600.0,
        default_font_size: 16.0,
    };
    widths
        .iter()
        .map(|&w| {
            let mut styles = Styles::new(vec![], media(w.into()));
            let viewport = Viewport {
                width: px(w),
                height: px(600.0),
            };
            let text = NoTextShaping {
                line_height: px(20.0),
            };
            layout(t, &mut styles, viewport, &text)
        })
        .collect()
}

/// Chrome 157.0.8103.78 (linux64, headless, `getBoundingClientRect`, окна 800 и 500): автоминимум
/// элементов flex с `aspect-ratio` в зависимости от ширины контейнера.
#[test]
fn flex_ratio_minimum_follows_the_container() {
    let mut t = Tree::new("display: block");
    let body = t.el(0, "body", "display: block; margin: 0");
    let mut el = |p: u32, css: &str| t.el(p, "div", css);
    let wrap = el(body, "display: flex");
    let a = el(wrap, "display: flex; width: 50%; height: 60px");
    let a1 = el(a, "display: block; aspect-ratio: 2/1; width: 300px");
    let a2 = el(a, "display: block; width: 400px; height: 10px");
    let b = el(
        body,
        "display: inline-block; vertical-align: top; max-width: 50%",
    );
    let b1 = el(b, "display: flex; flex-direction: column; height: 40px");
    let b2 = el(b1, "display: block; aspect-ratio: 4/1; height: 500px");
    el(b2, "display: block; width: 600px; height: 5px");
    let c = el(body, "display: grid; grid-template-columns: auto 1fr");
    let c1 = el(c, "display: flex; flex-direction: column; height: 50px");
    let c2 = el(c1, "display: block; aspect-ratio: 8/1");
    el(c2, "display: block; width: 200px; height: 5px");
    let c3 = el(c1, "display: block; height: 30px");
    el(c, "display: block");
    let d = el(
        body,
        "display: flex; flex-direction: column; width: 50%; height: 90px",
    );
    let d1 = el(d, "display: flex; flex-direction: column; flex: 1 1 auto");
    let d2 = el(d1, "display: block; aspect-ratio: 3/1; height: 200px");
    type Row = (u32, [(f32, f32, f32, f32); 2]);
    #[rustfmt::skip]
    let cases: [Row; 12] = [
        (a, [(0., 0., 400., 60.), (0., 0., 250., 60.)]),
        (a1, [(0., 0., 10971. / 64., 60.), (0., 0., 120., 60.)]),
        (a2, [(10971. / 64., 0., 14629. / 64., 10.), (120., 0., 130., 10.)]),
        (b, [(0., 60., 400., 40.), (0., 60., 250., 40.)]),
        (b1, [(0., 60., 400., 40.), (0., 60., 250., 40.)]),
        (b2, [(0., 60., 400., 100.), (0., 60., 250., 62.5)]),
        (c1, [(0., 100., 200., 50.); 2]),
        (c2, [(0., 100., 200., 25.); 2]),
        (c3, [(0., 125., 200., 25.); 2]),
        (d, [(0., 150., 400., 90.), (0., 150., 250., 90.)]),
        (d1, [(0., 150., 400., 200.), (0., 150., 250., 200.)]),
        (d2, [(0., 150., 400., 200.), (0., 150., 250., 200.)]),
    ];
    for (step, (l, w)) in run_widths(&t, &[800.0, 500.0, 800.0])
        .iter()
        .zip([0, 1, 0])
        .enumerate()
    {
        for (e, want) in cases {
            let r = want[w];
            assert_eq!(bx(l, e), rect(r.0, r.1, r.2, r.3), "шаг {step}, бокс {e}");
        }
    }
}

/// Chrome 157.0.8103.78 (linux64, headless, `getBoundingClientRect`): вырожденное соотношение —
/// собственное, огромное — предел `LayoutUnit` (2²⁵; в `DOMRect` `float`, допуск 2 px).
#[test]
fn extreme_aspect_ratio() {
    let (mut t, body) = doc();
    let mut img = |css: &str| {
        let e = t.el(
            body,
            "img",
            &format!("display: block; position: absolute; left: 0; top: 0; {css}"),
        );
        t.natural.insert(e, NaturalSize::fixed(40.0, 20.0));
        e
    };
    const MAX: f32 = 33_554_432.0;
    let cases = [
        (img("aspect-ratio: 1e-40; width: 100px"), (100.0, 50.0)),
        (img("aspect-ratio: 1/1e11; width: 100px"), (100.0, MAX)),
        (img("aspect-ratio: 1e30; height: 100px"), (MAX, 100.0)),
        (img("aspect-ratio: 1e-40/1; width: 100px"), (100.0, 50.0)),
    ];
    let div = |t: &mut Tree, css: &str| {
        t.el(
            body,
            "div",
            &format!("display: block; position: absolute; width: 100px; {css}"),
        )
    };
    let e = div(&mut t, "aspect-ratio: 1/1e12");
    let f = div(&mut t, "aspect-ratio: 1/1e38");
    let l = run(&t);
    for (e, (w, h)) in cases
        .into_iter()
        .chain([(e, (100.0, MAX)), (f, (100.0, MAX))])
    {
        let s = bx(&l, e).size;
        assert!(
            (s.width.to_f32() - w).abs() <= 2.0 && (s.height.to_f32() - h).abs() <= 2.0,
            "{e}: {s:?}"
        );
    }
}

/// Chrome 157.0.8103.78 (linux64, headless, `getBoundingClientRect`): `img` 40×20, встроенный
/// `svg` и `object` с SVG, у которых есть только `viewBox` 40×20 (одно соотношение), — элементы
/// flex и grid. `overflow` — из `html.css`/`svg.css` (`svg:not(:root)`, `img, object`).
#[test]
fn replaced_items_of_flex_and_grid() {
    type R = (f32, f32, f32, f32);
    let k3 = "width: 300px; grid-template-columns: 100px 100px 100px";
    let a3 = "width: 300px; grid-template-columns: auto auto auto";
    #[rustfmt::skip]
    let cases: [(String, &str, [R; 3]); 11] = [
        ("display: flex; height: 100px".into(), "", [(0., 0., 200., 100.), (200., 0., 200., 100.), (400., 0., 200., 100.)]),
        ("display: flex; height: 100px; align-items: flex-start".into(), "", [(0., 0., 40., 20.), (40., 0., 0., 0.), (40., 0., 800., 400.)]),
        ("display: flex; flex-direction: column; width: 300px".into(), "", [(0., 0., 300., 150.), (0., 150., 300., 150.), (0., 300., 300., 150.)]),
        ("display: flex; flex-direction: column; width: 300px; align-items: flex-start".into(), "", [(0., 0., 40., 20.), (0., 20., 300., 150.), (0., 170., 300., 150.)]),
        ("display: flex; width: 90px".into(), "", [(0., 0., 40., 45.), (40., 0., 0., 45.), (40., 0., 90., 45.)]),
        ("display: flex; width: 300px".into(), "flex: 1", [(0., 0., 40., 150.), (40., 0., 0., 150.), (40., 0., 300., 150.)]),
        ("display: grid; width: 300px".into(), "", [(0., 0., 40., 20.), (0., 20., 300., 150.), (0., 170., 300., 150.)]),
        (format!("display: grid; {k3}"), "", [(0., 0., 40., 20.), (100., 0., 100., 50.), (200., 0., 100., 50.)]),
        (format!("display: grid; {k3}; grid-template-rows: 80px; justify-items: start"), "", [(0., 0., 40., 20.), (100., 0., 100., 50.), (200., 0., 100., 50.)]),
        (format!("display: grid; {a3}"), "width: 50px", [(0., 0., 50., 25.), (100., 0., 50., 25.), (200., 0., 50., 25.)]),
        (format!("display: grid; {a3}"), "height: 50px", [(0., 0., 100., 50.), (100., 0., 100., 50.), (200., 0., 100., 50.)]),
    ];
    let mut bad = Vec::new();
    for (i, (css, item, want)) in cases.into_iter().enumerate() {
        let mut t = Tree::new("display: block");
        let body = t.el(0, "body", "display: block; margin: 0");
        let c = t.el(body, "div", &css);
        let only_ratio = NaturalSize {
            ratio: Some(2.0),
            ..NaturalSize::NONE
        };
        let kids = [
            ("img", "clip", NaturalSize::fixed(40.0, 20.0)),
            ("svg", "hidden", only_ratio),
            ("object", "clip", only_ratio),
        ]
        .map(|(tag, overflow, natural)| {
            let e = t.el(
                c,
                tag,
                &format!("display: inline; overflow: {overflow}; {item}"),
            );
            t.natural.insert(e, natural);
            e
        });
        let l = run(&t);
        for (e, w) in kids.into_iter().zip(want) {
            if bx(&l, e) != rect(w.0, w.1, w.2, w.3) {
                bad.push(format!("случай {i}, {e}: {:?} вместо {w:?}", bx(&l, e)));
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn window_bar_left_in_frame_only_for_rtl_horizontal() {
    // Blink `ShouldPlaceBlockDirectionScrollbarOnLogicalLeft`: `!IsLeftToRightDirection() &&
    // IsHorizontalWritingMode()`; основное окно — всегда справа.
    let cases = [
        (true, "direction: rtl", 15.0),
        // Окно вертикальное (от `body`); `vertical-lr` — блоки слева направо, рамка `body` у
        // левого края: полоса слева сдвинула бы её на 15 (`vertical-rl` поставил бы её у правого).
        // (высота `div` — 2000px; у `rtl`+`vertical-rl` ниже — 100px, см. там)
        (true, "direction: rtl; writing-mode: vertical-lr", 0.0),
        // `vertical-rl`: окно получает режим от `body`, полоса справа (`layout_view.cc:290`: слева
        // только при `!IsLeftToRight && IsHorizontal`), блоки справа налево, ширина `body` 10 (по `div`).
        // При `ltr` строка идёт вниз, `div` 2000px переполняет окно по высоте — полоса есть:
        // left = 800 − 15 − 10. При `rtl` строка идёт снизу вверх; куда уходит прокрутка вверх
        // (отрицательный `scrollTop`), Chrome здесь не снят (headless — наложенные полосы), поэтому
        // `div` 100px без переполнения: полосы нет, left = 800 − 10 (`layout_view.cc:290`: слева
        // она была бы только в горизонтальном режиме).
        (true, "direction: ltr; writing-mode: vertical-rl", 775.0),
        (true, "direction: rtl; writing-mode: vertical-rl", 790.0),
        (true, "direction: ltr", 0.0),
        (false, "direction: rtl", 0.0),
    ];
    for (frame, css, left) in cases {
        let mut t = Tree::new("display: block");
        t.bars = LINUX_BARS;
        t.frame = frame;
        let body = t.el(0, "body", &format!("display: block; margin: 0; {css}"));
        let h = if css == "direction: rtl; writing-mode: vertical-rl" { 100 } else { 2000 };
        t.el(body, "div", &format!("display: block; width: 10px; height: {h}px"));
        let l = run(&t);
        assert_eq!(bx(&l, body).offset.left, px(left), "{frame} {css}");
    }
}

#[test]
fn grid_track_hold_keeps_percent_width() {
    // Элемент дорожки grid с процентной шириной или `max-width` при толщине полосы 15: Blink
    // раскладывает его в ширине дорожки (`BlockNode::Layout`, `AddScrollbarFreeze`), полоса лежит
    // внутри рамки — рамка прежняя, клиентская область уже на 15. У `textarea` полоса — часть
    // собственного размера (`Control::TextArea`), рамка тоже не меняется.
    for tag in ["div", "textarea"] {
        for item in [
            "width: 50%",
            "max-width: 50%",
            "width: 50%; max-width: 40%",
            "width: auto; min-width: 20%",
        ] {
            let build = |bars: ScrollbarWidths| {
                let mut t = Tree::new("display: block");
                t.bars = bars;
                let body = t.el(0, "body", "display: block; margin: 0");
                let g = t.el(
                    body,
                    "div",
                    "display: grid; width: 400px; grid-template-columns: 300px 1fr",
                );
                let ta = t.el(
                    g,
                    tag,
                    &format!(
                        "display: block; overflow: auto; height: 40px; box-sizing: border-box; {item}"
                    ),
                );
                if tag == "div" {
                    t.el(ta, "div", "display: block; height: 400px");
                } else {
                    t.add_text(ta, "a\nb\nc\nd\ne\nf\ng\nh");
                }
                let l = run(&t);
                (bx(&l, ta), l.client_size(&t, ta))
            };
            let (plain, plain_client) = build(ScrollbarWidths::default());
            let (bar, client) = build(LINUX_BARS);
            let at = format!("{tag} {item}");
            assert_eq!(bar.size.width, plain.size.width, "{at}");
            assert_eq!(bar.offset, plain.offset, "{at}");
            if tag == "div" {
                assert_eq!(client.width, plain_client.width - px(15.0), "{at}");
            }
        }
    }
}

/// Blink `html_details_element.cc:77-100`, `ManuallyAssignSlots` (`:131-146`): без `open` в потоке
/// только первый `summary`; остальное — в слоте `content-visibility: hidden` (высота 0).
mod details {
    use super::*;

    fn build(open: bool, order: &[&'static str]) -> (Layout, u32, Vec<u32>) {
        let (mut t, body) = doc();
        let d = t.el(body, "details", "display: block");
        if open {
            t.attr(d, "open", "");
        }
        let mut kids = Vec::new();
        for tag in order {
            if *tag == "text" {
                t.add_text(d, "between");
            } else {
                // У `summary` в таблице UA полей нет; поле `p` — как в UA (`margin: 1em 0`). Поле
                // `summary` осталось бы внутри `details`: слот — блок с BFC, поле его
                // последнего соседа наружу не схлопывается (CSS 2 §8.3.1).
                let margin = if *tag == "summary" { "0" } else { "16px 0" };
                kids.push(t.el(d, tag, &format!("display: block; height: 20px; margin: {margin}")));
            }
        }
        let l = run(&t);
        (l, d, kids)
    }

    /// Слот содержимого — блок со своим контекстом форматирования (layout containment) и высотой
    /// 0: высота `details` = высоте `summary`; дети разложены внутри слота, поля `p` наружу не
    /// выходят (y = низ `summary` + 16); у Chrome 157 `p` в закрытом `details` — настоящий бокс.
    #[test]
    fn closed_slot_is_laid_out_but_empty() {
        // Без текста в слоте: строка текста перед `p` сдвинула бы его на свою высоту.
        let (l, d, k) = build(false, &["summary", "p", "summary"]);
        let s = bx(&l, k[0]);
        assert_eq!(bx(&l, d).size.height, s.size.height);
        let p = bx(&l, k[1]);
        assert_eq!(p.size.height, px(20.0));
        assert_eq!(p.offset.top, s.offset.top + s.size.height + px(16.0));
        assert_eq!(p.size.width, s.size.width);
        assert!(l.border_box(k[2]).is_some());
    }

    /// Первым считается первый `summary` по порядку: стоящий раньше `p` уходит в слот.
    #[test]
    fn closed_first_summary_wins_over_earlier_children() {
        let (l, d, k) = build(false, &["p", "text", "summary", "summary"]);
        let s = bx(&l, k[1]);
        assert_eq!(bx(&l, d).size.height, s.size.height);
        assert!(bx(&l, k[0]).offset.top > s.offset.top);
        assert!(bx(&l, k[2]).offset.top > s.offset.top);
    }

    #[test]
    fn open_lays_out_everything() {
        // Слот содержимого без сдерживания: summary, поля p (16 + 16 схлопываются с summary) и p.
        let (l, d, k) = build(true, &["summary", "p"]);
        let (s, p) = (bx(&l, k[0]), bx(&l, k[1]));
        assert!(p.offset.top > s.offset.top + s.size.height);
        assert!(bx(&l, d).size.height > s.size.height);
    }

    /// Закрытый `details` с `summary`, `p` в слоте и соседом `div` под ним; `extra` — стиль
    /// `details`, `p_css` — стиль скрытого `p`.
    fn with_sibling(extra: &str, p_css: &str) -> (Tree, [u32; 4]) {
        let (mut t, body) = doc();
        let d = t.el(body, "details", &format!("display: block; {extra}"));
        let s = t.el(d, "summary", "display: block; height: 20px");
        let p = t.el(d, "p", p_css);
        let next = t.el(body, "div", "display: block; height: 100px");
        (t, [d, s, p, next])
    }

    /// Blink `DisplayLockContext` (`content-visibility: hidden`): заблокированное поддерево не
    /// рисуется и в проверке попадания не участвует. `p` лежит в слоте ниже `summary` (на 16 из-за
    /// поля) и перекрывает соседа `div`, который начинается сразу под `summary`.
    #[test]
    fn closed_slot_content_is_not_hit() {
        let (t, [_, _, p, next]) = with_sibling("", "display: block; height: 20px; margin: 16px 0");
        let l = run(&t);
        let r = bx(&l, p);
        let y = (r.offset.top + px(5.0)).to_f64();
        let hits = l.hit_test(&t, &ScrollState::default(), 20.0, y);
        assert!(hits.contains(&next), "{hits:?}");
        assert!(!hits.contains(&p), "{hits:?}");
        // Бокс у скрытого `p` при этом есть (геометрия по запросу).
        assert_eq!(r.size.height, px(20.0));
    }

    /// Слот (`contain: paint`) — содержащий блок для `absolute`/`fixed`: потомок с далёкими
    /// `top`/`left` не растит прокручиваемую область документа и не получает попаданий.
    #[test]
    fn closed_slot_contains_positioned_descendants() {
        let (t0, _) = with_sibling("", "display: block; height: 20px");
        let base = run(&t0).scroll_size(&t0, 0);
        for pos in ["absolute", "fixed"] {
            let (mut t, [d, _, _, _]) = with_sibling("", "display: block; height: 20px");
            let far = t.el(
                d,
                "div",
                &format!("position: {pos}; top: 3000px; left: 3000px; width: 10px; height: 10px"),
            );
            let l = run(&t);
            assert_eq!(l.scroll_size(&t, 0), base, "{pos}");
            assert!(!l.hit_test(&t, &ScrollState::default(), 20.0, 40.0).contains(&far));
        }
    }

    /// Слот есть и без скрытых детей (`html_details_element.cc:92-99`): нижнее поле `summary`
    /// не схлопывается с нижним полем `details`, остаётся внутри (20 + 16).
    #[test]
    fn empty_closed_slot_keeps_summary_margin_inside() {
        let (mut t, body) = doc();
        let d = t.el(body, "details", "display: block");
        let s = t.el(d, "summary", "display: block; height: 20px; margin: 16px 0");
        let l = run(&t);
        assert_eq!(bx(&l, s).size.height, px(20.0));
        assert_eq!(bx(&l, d).size.height, px(36.0));
    }

    /// Сдерживание размера слота: собственная ширина содержимого 0 — `float` и `inline-block`
    /// закрытого `details` не шире `summary` (Blink `ShouldApplyInlineSizeContainment`).
    #[test]
    fn closed_slot_does_not_widen_shrink_to_fit_details() {
        for extra in ["float: left", "display: inline-block"] {
            let (mut t, body) = doc();
            let d = t.el(body, "details", &format!("display: block; {extra}"));
            t.el(d, "summary", "display: block; width: 50px; height: 20px");
            t.el(d, "p", "display: block; width: 500px; height: 20px");
            let l = run(&t);
            assert_eq!(bx(&l, d).size.width, px(50.0), "{extra}");
        }
    }

    /// Слот — сдерживание раскладки: базовой линии не даёт (Blink `PhysicalBoxFragment`,
    /// `allow_baseline`, physical_box_fragment.cc:442). Базовая линия `inline-block` закрытого
    /// `details` — по `summary`: текст в слоте строку не растит и `details` не сдвигает.
    #[test]
    fn closed_slot_gives_no_baseline() {
        let line = |hidden: bool| {
            let (mut t, body) = doc();
            t.add_text(body, "before ");
            let d = t.el(body, "details", "display: inline-block");
            let s = t.el(d, "summary", "display: block");
            t.add_text(s, "caches");
            if hidden {
                let p = t.el(d, "p", "display: block; margin: 16px 0");
                t.add_text(p, "Archive");
            }
            let l = run(&t);
            (bx(&l, body), bx(&l, d), bx(&l, s))
        };
        assert_eq!(line(true), line(false));
    }

    /// `display: inline` у `details` и вложенные закрытые `details`: раскладка проходит, высота
    /// внешнего — высота его `summary`, внутренний лежит в слоте внешнего с боксом.
    #[test]
    fn inline_and_nested_closed_details() {
        let (mut t, body) = doc();
        let outer = t.el(body, "details", "display: block");
        let os = t.el(outer, "summary", "display: block; height: 20px");
        let inner = t.el(outer, "details", "display: block");
        let is = t.el(inner, "summary", "display: block; height: 20px");
        let ip = t.el(inner, "p", "display: block; height: 20px");
        let inl = t.el(body, "details", "display: inline");
        t.el(inl, "summary", "display: block; height: 20px");
        let l = run(&t);
        assert_eq!(bx(&l, outer).size.height, bx(&l, os).size.height);
        assert_eq!(bx(&l, inner).size.height, bx(&l, is).size.height);
        assert_eq!(bx(&l, ip).size.height, px(20.0));
        assert!(l.border_box(inl).is_some());
    }
}

mod form_locale {
    use super::*;

    fn input(lang: &'static str, kind: &'static str, value: Option<&'static str>) -> Option<Control> {
        let mut t = Tree::new("");
        t.lang = lang;
        let i = t.el(0, "input", "");
        t.attr(i, "type", kind);
        if let Some(v) = value {
            t.attr(i, "value", v);
        }
        control_by_element(&t, i)
    }

    fn field(parts: &[&str]) -> DatePart {
        DatePart::Field(parts.iter().map(|s| s.to_string()).collect())
    }
    fn text(s: &str) -> DatePart {
        DatePart::Text(s.into())
    }

    // blink_strings.grd (en) и blink_strings_ru.xtb: IDS_FORM_SUBMIT_LABEL и IDS_FORM_RESET_LABEL.
    #[test]
    fn button_labels() {
        let b = |s: &str| Some(Control::Button(s.into()));
        assert_eq!(input("en-US", "submit", None), b("Submit"));
        assert_eq!(input("en-US", "reset", None), b("Reset"));
        assert_eq!(input("ru-RU", "submit", None), b("Отправить"));
        assert_eq!(input("ru", "reset", None), b("Сбросить"));
        assert_eq!(input("ru-RU", "submit", Some("Go")), b("Go"));
        assert_eq!(input("de-DE", "submit", None), b("Submit"));
    }

    #[test]
    fn file_labels() {
        let f = |b: &str, l: &str| Some(Control::File { button: b.into(), label: l.into() });
        assert_eq!(input("en-US", "file", None), f("Choose File", "No file chosen"));
        assert_eq!(input("ru-RU", "file", None), f("Выберите файл", "Файл не выбран"));
    }

    // ICU: en-US «h:mm a», ru «HH:mm».
    #[test]
    fn time_template() {
        let en = Some(Control::DateTime {
            parts: vec![field(&["--", "12"]), text(":"), field(&["--", "59"]), text(" "), field(&["--", "AM", "PM"])],
            time: true,
        });
        let ru = Some(Control::DateTime {
            parts: vec![field(&["--", "23"]), text(":"), field(&["--", "59"])],
            time: true,
        });
        assert_eq!(input("en-US", "time", None), en);
        assert_eq!(input("ru-RU", "time", None), ru);
    }

    // ICU ru: «dd.MM.y, HH:mm»; заполнители — IDS_FORM_PLACEHOLDER_FOR_*_FIELD.
    #[test]
    fn date_templates() {
        let ru = Some(Control::DateTime {
            parts: vec![
                field(&["дд", "31"]),
                text("."),
                field(&["мм", "12"]),
                text("."),
                field(&["гггг", "275760"]),
                text(", "),
                field(&["--", "23"]),
                text(":"),
                field(&["--", "59"]),
            ],
            time: false,
        });
        assert_eq!(input("ru-RU", "datetime-local", None), ru);
        let Some(Control::DateTime { parts, .. }) = input("en-US", "date", None) else { panic!() };
        assert_eq!(parts[0], field(&["mm", "12"]));
        assert_eq!(parts[2], field(&["dd", "31"]));
    }
}
#[path = "layout/natural_change.rs"]
mod natural_change;
#[path = "layout/relayout_natural.rs"]
mod relayout_natural;
#[path = "layout/partial_layout.rs"]
mod partial_layout;
#[path = "layout/paint_shadow.rs"]
mod paint_shadow;

/// Quirks: `<br>` после уже объединённых метрик бокса не даёт корню метрик текста
/// (Blink `PlaceControlItem`: `!box->HasMetrics()`); у пустой строки с `<br>` они есть.
#[test]
fn quirks_br_adds_root_metrics_only_without_box_metrics() {
    let height = |build: &dyn Fn(&mut Tree, u32)| {
        let (mut t, body) = doc();
        t.quirks = QuirksMode::Quirks;
        let d = t.el(body, "div", "display: block; width: 300px; font-size: 16px");
        build(&mut t, d);
        bx(&run(&t), d).size.height
    };
    let small_span = |t: &mut Tree, d: u32| {
        let s = t.el(d, "span", "display: inline; font-size: 8px");
        t.add_text(s, "x");
    };
    let only_span = height(&|t, d| small_span(t, d));
    let empty_br = height(&|t, d| {
        t.el(d, "br", "");
    });
    let span_br = height(&|t, d| {
        small_span(t, d);
        t.el(d, "br", "");
    });
    let span_br_br = height(&|t, d| {
        small_span(t, d);
        t.el(d, "br", "");
        t.el(d, "br", "");
    });
    assert_eq!(span_br, only_span);
    assert_eq!(span_br_br, only_span + empty_br);
}

/// Quirks: метрики текста не переносятся на следующую строку (Blink `OnBeginPlaceItems`,
/// `ResetTextMetrics` в режиме `kQuirk`): строка с одним атомарным боксом после `<br>` без strut.
#[test]
fn quirks_text_metrics_do_not_carry_to_next_line() {
    let (mut t, body) = doc();
    t.quirks = QuirksMode::Quirks;
    let d = t.el(body, "div", "display: block; width: 300px; font-size: 16px");
    t.add_text(d, "x");
    t.el(d, "br", "");
    t.el(
        d,
        "div",
        "display: inline-block; width: 5px; height: 5px",
    );
    let l = run(&t);
    let first = {
        let (mut t, body) = doc();
        t.quirks = QuirksMode::Quirks;
        let d = t.el(body, "div", "display: block; width: 300px; font-size: 16px");
        t.add_text(d, "x");
        t.el(d, "br", "");
        bx(&run(&t), d).size.height
    };
    assert_eq!(bx(&l, d).size.height, first + px(5.0));
}

/// Quirks: у `display: list-item` strut на каждой строке (Blink `LogicalLineBuilder`).
#[test]
fn quirks_list_item_keeps_strut_on_every_line() {
    let (mut t, body) = doc();
    t.quirks = QuirksMode::Quirks;
    let d = t.el(body, "div", "display: list-item; width: 300px; font-size: 16px");
    t.add_text(d, "x");
    t.el(d, "br", "");
    t.el(d, "div", "display: inline-block; width: 5px; height: 5px");
    let l = run(&t);
    let (mut t2, body) = doc();
    t2.quirks = QuirksMode::Quirks;
    let d2 = t2.el(body, "div", "display: block; width: 300px; font-size: 16px");
    t2.add_text(d2, "x");
    t2.el(d2, "br", "");
    let one = bx(&run(&t2), d2).size.height;
    assert_eq!(bx(&l, d).size.height, one + one);
}

/// Сцена `preserve-3d` с гранями 100×100 одного места и матрицами `faces`.
fn scene(faces: &[&str]) -> (Tree, u32, Vec<u32>) {
    let (mut t, body) = doc();
    let root = t.el(body, "div", "display: block; width: 100px; height: 100px; transform-style: preserve-3d");
    let faces = faces
        .iter()
        .map(|m| {
            t.el(
                root,
                "div",
                &format!(
                    "display: block; position: absolute; top: 0; left: 0; width: 100px; height: 100px; \
                     background-color: rgb(1, 2, 3); transform: {m}"
                ),
            )
        })
        .collect();
    (t, root, faces)
}

/// Команды экрана и число плоскостей в сценах: грани и собственный бокс корня.
fn screen(t: &Tree) -> (Vec<String>, u64) {
    let l = run(t);
    let before = untra_layout::layout_counts_for_testing();
    let items = names(&l.paint_screen(t, &ScrollState::default(), None));
    (items, untra_layout::layout_counts_for_testing().since(before).planes)
}

/// Грани, чьи боксы есть в командах, по порядку.
fn faces_in(items: &[String], faces: &[u32]) -> Vec<usize> {
    items.iter().filter_map(|i| faces.iter().position(|f| *i == format!("B{f}"))).collect()
}

#[test]
fn scene_faces_are_painted_far_to_near() {
    let (t, _, faces) = scene(&["translateZ(20px)", "translateZ(-20px)", "translateZ(0px)"]);
    let (items, planes) = screen(&t);
    assert_eq!(faces_in(&items, &faces), [1, 2, 0]);
    assert_eq!(planes, 4);
    assert!(!items.iter().any(|i| i.starts_with('P')), "{items:?}");
    let document = paint_seq(&run(&t), &t, &ScrollState::default());
    assert_eq!(faces_in(&document, &faces), [0, 1, 2]);
}

#[test]
fn crossing_faces_are_cut() {
    let (t, _, faces) = scene(&["rotateY(45deg)", "rotateY(-45deg)"]);
    let (items, planes) = screen(&t);
    assert_eq!(planes, 3);
    let painted = faces_in(&items, &faces);
    assert_eq!(painted.len(), 3, "{items:?}");
    assert_eq!(painted[0], painted[2]);
    assert_eq!(items.iter().filter(|i| i.starts_with('P')).count(), 2);
}

/// Без `preserve-3d` сцены нет: те же команды, ни одной плоскости, хотя матрицы трёхмерные.
#[test]
fn page_without_scenes_pays_nothing() {
    let (mut t, body) = doc();
    for m in ["translateZ(20px)", "rotateY(45deg)", "translateZ(-20px)"] {
        t.el(body, "div", &format!("display: block; width: 100px; height: 100px; background-color: red; transform: {m}"));
    }
    let (items, planes) = screen(&t);
    assert_eq!(items, paint_seq(&run(&t), &t, &ScrollState::default()));
    assert_eq!(planes, 0);
}

/// Лист сцены без `transform` потомку с `position: absolute` содержащим блоком не служит: и группа
/// листа, и потомок — под одной матрицей корня, что бы ни заводило листу запись преобразования.
#[test]
fn scene_matrix_applies_once_to_absolute_descendant_of_leaf() {
    for root in ["", "; perspective: 100px"] {
        for own in ["", "; backface-visibility: hidden"] {
            for kind in ["opacity: 0.5", "mask-image: linear-gradient(red, red)", "mix-blend-mode: multiply"] {
                let (mut t, body) = doc();
                let style = format!("display: block; width: 100px; height: 100px; transform-style: preserve-3d; transform: translate(30px, 0){root}");
                let root = t.el(body, "div", &style);
                let leaf = t.el(root, "div", &format!("display: block; height: 50px; background-color: rgb(1, 2, 3); {kind}{own}"));
                let abs = t.el(leaf, "div", "display: block; position: absolute; top: 10px; left: 10px; width: 50px; height: 50px; background-color: rgb(1, 2, 3)");
                let (items, _) = screen(&t);
                for el in [leaf, abs] {
                    let at = items.iter().position(|i| *i == format!("B{el}")).unwrap();
                    let mut open = Vec::new();
                    for i in &items[..at] {
                        match i.as_bytes()[0] {
                            b'X' => open.push(i.clone()),
                            b'x' => drop(open.pop()),
                            _ => {}
                        }
                    }
                    assert_eq!(open, [format!("X{root}")], "{style}, {kind}{own}: {items:?}");
                }
            }
        }
    }
}

/// Ребёнок `preserve-3d` без `transform` в группе каждого вида — своя плоскость, где бы он ни стоял
/// относительно грани с `transform`; у глубокой группы и у `isolation` — то же.
#[test]
fn untransformed_group_in_scene_is_a_plane() {
    const FACE: &str = "display: block; position: absolute; top: 0; left: 0; width: 100px; height: 100px; \
                        background-color: rgb(1, 2, 3)";
    let kinds = ["opacity: 0.5", "mask-image: linear-gradient(red, red)", "mix-blend-mode: multiply", "filter: invert(1)", "isolation: isolate"];
    for kind in kinds {
        for (before, deep) in [(false, false), (true, false), (false, true), (true, true)] {
            let (mut t, body) = doc();
            let root = t.el(body, "div", "display: block; width: 100px; height: 100px; transform-style: preserve-3d");
            let group = |t: &mut Tree| {
                let own = format!("{FACE}; {kind}");
                let leaf = if deep { t.el(root, "div", FACE) } else { t.el(root, "div", &own) };
                let g = if deep { t.el(leaf, "div", &own) } else { leaf };
                // Смешивание внутри: без него `isolation` группы не создаёт.
                t.el(g, "div", &format!("{FACE}; mix-blend-mode: multiply"));
                g
            };
            let mut g = before.then(|| group(&mut t));
            let face = t.el(root, "div", &format!("{FACE}; transform: rotateY(60deg)"));
            let g = *g.get_or_insert_with(|| group(&mut t));
            let what = format!("{kind}, до грани: {before}, глубокая: {deep}");
            let (items, planes) = screen(&t);
            // Бокс корня, грань и группа; глубокая — в плоскости своего листа.
            assert_eq!(planes, if deep && before { 2 } else { 3 }, "{what}: {items:?}");
            let painted = |el: u32| items.iter().filter(|i| **i == format!("B{el}")).count();
            // Одну из пересекающихся плоскостей режет другая: первая по порядку остаётся целой.
            assert_eq!((painted(face), painted(g)), if before { (2, 1) } else { (1, 2) }, "{what}: {items:?}");
            // Матрица корня действует на каждый бокс один раз и во вложенных группах.
            let mut open = Vec::new();
            for i in &items {
                match i.as_bytes()[0] {
                    b'X' => open.push(i.as_str()),
                    b'x' => drop(open.pop()),
                    _ => {}
                }
                assert!(open.len() < 2, "{what}: {items:?}");
            }
            let count = |names: &[char]| items.iter().filter(|i| i.starts_with(names)).count();
            assert_eq!(count(&['X', 'C', 'P', 'O', 'L', 'F', 'M']), count(&['x', 'c', 'o', 'l', 'f', 'm']), "{what}: {items:?}");
        }
    }
}

/// Скруглённое отсечение повторяется на группе смешивания, если в слой соседей её не свести: свой слой
/// cc раньше неё или внутри (`SynthesizeCcEffectsForClipsIfNeeded`, property_tree_manager.cc:1012).
/// Все случаи сняты с CfT 157: ячейки `blend-*` в `page/tests/it/border_radius.tsv`; сосед без фона
/// (`blend-by-clear`) слой даёт, пустой (`blend-by-empty`, `blend-by-empty-scene`) — нет.
#[test]
fn paint_repeats_rounded_clip_on_blend_group() {
    const TURN: &str = "display: block; transform: perspective(200px) rotateY(35deg); width: 9px; height: 9px";
    let repeated = |outer: &str, clip: &str, inner: &str, at: usize, own: &str, turn: &str| {
        let (mut t, body) = doc();
        let group = t.el(body, "div", &format!("display: block; {outer}"));
        let layer = |t: &mut Tree, parent: u32, here: bool| {
            if here {
                t.el(parent, "div", turn);
            }
        };
        layer(&mut t, group, at == 0);
        let frame = t.el(group, "div", &format!("display: block; width: 60px; height: 40px; overflow: hidden; {clip}"));
        let mid = inner.split('|').fold(frame, |p, s| t.el(p, "div", &format!("display: block; height: 40px; {s}")));
        let el = t.el(mid, "div", &format!("display: block; mix-blend-mode: multiply; height: 40px; {own}"));
        layer(&mut t, el, at == 1);
        layer(&mut t, group, at == 2);
        let l = run_mono(&t);
        let s = ScrollState::default();
        let found = l.paint_screen(&t, &s, None).into_iter().find_map(|i| match i {
            untra_layout::PaintItem::BlendBegin { clip, .. } => Some(clip.map(|c| c.el)),
            _ => None,
        });
        found.expect("группа смешивания") == Some(frame)
    };
    let round = "border-radius: 14px";
    for (outer, clip, inner, at, want) in [
        ("", round, "", 0, true),
        ("", round, "", 1, true),
        ("", round, "", 2, false),
        ("", round, "", 3, false),
        ("", "border-radius: 14px 0 6px 20px", "", 0, true),
        ("", "", "", 0, false),
        ("", "border-radius: 20px / 10px", "", 0, false),
        ("", round, "overflow: hidden", 0, true),
        ("", round, "overflow: hidden; border-radius: 14px", 0, false),
        ("", round, "overflow: hidden; border-radius: 20px / 10px", 0, true),
        ("", "border-radius: 20px / 10px", "overflow: hidden; border-radius: 14px", 0, false),
        ("", round, "isolation: isolate", 0, false),
        ("transform: rotate(90deg)", round, "", 0, true),
        ("transform: rotate(10deg)", round, "", 0, false),
    ] {
        assert_eq!(repeated(outer, clip, inner, at, "", TURN), want, "{outer:?} {clip:?} {inner:?} {at}");
    }
    for (own, turn, at, want) in [
        ("transform: translate(3px, 2px)", TURN, 0, true),
        ("transform: translate(3px, 2px)", TURN, 3, false),
        ("transform: scale(1.1, 0.9)", TURN, 0, true),
        ("transform: rotate(90deg)", TURN, 0, true),
        ("transform: rotate(10deg)", TURN, 0, false),
        ("transform: perspective(200px) rotateY(35deg)", TURN, 0, false),
        ("transform: translateZ(1px)", TURN, 3, true),
        ("", "display: block; transform: rotateY(35deg); width: 0; height: 9px", 0, false),
        ("", "display: block; transform: rotateY(35deg); width: 0; height: 9px; box-shadow: 0 0 0 3px red", 0, true),
        ("", "display: block; transform-style: preserve-3d; width: 9px; height: 9px", 0, false),
    ] {
        assert_eq!(repeated("", round, "", at, own, turn), want, "{own:?} {turn:?} {at}");
    }
    // Группа вышла из-под отсечения своей изоляции: Chrome режет дважды (`blend-escaped*`), и под матрицей
    // между отсечением и изоляцией тоже. CfT 157 win64, с 3D внутри группы против без него, точек/до: 103/64,
    // translate 75/64, rotate 16/84.
    for matrix in ["position: relative", "transform: translate(2px, 1px)", "transform: rotate(90deg)"] {
        let inner = format!("{matrix}|overflow: hidden|isolation: isolate");
        assert!(repeated("", round, &inner, 1, "position: absolute; left: 0; top: 0", TURN), "{matrix}");
    }
    // Внутри сцены матрица — плоскость: отсечение снаружи неё на группе листа не повторяется. CfT 157 win64:
    // дуга легла один раз. Без фона у листа плоскости нет.
    for (scene, want) in [("", true), ("transform-style: preserve-3d; transform: translate(2px, 1px)", false)] {
        assert_eq!(repeated("", round, scene, 0, "background: #0a7", TURN), want, "{scene:?}");
    }
    // Отсечение на самом листе сцены, а у группы в нём своя плоская матрица: тоже один раз.
    for scene in ["transform-style: preserve-3d", "transform-style: preserve-3d; transform: translate(2px, 1px)"] {
        assert!(!repeated(scene, round, "", 0, "background: #0a7; transform: translate(3px, 2px)", TURN), "{scene:?}");
    }
}

/// Группа смешивания после трёхмерного соседа в скруглённом отсечении: `own` — её стиль.
fn blend_after_solid(clip: &str, own: &str) -> (Tree, u32, u32) {
    let (mut t, body) = doc();
    let group = t.el(body, "div", "display: block");
    t.el(group, "div", "display: block; transform: perspective(200px) rotateY(35deg); width: 9px; height: 9px");
    let frame = t.el(group, "div", &format!("display: block; width: 60px; height: 40px; {clip}"));
    let own = format!("display: block; mix-blend-mode: multiply; height: 40px; background-color: rgb(1, 2, 3); {own}");
    let el = t.el(frame, "div", &own);
    (t, frame, el)
}

/// Маска и фильтр группы, на которой повторено отсечение, — эффекты внутри смешивания: под тем же
/// отсечением и под матрицей элемента (`FragmentPaintPropertyTreeBuilder::UpdateEffect`, `UpdateFilter`).
#[test]
fn mask_and_filter_of_repeated_clip_group_are_nested() {
    for (kind, name) in [("mask-image: linear-gradient(red, red)", 'M'), ("filter: invert(1)", 'F')] {
        let own = format!("{kind}; transform: translate(3px, 2px)");
        let (t, frame, el) = blend_after_solid("overflow: hidden; border-radius: 14px", &own);
        let (items, _) = screen(&t);
        let from = items.iter().position(|i| i.starts_with('L')).expect("группа смешивания");
        let inside: Vec<&str> = items[from + 1..].iter().map(String::as_str).take_while(|i| !i.starts_with(name)).collect();
        assert_eq!(inside, [format!("C{frame}"), format!("X{el}")], "{kind}: {items:?}");
    }
}

/// Строчный лист строчного `preserve-3d` внутри скруглённого листа сцены: своей матрицы у него нет, отсечение на его
/// группе повторено, а с фильтром или маской групп две. Плоскость закрывается вместе с листом — сосед после него лежит в своей.
#[test]
fn nested_groups_of_a_scene_leaf_close_its_plane() {
    for kind in ["", "filter: invert(1)", "mask-image: linear-gradient(red, red)"] {
        let (mut t, body) = doc();
        let scene = t.el(body, "div", "display: block; transform-style: preserve-3d");
        let frame = t.el(scene, "div", "display: block; width: 60px; height: 40px; overflow: hidden; border-radius: 14px");
        let line = t.el(frame, "span", "display: inline; transform-style: preserve-3d");
        let paint = "height: 20px; background-color: rgb(1, 2, 3)";
        let leaf = t.el(line, "span", &format!("display: inline; background-color: rgb(1, 2, 3); mix-blend-mode: multiply; {kind}"));
        t.add_text(leaf, "ab");
        let next = t.el(frame, "div", &format!("display: block; position: relative; {paint}"));
        let l = run_mono(&t);
        let list = l.paint_screen(&t, &ScrollState::default(), None);
        let items = names(&list);
        let repeated = list.iter().any(|i| matches!(i, untra_layout::PaintItem::BlendBegin { clip: Some(c), .. } if c.el == frame));
        assert!(repeated, "{kind}: отсечение не повторено: {items:?}");
        let at = |el: u32| items.iter().position(|i| *i == format!("B{el}")).expect("бокс");
        let between = &items[at(leaf)..at(next)];
        assert!(between.iter().any(|i| *i == format!("X{scene}")), "{kind}: сосед на плоскости листа: {items:?}");
    }
}

/// Своя поверхность под матрицей — только у группы, которую матрица поворачивает: масштаб и перенос
/// край не наклоняют (`gfx::Matrix44::IsScaleOrTranslation`).
#[test]
fn only_a_turned_blend_group_is_a_surface_under_its_matrix() {
    for (own, want) in [("rotate(10deg)", true), ("rotate(90deg)", true), ("scale(1.1, 0.9)", false), ("translate(3px, 2px)", false)] {
        let (t, _, el) = blend_after_solid("", &format!("transform: {own}"));
        let l = run_mono(&t);
        let found = l.paint_screen(&t, &ScrollState::default(), None).into_iter().find_map(|i| match i {
            untra_layout::PaintItem::TransformBegin { el: at, surface, .. } if at == el => Some(surface.is_some()),
            _ => None,
        });
        assert_eq!(found, Some(want), "{own}");
    }
}

/// Отсечение предка — снаружи слоя группы, если потомки из-под него не выходят (Blink `OutputClip`,
/// paint_chunks_to_cc_layer.cc:723); иначе — внутри, вокруг того, что под ним. Съёмка CfT 157 win64: дуга
/// отсечения у края слоя группы сглажена так же, как вдали от него.
#[test]
fn clip_is_outside_a_group_nobody_escapes() {
    let order = |own: &str, inside: &[&str]| {
        let (mut t, body) = doc();
        let frame = t.el(body, "div", "display: block; width: 60px; height: 40px; overflow: hidden; border-radius: 14px");
        let el = t.el(frame, "div", &format!("display: block; height: 40px; {own}"));
        for s in inside {
            t.el(el, "div", &format!("display: block; width: 9px; height: 9px; {s}"));
        }
        let items = names(&run_mono(&t).paint_screen(&t, &ScrollState::default(), None)).join(" ");
        let from = items.find(&format!("B{frame} ")).unwrap();
        let ids = [(format!("{frame}"), "f"), (format!("{el}"), "e")];
        let name = |i: &str| ids.iter().find(|(id, _)| i[1..] == *id).map_or(i[..1].to_owned(), |(_, n)| format!("{}{n}", &i[..1]));
        items[from..].split(' ').skip(1).map(name).collect::<Vec<_>>().join(" ")
    };
    const AWAY: &str = "position: absolute; left: 0; top: 0";
    const ABOVE: &str = "position: relative; z-index: 1";
    for (own, inside, want) in [
        ("opacity: 0.5", &[][..], "Cf Oe Be o c"),
        ("opacity: 0.5", &[AWAY], "Oe Cf Be c B o"),
        ("mix-blend-mode: multiply", &[], "Cf Le Be l c"),
        ("mix-blend-mode: multiply", &[AWAY], "Le Cf Be c B l"),
        ("mix-blend-mode: multiply", &[AWAY, ABOVE], "Le Cf Be c B Cf B c l"),
        ("mix-blend-mode: multiply; transform: scale(1.1)", &[], "Cf Le Xe Be x l c"),
        ("mix-blend-mode: multiply; mask-image: linear-gradient(red, red)", &[], "Cf Le Me Be me l c"),
        ("mask-image: linear-gradient(red, red)", &[], "Cf Me Be me c"),
        ("mask-image: linear-gradient(red, red)", &[AWAY], "Me Cf Be c B me"),
    ] {
        let got = order(own, inside);
        assert!(got.starts_with(want), "{own}, {inside:?}: {got}");
    }
}
