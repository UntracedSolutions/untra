//! Позиционирование: `position: sticky` (смещение от прокрутки, `offsetTop`, отрисовка и
//! `getBoundingClientRect`) и прокрутка прямоугольника в видимую область по цепочке
//! контейнеров. Ожидания — по CSS Positioned Layout 3 и поведению Blink.

use selectors::OpaqueElement;
use selectors::attr::{AttrSelectorOperation, CaseSensitivity, NamespaceConstraint};
use selectors::bloom::BloomFilter;
use selectors::context::QuirksMode;
use selectors::matching::{ElementSelectorFlags, MatchingContext};
use untra_css::{
    Atom, AttrValue, Context, DeclarationBlock, PropertyId, PseudoClass, PseudoElement,
    SelectorImpl,
};
use untra_layout::{
    BoxEdges, Child, Layout, LayoutTree, LayoutUnit, NoTextShaping, PhysicalOffset, PhysicalRect,
    PhysicalSize, ScrollAlign, ScrollState, ScrolledArea, Viewport, layout,
};
use untra_style::{Media, StyleTree, Styles};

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
}

/// Документ: элементы по индексу, тексты отдельно; корень — элемент 0.
struct Tree {
    nodes: Vec<Node>,
    texts: Vec<&'static str>,
}

impl Tree {
    fn new(root_css: &str) -> Self {
        let root = Node {
            parent: None,
            tag: "html",
            style: block(root_css),
            kids: Vec::new(),
        };
        Tree {
            nodes: vec![root],
            texts: Vec::new(),
        }
    }
    fn el(&mut self, parent: u32, tag: &'static str, css: &str) -> u32 {
        let idx = self.nodes.len() as u32;
        self.nodes.push(Node {
            parent: Some(parent),
            tag,
            style: block(css),
            kids: Vec::new(),
        });
        self.nodes[parent as usize].kids.push(Child::Element(idx));
        idx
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
        ns.as_str() == "http://www.w3.org/1999/xhtml"
    }
    fn is_same_type(&self, other: &Self) -> bool {
        self.node().tag == other.node().tag
    }
    fn attr_matches(
        &self,
        _: &NamespaceConstraint<&Atom>,
        _: &Atom,
        _: &AttrSelectorOperation<&AttrValue>,
    ) -> bool {
        false
    }
    fn match_non_ts_pseudo_class(
        &self,
        _: &PseudoClass,
        _: &mut MatchingContext<'_, SelectorImpl>,
    ) -> bool {
        false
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
    fn has_id(&self, _: &Atom, _: CaseSensitivity) -> bool {
        false
    }
    fn has_class(&self, _: &Atom, _: CaseSensitivity) -> bool {
        false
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
    fn id(&self, _: u32) -> Option<&str> {
        None
    }
    fn class_attribute(&self, _: u32) -> Option<&str> {
        None
    }
    fn parent(&self, idx: u32) -> Option<u32> {
        self.nodes[idx as usize].parent
    }
    fn style_attribute(&self, idx: u32) -> Option<&DeclarationBlock> {
        Some(&self.nodes[idx as usize].style)
    }
    fn quirks_mode(&self) -> QuirksMode {
        QuirksMode::NoQuirks
    }
}

impl LayoutTree for Tree {
    fn document_element(&self) -> Option<u32> {
        Some(0)
    }
    fn body(&self) -> Option<u32> {
        self.elements(Some(0))
            .find(|&i| self.nodes[i as usize].tag == "body")
    }
    fn is_html_element(&self, _: u32) -> bool {
        true
    }
    fn children(&self, idx: u32) -> impl Iterator<Item = Child> + '_ {
        self.nodes[idx as usize].kids.iter().copied()
    }
    fn text(&self, id: u32) -> &str {
        self.texts[id as usize]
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
    layout(
        t,
        &mut styles,
        viewport,
        &NoTextShaping {
            line_height: px(20.0),
        },
    )
}

/// Документ `html > body` с полем `body` 8 px, как в таблице UA.
fn doc() -> (Tree, u32) {
    let mut t = Tree::new("display: block");
    let body = t.el(0, "body", "display: block; margin: 8px");
    (t, body)
}

fn top(l: &Layout, s: &ScrollState, el: u32) -> f32 {
    l.bounding_client_rect(s, el).offset.top.to_f32()
}

#[test]
fn sticky_top_in_window_stays_inside_containing_block() {
    let (mut t, body) = doc();
    t.el(body, "div", "display: block; height: 100px");
    let wrap = t.el(body, "div", "display: block; height: 300px");
    let st = t.el(
        wrap,
        "div",
        "display: block; position: sticky; top: 10px; height: 20px",
    );
    t.el(body, "div", "display: block; height: 2000px");
    let l = run(&t);
    let mut s = ScrollState::default();
    let base = l.offset_position(&t, st);
    assert_eq!(top(&l, &s, st), 108.0);

    // Ещё не дошёл до края: смещения нет.
    l.scroll_window(&mut s, None, Some(50.0));
    assert_eq!(l.sticky_offset(&s, st).top, px(0.0));
    assert_eq!(top(&l, &s, st), 58.0);

    // Прилип к `top: 10px`.
    l.scroll_window(&mut s, None, Some(200.0));
    assert_eq!(l.sticky_offset(&s, st).top, px(102.0));
    assert_eq!(top(&l, &s, st), 10.0);
    assert_eq!(l.offset_position_at(&t, &s, st).top, base.top + px(102.0));
    assert_eq!(l.offset_position(&t, st), base);

    // Упёрся в конец содержащего блока: 408 − 20 − 108.
    l.scroll_window(&mut s, None, Some(500.0));
    assert_eq!(l.sticky_offset(&s, st).top, px(280.0));
    assert_eq!(top(&l, &s, st), -112.0);
}

#[test]
fn sticky_all_auto_insets_does_not_move() {
    let (mut t, body) = doc();
    let st = t.el(body, "div", "display: block; position: sticky; height: 20px");
    t.el(body, "div", "display: block; height: 2000px");
    let l = run(&t);
    let mut s = ScrollState::default();
    l.scroll_window(&mut s, None, Some(300.0));
    assert_eq!(l.sticky_offset(&s, st), PhysicalOffset::default());
    assert_eq!(top(&l, &s, st), -292.0);
}

#[test]
fn sticky_in_scroll_container_follows_its_scroll() {
    let (mut t, body) = doc();
    let sc = t.el(
        body,
        "div",
        "display: block; overflow: auto; width: 100px; height: 100px",
    );
    t.el(sc, "div", "display: block; height: 50px");
    let st = t.el(
        sc,
        "div",
        "display: block; position: sticky; top: 0px; height: 10px",
    );
    t.el(sc, "div", "display: block; height: 500px");
    t.el(body, "div", "display: block; height: 2000px");
    let l = run(&t);
    let mut s = ScrollState::default();

    l.set_scroll_offset(&t, &mut s, sc, None, Some(30.0));
    assert_eq!(l.sticky_offset(&s, st).top, px(0.0));
    assert_eq!(top(&l, &s, st), 28.0);

    l.set_scroll_offset(&t, &mut s, sc, None, Some(80.0));
    assert_eq!(l.sticky_offset(&s, st).top, px(30.0));
    assert_eq!(top(&l, &s, st), 8.0);
    // Прокрутка окна сдвигает его вместе с контейнером, не смещение `sticky`.
    l.scroll_window(&mut s, None, Some(5.0));
    assert_eq!(l.sticky_offset(&s, st).top, px(30.0));
    assert_eq!(top(&l, &s, st), 3.0);
    // Проверка попадания видит бокс на новом месте.
    assert_eq!(l.hit_test(&t, &s, 20.0, 5.0).first(), Some(&st));
}

#[test]
fn scroll_rect_into_view_bubbles_to_window() {
    let (mut t, body) = doc();
    t.el(body, "div", "display: block; height: 1000px");
    let outer = t.el(body, "div", "display: block; overflow: auto; height: 100px");
    t.el(outer, "div", "display: block; height: 300px");
    let target = t.el(outer, "div", "display: block; height: 20px");
    t.el(body, "div", "display: block; height: 2000px");
    let l = run(&t);
    let mut s = ScrollState::default();
    let r = l.bounding_client_rect(&s, target);
    let changed = l.scroll_rect_into_view(
        &mut s,
        Child::Element(target),
        r,
        BoxEdges::default(),
        ScrollAlign::CENTER_IF_NEEDED,
        ScrollAlign::CENTER_IF_NEEDED,
    );
    assert_eq!(changed, vec![ScrolledArea::Element(outer), ScrolledArea::Window]);
    // Центр: (1308 + 1328 − 1008 − 1108) / 2 = 260, зажат диапазоном 320 − 100.
    assert_eq!(l.scroll_offset(&t, &s, outer).y, 220);
    // Видимая часть 1088..1108 — в центр окна: (1088 + 1108 − 600) / 2.
    assert_eq!(l.window_scroll(&s).y, 798);
    assert_eq!(l.window_scroll(&s).x, 0);
    assert_eq!(top(&l, &s, target), 290.0);

    // Уже виден — `nearest` не прокручивает.
    let r = l.bounding_client_rect(&s, target);
    let changed = l.scroll_rect_into_view(
        &mut s,
        Child::Element(target),
        r,
        BoxEdges::default(),
        ScrollAlign::TO_EDGE_IF_NEEDED,
        ScrollAlign::TO_EDGE_IF_NEEDED,
    );
    assert!(changed.is_empty());

    // `start` по вертикали: к верху контейнера, затем к верху окна.
    let r = l.bounding_client_rect(&s, target);
    l.scroll_rect_into_view(
        &mut s,
        Child::Element(target),
        r,
        BoxEdges::default(),
        ScrollAlign::TO_EDGE_IF_NEEDED,
        ScrollAlign::START_ALWAYS,
    );
    assert_eq!(l.scroll_offset(&t, &s, outer).y, 220);
    assert_eq!(top(&l, &s, target), 0.0);
}

#[test]
fn scroll_rect_into_view_stops_at_fixed() {
    let (mut t, body) = doc();
    let fixed = t.el(
        body,
        "div",
        "display: block; position: fixed; top: 0px; left: 0px; width: 50px; height: 50px",
    );
    let inner = t.el(fixed, "div", "display: block; height: 10px");
    t.el(body, "div", "display: block; height: 3000px");
    let l = run(&t);
    let mut s = ScrollState::default();
    let changed = l.scroll_rect_into_view(
        &mut s,
        Child::Element(inner),
        rect(0.0, 2000.0, 10.0, 10.0),
        BoxEdges::default(),
        ScrollAlign::START_ALWAYS,
        ScrollAlign::START_ALWAYS,
    );
    assert!(changed.is_empty());
    assert_eq!(l.window_scroll(&s).y, 0);
}

#[test]
fn scroll_area_is_first_scroller_even_if_not_moved() {
    let (mut t, body) = doc();
    let sc = t.el(body, "div", "display: block; overflow: auto; height: 50px");
    let inner = t.el(sc, "div", "display: block; height: 10px");
    t.add_text(sc, "x");
    let fixed = t.el(
        body,
        "div",
        "display: block; position: fixed; top: 0px; width: 50px; height: 50px",
    );
    let in_fixed = t.el(fixed, "div", "display: block; height: 10px");
    let free = t.el(body, "div", "display: block; height: 3000px");
    let hidden = t.el(body, "div", "display: none");
    let l = run(&t);
    // Свой контейнер прокрутки элемента не в счёт; у текста — его родитель.
    assert_eq!(l.scroll_area(Child::Element(sc)), Some(ScrolledArea::Window));
    assert_eq!(l.scroll_area(Child::Element(inner)), Some(ScrolledArea::Element(sc)));
    assert_eq!(l.scroll_area(Child::Text(0)), Some(ScrolledArea::Element(sc)));
    assert_eq!(l.scroll_area(Child::Element(free)), Some(ScrolledArea::Window));
    // Внутри `fixed` окно не прокручивается, бокса нет — области нет.
    assert_eq!(l.scroll_area(Child::Element(in_fixed)), None);
    assert_eq!(l.scroll_area(Child::Element(hidden)), None);
    // Видимый в контейнере — контейнер не сдвигается, но он и есть первая область.
    let mut s = ScrollState::default();
    let r = l.bounding_client_rect(&s, inner);
    let changed = l.scroll_rect_into_view(
        &mut s,
        Child::Element(inner),
        r,
        BoxEdges::default(),
        ScrollAlign::TO_EDGE_IF_NEEDED,
        ScrollAlign::TO_EDGE_IF_NEEDED,
    );
    assert!(changed.is_empty());
}

#[test]
fn scroll_margin_applies_at_every_step() {
    let (mut t, body) = doc();
    t.el(body, "div", "display: block; height: 1000px");
    let sc = t.el(body, "div", "display: block; overflow: auto; height: 100px");
    t.el(sc, "div", "display: block; height: 300px");
    let target = t.el(sc, "div", "display: block; height: 20px");
    t.el(sc, "div", "display: block; height: 300px");
    t.el(body, "div", "display: block; height: 2000px");
    let l = run(&t);
    let mut s = ScrollState::default();
    let r = l.bounding_client_rect(&s, target);
    let m = BoxEdges {
        top: px(10.0),
        ..BoxEdges::default()
    };
    l.scroll_rect_into_view(
        &mut s,
        Child::Element(target),
        r,
        m,
        ScrollAlign::TO_EDGE_IF_NEEDED,
        ScrollAlign::START_ALWAYS,
    );
    // Верх поля — к верху контейнера: 300 − 10.
    assert_eq!(l.scroll_offset(&t, &s, sc).y, 290);
    // Цель на 1018..1038 документа, верх поля 1008 — к верху окна.
    assert_eq!(l.window_scroll(&s).y, 1008);
}

#[test]
fn is_scroll_container_by_box() {
    let (mut t, body) = doc();
    let sc = t.el(body, "div", "display: block; overflow-y: hidden; height: 50px");
    let clip = t.el(body, "div", "display: block; overflow: clip; height: 50px");
    let inline = t.el(body, "span", "display: inline; overflow: scroll");
    let none = t.el(body, "div", "display: none; overflow: scroll");
    let l = run(&t);
    assert!(l.is_scroll_container(sc));
    assert!(!l.is_scroll_container(clip));
    assert!(!l.is_scroll_container(inline));
    assert!(!l.is_scroll_container(none));
    assert!(!l.is_scroll_container(body));
    assert!(!l.is_scroll_container(0));
}

#[test]
fn scroll_text_into_view_scrolls_its_parent() {
    let (mut t, body) = doc();
    let sc = t.el(body, "div", "display: block; overflow: auto; height: 50px");
    t.el(sc, "div", "display: block; height: 200px");
    t.add_text(sc, "x");
    let l = run(&t);
    let mut s = ScrollState::default();
    let r = l.text_rects(&s, 0)[0];
    let changed = l.scroll_rect_into_view(
        &mut s,
        Child::Text(0),
        r,
        BoxEdges::default(),
        ScrollAlign::TO_EDGE_IF_NEEDED,
        ScrollAlign::START_ALWAYS,
    );
    assert_eq!(changed, vec![ScrolledArea::Element(sc)]);
    // К верху области, зажато диапазоном 220 − 50.
    assert_eq!(l.scroll_offset(&t, &s, sc).y, 170);
    assert_eq!(l.window_scroll(&s).y, 0);
}

#[test]
fn overflow_clip_clips_hit_test_on_its_axis_only() {
    let (mut t, body) = doc();
    let c = t.el(
        body,
        "div",
        "display: block; overflow-x: clip; width: 50px; height: 20px",
    );
    let child = t.el(c, "div", "display: block; width: 200px; height: 100px");
    let l = run(&t);
    let s = ScrollState::default();
    // Справа от поля отступа — обрезан.
    assert!(!l.hit_test(&t, &s, 100.0, 15.0).contains(&child));
    // Ниже бокса, но по вертикали обрезки нет.
    assert_eq!(l.hit_test(&t, &s, 20.0, 60.0).first(), Some(&child));
    // `overflow: clip` — не контейнер прокрутки: прокрутка не задаётся.
    let mut s = s;
    l.set_scroll_offset(&t, &mut s, c, Some(30.0), None);
    assert_eq!(l.scroll_offset(&t, &s, c).x, 0);
}
