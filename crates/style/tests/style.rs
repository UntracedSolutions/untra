//! Начальные значения (`computed_text` против `CSSValueFromComputedStyleInternal` Blink 157 при
//! начальном стиле), наследование, общие группы, порядок каскада, `!important`, специфичность.

use selectors::OpaqueElement;
use selectors::attr::{AttrSelectorOperation, CaseSensitivity, NamespaceConstraint};
use selectors::bloom::BloomFilter;
use selectors::context::QuirksMode;
use selectors::matching::{ElementSelectorFlags, MatchingContext};
use std::sync::Arc;

use untra_css::{
    Atom, AttrValue, ColorGamut, ColorScheme, Context, Contrast, DeclarationBlock, DevicePosture,
    DisplayMode, FontSizes, HoverType, Hovers, MediaEnv, NavigationControls, PointerType, Pointers,
    PropertyId, PseudoClass, PseudoElement, Scripting, SelectorImpl, Sep, Size, Unit, Update,
    Value, ValueId, WindowShowState, parse_stylesheet,
};
use untra_style::{
    AnimatedDecl, AnimatedProp, AnimationOrigin, Change, Composite, ComputedStyle, FontSettings, FontUnitMetrics,
    Imported, Media, Origin, Pseudo, ScrollbarPart, ScrollbarState, StyleDifference, StyleSheet, StyleTree, Styles,
    SystemFont, UserState, computed_custom_text, computed_text, computed_text_with,
};

#[path = "style/color_scheme.rs"]
mod color_scheme;
#[path = "style/colors.rs"]
mod colors;

/// Включённые возможности (в Blink 157 — `stable`): `supports()` у `@import`, `display-p3-linear`,
/// `scrollbar-width`, `scrollbar-color`.
fn enabled(feature: &str) -> bool {
    matches!(
        feature,
        "CSSSupportsForImportRules" | "ColorSpaceDisplayP3Linear" | "ScrollbarWidth" | "ScrollbarColor"
    )
}
const CTX: Context = Context {
    enabled: &enabled,
    ua_sheet: false,
    quirks: false,
};

fn block(decls: &[(&str, &str, bool)]) -> DeclarationBlock {
    let mut b = DeclarationBlock::new();
    for &(p, v, imp) in decls {
        let id = PropertyId::from_name(p).unwrap();
        assert!(b.set(id, v, imp, &CTX), "{p}: {v}");
    }
    b
}

struct Node {
    parent: Option<u32>,
    tag: &'static str,
    class: &'static str,
    id: &'static str,
    attrs: Vec<(&'static str, &'static str)>,
    style: Option<DeclarationBlock>,
    hints: Option<DeclarationBlock>,
    /// Анимированные объявления элемента и его псевдоэлементов (`StyleTree::animations`).
    anims: Vec<(Option<Pseudo>, Vec<AnimatedDecl>)>,
    /// Состояния пользователя (`StyleTree::user_state`).
    states: Vec<UserState>,
    /// Размер контейнера запросов после раскладки (`StyleTree::container_size`).
    size: Option<(f64, f64)>,
    /// Тени: DOM-родитель — теневой корень хозяина `parent`; DOM-родитель, если он не плоский
    /// (назначенный узел — хозяин); назначенный слот; область; есть теневой корень.
    in_root: bool,
    dom: Option<u32>,
    slot: Option<u32>,
    scope: u32,
    host: bool,
    /// Элемент не HTML при том же локальном имени.
    foreign: bool,
    /// `StyleTree::modal_root`.
    modal: bool,
}

thread_local! {
    static LOCAL_NAME_CALLS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    /// Обращения сопоставления к элементу (`has_local_name`, `parent_element`).
    static MATCH_CALLS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

struct Tree(Vec<Node>, QuirksMode);

impl Tree {
    fn new(nodes: Vec<Node>) -> Self {
        Tree(nodes, QuirksMode::NoQuirks)
    }
}

/// Элемент тестового дерева: HTML-элементы без состояний; соседи — по порядку индексов.
#[derive(Clone, Copy)]
struct El<'a>(&'a Tree, u32);

impl std::fmt::Debug for El<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "El({})", self.1)
    }
}

impl<'a> El<'a> {
    fn node(&self) -> &'a Node {
        &self.0.0[self.1 as usize]
    }
    fn at(&self, i: usize) -> Self {
        El(self.0, i as u32)
    }
    fn children(&self) -> impl Iterator<Item = usize> + '_ {
        let me = Some(self.1);
        (0..self.0.0.len()).filter(move |&i| self.0.0[i].parent == me)
    }
}

const XHTML: &str = "http://www.w3.org/1999/xhtml";
const SVG: &str = "http://www.w3.org/2000/svg";
const MATHML: &str = "http://www.w3.org/1998/Math/MathML";

impl selectors::Element for El<'_> {
    type Impl = SelectorImpl;
    fn opaque(&self) -> OpaqueElement {
        OpaqueElement::new(self.node())
    }
    fn parent_element(&self) -> Option<Self> {
        MATCH_CALLS.with(|c| c.set(c.get() + 1));
        let n = self.node();
        if n.in_root {
            return None;
        }
        n.dom.or(n.parent).map(|p| El(self.0, p))
    }
    fn parent_node_is_shadow_root(&self) -> bool {
        self.node().in_root
    }
    fn containing_shadow_host(&self) -> Option<Self> {
        let mut cur = *self;
        loop {
            let n = cur.node();
            if n.in_root {
                return n.parent.map(|p| El(self.0, p));
            }
            cur = El(self.0, n.dom.or(n.parent)?);
        }
    }
    fn is_pseudo_element(&self) -> bool {
        false
    }
    fn prev_sibling_element(&self) -> Option<Self> {
        let p = self.node().parent;
        (0..self.1 as usize)
            .rev()
            .find(|&i| self.0.0[i].parent == p)
            .map(|i| self.at(i))
    }
    fn next_sibling_element(&self) -> Option<Self> {
        let p = self.node().parent;
        (self.1 as usize + 1..self.0.0.len())
            .find(|&i| self.0.0[i].parent == p)
            .map(|i| self.at(i))
    }
    fn first_element_child(&self) -> Option<Self> {
        self.children().next().map(|i| self.at(i))
    }
    fn is_html_element_in_html_document(&self) -> bool {
        // Имена с заглавными (`foreignObject`) — элементы SVG: сопоставление по имени как есть.
        !self.node().foreign && !self.node().tag.bytes().any(|b| b.is_ascii_uppercase())
    }
    fn has_local_name(&self, name: &Atom) -> bool {
        MATCH_CALLS.with(|c| c.set(c.get() + 1));
        self.node().tag == name.as_str()
    }
    fn has_namespace(&self, ns: &Atom) -> bool {
        let math = if self.node().tag == "math" { MATHML } else { SVG };
        ns.as_str() == if self.is_html_element_in_html_document() { XHTML } else { math }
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
        if let NamespaceConstraint::Specific(ns) = ns
            && !ns.as_str().is_empty()
        {
            return false;
        }
        let n = self.node();
        let value = match name.as_str() {
            "id" if !n.id.is_empty() => Some(n.id),
            "class" if !n.class.is_empty() => Some(n.class),
            a => n.attrs.iter().find(|(k, _)| *k == a).map(|(_, v)| *v),
        };
        value.is_some_and(|v| op.eval_str(v))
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
    fn apply_selector_flags(&self, flags: ElementSelectorFlags) {
        Styles::mark(self.opaque(), flags);
    }
    fn is_link(&self) -> bool {
        false
    }
    fn is_html_slot_element(&self) -> bool {
        self.node().tag == "slot"
    }
    fn assigned_slot(&self) -> Option<Self> {
        self.node().slot.map(|s| El(self.0, s))
    }
    fn has_id(&self, id: &Atom, cs: CaseSensitivity) -> bool {
        let n = self.node();
        !n.id.is_empty() && cs.eq(n.id.as_bytes(), id.as_str().as_bytes())
    }
    fn has_class(&self, name: &Atom, cs: CaseSensitivity) -> bool {
        self.node()
            .class
            .split_ascii_whitespace()
            .any(|c| cs.eq(c.as_bytes(), name.as_str().as_bytes()))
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
        self.children().next().is_none()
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
        // Одно обращение на каскад элемента или псевдоэлемента (`rules.candidates`).
        LOCAL_NAME_CALLS.with(|c| c.set(c.get() + 1));
        self.0[idx as usize].tag
    }
    fn id(&self, idx: u32) -> Option<&str> {
        Some(self.0[idx as usize].id).filter(|s| !s.is_empty())
    }
    fn class_attribute(&self, idx: u32) -> Option<&str> {
        Some(self.0[idx as usize].class).filter(|s| !s.is_empty())
    }
    fn parent(&self, idx: u32) -> Option<u32> {
        self.0[idx as usize].parent
    }
    fn style_attribute(&self, idx: u32) -> Option<&DeclarationBlock> {
        self.0[idx as usize].style.as_ref()
    }
    fn presentational_hints(&self, idx: u32) -> Option<&DeclarationBlock> {
        self.0[idx as usize].hints.as_ref()
    }
    fn animations(&self, idx: u32, pseudo: Option<Pseudo>) -> &[AnimatedDecl] {
        self.0[idx as usize]
            .anims
            .iter()
            .find(|(p, _)| *p == pseudo)
            .map(|(_, d)| d.as_slice())
            .unwrap_or_default()
    }
    fn attribute(&self, idx: u32, name: &str) -> Option<&str> {
        let n = &self.0[idx as usize];
        n.attrs.iter().find(|(k, _)| *k == name).map(|(_, v)| *v)
    }
    fn quirks_mode(&self) -> QuirksMode {
        self.1
    }
    fn user_state(&self, el: &El<'_>, state: UserState) -> bool {
        self.0[el.1 as usize].states.contains(&state)
    }
    fn container_size(&self, idx: u32) -> Option<(f64, f64)> {
        self.0[idx as usize].size
    }
    fn tree_scope(&self, idx: u32) -> u32 {
        self.0[idx as usize].scope
    }
    fn modal_root(&self) -> Option<u32> {
        self.0.iter().position(|n| n.modal).map(|i| i as u32)
    }
    fn own_shadow_scope(&self, idx: u32) -> Option<u32> {
        self.0[idx as usize].host.then_some(idx + 1)
    }
    fn assigned_slot(&self, idx: u32) -> Option<u32> {
        self.0[idx as usize].slot
    }
}

fn node(parent: Option<u32>, tag: &'static str, class: &'static str, id: &'static str) -> Node {
    Node {
        parent,
        tag,
        class,
        id,
        attrs: Vec::new(),
        style: None,
        hints: None,
        anims: Vec::new(),
        states: Vec::new(),
        size: None,
        in_root: false,
        dom: None,
        slot: None,
        scope: 0,
        host: false,
        foreign: false,
        modal: false,
    }
}

fn parse(text: &str) -> Arc<untra_css::StyleSheet> {
    Arc::new(parse_stylesheet(text, &CTX))
}

/// Таблица из текста (разбор — `css`).
fn sheet(origin: Origin, text: &str) -> StyleSheet {
    StyleSheet::new(origin, parse(text))
}

const MEDIA: Media = Media {
    viewport_width: 800.0,
    viewport_height: 600.0,
    default_font_size: 16.0,
};

fn styles(sheets: Vec<StyleSheet>) -> Styles {
    Styles::new(sheets, MEDIA)
}

fn text(s: &ComputedStyle, p: &str) -> String {
    computed_text(s, PropertyId::from_name(p).unwrap(), None).unwrap_or_else(|| panic!("{p}"))
}

#[test]
fn initial_values_as_blink() {
    let s = ComputedStyle::initial();
    // Пары — `default_value` json5 и `CSSValueFromComputedStyleInternal` (longhands_custom.cc).
    for (p, v) in [
        ("display", "inline"),
        ("position", "static"),
        ("float", "none"),
        ("visibility", "visible"),
        ("color", "rgb(0, 0, 0)"),
        ("background-color", "rgba(0, 0, 0, 0)"),
        // `ComputedStyle::BorderWidth`: стиль `none` — 0.
        ("border-top-width", "0px"),
        ("border-left-style", "none"),
        // `currentcolor` — цвет `color`.
        ("border-top-color", "rgb(0, 0, 0)"),
        ("outline-color", "rgb(0, 0, 0)"),
        ("outline-width", "3px"),
        ("letter-spacing", "normal"),
        ("word-spacing", "0px"),
        ("z-index", "auto"),
        ("column-count", "auto"),
        ("column-width", "auto"),
        ("perspective", "none"),
        ("opacity", "1"),
        ("flex-grow", "0"),
        ("flex-shrink", "1"),
        ("flex-basis", "auto"),
        ("order", "0"),
        ("margin-top", "0px"),
        ("padding-left", "0px"),
        ("width", "auto"),
        ("max-height", "none"),
        // `MinWidthOrMinHeightAuto`: не flex- и не grid-элемент — 0.
        ("min-width", "0px"),
        ("min-height", "0px"),
        ("line-height", "normal"),
        ("orphans", "2"),
        ("lighting-color", "rgb(255, 255, 255)"),
        // Выражения C++ `default_value` и поля вне `ComputedStyleBase`.
        ("accent-color", "auto"),
        ("caret-color", "rgb(0, 0, 0)"),
        ("align-items", "normal"),
        ("justify-items", "normal"),
        ("justify-self", "auto"),
        ("animation-duration", "0s"),
        ("animation-iteration-count", "1"),
        ("animation-timing-function", "ease"),
        ("transition-property", "all"),
        ("background-origin", "padding-box"),
        ("border-image-slice", "100%"),
        ("border-image-width", "1"),
        ("-webkit-mask-box-image-slice", "0 fill"),
        ("column-rule-color", "rgb(0, 0, 0)"),
        ("column-rule-width", "3px"),
        ("corner-top-left-shape", "superellipse(1)"),
        ("fill", "rgb(0, 0, 0)"),
        ("stroke-width", "1px"),
        ("flex-wrap", "nowrap"),
        ("object-position", "50% 50%"),
        ("transform-origin", "50% 50%"),
        ("offset-rotate", "auto 0deg"),
        ("tab-size", "8"),
        ("math-depth", "0"),
        ("text-emphasis-position", "over"),
        ("-webkit-tap-highlight-color", "rgba(0, 0, 0, 0.18)"),
        // Логические — по физическим; суррогаты со своей сериализацией.
        ("margin-inline-start", "0px"),
        ("border-block-end-color", "rgb(0, 0, 0)"),
        ("border-block-end-width", "0px"),
        ("inline-size", "auto"),
        ("min-block-size", "0px"),
        ("overflow-inline", "visible"),
        ("overscroll-behavior-block", "auto"),
        ("contain-intrinsic-inline-size", "none"),
        ("corner-end-start-shape", "superellipse(1)"),
        ("border-start-end-radius", "0px"),
        ("-webkit-ruby-position", "before"),
        ("-webkit-text-orientation", "vertical-right"),
    ] {
        assert_eq!(text(&s, p), v, "{p}");
    }
}

/// Начальное значение есть у каждого свойства `getComputedStyle`, кроме размера и семейства
/// шрифта (от среды и настроек при разрешении) и `line-clamp`-группы за флагом
/// `CSSLineClampAsShorthand` (поля `Continue`/`MaxLines` не перенесены; `-webkit-line-clamp` здесь —
/// `-alternative-webkit-line-clamp-longhand` того же флага).
#[test]
fn every_computable_longhand_has_an_initial_value() {
    let s = ComputedStyle::initial();
    let missing: Vec<_> = untra_css::computable_candidates()
        .iter()
        .filter(|p| p.is_longhand() && computed_text(&s, **p, None).is_none())
        .map(|p| p.name())
        .collect();
    assert_eq!(
        missing,
        [
            "continue",
            "font-family",
            "font-size",
            "line-clamp",
            "max-lines",
            "-webkit-line-clamp"
        ]
    );
}

#[test]
fn layout_dependent_takes_used_value() {
    let s = ComputedStyle::initial();
    let used = Value::Numeric(120.0, Unit::Length("px"));
    assert_eq!(
        computed_text(&s, PropertyId::Width, Some(&used)).as_deref(),
        Some("120px")
    );
    // `color` не зависит от раскладки: `used` не применяется.
    assert_eq!(
        computed_text(&s, PropertyId::Color, Some(&used)).as_deref(),
        Some("rgb(0, 0, 0)")
    );
    // Shorthand — из longhand-ов; используемые значения — через `computed_text_with`.
    assert_eq!(
        computed_text(&s, PropertyId::Inset, None).as_deref(),
        Some("auto")
    );
    let left = |p: PropertyId| (p == PropertyId::Left).then(|| used.clone());
    assert_eq!(
        computed_text_with(&s, PropertyId::Inset, &left).as_deref(),
        Some("auto auto auto 120px")
    );
}

/// Shorthand-ы `getComputedStyle` как у Chrome 157 (`shorthands_custom.cc`).
#[test]
fn shorthands_as_blink() {
    let sh = |s: &ComputedStyle, p: &str| {
        computed_text(s, PropertyId::from_name(p).unwrap(), None).unwrap_or_default()
    };
    let t = tree();
    let initial = ComputedStyle::initial();
    for (p, v) in [
        ("margin", "0px"),
        ("border", "0px none rgb(0, 0, 0)"),
        ("border-inline-start", "0px none rgb(0, 0, 0)"),
        ("outline", "rgb(0, 0, 0) none 3px"),
        ("flex", "0 1 auto"),
        ("flex-flow", "row nowrap"),
        ("gap", "normal"),
        ("place-items", "normal"),
        ("transition", "all"),
        ("animation", "none"),
        ("columns", "auto"),
        ("column-rule", "3px rgb(0, 0, 0)"),
        ("list-style", "outside none disc"),
        ("text-decoration", "none"),
        ("overflow", "visible"),
        ("border-radius", "0px"),
        ("text-emphasis", "none rgb(0, 0, 0)"),
        ("mask", "none"),
        ("grid", "none / none / none / row / auto / auto"),
        ("grid-template", "none"),
        ("grid-area", "auto"),
        ("container", "none"),
        ("offset", "none 0px auto 0deg"),
        ("white-space", "normal"),
        ("font-variant", "normal"),
        ("font-synthesis", "weight style small-caps"),
        ("text-wrap", "wrap"),
        ("-webkit-text-stroke", "0px rgb(0, 0, 0)"),
        ("marker", "none"),
        ("border-image", "none"),
        ("contain-intrinsic-size", "none"),
        ("scroll-timeline", "none"),
        ("view-timeline", "none"),
        ("animation-range", "normal"),
        ("overscroll-behavior", "auto"),
        ("text-box", "normal"),
        ("position-try", "none"),
        ("corner-shape", "superellipse(1)"),
        (
            "background",
            "rgba(0, 0, 0, 0) none repeat scroll 0% 0% / auto padding-box border-box",
        ),
        ("background-position", "0% 0%"),
    ] {
        assert_eq!(sh(&initial, p), v, "{p}");
    }
    let author = sheet(
        Origin::Author,
        "div {
           margin-inline-start: 5px; padding-block-end: 7px; writing-mode: vertical-rl;
           border-top: 1px dotted; border-bottom: medium double; border-left: thick groove;
           flex: 1 2 30px; flex-flow: column wrap; place-self: center end;
           overflow: hidden auto; white-space: pre-wrap
         }",
    );
    let mut st = styles(vec![author]);
    let div = st.resolve(&t, 1);
    let wrong = [
        ("margin", "5px 0px 0px"),
        ("padding", "0px 0px 0px 7px"),
        ("margin-inline", "5px 0px"),
        ("padding-block", "0px 7px"),
        ("border", ""),
        ("border-block", ""),
        ("border-top", "1px dotted rgb(0, 0, 0)"),
        ("border-inline-start", "1px dotted rgb(0, 0, 0)"),
        ("border-width", "1px 0px 3px 5px"),
        ("border-style", "dotted none double groove"),
        ("flex", "1 2 30px"),
        ("flex-flow", "column wrap"),
        ("place-self", "center end"),
        ("overflow", "hidden auto"),
        ("white-space", "pre-wrap"),
    ]
    .into_iter()
    .filter(|(p, v)| sh(&div, p) != *v)
    .map(|(p, _)| (p, sh(&div, p)))
    .collect::<Vec<_>>();
    assert_eq!(wrong, []);

    // Longhand-ы, которые `css` ещё не разбирает, — вычисленными значениями напрямую.
    let kw = |k: &str| Value::Ident(ValueId::from_name(k).unwrap());
    let sec = |n: f64| Value::Numeric(n, Unit::Time("s"));
    let px = |n: f64| Value::Numeric(n, Unit::Length("px"));
    let comma = |l: Vec<Value>| Value::List(Sep::Comma, l);
    let red = Value::Color(untra_css::Rgba {
        r: 255.0,
        g: 0.0,
        b: 0.0,
        a: 1.0,
    });
    let mut s = (*initial).clone();
    let set =
        |s: &mut ComputedStyle, p: &str, v: Value| s.set(PropertyId::from_name(p).unwrap(), v);
    let ident = |n: &str| Value::CustomIdent(n.to_owned());
    set(
        &mut s,
        "transition-property",
        comma(vec![ident("opacity"), ident("width")]),
    );
    set(
        &mut s,
        "transition-duration",
        comma(vec![sec(1.0), sec(2.0)]),
    );
    set(
        &mut s,
        "transition-timing-function",
        comma(vec![kw("ease-in"), kw("ease")]),
    );
    set(&mut s, "transition-delay", comma(vec![sec(0.5), sec(0.0)]));
    set(&mut s, "animation-name", ident("foo"));
    set(&mut s, "animation-duration", sec(3.0));
    set(&mut s, "animation-iteration-count", kw("infinite"));
    set(&mut s, "animation-direction", kw("alternate"));
    set(&mut s, "column-width", px(100.0));
    set(&mut s, "column-count", Value::Numeric(3.0, Unit::Integer));
    let pair = |a: Value, b: Value| Value::List(Sep::Space, vec![a, b]);
    let pct = |n: f64| Value::Numeric(n, Unit::Percent);
    for (corner, v) in [
        ("top-left", pair(pct(10.0), px(3.0))),
        ("top-right", pair(px(5.0), px(3.0))),
        ("bottom-right", pair(pct(10.0), px(3.0))),
        ("bottom-left", pair(px(5.0), px(3.0))),
    ] {
        set(&mut s, &format!("border-{corner}-radius"), v);
    }
    set(&mut s, "list-style-position", kw("inside"));
    set(&mut s, "list-style-type", kw("square"));
    set(&mut s, "text-decoration-line", kw("underline"));
    set(&mut s, "text-decoration-style", kw("wavy"));
    set(&mut s, "text-decoration-color", red.clone());
    set(&mut s, "text-emphasis-style", kw("circle"));
    set(&mut s, "text-emphasis-color", red);
    for (p, v) in [
        ("transition", "opacity 1s ease-in 0.5s, width 2s"),
        ("animation", "3s infinite alternate foo"),
        ("columns", "100px 3"),
        ("border-radius", "10% 5px / 3px"),
        ("list-style", "inside none square"),
        ("text-decoration", "underline wavy rgb(255, 0, 0)"),
        ("text-emphasis", "circle rgb(255, 0, 0)"),
    ] {
        assert_eq!(sh(&s, p), v, "{p}");
    }
    // Имя анимации совпадает с ключевым словом: оно выводится и при начальном значении
    // (`CheckAnimationNameConflicts`); начальная длительность — `auto`, не пишется.
    let mut s = (*initial).clone();
    set(&mut s, "animation-name", ident("ease"));
    assert_eq!(sh(&s, "animation"), "ease ease");
    assert_eq!(sh(&s, "animation-duration"), "0s");
}

#[test]
fn every_longhand_has_a_slot() {
    let s = ComputedStyle::initial();
    let mut s2 = (*s).clone();
    for p in PropertyId::all().filter(|p| !p.is_alias() && p.is_longhand()) {
        s2.set(p, Value::Numeric(1.0, Unit::Number));
        assert!(s2.get(p).is_some(), "{}", p.name());
    }
    assert!(s.extra("Display").is_some());
}

fn tree() -> Tree {
    Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "div", "box", "main"),
        node(Some(1), "p", "", ""),
    ])
}

#[test]
fn inheritance_and_shared_groups() {
    let t = tree();
    let mut st = styles(vec![sheet(
        Origin::Author,
        "div { color: #ff0000; margin-top: 10px }",
    )]);
    let div = st.resolve(&t, 1);
    let p = st.resolve(&t, 2);
    assert_eq!(text(&div, "margin-top"), "10px");
    assert_eq!(text(&p, "color"), "rgb(255, 0, 0)");
    assert_eq!(text(&p, "margin-top"), "0px");
    assert_eq!(text(&p, "border-top-color"), "rgb(255, 0, 0)");
    assert!(p.shares_group(&div, PropertyId::Color));
    assert!(p.shares_group(&ComputedStyle::initial(), PropertyId::MarginTop));
    assert!(!div.shares_group(&ComputedStyle::initial(), PropertyId::MarginTop));
    // Кэш: тот же `Arc`.
    assert!(Arc::ptr_eq(&p, &st.resolve(&t, 2)));
}

/// Вставка элемента: прежние стили переходят на новые индексы, новый элемент считается заново.
#[test]
fn remap_keeps_styles_of_moved_indices() {
    let mut t = tree();
    let mut st = styles(vec![sheet(Origin::Author, "span { color: #00ff00 }")]);
    let p = st.resolve(&t, 2);
    t.0.insert(2, node(Some(1), "span", "", ""));
    t.0[3].parent = Some(1);
    st.remap(&[Some(0), Some(1), None, Some(2)]);
    assert!(Arc::ptr_eq(&p, &st.resolve(&t, 3)));
    assert_eq!(text(&st.resolve(&t, 2), "color"), "rgb(0, 255, 0)");
    // Удаление: индекс 2 уходит, `p` — снова на 2.
    t.0.remove(2);
    st.remap(&[Some(0), Some(1), Some(3)]);
    assert!(Arc::ptr_eq(&p, &st.resolve(&t, 2)));
}

#[test]
fn specificity_then_order() {
    let t = tree();
    let mut st = styles(vec![sheet(
        Origin::Author,
        "#main { margin-top: 3px }
         .box { margin-top: 2px; margin-left: 2px }
         div { margin-top: 1px; margin-left: 1px }
         .box { margin-left: 4px }",
    )]);
    let div = st.resolve(&t, 1);
    assert_eq!(text(&div, "margin-top"), "3px");
    assert_eq!(text(&div, "margin-left"), "4px");
}

#[test]
fn origin_importance_and_style_attribute() {
    let mut t = tree();
    t.0[1].style = Some(block(&[
        ("margin-top", "9px", false),
        ("margin-left", "9px", false),
    ]));
    let ua = sheet(
        Origin::UserAgent,
        "div { display: block; margin-bottom: 5px; padding-top: 5px !important }",
    );
    let author = sheet(
        Origin::Author,
        "div { margin-bottom: 6px; padding-top: 6px !important }
         div { margin-left: 7px !important }
         #main { margin-top: 8px }",
    );
    let mut st = styles(vec![author, ua]);
    let div = st.resolve(&t, 1);
    assert_eq!(text(&div, "display"), "block");
    // Автор выше обычного UA, важный UA выше важного автора.
    assert_eq!(text(&div, "margin-bottom"), "6px");
    assert_eq!(text(&div, "padding-top"), "5px");
    // Атрибут `style` выше id; важное правило выше обычного атрибута.
    assert_eq!(text(&div, "margin-top"), "9px");
    assert_eq!(text(&div, "margin-left"), "7px");
}

#[test]
fn css_wide_keywords() {
    let t = tree();
    let ua = sheet(Origin::UserAgent, "p { display: block }");
    let author = sheet(
        Origin::Author,
        "div { color: #00ff00; margin-top: 4px }
         p { display: flex; margin-top: inherit; color: initial }
         p { display: revert }",
    );
    let mut st = styles(vec![ua, author]);
    let p = st.resolve(&t, 2);
    assert_eq!(text(&p, "display"), "block");
    assert_eq!(text(&p, "margin-top"), "4px");
    assert_eq!(text(&p, "color"), "rgb(0, 0, 0)");
}

/// `all` разворачивается в каскаде с ключом своего объявления (`ExpandCascade`): поздние
/// объявления блока сильнее, `direction` и `unicode-bidi` не затронуты.
#[test]
fn all_expands_in_cascade() {
    let t = tree();
    let check = |rule: &str, want: &[(&str, &str)]| {
        let ua = sheet(
            Origin::UserAgent,
            "p { display: block; margin-top: 3px; direction: rtl; unicode-bidi: isolate }",
        );
        let author = sheet(
            Origin::Author,
            &format!(
                "div {{ color: rgb(1, 2, 3); margin-left: 5px }} p {{ margin-left: 7px }} {rule}"
            ),
        );
        let p = styles(vec![ua, author]).resolve(&t, 2);
        for (prop, v) in want {
            assert_eq!(text(&p, prop), *v, "{rule}: {prop}");
        }
    };
    check(
        "p { all: unset; padding-top: 2px }",
        &[
            ("display", "inline"),
            ("margin-top", "0px"),
            ("margin-left", "0px"),
            ("color", "rgb(1, 2, 3)"),
            ("direction", "rtl"),
            ("unicode-bidi", "isolate"),
            ("padding-top", "2px"),
        ],
    );
    check(
        "p { padding-top: 2px; all: initial }",
        &[
            ("color", "rgb(0, 0, 0)"),
            ("padding-top", "0px"),
            ("direction", "rtl"),
        ],
    );
    check(
        "p { all: revert }",
        &[
            ("display", "block"),
            ("margin-top", "3px"),
            ("margin-left", "0px"),
        ],
    );
    check(
        "p { all: inherit }",
        &[("margin-left", "5px"), ("display", "inline")],
    );
    check(
        "p { all: unset } p { margin-left: 1px }",
        &[("margin-left", "1px"), ("margin-top", "0px")],
    );
}

#[test]
fn invalidate_recomputes_descendants() {
    let mut t = tree();
    let mut st: Styles = styles(Vec::new());
    assert_eq!(text(&st.resolve(&t, 2), "color"), "rgb(0, 0, 0)");
    t.0[1].style = Some(block(&[("color", "rgb(0, 0, 255)", false)]));
    // Без сброса — прежний стиль.
    assert_eq!(text(&st.resolve(&t, 2), "color"), "rgb(0, 0, 0)");
    st.invalidate(1, Change::Element);
    assert_eq!(text(&st.resolve(&t, 2), "color"), "rgb(0, 0, 255)");
    t.0[1].style = None;
    st.invalidate(0, Change::All);
    assert_eq!(text(&st.resolve(&t, 2), "color"), "rgb(0, 0, 0)");
}

/// `ComputedStyleUtils::MinWidthOrMinHeightAuto`: `auto` у элементов flex и grid (родитель
/// раскладки — ближайший предок не `display: contents`), `0px` у обычных блоков, у элементов вне
/// потока и в поддереве `display: none`.
#[test]
fn min_size_auto_only_for_flex_and_grid_items() {
    let t = Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "div", "flex", ""),
        node(Some(1), "p", "", ""),
        node(Some(0), "div", "grid", ""),
        node(Some(3), "p", "", ""),
        node(Some(0), "div", "", ""),
        node(Some(5), "p", "", ""),
        node(Some(1), "p", "abs", ""),
        node(Some(1), "div", "contents", ""),
        node(Some(8), "p", "", ""),
        node(Some(0), "div", "", "none"),
        node(Some(10), "div", "flex", ""),
        node(Some(11), "p", "", ""),
        node(Some(1), "p", "", "fixed"),
    ]);
    let mut st = styles(vec![sheet(
        Origin::Author,
        ".flex { display: flex }
         .grid { display: inline-grid }
         .abs { position: absolute }
         .contents { display: contents }
         #none { display: none }
         #fixed { min-width: 10px }",
    )]);
    let min = |st: &mut Styles, i: u32| {
        let s = st.resolve(&t, i);
        (text(&s, "min-width"), text(&s, "min-height"))
    };
    let auto = ("auto".to_owned(), "auto".to_owned());
    let zero = ("0px".to_owned(), "0px".to_owned());
    // Flex- и grid-элементы.
    assert_eq!(min(&mut st, 2), auto);
    assert_eq!(min(&mut st, 4), auto);
    // Через `display: contents` — родитель раскладки flex.
    assert_eq!(min(&mut st, 9), auto);
    // Обычный блок, сам flex-контейнер, элемент вне потока.
    assert_eq!(min(&mut st, 6), zero);
    assert_eq!(min(&mut st, 1), zero);
    assert_eq!(min(&mut st, 7), zero);
    // Поддерево `display: none` (`IsEnsuredInDisplayNone`).
    assert_eq!(min(&mut st, 12), zero);
    // Заданная длина — как есть.
    assert_eq!(min(&mut st, 13).0, "10px");
}

/// Сопоставление делает `style` (`selectors::matching`): комбинаторы, атрибуты, `:is`/`:where`,
/// `:nth-child`, псевдоэлементы (не стилизуют элемент), режим документа.
#[test]
fn selectors_matched_in_style() {
    let mut nodes = vec![
        node(None, "html", "", ""),
        node(Some(0), "div", "Box", "main"),
        node(Some(1), "p", "", ""),
        node(Some(1), "p", "", ""),
    ];
    nodes[3].attrs.push(("data-k", "v w"));
    let mut t = Tree::new(nodes);
    let author = || {
        sheet(
            Origin::Author,
            "html > div p { margin-top: 1px }
             p:nth-child(2) { margin-top: 2px }
             [data-k~=w] { margin-left: 3px }
             p { margin-right: 4px }
             /* `:where` — нулевая специфичность: проигрывает тегу, хоть и позже. */
             :where(#main) > * { margin-right: 5px }
             /* `:is` берёт специфичность id. */
             :is(#main, p) > p { padding-top: 6px }
             div > p.x, html p { padding-top: 7px }
             p::before { padding-left: 8px }
             .box { padding-left: 9px }",
        )
    };
    let mut st = styles(vec![author()]);
    let (p1, p2) = (st.resolve(&t, 2), st.resolve(&t, 3));
    assert_eq!(text(&p1, "margin-top"), "1px");
    assert_eq!(text(&p2, "margin-top"), "2px");
    assert_eq!(text(&p1, "margin-left"), "0px");
    assert_eq!(text(&p2, "margin-left"), "3px");
    assert_eq!(text(&p1, "margin-right"), "4px");
    assert_eq!(text(&p1, "padding-top"), "6px");
    assert_eq!(text(&p1, "padding-left"), "0px");
    assert_eq!(text(&st.resolve(&t, 1), "padding-left"), "0px");
    // В режиме совместимости классы сравниваются без учёта регистра.
    t.1 = QuirksMode::Quirks;
    let mut st = styles(vec![author()]);
    assert_eq!(text(&st.resolve(&t, 1), "padding-left"), "9px");
}

/// Корзины набора правил: элемент с несколькими классами, id и тегом получает правила из всех
/// своих корзин в порядке появления; ключи без учёта регистра, точное сравнение — при
/// сопоставлении.
#[test]
fn rule_buckets_keep_order() {
    let t = Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "div", "a  b", "Main"),
    ]);
    let mut st = styles(vec![sheet(
        Origin::Author,
        ".b { margin-top: 1px }
         div.a { margin-top: 2px }
         * { margin-left: 3px }
         DIV { margin-left: 4px }
         #main { margin-right: 5px }
         #Main { margin-bottom: 6px }
         .a.b { padding-top: 7px }
         .b { padding-top: 8px }",
    )]);
    let s = st.resolve(&t, 1);
    assert_eq!(text(&s, "margin-top"), "2px");
    assert_eq!(text(&s, "margin-left"), "4px");
    assert_eq!(text(&s, "margin-right"), "0px");
    assert_eq!(text(&s, "margin-bottom"), "6px");
    assert_eq!(text(&s, "padding-top"), "7px");
}

/// Корзины корня, атрибута и аргументов `:is()`/`:where()`: каждое подходящее правило находится, а
/// порядок и специфичность — как без корзин.
#[test]
fn rule_buckets_root_attribute_and_lists() {
    let mut attr = node(Some(0), "p", "a", "q");
    attr.attrs = vec![("data-x", "1")];
    let t = Tree::new(vec![node(None, "html", "", ""), attr, node(Some(0), "p", "b", "")]);
    let mut st = styles(vec![sheet(
        Origin::Author,
        "[data-x] { margin-top: 1px } p { margin-top: 2px } [data-x='1'] { margin-right: 3px }
         [DATA-X] { margin-bottom: 4px }
         :root { padding-top: 5px } :root:not([data-x]) { padding-right: 6px }
         :is(.a) { padding-left: 7px } .a { padding-left: 8px } :where(#q) { padding-left: 9px }
         :is(.b, [data-x]) { left: 10px } :where(.a, p.a, #q) { padding-bottom: 11px }
         :is(:not([data-x]), .zzz) { margin-left: 12px } :is(html p) { padding-top: 13px }
         [data-x]::before { content: 'x'; margin-top: 15px } :root::before { content: 'r'; margin-top: 16px }",
    )]);
    let of = |s: &ComputedStyle, all: &[&str]| all.iter().map(|p| text(s, p)).collect::<Vec<_>>().join(" ");
    let all = ["margin-top", "margin-right", "margin-bottom", "margin-left", "padding-top", "padding-right", "padding-bottom", "padding-left", "left"];
    assert_eq!(of(&st.resolve(&t, 0), &all), "0px 0px 0px 12px 5px 6px 0px 0px auto");
    assert_eq!(of(&st.resolve(&t, 1), &all), "1px 3px 4px 0px 13px 0px 11px 8px 10px");
    assert_eq!(of(&st.resolve(&t, 2), &all), "2px 0px 0px 12px 13px 0px 0px 0px 10px");
    let before = |st: &mut Styles, i| text(&st.resolve_pseudo(&t, i, Pseudo::Before), "margin-top");
    assert_eq!([before(&mut st, 0), before(&mut st, 1), before(&mut st, 2)], ["16px", "15px", "0px"]);
}

/// Корзины меняют только набор проверенных правил: близость `@scope`, порядок появления и флаги
/// элементов — как у тех же селекторов в общей корзине (в неё ведёт вариант `:not(*)`).
#[test]
fn rule_buckets_keep_scope_order_and_flags() {
    let with = |mut n: Node| {
        n.attrs = vec![("data-x", "1")];
        n
    };
    // Два `ul` с вложенными областями в разном порядке; `data-x` — не у всех детей.
    let mut nodes = vec![node(None, "html", "", "")];
    for [outer, inner] in [["s1", "s2"], ["s2", "s1"]] {
        let at = nodes.len() as u32;
        nodes.extend([node(Some(0), "div", outer, ""), node(Some(at), "ul", inner, "")]);
        let li = |class| node(Some(at + 1), "li", class, "");
        nodes.extend([with(li("")), li("b"), with(li("b")), li(""), with(li(""))]);
    }
    let t = Tree::new(nodes);
    let css = |x: &str, xb: &str, root: &str| {
        format!(
            "@scope (.s1) {{ {x} {{ width: 1px; height: 1px }} {xb} {{ left: 1px }} }}
             @scope (.s2) {{ {x} {{ width: 2px }} {xb} {{ left: 2px }} }}
             li {{ height: 3px; top: 3px }} {x} {{ top: 4px }} * {{ right: 5px }} {xb} {{ right: 6px; top: 6px }}
             {x}:nth-child(3) {{ bottom: 7px }} {x}:first-child {{ order: 8 }} {xb} + {x} {{ z-index: 9 }}
             {root} {{ height: 10px }} {x} * {{ order: 11 }}"
        )
    };
    let run = |css: String| {
        let mut st = styles(vec![sheet(Origin::Author, &css)]);
        let props = ["width", "height", "left", "top", "right", "bottom", "order", "z-index"];
        let all: Vec<Vec<String>> =
            (0..t.0.len() as u32).map(|i| { let s = st.resolve(&t, i); props.iter().map(|p| text(&s, p)).collect() }).collect();
        // Правка на каждом месте среди детей первого `ul`; флаги читаются у элементов с `data-x`.
        let kids = [3, 4, 5, 6, 7];
        let targets: Vec<Vec<u32>> = (0..=kids.len())
            .map(|gap| st.child_targets(&t, &kids, &[gap], &[3, 7]).into_iter().map(|(i, _)| i).filter(|i| i % 2 == 1).collect())
            .collect();
        (all, targets)
    };
    let bucketed = run(css("[data-x]", ":is([data-x], .b)", ":root"));
    let plain = run(css(":is([data-x], :not(*))", ":is([data-x], .b, :not(*))", ":is(:root, :not(*))"));
    assert_eq!(bucketed, plain);
    // Ближний корень решает: у первого `ul` это `.s2`, у второго — `.s1`.
    let (all, targets) = bucketed;
    assert_eq!([&*all[3][0], &*all[4][0], &*all[10][0]], ["2px", "auto", "1px"]);
    assert_eq!([&*all[5][5], &*all[4][5], &*all[3][6], &*all[5][7], &*all[0][1]], ["7px", "auto", "8", "9", "10px"]);
    assert!(targets.iter().any(|t| !t.is_empty()), "флагов нет");
}

/// Слои (Cascade 5 §6.4.3): порядок первого появления (и объявлений `@layer a, b;`), подслои
/// раньше объявлений своего слоя, вне слоёв — выше всех; у важных — наоборот; `revert-layer`;
/// безымянные слои — каждый свой.
#[test]
fn cascade_layers() {
    let t = tree();
    // Порядок: `base` (объявлен первым, правила — позже), `x.inner`, `x`, вне слоёв.
    let s1 = sheet(
        Origin::Author,
        "@layer base, x, x.inner;
         @layer x { div { margin-top: 1px } }
         @layer x.inner { div { margin-left: 2px } }
         @layer x {
           div { margin-left: 3px }
           div { padding-top: 4px !important }
         }
         @layer x { @layer inner { div { padding-top: 5px !important } } }
         @layer x { div { padding-left: 6px } }
         div { padding-left: 7px !important }",
    );
    // Слой `late` впервые появляется во второй таблице — после всех слоёв первой.
    let s2 = sheet(
        Origin::Author,
        "@layer base {
           /* Специфичность id не помогает раннему слою. */
           #main { margin-top: 8px }
           #main { padding-left: 9px !important }
           #main { margin-bottom: 10px }
           div { margin-right: 11px }
         }
         div { margin-right: revert-layer }
         @layer base { div { padding-bottom: 12px } }
         @layer late {
           div { padding-bottom: 13px }
           div { padding-bottom: revert-layer }
         }
         /* Безымянные слои: второй выше первого. */
         @layer { div { padding-right: 14px } }
         @layer { div { padding-right: 15px } }
         @layer { div { padding-right: 16px } }
         @layer late { div { padding-right: 17px } }",
    );
    let mut st = styles(vec![s1, s2]);
    let div = st.resolve(&t, 1);
    assert_eq!(text(&div, "margin-top"), "1px");
    assert_eq!(text(&div, "margin-left"), "3px");
    // Важные: ранний слой выше позднего и выше важных вне слоёв.
    assert_eq!(text(&div, "padding-top"), "5px");
    assert_eq!(text(&div, "padding-left"), "9px");
    assert_eq!(text(&div, "margin-bottom"), "10px");
    // `revert-layer` откатывает к предыдущим слоям: вне слоёв — к `base`, в `late` — тоже.
    assert_eq!(text(&div, "margin-right"), "11px");
    assert_eq!(text(&div, "padding-bottom"), "12px");
    assert_eq!(text(&div, "padding-right"), "16px");
}

/// `revert-layer` в атрибуте `style`: атрибут — отдельный слой поверх правил вне слоёв
/// (Blink: `ForLayerComparison` учитывает `is_inline_style`), откат ведёт к правилам вне слоёв.
#[test]
fn revert_layer_in_style_attribute() {
    let mut t = tree();
    t.0[1].style = Some(block(&[
        ("margin-top", "revert-layer", false),
        ("margin-left", "revert-layer", false),
    ]));
    let author = sheet(
        Origin::Author,
        "@layer base { div { margin-top: 1px } }
         div { margin-top: 2px }
         div { margin-left: 3px }",
    );
    let mut st = styles(vec![author]);
    let div = st.resolve(&t, 1);
    assert_eq!(text(&div, "margin-top"), "2px");
    assert_eq!(text(&div, "margin-left"), "3px");
}

/// Вложенные правила (CSS Nesting): `&` — элементы родителя, относительный селектор — потомки,
/// специфичность `&` — наибольшая из списка родителя; объявления после вложенного правила —
/// правило со списком родителя позже него.
#[test]
fn nested_rules() {
    let t = tree();
    let mut st = styles(vec![sheet(
        Origin::Author,
        ".box, html {
           margin-top: 1px;
           & > p { margin-top: 2px }
           p { margin-left: 3px }
           &.box { margin-left: 4px }
           margin-right: 5px;
           @media (width) { padding-top: 6px }
           @supports (display: grid) { padding-left: 7px }
         }
         /* `&` весит как класс — наибольшая специфичность из `.box, html`. */
         div p { margin-top: 8px }
         .box { margin-right: 9px }",
    )]);
    let div = st.resolve(&t, 1);
    let p = st.resolve(&t, 2);
    // `.box > p`: класс + тег выше `div p`.
    assert_eq!(text(&p, "margin-top"), "2px");
    assert_eq!(text(&p, "margin-left"), "3px");
    assert_eq!(text(&div, "margin-left"), "4px");
    // Объявления после вложенного правила — позже, но `.box` ниже по таблице побеждает.
    assert_eq!(text(&div, "margin-right"), "9px");
    assert_eq!(text(&st.resolve(&t, 0), "margin-right"), "5px");
    // Вложенный `@media` без среды не входит, `@supports` — по результату.
    assert_eq!(text(&div, "padding-top"), "0px");
    assert_eq!(text(&div, "padding-left"), "7px");
}

/// Медиа-среда для запросов: экран `width`×600 с шрифтом 16 px.
fn env(width: f64, media_type: &str) -> MediaEnv {
    let size = Size {
        width,
        height: 600.0,
    };
    MediaEnv {
        media_type: media_type.to_owned(),
        strict_mode: true,
        viewport: size,
        small_viewport: size,
        large_viewport: size,
        dynamic_viewport: size,
        vertical_writing: false,
        font: FontSizes {
            em: 16.0,
            rem: 16.0,
            ex: 8.0,
            rex: 8.0,
            ch: 8.0,
            rch: 8.0,
            ic: 16.0,
            ric: 16.0,
            cap: 11.0,
            rcap: 11.0,
            lh: 18.0,
            rlh: 18.0,
        },
        device_width: 1920,
        device_height: 1080,
        device_pixel_ratio: 1.0,
        color_bits_per_component: 8,
        monochrome_bits_per_component: 0,
        color_gamut: ColorGamut::Srgb,
        device_supports_hdr: false,
        three_d_enabled: true,
        primary_pointer: PointerType::Fine,
        available_pointers: Pointers {
            none: false,
            coarse: false,
            fine: true,
        },
        primary_hover: HoverType::Hover,
        available_hovers: Hovers {
            none: false,
            hover: true,
        },
        display_mode: DisplayMode::Browser,
        window_show_state: WindowShowState::Normal,
        resizable: true,
        color_scheme: ColorScheme::Light,
        contrast: Contrast::NoPreference,
        reduced_motion: false,
        reduced_data: false,
        reduced_transparency: false,
        forced_colors: false,
        inverted_colors: false,
        navigation_controls: NavigationControls::None,
        horizontal_viewport_segments: 1,
        vertical_viewport_segments: 1,
        device_posture: DevicePosture::Continuous,
        scripting: Scripting::Enabled,
        update: Update::Fast,
    }
}

/// `@media` (Media Queries 4): правила входят по результату списка против среды; без среды —
/// только пустые списки; смена среды пересобирает набор и пересчитывает стили, если изменился
/// результат хоть одного списка; слои под ложным условием не заводятся.
#[test]
fn media_rules_follow_environment() {
    let t = tree();
    let mut st = styles(vec![sheet(
        Origin::Author,
        "div { margin-top: 1px }
         @media (min-width: 700px) { div { margin-top: 2px } }
         @media print { div { margin-left: 3px } }
         @media screen and (max-width: 500px) { div { margin-right: 4px } }
         @media all { div { margin-bottom: 5px } }
         .box { @media (min-width: 700px) { padding-top: 6px } }
         @media (min-width: 700px) { @layer a {} }
         @layer b { div { padding-left: 7px } }
         @layer a { div { padding-left: 8px } }",
    )]);
    let get = |st: &mut Styles, p: &str| text(&st.resolve(&t, 1), p);
    // Без среды — только безусловные правила; `all` — непустой список, тоже ложен.
    assert_eq!(get(&mut st, "margin-top"), "1px");
    assert_eq!(get(&mut st, "margin-bottom"), "0px");
    assert_eq!(get(&mut st, "padding-top"), "0px");
    assert_eq!(get(&mut st, "padding-left"), "8px");

    st.set_media_env(env(800.0, "screen"));
    assert_eq!(get(&mut st, "margin-top"), "2px");
    assert_eq!(get(&mut st, "margin-left"), "0px");
    assert_eq!(get(&mut st, "margin-right"), "0px");
    assert_eq!(get(&mut st, "margin-bottom"), "5px");
    assert_eq!(get(&mut st, "padding-top"), "6px");
    // Слой `a` заведён под истинным `@media` раньше `b`.
    assert_eq!(get(&mut st, "padding-left"), "7px");

    // Та же картина результатов — стили не сбрасываются.
    let before = st.resolve(&t, 1);
    st.set_media_env(env(900.0, "screen"));
    assert!(Arc::ptr_eq(&before, &st.resolve(&t, 1)));

    st.set_media_env(env(400.0, "screen"));
    assert_eq!(get(&mut st, "margin-top"), "1px");
    assert_eq!(get(&mut st, "margin-right"), "4px");
    assert_eq!(get(&mut st, "padding-top"), "0px");
    assert_eq!(get(&mut st, "padding-left"), "8px");

    st.set_media_env(env(400.0, "print"));
    assert_eq!(get(&mut st, "margin-left"), "3px");
    assert_eq!(get(&mut st, "margin-right"), "0px");
}

/// `@import`: таблицы даёт вызывающий; импорт встаёт на место правила (раньше правил самой
/// таблицы), `layer()` и безымянный `layer` — слои в порядке импорта (слой отсутствующей
/// таблицы тоже заводится), условия `media` и `supports()`, вложенные импорты, цикл —
/// пропуск.
#[test]
fn imports_in_cascade_order() {
    let files: &[(&str, &str)] = &[
        (
            "main.css",
            "@import \"missing.css\" layer(gone);
             @import url(base.css) layer(base);
             @import \"late.css\" layer;
             @import \"print.css\" print;
             @import \"screen.css\" screen;
             @import \"cycle.css\";
             @import \"sup.css\" supports(display: grid);
             @import \"nosup.css\" supports(not (display: grid));
             @layer gone { div { margin-left: 12px } }
             div { margin-top: 1px }",
        ),
        (
            "base.css",
            "@import \"nested.css\";
             div { margin-left: 10px; padding-top: 10px; padding-right: 10px }",
        ),
        ("nested.css", "div { padding-left: 20px }"),
        ("late.css", "div { padding-right: 11px }"),
        ("print.css", "div { margin-right: 40px }"),
        ("screen.css", "div { margin-bottom: 50px }"),
        (
            "cycle.css",
            "@import \"main.css#x\";
             div { margin-top: 30px; padding-bottom: 30px }",
        ),
        ("sup.css", "div { padding-bottom: 31px }"),
        ("nosup.css", "div { padding-bottom: 32px }"),
    ];
    const DIR: &str = "https://a.test/css/";
    let mut calls: Vec<(String, String)> = Vec::new();
    let mut load = |base: &str, href: &str| {
        calls.push((base.trim_start_matches(DIR).to_owned(), href.to_owned()));
        let (name, text) = files
            .iter()
            .find(|(n, _)| href.split('#').next() == Some(*n))?;
        Some(Imported {
            url: format!("{DIR}{name}"),
            sheet: parse(text),
        })
    };
    let main = StyleSheet::with_imports(
        Origin::Author,
        &format!("{DIR}main.css"),
        parse(files[0].1),
        &mut load,
    );
    let called: Vec<(&str, &str)> = calls
        .iter()
        .map(|(b, h)| (b.as_str(), h.as_str()))
        .collect();
    assert_eq!(
        called,
        [
            ("main.css", "missing.css"),
            ("main.css", "base.css"),
            ("base.css", "nested.css"),
            ("main.css", "late.css"),
            ("main.css", "print.css"),
            ("main.css", "screen.css"),
            ("main.css", "cycle.css"),
            ("cycle.css", "main.css#x"),
            ("main.css", "sup.css"),
            ("main.css", "nosup.css"),
        ]
    );
    let t = tree();
    let mut st = styles(vec![main]);
    let get = |st: &mut Styles, p: &str| text(&st.resolve(&t, 1), p);
    // Слой `gone` заведён импортом раньше `base`: `base` выше.
    assert_eq!(get(&mut st, "margin-left"), "10px");
    assert_eq!(get(&mut st, "padding-top"), "10px");
    assert_eq!(get(&mut st, "padding-left"), "20px");
    // Безымянный слой импорта — после `base`.
    assert_eq!(get(&mut st, "padding-right"), "11px");
    // Правила таблицы — после импортов.
    assert_eq!(get(&mut st, "margin-top"), "1px");
    // Порядок импортов; `supports()` не выполнено — таблицы нет.
    assert_eq!(get(&mut st, "padding-bottom"), "31px");
    // Медиа-список импорта: без среды ложен, со средой `screen` — только `screen`.
    assert_eq!(get(&mut st, "margin-bottom"), "0px");
    st.set_media_env(env(800.0, "screen"));
    assert_eq!(get(&mut st, "margin-bottom"), "50px");
    assert_eq!(get(&mut st, "margin-right"), "0px");
}

/// `ComputedStyle::url_base`: таблица объявления-победителя; `inherit` — от родителя.
#[test]
fn url_base_follows_value() {
    let t = tree();
    let main = |rules: &str| {
        let url = "https://e.test/main.css#x";
        StyleSheet::with_imports(Origin::Author, url, parse(rules), &mut |_, _| {
            Some(Imported {
                url: "https://i.test/i.css".into(),
                sheet: parse("div { background-image: url(a.png) }"),
            })
        })
    };
    let base = |sheet: StyleSheet, el: u32| {
        let style = styles(vec![sheet]).resolve(&t, el);
        style
            .url_base(PropertyId::BackgroundImage)
            .map(str::to_owned)
    };
    let (main_url, import_url) = ("https://e.test/main.css", "https://i.test/i.css");
    let own = "@import 'i.css'; div { background-image: none, url(b.png) }";
    assert_eq!(base(main(own), 1).as_deref(), Some(main_url));
    assert_eq!(
        base(main("@import 'i.css';"), 1).as_deref(),
        Some(import_url)
    );
    assert_eq!(
        base(main("@import 'i.css'; div { background-image: none }"), 1),
        None
    );
    assert_eq!(base(main("@import 'i.css';"), 2), None);
    let inherit = "@import 'i.css'; p { background-image: inherit }";
    assert_eq!(base(main(inherit), 2).as_deref(), Some(import_url));
    // Таблица без адреса.
    let plain = sheet(Origin::Author, "div { background-image: url(a.png) }");
    assert_eq!(base(plain, 1), None);
}

/// Вычисленные длины: абсолютные единицы, `em` (от своего `font-size`), `rem` (от корня), окно
/// просмотра — в `px`; проценты остаются; `font-size` — шрифт по умолчанию из среды.
#[test]
fn lengths_computed_against_font_and_viewport() {
    let t = tree();
    let author = || {
        sheet(
            Origin::Author,
            "div {
               margin-top: 2em; margin-left: 1in; margin-right: 10vw; margin-bottom: 1.5rem;
               padding-top: 10%; padding-left: 12pt; padding-right: 1.1em; padding-bottom: 2vmax
             }",
        )
    };
    let mut st = styles(vec![author()]);
    let div = st.resolve(&t, 1);
    for (p, v) in [
        ("font-size", "16px"),
        ("margin-top", "32px"),
        ("margin-left", "96px"),
        ("margin-right", "80px"),
        ("margin-bottom", "24px"),
        ("padding-top", "10%"),
        ("padding-left", "16px"),
        ("padding-right", "17.6px"),
        ("padding-bottom", "16px"),
    ] {
        assert_eq!(text(&div, p), v, "{p}");
    }
    assert_eq!(text(&st.resolve(&t, 2), "font-size"), "16px");
    // Другая среда — всё пересчитывается.
    st.set_media(Media {
        viewport_width: 1000.0,
        viewport_height: 500.0,
        default_font_size: 20.0,
    });
    let div = st.resolve(&t, 1);
    assert_eq!(text(&div, "font-size"), "20px");
    assert_eq!(text(&div, "margin-top"), "40px");
    assert_eq!(text(&div, "margin-right"), "100px");
    assert_eq!(text(&div, "margin-bottom"), "30px");
    assert_eq!(text(&st.resolve(&t, 2), "font-size"), "20px");
}

/// `font-size` из таблиц: длины, проценты, `em`/`rem`/`ex`/`ch`, ключевые слова, `larger`/
/// `smaller`, наследование и CSS-wide слова; `em` прочих свойств — от своего размера.
#[test]
fn font_size_inheritance_and_em() {
    let t = Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "div", "", ""),
        node(Some(1), "p", "", ""),
        node(Some(1), "p", "s", ""),
        node(Some(1), "span", "", ""),
        node(Some(0), "section", "", ""),
        node(Some(5), "p", "i", ""),
        node(Some(5), "p", "k", ""),
    ]);
    let mut st = styles(vec![sheet(
        Origin::Author,
        "html { font-size: 20px }
         div { font-size: 150%; margin-top: 1em }
         p { font-size: 2em; margin-left: 1rem; padding-top: 1ex; padding-left: 2ch }
         p.s { font-size: smaller }
         span { margin-top: 2em }
         section { font-size: x-large }
         p.i { font-size: inherit }
         p.k { font-size: initial }",
    )]);
    let get = |st: &mut Styles, i: u32, p: &str| text(&st.resolve(&t, i), p);
    assert_eq!(get(&mut st, 0, "font-size"), "20px");
    assert_eq!(get(&mut st, 1, "font-size"), "30px");
    assert_eq!(get(&mut st, 1, "margin-top"), "30px");
    assert_eq!(get(&mut st, 2, "font-size"), "60px");
    assert_eq!(get(&mut st, 2, "margin-left"), "20px");
    // `ex` и `ch` — `0.5em` до метрик шрифта.
    assert_eq!(get(&mut st, 2, "padding-top"), "30px");
    assert_eq!(get(&mut st, 2, "padding-left"), "60px");
    assert_eq!(get(&mut st, 3, "font-size"), "25px");
    // Без своего `font-size` — размер родителя.
    assert_eq!(get(&mut st, 4, "font-size"), "30px");
    assert_eq!(get(&mut st, 4, "margin-top"), "60px");
    assert_eq!(get(&mut st, 5, "font-size"), "24px");
    assert_eq!(get(&mut st, 6, "font-size"), "24px");
    assert_eq!(get(&mut st, 7, "font-size"), "16px");
}

/// `line-height`: число наследуется числом (длина от размера шрифта наследника), процент и `em`
/// — длиной от размера своего элемента; разрешённое значение числа — `px`.
#[test]
fn line_height_computed() {
    let t = Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "div", "", ""),
        node(Some(1), "p", "", ""),
        node(Some(0), "section", "", ""),
        node(Some(3), "span", "", ""),
        node(Some(0), "article", "", ""),
        node(Some(5), "b", "", ""),
    ]);
    let mut st = styles(vec![sheet(
        Origin::Author,
        "html { font-size: 20px; line-height: 1.5 }
         div { font-size: 10px }
         p { font-size: 30px; line-height: 125.7% }
         section { line-height: calc(10px + 50%) }
         span { font-size: 40px }
         article { line-height: 2em; font-size: 10px }
         b { font-size: 50px }",
    )]);
    let get = |st: &mut Styles, i: u32| text(&st.resolve(&t, i), "line-height");
    assert_eq!(get(&mut st, 0), "30px");
    assert_eq!(get(&mut st, 1), "15px");
    assert_eq!(get(&mut st, 2), "37.5px");
    assert_eq!(get(&mut st, 3), "20px");
    assert_eq!(get(&mut st, 4), "20px");
    assert_eq!(get(&mut st, 5), "20px");
    assert_eq!(get(&mut st, 6), "20px");
}

/// `opacity`: `ConvertAlpha` — зажим в `[0, 1]`, `calc()` и процент сводятся в число.
#[test]
fn opacity_computed() {
    let cases = [
        ("0.5", "0.5", 0.5),
        ("50%", "0.5", 0.5),
        ("2", "1", 1.0),
        ("-1", "0", 0.0),
        ("150%", "1", 1.0),
        ("calc(0.25 + 0.5)", "0.75", 0.75),
        ("calc(2 * 3)", "1", 1.0),
        ("calc(-5)", "0", 0.0),
        ("calc(50%)", "0.5", 0.5),
        ("calc(25% * 2)", "0.5", 0.5),
        ("0.123456789", "0.123457", 0.123_456_79),
        ("calc(0 / 0)", "0", 0.0),
    ];
    for (css, text_, num) in cases {
        let t = Tree::new(vec![node(None, "html", "", "")]);
        let mut st = styles(vec![sheet(
            Origin::Author,
            &format!("html {{ opacity: {css} }}"),
        )]);
        let s = st.resolve(&t, 0);
        assert_eq!(text(&s, "opacity"), text_, "{css}");
        assert_eq!(s.opacity(), num, "{css}");
    }
    let t = Tree::new(vec![node(None, "html", "", "")]);
    let mut st = styles(vec![]);
    assert_eq!(st.resolve(&t, 0).opacity(), 1.0);
}

/// Дробный размер шрифта: `LayoutUnit` (1/64 px) у размера и результата `calc()` с процентом.
#[test]
fn line_height_calc_layout_unit() {
    let t = Tree::new(vec![node(None, "html", "", "")]);
    let mut st = styles(vec![sheet(
        Origin::Author,
        "html { font-size: 13.333px; line-height: calc(50% + 1px) }",
    )]);
    assert_eq!(text(&st.resolve(&t, 0), "line-height"), "7.65625px");
}

/// Минимальные размеры шрифта из настроек: «умный» минимум — для размеров от шрифта по
/// умолчанию, не для явных длин; `em` детей и прочих свойств — от заданного размера, до минимума.
#[test]
fn minimum_font_size_settings() {
    let t = Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "div", "", ""),
        node(Some(1), "p", "", ""),
        node(Some(0), "section", "", ""),
        node(Some(3), "p", "", ""),
    ]);
    let mut st = styles(vec![sheet(
        Origin::Author,
        "div { font-size: 50% }
         div > p { font-size: 1em; margin-top: 1em }
         section { font-size: 8px }
         section > p { font-size: 50% }",
    )]);
    let get = |st: &mut Styles, i: u32, p: &str| text(&st.resolve(&t, i), p);
    assert_eq!(get(&mut st, 1, "font-size"), "8px");
    st.set_font_settings(FontSettings {
        minimum_font_size: 0,
        minimum_logical_font_size: 12,
        ..FontSettings::default()
    });
    assert_eq!(get(&mut st, 1, "font-size"), "12px");
    assert_eq!(get(&mut st, 2, "font-size"), "12px");
    assert_eq!(get(&mut st, 2, "margin-top"), "8px");
    // Явная длина и проценты от неё — без «умного» минимума.
    assert_eq!(get(&mut st, 3, "font-size"), "8px");
    assert_eq!(get(&mut st, 4, "font-size"), "4px");
    st.set_font_settings(FontSettings {
        minimum_font_size: 6,
        minimum_logical_font_size: 0,
        ..FontSettings::default()
    });
    assert_eq!(get(&mut st, 4, "font-size"), "6px");
    assert_eq!(get(&mut st, 1, "font-size"), "8px");
}

/// Пользовательское свойство после подстановки (сериализация `getComputedStyle`).
fn var(s: &ComputedStyle, name: &str) -> Option<String> {
    computed_custom_text(s, name)
}

/// Пользовательские свойства: наследование, `initial` — guaranteed-invalid, `unset` —
/// наследуемое значение, порядок имён.
#[test]
fn custom_properties_inherit() {
    let t = tree();
    let mut st = styles(vec![sheet(
        Origin::Author,
        "html { --a: 1px; --b: x }
         div { --b: initial; --c: var(--a) var(--a) }
         p { --a: inherit; --d: unset; --e: ; --f:{a} }",
    )]);
    let html = st.resolve(&t, 0);
    assert_eq!(var(&html, "--a").as_deref(), Some("1px"));
    assert_eq!(var(&html, "--b").as_deref(), Some("x"));
    let div = st.resolve(&t, 1);
    assert_eq!(var(&div, "--a").as_deref(), Some("1px"));
    assert_eq!(var(&div, "--b"), None);
    assert_eq!(var(&div, "--c").as_deref(), Some("1px 1px"));
    // `--b: initial` хранится как guaranteed-invalid и перечисляется; порядок — корзины
    // хеш-таблицы Blink.
    assert_eq!(
        div.custom_property_names().collect::<Vec<_>>(),
        ["--a", "--c", "--b"]
    );
    let p = st.resolve(&t, 2);
    assert_eq!(var(&p, "--a").as_deref(), Some("1px"));
    assert_eq!(var(&p, "--c").as_deref(), Some("1px 1px"));
    assert_eq!(var(&p, "--d"), None);
    // Пустое значение допустимо.
    assert_eq!(var(&p, "--e").as_deref(), Some(""));
    assert_eq!(var(&p, "--f").as_deref(), Some("{a}"));
    // Элемент без своих свойств делит их с родителем.
    assert_eq!(
        st.resolve(&t, 1).custom_property("--a"),
        st.resolve(&t, 0).custom_property("--a")
    );
}

/// `var()` в обычных свойствах: значение, запасное значение, недействительность при
/// вычислении — как `unset`.
#[test]
fn var_in_properties() {
    let t = tree();
    let mut st = styles(vec![sheet(
        Origin::Author,
        "html { color: rgb(0, 128, 0); margin-right: 8px }
         div {
           --w: 10px; margin-top: var(--w); margin-left: var(--missing, 7px);
           margin-right: var(--missing); padding-top: var(--w) var(--w);
           color: var(--missing); padding-left: calc(var(--w) * 2);
           margin-bottom: var(--missing,);
         }",
    )]);
    let div = st.resolve(&t, 1);
    for (p, v) in [
        ("margin-top", "10px"),
        ("margin-left", "7px"),
        ("margin-right", "0px"),
        ("padding-top", "0px"),
        ("color", "rgb(0, 128, 0)"),
        ("padding-left", "20px"),
        ("margin-bottom", "0px"),
    ] {
        assert_eq!(text(&div, p), v, "{p}");
    }
}

/// Циклы (CSS Variables 1 §2.3): свойства цикла недействительны, ссылка на них извне берёт
/// запасное значение; ссылка на себя — цикл.
#[test]
fn var_cycles() {
    let t = tree();
    let mut st = styles(vec![sheet(
        Origin::Author,
        "div {
           --a: var(--b); --b: var(--a); --c: var(--a, 5px); --self: var(--self, 1px);
           --ok: var(--c, 2px); --x: var(--y, 1px); --y: var(--x, 2px);
           margin-top: var(--a, 3px); margin-left: var(--c, 4px);
         }",
    )]);
    let div = st.resolve(&t, 1);
    assert_eq!(var(&div, "--a"), None);
    assert_eq!(var(&div, "--b"), None);
    assert_eq!(var(&div, "--c").as_deref(), Some("5px"));
    assert_eq!(var(&div, "--self"), None);
    assert_eq!(var(&div, "--ok").as_deref(), Some("5px"));
    // Цикл с запасными значениями — всё равно цикл.
    assert_eq!(var(&div, "--x"), None);
    assert_eq!(var(&div, "--y"), None);
    assert_eq!(text(&div, "margin-top"), "3px");
    assert_eq!(text(&div, "margin-left"), "5px");
}

/// CSS-wide слово после подстановки действует как заданное: `inherit`, `revert`.
#[test]
fn css_wide_keyword_after_substitution() {
    let t = tree();
    let ua = sheet(Origin::UserAgent, "div { color: rgb(0, 0, 255) }");
    let author = sheet(
        Origin::Author,
        "html { --k: outer; margin-left: 6px }
         div {
           --k: var(--none, inherit); --r: var(--none, initial);
           margin-left: var(--none, inherit); color: var(--none, revert);
         }",
    );
    let mut st = styles(vec![ua, author]);
    let div = st.resolve(&t, 1);
    assert_eq!(var(&div, "--k").as_deref(), Some("outer"));
    assert_eq!(var(&div, "--r"), None);
    assert_eq!(text(&div, "margin-left"), "6px");
    assert_eq!(text(&div, "color"), "rgb(0, 0, 255)");
}

/// Longhand-ы shorthand-а с `var()`: разбор shorthand-а после подстановки.
#[test]
fn shorthand_with_var() {
    let t = tree();
    let mut st = styles(vec![sheet(
        Origin::Author,
        "div { --m: 1px 2px; margin: var(--m); padding: var(--missing); --e: 1em; border-width: var(--e) 0 }",
    )]);
    let div = st.resolve(&t, 1);
    for (p, v) in [
        ("margin-top", "1px"),
        ("margin-right", "2px"),
        ("margin-bottom", "1px"),
        ("margin-left", "2px"),
        ("padding-top", "0px"),
        ("padding-left", "0px"),
    ] {
        assert_eq!(text(&div, p), v, "{p}");
    }
    assert_eq!(div.custom_property("--e"), Some("1em"));
}

/// Склейка токенов: `/**/` между сливающимися токенами; комментарии перед токеном остаются,
/// перед функцией подстановки и в конце — отбрасываются; без ссылок текст не меняется.
#[test]
fn substitution_text() {
    let t = tree();
    let mut st = styles(vec![sheet(
        Origin::Author,
        "div {
           --a: 1px; --n: 1; --i: x;
           --dd: var(--a)var(--a); --pct: var(--n)%; --minus: var(--n)-1;
           --call: var(--i)(2); --kept: a /* c */ b;
           --comments: /*x*/var(--a) /*y*/b/*z*/; --nested: f(var(--a) /*q*/);
           --fallback: var(--none,  /*c*/x  /*t*/ ) var(--none, ) y;
         }",
    )]);
    let div = st.resolve(&t, 1);
    for (n, v) in [
        ("--dd", "1px/**/1px"),
        ("--pct", "1/**/%"),
        ("--minus", "1/**/-1"),
        ("--call", "x/**/(2)"),
        ("--kept", "a /* c */ b"),
        ("--comments", "1px /*y*/b"),
        ("--nested", "f(1px /*q*/)"),
        ("--fallback", "/*c*/x  y"),
    ] {
        assert_eq!(var(&div, n).as_deref(), Some(v), "{n}");
    }
}

/// Предел длины после подстановки (CSS Variables 1 §3.3): 2097152 единицы UTF-16.
#[test]
fn substitution_length_limit() {
    let t = tree();
    let big = "a".repeat(1_100_000);
    let mut st = styles(vec![sheet(
        Origin::Author,
        &format!(
            "div {{ --big: {big}; --one: var(--big); --two: var(--big) var(--big);
                    --fb: var(--none, var(--big) var(--big)) }}"
        ),
    )]);
    let div = st.resolve(&t, 1);
    assert_eq!(div.custom_property("--one").map(str::len), Some(big.len()));
    assert_eq!(var(&div, "--two"), None);
    assert_eq!(var(&div, "--fb"), None);
}

/// `env()`: значения корня Blink по умолчанию, запасное значение, переменная документа.
#[test]
fn env_variables() {
    let t = tree();
    let author = || {
        sheet(
            Origin::Author,
            "div {
               --s: env(safe-area-inset-top); --u: env(unknown); --t: env(preferred-text-scale);
               margin-top: env(keyboard-inset-height, 3px); margin-left: env(unknown, 4px);
             }",
        )
    };
    let mut st = styles(vec![author()]);
    let div = st.resolve(&t, 1);
    assert_eq!(var(&div, "--s").as_deref(), Some("0px"));
    assert_eq!(var(&div, "--u"), None);
    assert_eq!(var(&div, "--t").as_deref(), Some("1"));
    assert_eq!(text(&div, "margin-top"), "0px");
    assert_eq!(text(&div, "margin-left"), "4px");
    st.set_env_variable("safe-area-inset-top", Some("12px"));
    st.set_env_variable("keyboard-inset-height", None);
    let div = st.resolve(&t, 1);
    assert_eq!(var(&div, "--s").as_deref(), Some("12px"));
    assert_eq!(text(&div, "margin-top"), "3px");
}

/// `inherit()` (признак `CSSInheritFunction`): значение у родителя.
#[test]
fn inherit_function() {
    let t = tree();
    let on = |f: &str| f == "CSSInheritFunction";
    let ctx = Context {
        enabled: &on,
        ua_sheet: false,
        quirks: false,
    };
    let text =
        "html { --a: outer } div { --a: inner; --b: inherit(--a); --c: inherit(--none, fb) }";
    let sheet = StyleSheet::new(Origin::Author, Arc::new(parse_stylesheet(text, &ctx)));
    let mut st = styles(vec![sheet]);
    st.set_features(|f| f == "CSSInheritFunction");
    let div = st.resolve(&t, 1);
    assert_eq!(var(&div, "--a").as_deref(), Some("inner"));
    assert_eq!(var(&div, "--b").as_deref(), Some("outer"));
    assert_eq!(var(&div, "--c").as_deref(), Some("fb"));
}

/// `calc()` при вычислении (CSS Values 4 §10): длины без процентов — `px` от шрифта и окна,
/// числа — число (целое для целых свойств), с процентом — выражение; `font-size` — от
/// родителя; диапазон свойства ограничивает значение.
#[test]
fn calc_computed() {
    let t = tree();
    let mut st = styles(vec![sheet(
        Origin::Author,
        "div {
           font-size: calc(10px + 1em); margin-top: calc(1em + 2px);
           margin-left: calc(10vw - 1px); width: calc(20% + 30%); flex-grow: calc(0.25 * 2);
           order: calc(1.4 + 1); padding-top: calc(-5px); margin-right: min(1in, 50px);
         }
         p { font-size: calc(50%) }",
    )]);
    let div = st.resolve(&t, 1);
    for (p, v) in [
        ("font-size", "26px"),
        ("margin-top", "28px"),
        ("margin-left", "79px"),
        ("width", "calc(50%)"),
        ("flex-grow", "0.5"),
        ("order", "2"),
        ("padding-top", "0px"),
        ("margin-right", "50px"),
    ] {
        assert_eq!(text(&div, p), v, "{p}");
    }
    assert_eq!(text(&st.resolve(&t, 2), "font-size"), "13px");
}

/// `calc()` с длиной и процентом (`CSSMathExpressionNode::ToCalcValue`): длины сводятся к `px`
/// при вычислении, процент остаётся; сериализация — `calc(<процент> ± <px>)`.
#[test]
fn calc_with_length_and_percent() {
    let t = tree();
    let mut st = styles(vec![sheet(
        Origin::Author,
        "div {
           font-size: 20px; width: calc(1em + 50%); margin-left: calc(10% - 3em);
           margin-top: calc(2 * (5% + 1rem)); height: calc(50% + 0px);
           padding-left: calc(-1em + 10%); max-width: calc(1em + 0%);
         }
         p { font-size: 10px; width: inherit }",
    )]);
    let div = st.resolve(&t, 1);
    for (p, v) in [
        ("width", "calc(50% + 20px)"),
        ("margin-left", "calc(10% - 60px)"),
        ("margin-top", "calc(10% + 32px)"),
        ("height", "calc(50% + 0px)"),
        ("padding-left", "calc(10% - 20px)"),
        ("max-width", "calc(0% + 20px)"),
    ] {
        assert_eq!(text(&div, p), v, "{p}");
    }
    // Наследуется вычисленное значение, а не `1em` от шрифта потомка.
    assert_eq!(text(&st.resolve(&t, 2), "width"), "calc(50% + 20px)");
}

/// Нелинейное выражение с процентом (`ToCalculationExpression`, `CreateSimplified`):
/// длины — в `px`, части без процента сворачиваются, текст — `CSSMathExpressionNode::Create`.
#[test]
fn calc_nonlinear_with_percent() {
    let t = tree();
    let mut st = styles(vec![sheet(
        Origin::Author,
        "div {
           font-size: 20px; width: min(1em, 50%); max-width: max(10px + 5%, 2em);
           min-width: clamp(10px, 50%, 3em); height: min(round(1em, 3px), 50%);
           max-height: calc(10px + min(1em, 50%)); margin-left: min(5% - 10px, 1em);
           margin-right: min(10%, 20%); margin-top: round(50%, 1em);
           margin-bottom: abs(50% - 1em); padding-left: clamp(none, 50%, 10px);
           padding-right: clamp(1em, 50%, none); padding-top: clamp(none, 50% + 1em, none);
         }
         p { font-size: 10px; width: inherit }",
    )]);
    let div = st.resolve(&t, 1);
    for (p, v) in [
        ("width", "min(20px, 50%)"),
        ("max-width", "max(5% + 10px, 40px)"),
        ("min-width", "clamp(10px, 50%, 60px)"),
        ("height", "min(21px, 50%)"),
        ("max-height", "calc(10px + min(20px, 50%))"),
        ("margin-left", "min(5% - 10px, 20px)"),
        ("margin-right", "min(10%, 20%)"),
        ("margin-top", "round(50%, 20px)"),
        ("margin-bottom", "abs(50% - 20px)"),
        // `none` в `clamp()` убирается при разборе (`MaybeSimplifyComparisonFunction`).
        ("padding-left", "min(50%, 10px)"),
        ("padding-right", "max(20px, 50%)"),
        ("padding-top", "calc(50% + 20px)"),
    ] {
        assert_eq!(text(&div, p), v, "{p}");
    }
    // Наследуется вычисленное выражение.
    assert_eq!(text(&st.resolve(&t, 2), "width"), "min(20px, 50%)");
}

/// `font-size` из `calc()` (`StyleBuilderConverter::ConvertFontSize`, `FontBuilder::SetSize`):
/// длина ограничивается `float`, длина с процентом — `CalculationValue::Evaluate` от размера
/// родителя с диапазоном неотрицательных, итог — не больше 10000px.
#[test]
fn font_size_calc_limits() {
    let t = tree();
    for (decl, v) in [
        ("calc(1e30px)", "10000px"),
        ("calc(10000px + 50%)", "10000px"),
        ("calc(-10px)", "0px"),
        ("calc(50% + 2px)", "10px"),
        ("calc(10px - 100%)", "0px"),
        ("calc(200% + 1px)", "33px"),
        ("max(5px, 150%)", "24px"),
        ("min(5px, 150%)", "5px"),
        ("max(1em, 50% + 20px)", "28px"),
        ("clamp(-10px, -50%, 1e30px)", "0px"),
        ("max(1e30px, 50%)", "10000px"),
    ] {
        let mut st = styles(vec![sheet(
            Origin::Author,
            &format!("div {{ font-size: {decl} }}"),
        )]);
        assert_eq!(text(&st.resolve(&t, 1), "font-size"), v, "{decl}");
    }
}

/// Имена `--*` (`ComputedStyle::GetVariableNames`): guaranteed-invalid (`initial`, `unset` без
/// родителя, `revert` без значения ниже, цикл) входят в набор; порядок — корзины хеш-таблицы.
#[test]
fn custom_property_names_as_blink() {
    let t = tree();
    let mut st = styles(vec![sheet(
        Origin::Author,
        "html { --a: 1; --f: initial; --c: unset; --b: revert; --d: var(--e); --e: var(--d) }",
    )]);
    let html = st.resolve(&t, 0);
    assert_eq!(var(&html, "--a").as_deref(), Some("1"));
    for name in ["--b", "--c", "--d", "--e", "--f"] {
        assert_eq!(var(&html, name), None, "{name}");
    }
    assert_eq!(
        html.custom_property_names().collect::<Vec<_>>(),
        ["--a", "--f", "--c", "--b", "--d", "--e"]
    );
    // Потомок без своих объявлений перечисляет те же имена.
    assert_eq!(
        st.resolve(&t, 2)
            .custom_property_names()
            .collect::<Vec<_>>(),
        ["--a", "--f", "--c", "--b", "--d", "--e"]
    );
}

/// У `html` сменился только `color`: набор `--*` пересобран с теми же значениями, потомки
/// наследуют прежний и записей не сверяют. Смена значения доходит до потомков.
#[test]
fn descendants_do_not_compare_unchanged_custom_properties() {
    use untra_style::recalc_count_for_testing as recalcs;
    let compares = ComputedStyle::custom_property_compares_for_testing;
    let names: String = (0..3000).map(|i| format!("--v{i}: {i}px;")).collect();
    let mut t = tree();
    let mut st = styles(vec![sheet(Origin::Author, &format!("html {{ {names} }}"))]);
    st.resolve(&t, 2);
    t.0[0].style = Some(block(&[("color", "rgb(0, 0, 255)", false)]));
    st.invalidate(0, Change::All);
    st.resolve(&t, 0);
    let before = (recalcs(), compares());
    let p = st.resolve(&t, 2);
    assert_eq!(text(&p, "color"), "rgb(0, 0, 255)");
    assert_eq!((recalcs(), compares()), (before.0 + 2, before.1));

    st.set_sheets(&t, vec![sheet(Origin::Author, &format!("html {{ {names} --v7: new }}"))]);
    st.refresh(&t);
    assert_eq!(var(&st.resolve(&t, 2), "--v7").as_deref(), Some("new"));
    assert_eq!(var(&st.resolve(&t, 2), "--v8").as_deref(), Some("8px"));
}

/// Имя по индексу — тот же порядок, что у списка; у потомка со своим объявлением — свой список.
#[test]
fn custom_property_name_by_index() {
    let t = tree();
    let mut st = styles(vec![sheet(
        Origin::Author,
        "html { --a: 1; --b: 2 } p { --c: 3 }",
    )]);
    let (html, p) = (st.resolve(&t, 0), st.resolve(&t, 2));
    assert_eq!(html.custom_property_names().len(), 2);
    assert_eq!(p.custom_property_names().len(), 3);
    assert!(p.custom_property_names().any(|n| n == "--c"));
    for (i, name) in p.custom_property_names().enumerate() {
        assert_eq!(p.custom_property_name_at(i), Some(name));
    }
    assert_eq!(p.custom_property_name_at(3), None);
}

/// Шрифт: `ConvertFontWeight`/`ConvertFontStretch`/`ConvertFontStyle` и `ValueForFont*`.
#[test]
fn font_computed() {
    let s = ComputedStyle::initial();
    for (p, v) in [
        ("font-style", "normal"),
        ("font-weight", "400"),
        ("font-stretch", "100%"),
        ("font-variant-ligatures", "normal"),
        ("font-variant-caps", "normal"),
        ("font-kerning", "auto"),
        ("font-feature-settings", "normal"),
        ("font-size-adjust", "none"),
    ] {
        assert_eq!(text(&s, p), v, "{p}");
    }
    let t = tree();
    let mut st = styles(vec![sheet(
        Origin::Author,
        "div { font: italic bold condensed 20px/1.5 \"A B\", serif;
               font-variant-ligatures: no-contextual common-ligatures;
               font-variant-numeric: slashed-zero lining-nums;
               font-variant-alternates: swash(a) styleset(b, c) historical-forms }
         p { font-weight: bolder; font-stretch: 60.1%; font-style: oblique calc(100deg);
             font-variant-ligatures: no-contextual no-historical-ligatures
               no-discretionary-ligatures no-common-ligatures }",
    )]);
    let div = st.resolve(&t, 1);
    for (p, v) in [
        ("font-style", "italic"),
        ("font-weight", "700"),
        ("font-stretch", "75%"),
        ("font-family", "\"A B\", serif"),
        ("font-size", "20px"),
        ("line-height", "30px"),
        ("font-variant-ligatures", "common-ligatures no-contextual"),
        ("font-variant-numeric", "lining-nums slashed-zero"),
        (
            "font-variant-alternates",
            "historical-forms swash(a) styleset(b, c)",
        ),
        ("font-variant-caps", "normal"),
    ] {
        assert_eq!(text(&div, p), v, "{p}");
    }
    let p = st.resolve(&t, 2);
    for (prop, v) in [
        ("font-weight", "900"),
        ("font-stretch", "60%"),
        ("font-style", "oblique 90deg"),
        ("font-variant-ligatures", "none"),
        // Наследуется вычисленное значение.
        ("font-family", "\"A B\", serif"),
        ("font-variant-numeric", "lining-nums slashed-zero"),
    ] {
        assert_eq!(text(&p, prop), v, "{prop}");
    }
    let mut st = styles(vec![sheet(
        Origin::Author,
        "div { font-weight: 600; font-style: oblique; font-stretch: calc(50% + 12.5%) }
         p { font-weight: lighter; font-style: oblique calc(0.1rad - 0.1rad) }",
    )]);
    let div = st.resolve(&t, 1);
    assert_eq!(text(&div, "font-weight"), "600");
    assert_eq!(text(&div, "font-style"), "oblique");
    assert_eq!(text(&div, "font-stretch"), "62.5%");
    let p = st.resolve(&t, 2);
    assert_eq!(text(&p, "font-weight"), "400");
    assert_eq!(text(&p, "font-style"), "normal");
    let mut st = styles(vec![sheet(
        Origin::Author,
        "div { font-weight: calc(1000.3 * 2); font-style: oblique 0.1deg }
         p { font-weight: bolder; font-style: oblique -1.3turn }",
    )]);
    let div = st.resolve(&t, 1);
    assert_eq!(text(&div, "font-weight"), "1000");
    assert_eq!(text(&div, "font-style"), "normal");
    let p = st.resolve(&t, 2);
    assert_eq!(text(&p, "font-weight"), "1000");
    assert_eq!(text(&p, "font-style"), "oblique -90deg");
}

/// Сетка без раскладки: `ValueForGridTrackList` вне grid-контейнера, `ValueForGridPosition`,
/// `GridAutoFlow`.
#[test]
fn grid_computed() {
    let s = ComputedStyle::initial();
    for (p, v) in [
        ("grid-template-columns", "none"),
        ("grid-template-areas", "none"),
        ("grid-auto-flow", "row"),
        ("grid-auto-rows", "auto"),
        ("grid-row-start", "auto"),
        ("grid-column-end", "auto"),
    ] {
        assert_eq!(text(&s, p), v, "{p}");
    }
    let t = tree();
    let mut st = styles(vec![sheet(
        Origin::Author,
        "div { grid-template-columns: [a] 2em minmax(auto, 1fr) repeat(20000000, 1px [b] 2px)
                 fit-content(50%) minmax(10px, auto);
               grid-template-rows: repeat(auto-fill, minmax(1in, 1fr) [x] 1in);
               grid-auto-flow: dense; grid-auto-rows: minmax(auto, 2fr) 1em;
               grid-template-areas: \"a  b\" \". c\";
               grid-row-start: span 1 x; grid-column-end: calc(2 * 3) y;
               grid-row-end: span calc(-5); grid-column-start: z }
         p { grid: auto-flow dense / 10px; grid-area: 2 / span 3 }",
    )]);
    let div = st.resolve(&t, 1);
    for (p, v) in [
        (
            "grid-template-columns",
            "[a] 32px 1fr repeat(5e+06, 1px [b] 2px) fit-content(50%) minmax(10px, auto)",
        ),
        (
            "grid-template-rows",
            "repeat(auto-fill, minmax(96px, 1fr) [x] 96px)",
        ),
        ("grid-auto-flow", "dense"),
        ("grid-auto-rows", "2fr 16px"),
        ("grid-template-areas", "\"a b\" \". c\""),
        ("grid-row-start", "span x"),
        ("grid-column-end", "6 y"),
        ("grid-row-end", "span 1"),
        ("grid-column-start", "z"),
    ] {
        assert_eq!(text(&div, p), v, "{p}");
    }
    let p = st.resolve(&t, 2);
    for (prop, v) in [
        ("grid-auto-flow", "dense"),
        ("grid-template-columns", "10px"),
        ("grid-template-rows", "none"),
        ("grid-row-start", "2"),
        ("grid-column-start", "span 3"),
        ("grid-row-end", "auto"),
    ] {
        assert_eq!(text(&p, prop), v, "{prop}");
    }
    let mut st = styles(vec![sheet(
        Origin::Author,
        "p { grid-auto-flow: column dense }",
    )]);
    assert_eq!(text(&st.resolve(&t, 2), "grid-auto-flow"), "column dense");
    // С раскладкой — используемое значение (`layout_dependent`).
    let used = Value::List(Sep::Space, vec![Value::Numeric(40.0, Unit::Length("px"))]);
    assert_eq!(
        computed_text(&div, PropertyId::GridTemplateColumns, Some(&used)).as_deref(),
        Some("40px")
    );
}

#[test]
fn user_agent_sheet_display_as_chrome() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(
        "../../third_party/chromium-data/third_party/blink/renderer/core/html/resources/html.css",
    );
    let ua = untra_style::load_user_agent_sheet(&[&path], &enabled).unwrap();
    // Все теги — дети `html`, у `table` — `tr` не нужен: проверяется `display` самого элемента.
    let tags = [
        ("html", "block"),
        ("body", "block"),
        ("div", "block"),
        ("p", "block"),
        ("pre", "block"),
        ("table", "table"),
        ("hr", "block"),
        ("h1", "block"),
        ("h2", "block"),
        ("h3", "block"),
        ("h4", "block"),
        ("h5", "block"),
        ("h6", "block"),
        ("summary", "block"),
        ("optgroup", "block"),
        ("rp", "none"),
        ("head", "none"),
        ("script", "none"),
        ("span", "inline"),
        ("li", "list-item"),
        ("tr", "table-row"),
        ("td", "table-cell"),
        ("ul", "block"),
        ("img", "inline"),
    ];
    let mut nodes = vec![node(None, "html", "", "")];
    nodes.extend(tags.iter().skip(1).map(|(t, _)| node(Some(0), t, "", "")));
    let tree = Tree::new(nodes);
    let mut s = styles(vec![ua]);
    for (i, (tag, display)) in tags.iter().enumerate() {
        let c = s.resolve(&tree, i as u32);
        assert_eq!(text(&c, "display"), *display, "{tag}");
    }
    // Автор выше агента.
    let author = sheet(Origin::Author, "p { display: inline }");
    let mut s = styles(vec![
        untra_style::load_user_agent_sheet(&[&path], &enabled).unwrap(),
        author,
    ]);
    let tree = Tree::new(vec![node(None, "html", "", ""), node(Some(0), "p", "", "")]);
    assert_eq!(text(&s.resolve(&tree, 1), "display"), "inline");
}

#[test]
fn user_agent_sheet_blink_feature_and_theme_sheets() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../third_party/chromium-data/third_party/blink/renderer/core/html/resources");
    let files = ["html.css", "input_multiple_fields.css", "linux.css"].map(|f| dir.join(f));
    let refs: Vec<&std::path::Path> = files.iter().map(|p| p.as_path()).collect();
    // Признаки 157 stable: `UnboundedElement` включён, `AppearanceBase` (experimental) — нет.
    let stable = |f: &str| f == "UnboundedElement" || f == "InputMultipleFieldsUI";
    let tree = Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "div", "", ""),
        node(Some(0), "area", "", ""),
    ]);
    let display = |en: &dyn Fn(&str) -> bool, i: u32| {
        let ua = untra_style::load_user_agent_sheet(&refs, en).unwrap();
        let mut s = styles(vec![ua]);
        text(&s.resolve(&tree, i), "display")
    };
    assert_eq!(display(&stable, 1), "block");
    // `HTMLAreaElementDisplayNone` — `@supports blink-feature()`.
    assert_eq!(display(&|f| f == "HTMLAreaElementDisplayNone", 2), "none");
    assert_eq!(display(&stable, 2), "inline");
}

#[test]
fn logical_properties_are_surrogates_of_physical() {
    let tree = Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "div", "a", ""),
        node(Some(0), "div", "b", ""),
        node(Some(0), "div", "c", ""),
    ]);
    let mut s = styles(vec![sheet(
        Origin::Author,
        ".a { margin-left: 5px; margin-inline-start: 10px; padding-inline: 7px 8px; inline-size: 100px }
         .b { margin-inline-start: 10px; margin-left: 5px; direction: rtl; padding-inline-start: 7px }
         .c { writing-mode: vertical-rl; margin-block-start: 3px; margin-inline-end: 4px; block-size: 9px }",
    )]);
    let a = s.resolve(&tree, 1);
    assert_eq!(text(&a, "margin-left"), "10px");
    assert_eq!(text(&a, "padding-left"), "7px");
    assert_eq!(text(&a, "padding-right"), "8px");
    assert_eq!(text(&a, "width"), "100px");
    let b = s.resolve(&tree, 2);
    assert_eq!(text(&b, "margin-left"), "5px");
    assert_eq!(text(&b, "margin-right"), "10px");
    assert_eq!(text(&b, "padding-right"), "7px");
    let c = s.resolve(&tree, 3);
    assert_eq!(text(&c, "margin-right"), "3px");
    assert_eq!(text(&c, "margin-bottom"), "4px");
    assert_eq!(text(&c, "width"), "9px");
}

/// Запускает проверку в потоке со стеком 2 МиБ: рекурсия без предела глубины упала бы.
fn small_stack(f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(f)
        .unwrap()
        .join()
        .unwrap();
}

/// Аудит 074 п.2: цепочка `--v0: var(--v1) … --v99999: 1px` разрешается итеративно (в Blink
/// предела глубины нет), не роняя процесс и независимо от порядка объявлений; циклы остаются
/// недействительными.
#[test]
fn custom_property_chain_is_resolved_iteratively() {
    small_stack(|| {
        for n in [1000, 100_000] {
            let mut css = String::from("div { width: var(--v0); ");
            for i in 0..n {
                css += &format!("--v{i}: var(--v{}); ", i + 1);
            }
            css += &format!("--v{n}: 1px }}");
            let t = tree();
            let mut st = styles(vec![sheet(Origin::Author, &css)]);
            assert_eq!(text(&st.resolve(&t, 1), "width"), "1px");
        }
        // Цикл через длинную цепочку: все её члены недействительны, зависимый берёт запасное.
        let mut css = String::from("div { width: var(--c, 2px); --c: var(--w0); ");
        for i in 0..5000 {
            css += &format!("--w{i}: var(--w{}); ", i + 1);
        }
        css += "--w5000: var(--c) }";
        let t = tree();
        let mut st = styles(vec![sheet(Origin::Author, &css)]);
        assert_eq!(text(&st.resolve(&t, 1), "width"), "2px");
    });
}

/// Аудит 074 п.3: слоёв больше 65535 не паникуют, неслойные правила остаются сверху; длинное
/// имя `a.a.….a` не рекурсивно.
#[test]
fn many_layers_do_not_overflow() {
    small_stack(|| {
        let mut css = "@layer{}".repeat(65_535);
        css += "@layer x{div{color:blue}} div{color:red}";
        let t = tree();
        let mut st = styles(vec![sheet(Origin::Author, &css)]);
        assert_eq!(text(&st.resolve(&t, 1), "color"), "rgb(255, 0, 0)");
        let name = vec!["a"; 100_000].join(".");
        let mut st = styles(vec![sheet(
            Origin::Author,
            &format!("@layer {name}; div{{color:red}}"),
        )]);
        assert_eq!(text(&st.resolve(&t, 1), "color"), "rgb(255, 0, 0)");
    });
}

/// Вложенные запасные значения `var(--a, var(--a, …))` не роняют процесс.
#[test]
fn nested_var_fallbacks_do_not_overflow_stack() {
    small_stack(|| {
        let n = 50_000;
        let css = format!(
            "div {{ width: {}1px{} }}",
            "var(--m, ".repeat(n),
            ")".repeat(n)
        );
        let t = tree();
        let mut st = styles(vec![sheet(Origin::Author, &css)]);
        let _ = st.resolve(&t, 1);
    });
}

/// Аудит 023 п.1: презентационные подсказки — между user и author; `revert` автора их сбрасывает.
#[test]
fn presentational_hints_level() {
    let mut t = tree();
    t.0[1].hints = Some(block(&[
        ("display", "none", false),
        ("margin-top", "4px", false),
    ]));
    t.0[2].hints = Some(block(&[("direction", "rtl", false)]));
    let mut st = styles(vec![sheet(Origin::UserAgent, "div { display: block }")]);
    // Подсказка выше UA.
    assert_eq!(text(&st.resolve(&t, 1), "display"), "none");
    assert_eq!(text(&st.resolve(&t, 2), "direction"), "rtl");
    // Любое авторское правило выше подсказки, даже с нулевой специфичностью.
    let mut st = styles(vec![sheet(
        Origin::Author,
        ":where(div) { display: flex } .nope { margin-top: 1px }",
    )]);
    assert_eq!(text(&st.resolve(&t, 1), "display"), "flex");
    assert_eq!(text(&st.resolve(&t, 1), "margin-top"), "4px");
    // И первое правило области, у которой свой счёт порядка.
    let mut st = styles(vec![
        sheet(Origin::UserAgent, "div { display: block }"),
        sheet(Origin::Author, "* { display: flex; margin-top: 1px }"),
    ]);
    assert_eq!(text(&st.resolve(&t, 1), "display"), "flex");
    assert_eq!(text(&st.resolve(&t, 1), "margin-top"), "1px");
    // И правило в слое, хотя обычно слой проигрывает объявлениям вне слоёв.
    let mut st = styles(vec![sheet(
        Origin::Author,
        "@layer a { div { display: flex } }",
    )]);
    assert_eq!(text(&st.resolve(&t, 1), "display"), "flex");
    // `revert` автора откатывает к уровню ниже подсказок: UA.
    let mut st = styles(vec![
        sheet(Origin::UserAgent, "div { display: block }"),
        sheet(Origin::Author, "div { display: revert }"),
    ]);
    assert_eq!(text(&st.resolve(&t, 1), "display"), "block");
    // Пользовательская таблица ниже подсказки.
    let mut st = styles(vec![sheet(Origin::User, "div { margin-top: 9px }")]);
    assert_eq!(text(&st.resolve(&t, 1), "margin-top"), "4px");
}

/// Аудит 006 п.1: процент `line-height` — от неусечённого размера шрифта (`ComputedSize()`).
#[test]
fn line_height_percent_uses_float_font_size() {
    let t = Tree::new(vec![node(None, "html", "", "")]);
    let mut st = styles(vec![sheet(
        Origin::Author,
        "html { font-size: 10pt; line-height: 150% }",
    )]);
    assert_eq!(text(&st.resolve(&t, 0), "line-height"), "20px");
}

/// Аудит 006 п.4: ширины линий — `ConvertBorderWidth` (ключевые слова, целые px).
#[test]
fn line_widths_are_clamped_to_integers() {
    let t = tree();
    let mut st = styles(vec![sheet(
        Origin::Author,
        "div { border: thin solid }
         p { border: 0.3em solid; border-bottom: thick solid; border-left: medium solid;
             border-right: 0 solid }",
    )]);
    let div = st.resolve(&t, 1);
    assert_eq!(text(&div, "border-top-width"), "1px");
    let p = st.resolve(&t, 2);
    assert_eq!(text(&p, "border-top-width"), "4px");
    assert_eq!(text(&p, "border-bottom-width"), "5px");
    assert_eq!(text(&p, "border-left-width"), "3px");
    assert_eq!(text(&p, "border-right-width"), "0px");
}

/// Аудит 023 п.3, п.7: блокификация `display` и `AdjustOverflow`, `display: contents` у
/// «распаковываемых» элементов, `float` вне потока.
#[test]
fn style_adjuster_display_and_overflow() {
    let t = Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "span", "a", ""),
        node(Some(0), "span", "b", ""),
        node(Some(0), "span", "c", ""),
        node(Some(0), "textarea", "", ""),
        node(Some(0), "div", "d", ""),
        node(Some(0), "input", "e", ""),
        node(Some(0), "span", "f", ""),
    ]);
    let mut st = styles(vec![sheet(
        Origin::Author,
        "html { display: inline }
         .a { position: absolute }
         .b { display: inline-flex; float: right }
         .c { float: left; position: fixed }
         .d { overflow-x: hidden } .e { display: contents }
         .f { display: contents; position: absolute }
         textarea { display: contents }",
    )]);
    st.set_features(|f| f == "SingleAxisScrollContainers");
    assert_eq!(text(&st.resolve(&t, 0), "display"), "block");
    assert_eq!(text(&st.resolve(&t, 1), "display"), "block");
    let b = st.resolve(&t, 2);
    assert_eq!(text(&b, "display"), "flex");
    assert_eq!(text(&b, "float"), "right");
    let c = st.resolve(&t, 3);
    assert_eq!(text(&c, "float"), "none");
    assert_eq!(text(&c, "display"), "block");
    let ta = st.resolve(&t, 4);
    assert_eq!(text(&ta, "overflow-x"), "auto");
    assert_eq!(text(&ta, "display"), "none");
    let d = st.resolve(&t, 5);
    assert_eq!(text(&d, "overflow-x"), "hidden");
    assert_eq!(text(&d, "overflow-y"), "auto");
    assert_eq!(text(&st.resolve(&t, 6), "display"), "none");
    assert_eq!(text(&st.resolve(&t, 7), "display"), "contents");
    let mut st = styles(vec![sheet(
        Origin::Author,
        "div { overflow-y: scroll; overflow-x: clip } p { display: table; overflow: auto }",
    )]);
    st.set_features(|f| f == "SingleAxisScrollContainers");
    let t = tree();
    assert_eq!(text(&st.resolve(&t, 1), "overflow-x"), "clip");
    assert_eq!(text(&st.resolve(&t, 2), "overflow-x"), "visible");
}

/// Аудит 057 п.3: именованные цвета и `transparent` вычисляются в `rgb()`/`rgba()`.
#[test]
fn named_colors_compute_to_rgb() {
    let t = tree();
    let mut st = styles(vec![sheet(
        Origin::Author,
        "div { color: red; background-color: transparent; border-top-color: rebeccapurple;
               border-left-color: currentcolor }",
    )]);
    let d = st.resolve(&t, 1);
    assert_eq!(text(&d, "color"), "rgb(255, 0, 0)");
    assert_eq!(text(&d, "background-color"), "rgba(0, 0, 0, 0)");
    assert_eq!(text(&d, "border-top-color"), "rgb(102, 51, 153)");
    assert_eq!(text(&d, "border-left-color"), "rgb(255, 0, 0)");
}

/// Аудит 074 п.1, п.4: огромное значение переменной подставляется многократно за миллисекунды,
/// а у потомков значения общие (копия набора — указатели).
#[test]
fn big_custom_property_substitution_is_cheap() {
    let mut css = String::from(":root, html { --a0: ");
    css += &"x".repeat(1 << 16);
    css += ";";
    for i in 1..=4 {
        css += &format!("--a{i}: var(--a{}) var(--a{}); ", i - 1, i - 1);
    }
    css += "} div { --b: var(--a0)";
    css += &" var(--a0)".repeat(16);
    css += "; --k: 1 } p { --k: 2 }";
    let t = tree();
    let mut st = styles(vec![sheet(Origin::Author, &css)]);
    let start = std::time::Instant::now();
    let div = st.resolve(&t, 1);
    let p = st.resolve(&t, 2);
    assert!(start.elapsed() < std::time::Duration::from_secs(1));
    assert_eq!(var(&div, "--k").as_deref(), Some("1"));
    assert_eq!(var(&p, "--k").as_deref(), Some("2"));
    assert_eq!(
        var(&p, "--a4").map(|s| s.len()),
        Some(16 * ((1 << 16) + 1) - 1)
    );
}

/// Аудит 074 п.5: повторы слов `class` не раздувают список кандидатов.
#[test]
fn repeated_class_words_collapse() {
    let many: &'static str = Box::leak("x ".repeat(100_000).into_boxed_str());
    let t = Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "div", many, ""),
    ]);
    let rules = ".x { margin-top: 3px }\n".repeat(1000);
    let mut st = styles(vec![sheet(Origin::Author, &rules)]);
    let start = std::time::Instant::now();
    assert_eq!(text(&st.resolve(&t, 1), "margin-top"), "3px");
    assert!(start.elapsed() < std::time::Duration::from_secs(1));
}

/// Замечания к аудиту: `img` с `display: contents` → `none` (style_adjuster.cc:545-549),
/// `textarea` с `display: none` без правки overflow, `math` у не-MathML, `float` только по
/// положительным значениям.
#[test]
fn style_adjuster_html_math_and_float() {
    let t = Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "img", "a", ""),
        node(Some(0), "textarea", "b", ""),
        node(Some(0), "div", "c", ""),
        node(Some(0), "div", "d", ""),
        node(Some(0), "div", "e", ""),
    ]);
    let mut st = styles(vec![sheet(
        Origin::Author,
        ".a { display: contents } .b { display: none; overflow: visible }
         .c { display: math; float: left } .d { display: math }
         .e { float: inline-end; display: inline-block }",
    )]);
    assert_eq!(text(&st.resolve(&t, 1), "display"), "none");
    let ta = st.resolve(&t, 2);
    assert_eq!(text(&ta, "display"), "none");
    assert_eq!(text(&ta, "overflow-x"), "visible");
    assert_eq!(text(&st.resolve(&t, 3), "display"), "block");
    assert_eq!(text(&st.resolve(&t, 4), "display"), "inline");
    assert_eq!(text(&st.resolve(&t, 5), "display"), "block");
}

/// `StyleAdjuster::AdjustStyleForDisplay`, `InlinifiesChildren`: ребёнок ruby в потоке — `float: none`
/// и `EquivalentInlineDisplay`. Значения — `getComputedStyle` Chrome 157 (CfT Linux).
#[test]
fn style_adjuster_inlinify() {
    let show = |s: &ComputedStyle| format!("{}/{}", text(s, "display"), text(s, "float"));
    // `display` ребёнка с `float: left` → вычисленные `display/float`.
    for case in [
        "inline = inline-block/none",
        "block = inline-block/none",
        "flow-root = inline-block/none",
        "inline-block = inline-block/none",
        "list-item = inline list-item/none",
        "inline list-item = inline list-item/none",
        "flow-root list-item = inline flow-root list-item/none",
        "inline flow-root list-item = inline flow-root list-item/none",
        "table = inline-table/none",
        "inline-table = inline-table/none",
        "table-cell = inline-block/none",
        "table-row = inline-block/none",
        "table-caption = inline-block/none",
        "flex = inline-flex/none",
        "inline-flex = inline-flex/none",
        "-webkit-flex = inline-flex/none",
        "-webkit-inline-flex = inline-flex/none",
        "grid = inline-grid/none",
        "inline-grid = inline-grid/none",
        "-webkit-box = -webkit-inline-box/none",
        "-webkit-inline-box = -webkit-inline-box/none",
        "math = inline-block/none",
        "block math = inline-block/none",
        "ruby = ruby/none",
        "block ruby = ruby/none",
        "ruby-text = inline-block/none",
        "contents = contents/none",
        "none = none/left",
    ] {
        let (display, want) = case.split_once(" = ").unwrap();
        let css = format!(
            ".r {{ display: ruby }} .t {{ display: ruby-text }} .l {{ float: left; display: {display} }}"
        );
        let t = Tree::new(vec![
            node(None, "html", "", ""),
            node(Some(0), "span", "r", ""),
            node(Some(1), "span", "l", ""),
            node(Some(1), "span", "t", ""),
            node(Some(3), "span", "l", ""),
        ]);
        let mut st = styles(vec![sheet(Origin::Author, &css)]);
        assert_eq!(show(&st.resolve(&t, 2)), want, "{display}");
        assert_eq!(show(&st.resolve(&t, 4)), want, "{display} в ruby-text");
    }
    // Слова с префиксом — и вне ruby; дети блокифицируются (Chrome 157: `block`).
    for (display, want) in [("-webkit-flex", "flex"), ("-webkit-inline-flex", "inline-flex")] {
        let t = Tree::new(vec![
            node(None, "html", "", ""),
            node(Some(0), "div", "f", ""),
            node(Some(1), "span", "", ""),
        ]);
        let css = format!(".f {{ display: {display} }}");
        let mut st = styles(vec![sheet(Origin::Author, &css)]);
        assert_eq!(text(&st.resolve(&t, 1), "display"), want);
        assert_eq!(text(&st.resolve(&t, 2), "display"), "block");
    }
    // Цепочка родителей (тег, `display`), последний — `float: left; display: block`.
    for (chain, want) in [
        (&[("ruby", "block ruby")][..], "inline-block/none"),
        (&[("ruby", "ruby"), ("span", "inline")], "inline-block/none"),
        (&[("ruby", "ruby"), ("span", "inline list-item")], "inline-block/none"),
        (&[("ruby", "ruby"), ("span", "contents"), ("span", "inline")], "inline-block/none"),
        (&[("ruby", "ruby"), ("span", "inline-block")], "block/left"),
        (&[("ruby", "ruby"), ("span", "inline-table")], "block/left"),
        (&[("ruby", "ruby"), ("span", "inline-flex")], "block/left"),
        (&[("ruby", "ruby"), ("fieldset", "inline")], "block/left"),
        (&[("ruby", "ruby"), ("fieldset", "contents")], "inline-block/none"),
        (&[("ruby", "contents")], "block/left"),
        (&[("span", "inline")], "block/left"),
        // Обёртка в тени: блочный слот `details`, `div` у `marquee`, окно выбора у `select`.
        (&[("ruby", "ruby"), ("details", "inline")], "block/left"),
        (&[("ruby", "ruby"), ("details", "contents")], "block/left"),
        (&[("ruby", "ruby"), ("details", "inline"), ("span", "contents")], "block/left"),
        (&[("ruby", "ruby"), ("details", "inline"), ("span", "inline")], "block/left"),
        (&[("ruby", "ruby"), ("details", "inline"), ("summary", "contents")], "inline-block/none"),
        (&[("ruby", "ruby"), ("details", "inline"), ("summary", "inline")], "inline-block/none"),
        (&[("ruby", "ruby"), ("marquee", "inline")], "block/left"),
        (&[("ruby", "ruby"), ("select", "inline")], "block/left"),
    ] {
        const CLASS: [&str; 3] = ["a", "b", "c"];
        let mut css = ".f { float: left; display: block }".to_string();
        let mut nodes = vec![node(None, "html", "", "")];
        for (i, (tag, display)) in chain.iter().enumerate() {
            css += &format!(".{} {{ display: {display} }}", CLASS[i]);
            nodes.push(node(Some(i as u32), tag, CLASS[i], ""));
        }
        let last = nodes.len() as u32;
        nodes.push(node(Some(last - 1), "i", "f", ""));
        let mut st = styles(vec![sheet(Origin::Author, &css)]);
        assert_eq!(show(&st.resolve(&Tree::new(nodes), last)), want, "{chain:?}");
    }
    // В слоте `summary` — только первый; элементы других пространств имён — обычные родители.
    let mut nodes = vec![node(None, "html", "", ""), node(Some(0), "ruby", "r", "")];
    nodes.push(node(Some(1), "details", "c", ""));
    nodes.extend(["i", "summary", "summary"].map(|tag| node(Some(2), tag, "f", "")));
    for tag in ["fieldset", "audio", "video", "details", "marquee", "select"] {
        let parent = nodes.len() as u32;
        nodes.push(Node { foreign: true, ..node(Some(1), tag, "c", "") });
        nodes.push(node(Some(parent), "i", "f", ""));
    }
    let count = nodes.len() as u32;
    let t = Tree::new(nodes);
    let mut st = styles(vec![sheet(
        Origin::Author,
        ".r { display: ruby } .c { display: inline } .f { float: left; display: block }",
    )]);
    let got: Vec<_> = [3, 4, 5].into_iter().chain((7..count).step_by(2)).map(|i| show(&st.resolve(&t, i))).collect();
    let mut want = vec!["block/left", "inline-block/none", "block/left"];
    want.extend(["inline-block/none"; 6]);
    assert_eq!(got, want);
    // Вне потока шаг не действует; `relative` и псевдоэлементы — как ребёнок в потоке.
    let t = Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "span", "r", ""),
        node(Some(1), "span", "abs", ""),
        node(Some(1), "span", "rel", ""),
    ]);
    let mut st = styles(vec![sheet(
        Origin::Author,
        ".r { display: ruby } .abs { position: absolute } .rel { position: relative }
         .abs, .rel { float: left } .r::before { content: 'x'; float: right }",
    )]);
    assert_eq!(show(&st.resolve(&t, 2)), "block/none");
    assert_eq!(show(&st.resolve(&t, 3)), "inline-block/none");
    assert_eq!(show(&st.resolve_pseudo(&t, 1, Pseudo::Before)), "inline-block/none");
}

/// Обёртка из тени — родитель раскладки: в flex/grid ребёнок `details` (кроме первого `summary`) и
/// `marquee` с `display: contents` остаётся строчным (Blink `LayoutParentStyle` по плоскому дереву).
#[test]
fn style_adjuster_shadow_block() {
    for display in ["flex", "inline-flex", "grid", "inline-grid"] {
        // 1 — контейнер, 2 — хозяин тени; `e` — ещё один `contents` внутри обёртки.
        for (tag, class, want) in [
            ("details", "c", ["block", "inline", "inline", "inline"]),
            ("marquee", "c", ["inline", "inline", "inline", "inline"]),
            ("div", "c", ["block", "block", "block", "block"]),
            ("details", "f", ["block", "inline", "inline", "inline"]),
        ] {
            let t = Tree::new(vec![
                node(None, "html", "", ""),
                node(Some(0), "div", "f", ""),
                node(Some(1), tag, class, ""),
                node(Some(2), "summary", "i", ""),
                node(Some(2), "summary", "i", ""),
                node(Some(2), "a", "i", ""),
                node(Some(2), "span", "c", ""),
                node(Some(6), "a", "i", ""),
            ]);
            let css = format!(
                ".f {{ display: {display} }} .c {{ display: contents }} .i {{ display: inline }}
                 .c::before {{ content: 'x' }}"
            );
            let mut st = styles(vec![sheet(Origin::Author, &css)]);
            let got = [3, 4, 5, 7].map(|i| text(&st.resolve(&t, i), "display"));
            assert_eq!(got, want, "{display}: {tag} .{class}");
            // `::before` хозяина — вне обёртки, у `contents` внутри неё — в обёртке.
            if class == "c" {
                assert_eq!(text(&st.resolve_pseudo(&t, 2, Pseudo::Before), "display"), "block");
            }
            assert_eq!(text(&st.resolve_pseudo(&t, 6, Pseudo::Before), "display"), want[3]);
        }
    }
    // `details` не из HTML — обычный родитель.
    let t = Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "div", "f", ""),
        Node { foreign: true, ..node(Some(1), "details", "c", "") },
        node(Some(2), "a", "", ""),
    ]);
    let css = ".f { display: flex } .c { display: contents }";
    let mut st = styles(vec![sheet(Origin::Author, css)]);
    assert_eq!(text(&st.resolve(&t, 3), "display"), "block");
}

/// Строчный элемент с `writing-mode`, отличным от родителя раскладки, — `inline-block`
/// (style_adjuster.cc:826), и в ruby его дети сохраняют `float`. Обёртка из тени наследует
/// `writing-mode` хозяина.
#[test]
fn style_adjuster_writing_mode() {
    let t = Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "ruby", "r", ""),
        node(Some(1), "span", "v", ""),
        node(Some(2), "i", "l", ""),
        node(Some(2), "i", "", ""),
        node(Some(2), "i", "h", ""),
        node(Some(1), "span", "c v", ""),
        node(Some(6), "i", "", ""),
        node(Some(0), "details", "c v", ""),
        node(Some(8), "i", "", ""),
    ]);
    let mut st = styles(vec![sheet(
        Origin::Author,
        ".r { display: ruby } .v { writing-mode: vertical-rl } .h { writing-mode: horizontal-tb }
         .l { float: left } .c { display: contents }",
    )]);
    let got = [2, 3, 4, 5, 7, 9].map(|i| text(&st.resolve(&t, i), "display"));
    assert_eq!(got, ["inline-block", "block", "inline", "inline-block", "inline-block", "inline"]);
    assert_eq!(text(&st.resolve(&t, 3), "float"), "left");
}

/// Верхние границы ширин линий и список `column-rule-width`.
#[test]
fn line_width_upper_bounds() {
    let t = tree();
    let mut st = styles(vec![sheet(
        Origin::Author,
        "div { border-top: 99999999999px solid }",
    )]);
    assert_eq!(
        text(&st.resolve(&t, 1), "border-top-width"),
        "3.35544e+07px"
    );
}

/// Свойства таблицы `css`: vertical-align, aspect-ratio, background-image, list-style-type,
/// `-webkit-*`, промежутки ячеек. Начальное, заданное (div) и унаследованное/сброшенное (p).
#[test]
fn style_props_initial_set_inherited() {
    let t = tree();
    let init = ComputedStyle::initial();
    for (p, v) in [
        ("vertical-align", "baseline"),
        ("aspect-ratio", "auto"),
        ("background-image", "none"),
        ("list-style-type", "disc"),
        ("-webkit-locale", "auto"),
        ("-webkit-user-modify", "read-only"),
        ("-webkit-user-drag", "auto"),
        ("-webkit-line-break", "auto"),
        ("-webkit-border-horizontal-spacing", "0px"),
        ("-webkit-border-vertical-spacing", "0px"),
    ] {
        assert_eq!(text(&init, p), v, "initial {p}");
    }
    let css =
        "div { vertical-align: 2em; aspect-ratio: auto 16 / 9; background-image: url(a/b.png);
        list-style-type: square; -webkit-locale: \"ru\"; -webkit-user-modify: read-write;
        -webkit-user-drag: element; -webkit-line-break: after-white-space;
        -webkit-border-horizontal-spacing: 3pt; -webkit-border-vertical-spacing: 1em }";
    let main = StyleSheet::with_imports(
        Origin::Author,
        "https://e.test/css/site.css",
        parse(css),
        &mut |_, _| None,
    );
    let mut st = styles(vec![main]);
    let div = st.resolve(&t, 1);
    for (p, v) in [
        ("vertical-align", "32px"),
        ("aspect-ratio", "auto 16 / 9"),
        ("background-image", "url(\"https://e.test/css/a/b.png\")"),
        ("list-style-type", "square"),
        ("-webkit-locale", "\"ru\""),
        ("-webkit-user-modify", "read-write"),
        ("-webkit-user-drag", "element"),
        ("-webkit-line-break", "after-white-space"),
        ("-webkit-border-horizontal-spacing", "4px"),
        ("-webkit-border-vertical-spacing", "16px"),
    ] {
        assert_eq!(text(&div, p), v, "set {p}");
    }
    let p = st.resolve(&t, 2);
    for (name, v) in [
        ("vertical-align", "baseline"),
        ("aspect-ratio", "auto"),
        ("background-image", "none"),
        ("-webkit-user-drag", "auto"),
    ] {
        assert_eq!(text(&p, name), v, "not inherited {name}");
    }
    for (name, v) in [
        ("list-style-type", "square"),
        ("-webkit-locale", "\"ru\""),
        ("-webkit-user-modify", "read-write"),
        ("-webkit-line-break", "after-white-space"),
        ("-webkit-border-horizontal-spacing", "4px"),
        ("-webkit-border-vertical-spacing", "16px"),
    ] {
        assert_eq!(text(&p, name), v, "inherited {name}");
    }
    // Без адреса таблицы `url()` остаётся как есть; проценты и ключевые слова — без изменений.
    let mut st = styles(vec![sheet(
        Origin::Author,
        "div { background-image: url(x.png); vertical-align: 50%; aspect-ratio: 2 }
         p { vertical-align: top; -webkit-locale: auto; list-style-type: \"x\" }",
    )]);
    let div = st.resolve(&t, 1);
    assert_eq!(text(&div, "background-image"), "url(\"x.png\")");
    assert_eq!(text(&div, "vertical-align"), "50%");
    assert_eq!(text(&div, "aspect-ratio"), "2 / 1");
    let p = st.resolve(&t, 2);
    assert_eq!(text(&p, "vertical-align"), "top");
    assert_eq!(text(&p, "-webkit-locale"), "auto");
    assert_eq!(text(&p, "list-style-type"), "\"x\"");
}

/// `background-image` в `getComputedStyle`: цвета остановок в rgb, длины в px, `currentcolor` —
/// значение `color`, `url()` — абсолютный от адреса таблицы.
#[test]
fn background_image_computed_gradients_and_urls() {
    let t = tree();
    let cases = [
        (
            "linear-gradient(red, blue)",
            "linear-gradient(rgb(255, 0, 0), rgb(0, 0, 255))",
        ),
        (
            "linear-gradient(to right, red 10%, #00ff00 2em, rgba(0,0,255,.5) calc(10px + 1em))",
            "linear-gradient(to right, rgb(255, 0, 0) 10%, rgb(0, 255, 0) 20px, rgba(0, 0, 255, 0.5) 20px)",
        ),
        (
            "linear-gradient(45deg, transparent, currentcolor)",
            "linear-gradient(45deg, rgba(0, 0, 0, 0), rgb(1, 2, 3))",
        ),
        (
            "repeating-linear-gradient(red 0 10px, blue 10px 20px)",
            "repeating-linear-gradient(rgb(255, 0, 0) 0px, rgb(255, 0, 0) 10px, rgb(0, 0, 255) 10px, rgb(0, 0, 255) 20px)",
        ),
        (
            "radial-gradient(ellipse 5em 3em at left top, red, blue)",
            "radial-gradient(50px 30px at 0% 0%, rgb(255, 0, 0), rgb(0, 0, 255))",
        ),
        (
            "repeating-radial-gradient(circle 2em at 10% 2em, red, blue)",
            "repeating-radial-gradient(20px at 10% 20px, rgb(255, 0, 0), rgb(0, 0, 255))",
        ),
        (
            "radial-gradient(at right 10px bottom 5%, red, blue)",
            "radial-gradient(at calc(100% - 10px) 95%, rgb(255, 0, 0), rgb(0, 0, 255))",
        ),
        (
            "radial-gradient(at bottom, red, blue)",
            "radial-gradient(at 50% 100%, rgb(255, 0, 0), rgb(0, 0, 255))",
        ),
        (
            "conic-gradient(from 0.25turn at right 2em top 10px, red, blue)",
            "conic-gradient(from 90deg at calc(100% - 20px) 10px, rgb(255, 0, 0), rgb(0, 0, 255))",
        ),
        (
            "linear-gradient(0.25turn, red, blue)",
            "linear-gradient(90deg, rgb(255, 0, 0), rgb(0, 0, 255))",
        ),
        (
            "linear-gradient(calc(1turn / 4), red, blue)",
            "linear-gradient(90deg, rgb(255, 0, 0), rgb(0, 0, 255))",
        ),
        (
            "conic-gradient(from 100grad, red 0.5turn, blue)",
            "conic-gradient(from 90deg, rgb(255, 0, 0) 180deg, rgb(0, 0, 255))",
        ),
        (
            "conic-gradient(from 10deg at 1em 2em, red, blue 50%)",
            "conic-gradient(from 10deg at 10px 20px, rgb(255, 0, 0), rgb(0, 0, 255) 50%)",
        ),
        (
            "repeating-conic-gradient(red 0 10%, blue 0 20%)",
            "repeating-conic-gradient(rgb(255, 0, 0) 0deg, rgb(255, 0, 0) 10%, rgb(0, 0, 255) 0deg, rgb(0, 0, 255) 20%)",
        ),
        (
            "linear-gradient(red calc(10% + 1em), blue)",
            "linear-gradient(rgb(255, 0, 0) calc(10% + 10px), rgb(0, 0, 255))",
        ),
        (
            "url(a/b.png), none, url(\"https://x.test/c.png\"), linear-gradient(red, blue)",
            "url(\"https://e.test/css/a/b.png\"), none, url(\"https://x.test/c.png\"), linear-gradient(rgb(255, 0, 0), rgb(0, 0, 255))",
        ),
    ];
    for (v, want) in cases {
        let main = StyleSheet::with_imports(
            Origin::Author,
            "https://e.test/css/site.css",
            parse(&format!(
                "div {{ font-size: 10px; color: rgb(1, 2, 3); background-image: {v} }}"
            )),
            &mut |_, _| None,
        );
        let mut st = styles(vec![main]);
        let d = st.resolve(&t, 1);
        assert_eq!(text(&d, "background-image"), want, "{v}");
    }
}

/// `:hover`, `:active`, `:focus`, `:focus-visible`, `:focus-within` — по состоянию из дерева,
/// и внутри `:is()`/`:-webkit-any()`; после `state_changed` стиль элемента и потомков
/// пересчитывается.
#[test]
fn user_state_pseudo_classes() {
    let mut t = Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "div", "a", ""),
        node(Some(1), "span", "b", ""),
        node(Some(0), "input", "f", ""),
    ]);
    let mut st = styles(vec![sheet(
        Origin::Author,
        ".a:hover { width: 1px } .a:hover .b { width: 2px } :is(.f:focus) { width: 3px }
         .f:focus-visible { height: 4px } .a:focus-within { height: 5px }
         :-webkit-any(.a:active) { margin-left: 6px }",
    )]);
    assert_eq!(text(&st.resolve(&t, 1), "width"), "auto");
    assert_eq!(text(&st.resolve(&t, 2), "width"), "auto");
    t.0[1].states = vec![UserState::Hover, UserState::Active, UserState::FocusWithin];
    // Без уведомления кэш держит прежний стиль.
    assert_eq!(text(&st.resolve(&t, 1), "width"), "auto");
    for s in [UserState::Hover, UserState::Active, UserState::FocusWithin] {
        st.state_changed(&t, 1, s);
    }
    let a = st.resolve(&t, 1);
    assert_eq!(text(&a, "width"), "1px");
    assert_eq!(text(&a, "height"), "5px");
    assert_eq!(text(&a, "margin-left"), "6px");
    assert_eq!(text(&st.resolve(&t, 2), "width"), "2px");
    t.0[3].states = vec![UserState::Focus, UserState::FocusVisible];
    st.state_changed(&t, 3, UserState::Focus);
    st.state_changed(&t, 3, UserState::FocusVisible);
    let f = st.resolve(&t, 3);
    assert_eq!(text(&f, "width"), "3px");
    assert_eq!(text(&f, "height"), "4px");
    t.0[1].states.clear();
    st.state_changed(&t, 1, UserState::Hover);
    assert_eq!(text(&st.resolve(&t, 2), "width"), "auto");
}

/// Смена состояния пересчитывает только затронутые стили (Blink `PseudoStateChanged` по наборам
/// инвалидации): элемент без признаков составного с состоянием — ничего; у субъекта — сам
/// элемент, его поддерево — только если стиль элемента изменился; у предка — поддерево.
/// Стили после — те же, что при полном пересчёте.
#[test]
fn user_state_recalcs_only_affected() {
    use untra_style::recalc_count_for_testing as recalcs;
    let mut t = Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "div", "a", ""),
        node(Some(1), "span", "b", ""),
        node(Some(1), "span", "", ""),
        node(Some(0), "div", "c", ""),
        node(Some(4), "span", "b", ""),
        node(Some(0), "p", "", ""),
    ]);
    let css = ".a:hover { width: 1px } .c:hover { width: auto } .c:hover .b { width: 2px } p:focus { color: red }";
    let mut st = styles(vec![sheet(Origin::Author, css)]);
    let all = |st: &mut Styles, t: &Tree| (0..7).map(|i| st.resolve(t, i)).collect::<Vec<_>>();
    let before = all(&mut st, &t);
    let (n, g) = (recalcs(), st.generation());
    // Корень и `p` не подходят составным с `:hover`.
    t.0[0].states = vec![UserState::Hover];
    t.0[6].states = vec![UserState::Hover];
    assert!(!st.state_changed(&t, 0, UserState::Hover));
    assert!(!st.state_changed(&t, 6, UserState::Hover));
    assert!(st.state_changed(&t, 6, UserState::Focus));
    t.0[6].states.clear();
    assert!(st.state_changed(&t, 6, UserState::Focus));
    let after = all(&mut st, &t);
    assert_eq!((recalcs() - n, st.generation() - g), (1, 0));
    assert!(before.iter().zip(&after).all(|(a, b)| Arc::ptr_eq(a, b)));
    // У субъекта: стиль изменился — пересчитаны элемент и его дети.
    t.0[1].states = vec![UserState::Hover];
    st.state_changed(&t, 1, UserState::Hover);
    let n = recalcs();
    let after = all(&mut st, &t);
    assert_eq!(recalcs() - n, 3);
    assert_eq!(text(&after[1], "width"), "1px");
    assert!(Arc::ptr_eq(&before[4], &after[4]));
    // У субъекта, стиль тот же; у предка — поддерево.
    t.0[4].states = vec![UserState::Hover];
    st.state_changed(&t, 4, UserState::Hover);
    let (n, g) = (recalcs(), st.generation());
    let after = all(&mut st, &t);
    assert_eq!(recalcs() - n, 2);
    assert_eq!(st.generation() - g, 1);
    assert!(Arc::ptr_eq(&before[4], &after[4]));
    assert_eq!(text(&after[5], "width"), "2px");
    // Полный пересчёт с тем же состоянием даёт те же стили.
    let mut full = styles(vec![sheet(Origin::Author, css)]);
    let want = all(&mut full, &t);
    assert!(want.iter().zip(&after).all(|(a, b)| **a == **b));
}

/// Состояние в аргументе `:is()`/`:not()`/`:-webkit-any()`: признаки составного, в котором стоит
/// псевдокласс, — условие и для элемента внутри (тот же элемент).
#[test]
fn user_state_in_nested_selector_keys() {
    let mut t = Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "div", "a", ""),
        node(Some(1), "input", "", ""),
        node(Some(1), "span", "", ""),
        node(Some(0), "p", "", ""),
    ]);
    let css = "input:-webkit-any(:focus, :hover) { width: 1px } .a:not(:hover) { width: 2px } \
        span:is(.y:hover) { width: 3px }";
    let mut st = styles(vec![sheet(Origin::Author, css)]);
    for i in 0..5 {
        st.resolve(&t, i);
    }
    for i in [0, 3, 4] {
        t.0[i].states = vec![UserState::Hover];
        assert!(!st.state_changed(&t, i as u32, UserState::Hover), "{i}");
    }
    for i in [1, 2] {
        t.0[i].states = vec![UserState::Hover];
        assert!(st.state_changed(&t, i as u32, UserState::Hover), "{i}");
    }
    assert_eq!(text(&st.resolve(&t, 1), "width"), "auto");
    assert_eq!(text(&st.resolve(&t, 2), "width"), "1px");
}

/// Состояние в селекторах псевдоэлементов (`#n:hover::before`, `.a:hover .b::after`): смена
/// состояния без изменения стиля хозяина даёт и снимает бокс псевдоэлемента, и `refresh` видит
/// это изменение; правило только для элемента (`.c:hover`) псевдоэлементы без правил не
/// пересчитывает.
#[test]
fn user_state_in_pseudo_element_rules() {
    use untra_style::recalc_count_for_testing as recalcs;
    let mut t = Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "div", "a", ""),
        node(Some(1), "span", "b", ""),
        node(Some(0), "div", "c", ""),
        node(Some(0), "div", "n", ""),
    ]);
    let css = ".n:hover::before { content: 'x' } .a:hover .b::after { content: 'y' } .c:hover { width: 1px }";
    let mut st = styles(vec![sheet(Origin::Author, css)]);
    let boxes = |st: &mut Styles, t: &Tree| {
        (0..5)
            .flat_map(|i| [Pseudo::Before, Pseudo::After].map(|p| st.pseudo_box(t, i, p).is_some()))
            .collect::<Vec<_>>()
    };
    let none = boxes(&mut st, &t);
    assert!(none.iter().all(|b| !b));
    st.baseline();
    assert_eq!(st.refresh(&t), StyleDifference::None);
    // `.c:hover`: пересчитан только элемент, стили псевдоэлементов без правил не нужны.
    t.0[3].states = vec![UserState::Hover];
    assert!(st.state_changed(&t, 3, UserState::Hover));
    let n = recalcs();
    assert_eq!(st.refresh(&t), StyleDifference::Layout);
    assert_eq!(recalcs() - n, 1);
    assert_eq!(boxes(&mut st, &t), none);
    // `.n:hover::before`: стиль хозяина тот же, бокс появился.
    t.0[4].states = vec![UserState::Hover];
    assert!(st.state_changed(&t, 4, UserState::Hover));
    assert_eq!(st.refresh(&t), StyleDifference::Layout);
    assert!(st.pseudo_box(&t, 4, Pseudo::Before).is_some());
    // `.a:hover .b::after`: у предка.
    t.0[1].states = vec![UserState::Hover];
    assert!(st.state_changed(&t, 1, UserState::Hover));
    assert_eq!(st.refresh(&t), StyleDifference::Layout);
    assert!(st.pseudo_box(&t, 2, Pseudo::After).is_some());
    // Снятие состояний снимает боксы.
    for i in [1, 4] {
        t.0[i].states.clear();
        assert!(st.state_changed(&t, i as u32, UserState::Hover));
    }
    assert_eq!(st.refresh(&t), StyleDifference::Layout);
    t.0[3].states.clear();
    assert!(st.state_changed(&t, 3, UserState::Hover));
    assert_eq!(boxes(&mut st, &t), none);
}

/// Вид различия после смены `:hover` (Blink `ComputedStyle::ComputeDifference`): цвет и
/// оформление текста — только отрисовка, ширина — раскладка; пересчитываются только сброшенный
/// элемент и его поддерево.
#[test]
fn refresh_reports_style_difference() {
    use untra_style::recalc_count_for_testing as recalcs;
    let mut t = Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "a", "c", ""),
        node(Some(1), "span", "", ""),
        node(Some(0), "a", "d", ""),
        node(Some(0), "a", "w", ""),
        node(Some(0), "div", "", ""),
    ]);
    let css = ".c:hover { color: red } .d:hover { text-decoration: underline } .w:hover { width: 10px }";
    let mut st = styles(vec![sheet(Origin::Author, css)]);
    for i in 0..6 {
        st.resolve(&t, i);
    }
    st.baseline();
    assert_eq!(st.refresh(&t), StyleDifference::None);
    for (i, want, n) in [(1, StyleDifference::Paint, 2), (3, StyleDifference::Paint, 1), (4, StyleDifference::Layout, 1)] {
        t.0[i].states = vec![UserState::Hover];
        assert!(st.state_changed(&t, i as u32, UserState::Hover), "{i}");
        let before = recalcs();
        assert_eq!(st.refresh(&t), want, "{i}");
        assert_eq!(recalcs() - before, n, "{i}");
        assert_eq!(st.refresh(&t), StyleDifference::None, "{i}");
    }
}

/// `opacity` (Blink `StyleDifference::opacity_changed`): по одну сторону от 1 — только отрисовка,
/// переход через 1 меняет контекст наложения — раскладка; то же у псевдоэлемента.
#[test]
fn opacity_difference_depends_on_stacking() {
    for sel in [".a", ".a::before"] {
        for (from, to, want) in [
            ("0.2", "0.8", StyleDifference::Paint),
            ("0", "0.5", StyleDifference::Paint),
            ("0.5", "0", StyleDifference::Paint),
            ("1", "0.5", StyleDifference::Layout),
            ("0.5", "1", StyleDifference::Layout),
            ("1", "0", StyleDifference::Layout),
            ("1", "2", StyleDifference::None),
            ("0.5; width: 1px", "0.4; width: 2px", StyleDifference::Layout),
        ] {
            let state = sel.replace(".a", ".a:hover");
            let css = format!("{sel} {{ content: 'x'; opacity: {from} }} {state} {{ opacity: {to} }}");
            let mut t = Tree::new(vec![node(None, "html", "", ""), node(Some(0), "div", "a", "")]);
            let mut st = styles(vec![sheet(Origin::Author, &css)]);
            for i in 0..2 {
                st.resolve(&t, i);
                st.pseudo_box(&t, i, Pseudo::Before);
            }
            st.baseline();
            t.0[1].states = vec![UserState::Hover];
            assert!(st.state_changed(&t, 1, UserState::Hover));
            assert_eq!(st.refresh(&t), want, "{sel}: {from} → {to}");
        }
    }
}

/// Первый авторский фон или цвет рамки — только отрисовка (признаки `HasAuthor*` Blink не сверяет).
#[test]
fn first_author_background_is_paint() {
    first_author_rules(&[
        ("div", "background-color: red", StyleDifference::Paint),
        ("div", "border-top-color: red", StyleDifference::Paint),
        ("div", "border-top-width: 5px", StyleDifference::Layout),
        // Фон снимает вид темы. У Blink смена `EffectiveAppearance` — раскладка и отрисовка
        // (`invalidate: ["layout", "paint"]`); у нас раскладка действующий вид не читает, только
        // заданный `appearance`, поэтому отрисовки достаточно.
        ("button", "background-color: red", StyleDifference::Paint),
        // У `input type=submit` со снятым видом возвращается авторская высота строки.
        ("input", "background-color: red", StyleDifference::Layout),
    ]);
}

/// Первое авторское скругление: вид `paint` у нас считается раскладкой (`PAINT_ONLY` в `diff.rs`), у
/// Blink это только отрисовка (`invalidate: ["border-radius", "paint"]`).
#[test]
fn first_author_radius_is_layout() {
    first_author_rules(&[("div", "border-top-left-radius: 5px", StyleDifference::Layout)]);
}

/// Элемент, правило `:hover` и различие от первого его применения.
fn first_author_rules(cases: &[(&'static str, &str, StyleDifference)]) {
    for &(local, rule, want) in cases {
        let css = format!(".a {{ line-height: 30px; appearance: auto }} .a:hover {{ {rule} }}");
        let mut t = Tree::new(vec![node(None, "html", "", ""), node(Some(0), local, "a", "")]);
        t.0[1].attrs = vec![("type", "submit")];
        let mut st = styles(vec![sheet(Origin::Author, &css)]);
        st.resolve(&t, 1);
        st.baseline();
        t.0[1].states = vec![UserState::Hover];
        assert!(st.state_changed(&t, 1, UserState::Hover), "{local}: {rule}");
        assert_eq!(st.refresh(&t), want, "{local}: {rule}");
    }
}

/// `Resize::ApplyValue`: `-internal-textarea-auto` листа UA и `auto` вычисляются в `both`.
#[test]
fn resize_auto_computes_to_both() {
    let ctx = Context {
        enabled: &|f| f == "CSSResizeAuto",
        ua_sheet: true,
        quirks: false,
    };
    let css = "div { resize: -internal-textarea-auto } p { resize: auto } b { resize: vertical }";
    let mut st = styles(vec![StyleSheet::new(Origin::UserAgent, Arc::new(parse_stylesheet(css, &ctx)))]);
    let t = Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "div", "", ""),
        node(Some(0), "p", "", ""),
        node(Some(0), "b", "", ""),
    ]);
    let got = [0, 1, 2, 3].map(|i| text(&st.resolve(&t, i), "resize"));
    assert_eq!(got, ["none", "both", "both", "vertical"]);
}

/// Псевдоэлемент, которому правил не подошло ни раньше, ни сейчас, различия не даёт, кто бы его ни
/// спросил до `refresh`; появление и исчезновение правил — раскладка.
#[test]
fn unmatched_pseudo_asked_before_refresh_changes_nothing() {
    for (state, want) in [
        (".a:hover { color: red }", StyleDifference::Paint),
        (".a:hover { opacity: .4 }", StyleDifference::Paint),
        (".a:hover::before { content: 'x' }", StyleDifference::Layout),
        (".b:not(:hover)::before { content: 'x' }", StyleDifference::Layout),
    ] {
        let css = format!(".a {{ opacity: .5 }} .c::before {{ content: 'x' }} {state}");
        let mut t = Tree::new(vec![node(None, "html", "", ""), node(Some(0), "div", "a b", "")]);
        let mut st = styles(vec![sheet(Origin::Author, &css)]);
        st.resolve(&t, 1);
        st.pseudo_matched(&t, 1, Pseudo::Before);
        st.baseline();
        t.0[1].states = vec![UserState::Hover];
        assert!(st.state_changed(&t, 1, UserState::Hover));
        st.pseudo_matched(&t, 1, Pseudo::Before);
        assert_eq!(st.refresh(&t), want, "{state}");
    }
}

/// Включённая полоса без уголка.
fn bar_state(part: ScrollbarPart, horizontal: bool) -> ScrollbarState {
    ScrollbarState { part, horizontal, enabled: true, corner: false }
}

/// Своя полоса прокрутки — от правила `::-webkit-scrollbar` без псевдоклассов; стиль оси — и от
/// правил с псевдоклассами, истинными для состояния полосы (здесь — включена, без уголка). Ожидания — Chrome 157 win64
/// (`crates/page/tests/it/custom_scrollbar.tsv`, случаи `sizes`, `states`, `standard`).
#[test]
fn scrollbar_parts_by_orientation() {
    const BASE: &str = "div::-webkit-scrollbar { width: 5px; height: 6px }";
    let cases = [
        ("", Some(("5px", "6px"))),
        ("div::-webkit-scrollbar:vertical { width: 9px }", Some(("9px", "6px"))),
        ("div::-webkit-scrollbar:horizontal { width: 9px; height: 13px }", Some(("5px", "13px"))),
        ("div::-webkit-scrollbar:enabled { width: 9px; height: 10px }", Some(("9px", "10px"))),
        ("div::-webkit-scrollbar:not(:horizontal) { width: 10px; height: 20px }", Some(("10px", "6px"))),
        ("div::-webkit-scrollbar:not(:is(:vertical)) { width: 10px; height: 20px }", Some(("10px", "20px"))),
        ("div::-webkit-scrollbar:is(:vertical) { width: 10px }", Some(("5px", "6px"))),
        ("div::-webkit-scrollbar:hover { width: 30px }", Some(("5px", "6px"))),
        ("div::-webkit-scrollbar-thumb { width: 30px }", Some(("5px", "6px"))),
        ("p::-webkit-scrollbar { width: 30px }", Some(("5px", "6px"))),
        ("div { scrollbar-width: thin }", None),
        ("div { scrollbar-color: red blue }", None),
        ("html { scrollbar-color: red blue }", None),
        ("div { scrollbar-width: auto; scrollbar-color: auto }", Some(("5px", "6px"))),
    ];
    let t = Tree::new(vec![node(None, "html", "", ""), node(Some(0), "div", "", "")]);
    let parts = |css: &str| {
        let mut st = styles(vec![sheet(Origin::Author, css)]);
        let mut part = |horizontal| st.scrollbar_part(&t, 1, bar_state(ScrollbarPart::Bar, horizontal));
        let (vertical, horizontal) = (part(false)?, part(true)?);
        Some((text(&vertical, "width"), text(&horizontal, "height")))
    };
    for (css, want) in cases {
        let want = want.map(|(w, h): (&str, &str)| (w.to_owned(), h.to_owned()));
        assert_eq!(parts(&format!("{BASE} {css}")), want, "{css}");
    }
    assert_eq!(parts("div::-webkit-scrollbar:vertical { width: 9px }"), None);
}

/// Псевдоклассы частей полосы (`SelectorChecker::CheckScrollbarPseudoClass`, selector_checker.cc:3667,
/// Chrome 157; кнопки у темы Windows и Linux есть — `NativeThemeHasButtons`, scrollbar_theme_aura.h:47) и
/// псевдоэлемент части (`PseudoForScrollbarPart`, custom_scrollbar.cc).
#[test]
fn scrollbar_parts_by_pseudo_class() {
    use ScrollbarPart as S;
    let buttons = [S::BackStart, S::BackEnd, S::ForwardStart, S::ForwardEnd];
    let pieces = [S::BackTrack, S::ForwardTrack];
    let cases: [(&str, &[S]); 17] = [
        ("-scrollbar", &[S::Bar]),
        ("-scrollbar-track", &[S::Track]),
        ("-scrollbar-thumb", &[S::Thumb]),
        ("-scrollbar-button", &buttons),
        ("-scrollbar-track-piece", &pieces),
        ("-scrollbar-button:decrement", &[S::BackStart, S::BackEnd]),
        ("-scrollbar-button:increment", &[S::ForwardStart, S::ForwardEnd]),
        ("-scrollbar-button:start", &[S::BackStart, S::ForwardStart]),
        ("-scrollbar-button:end", &[S::BackEnd, S::ForwardEnd]),
        ("-scrollbar-button:start:increment", &[S::ForwardStart]),
        ("-scrollbar-button:single-button", &[S::BackStart, S::ForwardEnd]),
        ("-scrollbar-button:double-button", &[]),
        ("-scrollbar-button:not(:single-button)", &[S::BackEnd, S::ForwardStart]),
        ("-scrollbar-track-piece:start", &[S::BackTrack]),
        ("-scrollbar-track-piece:increment", &[S::ForwardTrack]),
        ("-scrollbar-track-piece:single-button", &pieces),
        ("-scrollbar-track-piece:no-button", &[]),
    ];
    let t = Tree::new(vec![node(None, "html", "", ""), node(Some(0), "div", "", "")]);
    for (selector, want) in cases {
        let css = format!("::-webkit-scrollbar {{ width: 5px }} ::-webkit{selector} {{ color: red }}");
        let mut st = styles(vec![sheet(Origin::Author, &css)]);
        let mut red = |part| {
            let style = st.scrollbar_part(&t, 1, bar_state(part, false));
            style.is_some_and(|s| text(&s, "color") == "rgb(255, 0, 0)")
        };
        let got: Vec<S> = S::BAR.into_iter().filter(|&p| red(p)).collect();
        assert_eq!(got, want, "{selector}");
    }
}

/// Уголок и ручка: своя полоса им не нужна; `scrollbar-width` и `scrollbar-color` отменяют стиль
/// уголка, а ручки — нет (`UpdateScrollCornerStyle`, `UpdateResizerStyle`,
/// paint_layer_scrollable_area.cc:2233 и 2353, Chrome 157); псевдоклассы полосы ложны: `scrollbar_` —
/// `nullptr` (selector_checker.cc:3686).
#[test]
fn scrollbar_corner_and_resizer() {
    let cases = [
        ("", (true, true)),
        ("div { scrollbar-width: thin }", (false, true)),
        ("div { scrollbar-color: red blue }", (false, true)),
    ];
    let t = Tree::new(vec![node(None, "html", "", ""), node(Some(0), "div", "", "")]);
    for state in ["", ":vertical", ":enabled", ":corner-present"] {
        for (own, (corner, resizer)) in cases {
            let css = format!("::-webkit-scrollbar-corner{state}, ::-webkit-resizer{state} {{ color: red }} {own}");
            let mut st = styles(vec![sheet(Origin::Author, &css)]);
            let mut has = |part| st.scrollbar_part(&t, 1, ScrollbarState::apart(part)).is_some();
            let got = (has(ScrollbarPart::Corner), has(ScrollbarPart::Resizer));
            let plain = state.is_empty();
            assert_eq!(got, (plain && corner, plain && resizer), "{css}");
        }
    }
}

/// Псевдоклассы состояния: `:enabled`/`:disabled` и `:corner-present`. Ожидания — Chrome 157 win64
/// (`crates/page/tests/it/custom_scrollbar.tsv`, случаи `states-idle`, `states-overflow`).
#[test]
fn scrollbar_part_by_state() {
    /// Когда правило действует: (включена, уголок).
    type Acts = fn(bool, bool) -> bool;
    let t = Tree::new(vec![node(None, "html", "", ""), node(Some(0), "div", "", "")]);
    let cases: [(&str, Acts); 7] = [
        (":enabled", |on, _| on),
        (":disabled", |on, _| !on),
        (":not(:disabled)", |on, _| on),
        (":corner-present", |_, corner| corner),
        (":not(:corner-present)", |_, corner| !corner),
        (":disabled:corner-present", |on, corner| !on && corner),
        (":window-inactive", |_, _| false),
    ];
    for (state, acts) in cases {
        let css = format!("::-webkit-scrollbar {{ width: 5px }} ::-webkit-scrollbar{state} {{ width: 9px }}");
        let mut st = styles(vec![sheet(Origin::Author, &css)]);
        for (enabled, corner) in [(false, false), (false, true), (true, false), (true, true)] {
            for horizontal in [false, true] {
                let bar = ScrollbarState { part: ScrollbarPart::Bar, horizontal, enabled, corner };
                let part = st.scrollbar_part(&t, 1, bar).expect("своя полоса");
                let want = if acts(enabled, corner) { "9px" } else { "5px" };
                assert_eq!(text(&part, "width"), want, "{state} {bar:?}");
            }
        }
    }
}

/// Смена правил полосы на лету — раскладка, и когда своей полосы до этого не было.
#[test]
fn scrollbar_rules_change_layout() {
    const BARS: &str = "::-webkit-scrollbar { width: 5px }";
    let t = Tree::new(vec![node(None, "html", "", ""), node(Some(0), "div", "", "")]);
    const THUMB: &str = "::-webkit-scrollbar { width: 5px } ::-webkit-scrollbar-thumb { width: 6px }";
    let cases = [
        ("", BARS),
        (BARS, ""),
        (BARS, "::-webkit-scrollbar { width: 6px }"),
        // Отсутствие правил части и уголка раскладка тоже прочла.
        (BARS, THUMB),
        ("", "::-webkit-scrollbar-corner { color: red }"),
        ("", "::-webkit-resizer { color: red }"),
    ];
    for (before, after) in cases {
        let mut st = styles(vec![sheet(Origin::Author, before)]);
        st.resolve(&t, 1);
        st.scrollbar_part(&t, 1, bar_state(ScrollbarPart::Bar, false));
        st.baseline();
        st.set_sheets(&t, vec![sheet(Origin::Author, after)]);
        assert_eq!(st.refresh(&t), StyleDifference::Layout, "{before} -> {after}");
    }
}

/// Псевдоэлементу без подошедших правил стиль не вычисляется (Blink `HadNoMatchedProperties`), а
/// `getComputedStyle` его получает: наследованное — от хозяина, `content` — `none`.
#[test]
fn unmatched_pseudo_is_not_computed() {
    use untra_style::recalc_count_for_testing as recalcs;
    let t = Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "div", "a", ""),
        node(Some(0), "div", "b", ""),
    ]);
    let css = "div { color: red; width: 5px } .a::before { content: 'x' } .a::first-letter { color: blue }";
    let mut st = styles(vec![sheet(Origin::Author, css)]);
    st.resolve(&t, 1);
    st.resolve(&t, 2);
    let (n, g) = (recalcs(), st.generation());
    for p in [Pseudo::Before, Pseudo::FirstLetter] {
        assert!(st.pseudo_matched(&t, 2, p).is_none());
        assert!(st.pseudo_box(&t, 2, p).is_none());
    }
    assert_eq!((recalcs() - n, st.generation() - g), (0, 0));
    assert!(st.pseudo_box(&t, 1, Pseudo::Before).is_some());
    assert_eq!(recalcs() - n, 1);
    let read = |st: &mut Styles| {
        let s = st.resolve_pseudo(&t, 2, Pseudo::Before);
        ["content", "display", "color", "width"].map(|p| text(&s, p))
    };
    let want = ["none", "inline", "rgb(255, 0, 0)", "auto"];
    assert_eq!(read(&mut st), want);
    // Стиль для `getComputedStyle` подошедших правил не означает.
    assert!(st.pseudo_matched(&t, 2, Pseudo::Before).is_none());
    assert_eq!(read(&mut st), want);
}

/// Раскладке стиль `::before`/`::after` без `content` в подошедших правилах не вычисляется (Blink
/// `ElementRuleCollector::DidMatchRule`, element_rule_collector.cc:1384), запросу стиля — вычисляется
/// прежним. Строка: правила, есть ли бокс, вычислен ли стиль для раскладки.
#[test]
fn pseudo_box_needs_a_rule_with_content() {
    use untra_style::recalc_count_for_testing as recalcs;
    let cases = [
        ("color: red", false, false),
        ("all: unset; color: red", false, false),
        ("--content: 'x'; color: red", false, false),
        ("content: 'x'", true, true),
        ("content: ''", true, true),
        ("content: none", false, true),
        ("content: normal", false, true),
        ("content: var(--set)", true, true),
        ("content: var(--unset)", false, true),
        ("content: var(--unset, 'x')", true, true),
        ("content: inherit", false, true),
        ("content: initial", false, true),
        ("content: unset", false, true),
        ("content: revert", false, true),
        ("content: revert-layer", false, true),
        ("all: unset; content: 'x'", true, true),
    ];
    let more = [
        ("* { box-sizing: border-box } *::before { box-sizing: inherit } .a::before { content: 'x' }", true, true),
        (".a::before { content: 'x' } .a::before { color: red }", true, true),
        (".a::before { content: 'x' !important } .a::before { content: none }", true, true),
        (".a::before { content: 'x' } .a::before { content: none }", false, true),
        // `HasProperty(kContent)` сверяет точное имя: `all` за `content` не считается.
        (".a { content: 'h' } .a::before { all: inherit }", false, false),
        // `Content::ApplyInherit` значения не берёт (longhands_custom.cc:3235).
        (".a { content: 'h' } .a::before { content: inherit }", false, true),
        ("@layer l { .a::before { content: 'x' } } .a::before { color: red }", true, true),
        ("@layer l { .a::before { content: 'x' } } .a::before { content: revert-layer }", true, true),
        ("@layer l { .a::before { content: 'x' } } .a::before { content: revert }", false, true),
        ("@media (min-width: 1px) { .a::before { content: 'x' } }", true, true),
        ("@media (min-width: 9999px) { .a::before { content: 'x' } } .a::before { color: red }", false, false),
        ("@container (min-width: 1px) { .a::before { content: 'x' } }", true, true),
        // Условие `@container` бит `HasPseudoElementStyle` не отменяет (element_rule_collector.cc:686).
        ("@container (min-width: 9999px) { .a::before { content: 'x' } } .a::before { color: red }", false, true),
        (".a:hover::before { content: 'x' } .a::before { color: red }", false, false),
        (".b::before { content: 'x' } .a::before { color: red }", false, false),
        (".a::after { content: 'x' } .a::before { color: red }", false, false),
        // Прочим видам `content` для бокса не нужен.
        (".a::first-letter { color: red }", false, false),
    ];
    let cases = cases.map(|(d, b, c)| (format!(".a::before {{ {d} }}"), b, c));
    for (css, boxed, computed) in cases.into_iter().chain(more.map(|(s, b, c)| (s.to_owned(), b, c))) {
        let mut t = Tree::new(vec![node(None, "html", "", ""), node(Some(0), "div", "a", "")]);
        t.0[0].size = Some((400.0, 100.0));
        let css = format!("html {{ container-type: inline-size; --set: 's' }} {css}");
        let start = || {
            let mut st = styles(vec![sheet(Origin::Author, &css)]);
            st.set_media_env(env(800.0, "screen"));
            st.resolve(&t, 1);
            st
        };
        let mut st = start();
        let n = recalcs();
        assert_eq!(st.pseudo_box(&t, 1, Pseudo::Before).is_some(), boxed, "{css}");
        assert_eq!(recalcs() - n, u64::from(computed), "{css}");
        // Повторный вопрос раскладки ответа и цены не меняет, запрос стиля после него — прежний.
        assert_eq!(st.pseudo_box(&t, 1, Pseudo::Before).is_some(), boxed, "{css}");
        assert_eq!(recalcs() - n, u64::from(computed), "{css}");
        let mut asked = start();
        let (a, b) = (asked.pseudo_matched(&t, 1, Pseudo::Before), st.pseudo_matched(&t, 1, Pseudo::Before));
        assert_eq!(a, b, "{css}");
        assert_eq!(a.is_some(), computed, "{css}");
        assert_eq!(asked.pseudo_box(&t, 1, Pseudo::Before).is_some(), boxed, "{css}");
        // Вычисленный для запроса стиль вопрос раскладки не отбрасывает.
        let n = recalcs();
        assert_eq!(asked.pseudo_matched(&t, 1, Pseudo::Before), a, "{css}");
        assert_eq!(recalcs() - n, 0, "{css}");
        assert_eq!(asked.resolve_pseudo(&t, 1, Pseudo::Before), start().resolve_pseudo(&t, 1, Pseudo::Before), "{css}");
    }
    let t = Tree::new(vec![node(None, "html", "", ""), node(Some(0), "div", "a", "")]);
    let mut st = styles(vec![sheet(Origin::Author, ".a::first-letter { color: red } .a::first-line { color: red }")]);
    for p in [Pseudo::FirstLetter, Pseudo::FirstLine] {
        assert!(st.pseudo_box(&t, 1, p).is_some(), "{p:?}");
    }
}

/// `content` появляется и исчезает от класса, состояния, атрибута, соседей, контейнера и таблицы:
/// обновлённые стили дают те же боксы, что вычисленные заново, смена бокса — раскладка, кто бы ни
/// спросил стиль до этого; правила без `content` раскладки не требуют.
#[test]
fn content_rules_come_and_go() {
    use untra_style::recalc_count_for_testing as recalcs;
    let base = "html { container-type: inline-size }
        *, ::before, ::after { box-sizing: border-box }
        .x::before { content: 'x' } .y::before { color: red } .y .x::after { content: 'z' }
        .n::before { content: none } div:hover::after { content: 'h' } .c:hover::after { color: red }
        [title]::before { content: attr(title) } .f:first-child::before { content: 'f' }
        @container (min-width: 300px) { .q::after { content: 'q' } }";
    let sheets = |more: bool| {
        let mut v = vec![sheet(Origin::Author, base)];
        if more {
            v.push(sheet(Origin::Author, "p::before { content: 'p' } .y::after { width: 1px }"));
        }
        v
    };
    let kinds = [Pseudo::Before, Pseudo::After];
    let boxes = |st: &mut Styles, t: &Tree| -> Vec<Option<Arc<ComputedStyle>>> {
        (0..6).flat_map(|i| kinds.map(|p| (i, p))).map(|(i, p)| st.pseudo_box(t, i, p)).collect()
    };
    let classes = ["", "x", "y", "x y", "n", "x n", "f", "q", "c", "q y"];
    let (mut seed, mut appeared, mut gone, mut still) = (7u32, 0, 0, 0);
    let mut next = |n: usize| {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
        (seed >> 16) as usize % n
    };
    let mut t = Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "div", "", ""),
        node(Some(1), "p", "", ""),
        node(Some(1), "span", "", ""),
        node(Some(3), "p", "", ""),
        node(Some(0), "div", "", ""),
    ]);
    t.0[0].size = Some((100.0, 100.0));
    let mut more = false;
    let mut st = styles(sheets(more));
    st.set_media_env(env(800.0, "screen"));
    let mut was = boxes(&mut st, &t);
    st.baseline();
    for step in 0..600 {
        let i = 1 + next(5);
        match next(8) {
            0..4 => {
                t.0[i].class = classes[next(classes.len())];
                st.invalidate(i as u32, Change::Element);
            }
            4 => {
                t.0[i].states = if t.0[i].states.is_empty() { vec![UserState::Hover] } else { Vec::new() };
                st.state_changed(&t, i as u32, UserState::Hover);
            }
            5 => {
                t.0[i].attrs = if t.0[i].attrs.is_empty() { vec![("title", "t")] } else { Vec::new() };
                st.invalidate(i as u32, Change::Element);
            }
            6 => {
                t.0[0].size = Some((if t.0[0].size == Some((100.0, 100.0)) { 400.0 } else { 100.0 }, 100.0));
                st.containers_resized(&[0]);
            }
            _ => {
                more = !more;
                let kept = st.set_sheets(&t, sheets(more));
                assert!(kept);
            }
        }
        // Запросы стиля до пересчёта: `getComputedStyle`, загрузка ресурсов.
        for _ in 0..next(3) {
            let (i, p) = (next(6) as u32, kinds[next(2)]);
            if next(2) == 0 {
                st.pseudo_matched(&t, i, p);
            } else {
                st.resolve_pseudo(&t, i, p);
            }
        }
        let d = st.refresh(&t);
        let changed: Vec<u32> = st.changed().to_vec();
        let now = boxes(&mut st, &t);
        let mut fresh = styles(sheets(more));
        fresh.set_media_env(env(800.0, "screen"));
        assert_eq!(now, boxes(&mut fresh, &t), "шаг {step}");
        for (k, (a, b)) in was.iter().zip(&now).enumerate() {
            if a.is_some() != b.is_some() {
                assert_eq!(d, StyleDifference::Layout, "шаг {step}");
                assert!(changed.contains(&(k as u32 / 2)), "шаг {step}");
                *(if b.is_some() { &mut appeared } else { &mut gone }) += 1;
            }
        }
        still += usize::from(d == StyleDifference::None);
        for (i, p) in (0..6).flat_map(|i| kinds.map(|p| (i, p))) {
            if next(4) == 0 {
                assert_eq!(st.pseudo_matched(&t, i, p), fresh.pseudo_matched(&t, i, p), "шаг {step}");
                assert_eq!(st.resolve_pseudo(&t, i, p), fresh.resolve_pseudo(&t, i, p), "шаг {step}");
            }
        }
        was = now;
        st.baseline();
    }
    assert!(appeared > 50 && gone > 50 && still > 50, "тест вырожден: {appeared} {gone} {still}");

    // Правило без `content` сменило подошедшее: бокса не было и нет.
    let mut t = Tree::new(vec![node(None, "html", "", ""), node(Some(0), "div", "", "")]);
    let mut st = styles(vec![sheet(Origin::Author, ".y::before { width: 1px } .z::before { width: 2px }")]);
    st.pseudo_box(&t, 1, Pseudo::Before);
    for (asked, class) in [(true, "y"), (true, "z"), (true, ""), (false, "y"), (false, "")] {
        if asked {
            st.resolve_pseudo(&t, 1, Pseudo::Before);
        } else {
            st.pseudo_box(&t, 1, Pseudo::Before);
        }
        st.baseline();
        let bare = t.0[1].class.is_empty();
        t.0[1].class = class;
        st.invalidate(1, Change::Element);
        let (n, g) = (recalcs(), st.generation());
        assert_eq!(st.refresh(&t), StyleDifference::None, "{class}");
        assert!(st.changed().is_empty(), "{class}");
        // Пересчитан хозяин и стиль, который спросили без правил; поколение видит и стиль,
        // которого больше нет.
        assert_eq!(recalcs() - n, 1 + u64::from(bare), "{class}");
        assert!(st.generation() > g, "{class}");
        assert!(st.pseudo_matched(&t, 1, Pseudo::Before).is_none(), "{class}");
        if asked {
            let want = ["auto", "1px", "2px"][["", "y", "z"].iter().position(|c| *c == class).unwrap()];
            assert_eq!(text(&st.resolve_pseudo(&t, 1, Pseudo::Before), "width"), want);
            assert_eq!(st.refresh(&t), StyleDifference::None, "{class}");
        }
    }
    // Новый стиль спросили до пересчёта: раскладке он по-прежнему не виден.
    for class in ["y", "z"] {
        t.0[1].class = class;
        st.invalidate(1, Change::Element);
        st.resolve_pseudo(&t, 1, Pseudo::Before);
        assert_eq!(st.refresh(&t), StyleDifference::None, "{class}");
        assert!(st.changed().is_empty(), "{class}");
    }
}

/// Флаги селекторов, проверенных для правила без `content`, ставятся и без вычисления стиля:
/// `:has()` и `:first-child` находят хозяина.
#[test]
fn boxless_pseudo_keeps_selector_flags() {
    let t = Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "p", "", ""),
        node(Some(0), "div", "x", ""),
        node(Some(2), "span", "y", ""),
    ]);
    let start = |css: &str| {
        let mut st = styles(vec![sheet(Origin::Author, css)]);
        st.resolve(&t, 3);
        assert!(st.pseudo_box(&t, 2, Pseudo::Before).is_none());
        st
    };
    let mut st = start(".x:has(.y)::before { color: red }");
    assert_eq!(st.has_targets(&t, 4, &[3], &[]).iter().map(|a| a.0).collect::<Vec<_>>(), [2]);
    let st = start(".x:nth-child(2)::before { color: red }");
    assert!(!st.child_targets(&t, &[2], &[0], &[2, 2]).is_empty());
}

/// Элемент с теми же подошедшими правилами и равным наследуемым берёт готовый стиль
/// (`MatchedPropertiesCache`), а каждый иной вход каскада — нет. Значения `prop` — у элементов 3 и 4,
/// детей 1 и 2; `shared` — взят ли стиль элемента 4 готовым.
#[test]
fn shared_style_depends_on_every_input() {
    use untra_style::shared_count_for_testing as shared;
    let doc = |p1: &'static str, p2: &'static str, tags: [&'static str; 2]| {
        Tree::new(vec![
            node(None, "html", "", ""),
            node(Some(0), "div", p1, ""),
            node(Some(0), "div", p2, ""),
            node(Some(1), tags[0], "a", ""),
            node(Some(2), tags[1], "a", ""),
        ])
    };
    let span = ["span", "span"];
    let check = |t: &Tree, css: &str, prop: &str, want: [&str; 2], hit: bool| {
        let mut st = styles(vec![sheet(Origin::Author, css)]);
        st.set_media_env(env(800.0, "screen"));
        st.set_font_settings(FontSettings { default_fixed_font_size: 13, ..Default::default() });
        for i in 0..4 {
            st.resolve(t, i);
        }
        let n = shared();
        let s = st.resolve(t, 4);
        assert_eq!([text(&st.resolve(t, 3), prop), text(&s, prop)], want, "{css}");
        assert_eq!(shared() - n, u64::from(hit), "{css}");
    };
    let a = ".a { width: 2em } ";
    let with = |css: &str| format!("{a}{css}");

    // Родители разные, наследуемое равно (в том числе по значению).
    check(&doc("p", "q", span), &with(".q { height: 1px }"), "width", ["32px", "32px"], true);
    check(&doc("p", "q", span), &with(".p { color: red } .q { color: red }"), "color", ["rgb(255, 0, 0)"; 2], true);
    // Наследуемое свойство, размер шрифта, пользовательское свойство.
    check(
        &doc("p", "q", span),
        &with(".q { color: red }"),
        "color",
        ["rgb(0, 0, 0)", "rgb(255, 0, 0)"],
        false,
    );
    check(&doc("p", "q", span), &with(".q { font-size: 20px }"), "width", ["32px", "40px"], false);
    check(
        &doc("p", "q", span),
        ".a { width: var(--w) } .p { --w: 1px } .q { --w: 2px }",
        "width",
        ["1px", "2px"],
        false,
    );
    // Размер шрифта словом и числом: вычисленное равно, у `monospace` — нет.
    check(
        &doc("p", "q", span),
        ".a { font-family: monospace } .p { font-size: medium } .q { font-size: 16px }",
        "font-size",
        ["13px", "16px"],
        false,
    );
    // Явный `inherit` ненаследуемого: важно только взятое свойство.
    let own = ".a { width: inherit } .p { width: 1px } ";
    check(&doc("p", "q", span), &format!("{own}.q {{ width: 2px }}"), "width", ["1px", "2px"], false);
    check(&doc("p", "q", span), &format!("{own}.q {{ width: 1px; height: 3px }}"), "width", ["1px"; 2], true);
    // То же после подстановки.
    check(
        &doc("p", "q", span),
        ".a { width: var(--no, inherit) } .p { width: 1px } .q { width: 2px }",
        "width",
        ["1px", "2px"],
        false,
    );
    // Входы `StyleAdjuster`: блокификация, `writing-mode` родителя раскладки, `display: none` выше, тип.
    check(&doc("p", "q", span), &with(".q { display: flex }"), "display", ["inline", "block"], false);
    check(
        &doc("p", "q", span),
        ".a { writing-mode: vertical-rl } .q { writing-mode: vertical-rl; }",
        "display",
        ["inline-block", "inline"],
        false,
    );
    check(&doc("p", "q", span), &with(".q { display: none }"), "width", ["32px", "32px"], false);
    check(&doc("p", "p", ["span", "textarea"]), a, "overflow-x", ["visible", "auto"], false);
    check(&doc("p", "p", ["span", "br"]), ".a { display: contents }", "display", ["contents", "none"], false);
    // Другие правила.
    let mut t = doc("p", "p", span);
    t.0[4].class = "a b";
    check(&t, &with(".b { width: 5px }"), "width", ["32px", "5px"], false);
    // Атрибут `style`, подсказки, атрибут в `attr()`.
    let mut t = doc("p", "p", span);
    t.0[4].style = Some(block(&[("width", "7px", false)]));
    check(&t, a, "width", ["32px", "7px"], false);
    let mut t = doc("p", "p", span);
    t.0[4].hints = Some(block(&[("height", "7px", false)]));
    check(&t, a, "height", ["auto", "7px"], false);
    let mut t = doc("p", "p", span);
    t.0[3].attrs = vec![("data-w", "1")];
    t.0[4].attrs = vec![("data-w", "2")];
    check(&t, ".a { width: attr(data-w px) }", "width", ["1px", "2px"], false);
    // Единицы контейнера: стили родителей равны, размеры — нет.
    let mut t = doc("p", "p", span);
    t.0[1].size = Some((100.0, 10.0));
    t.0[2].size = Some((200.0, 10.0));
    check(&t, ".p { container-type: size } .a { width: 10cqw }", "width", ["10px", "20px"], false);
    // Условие `@container`: разные подошедшие правила.
    let css = ".p { container-type: size } .a { width: 1px } @container (width > 150px) { .a { width: 2px } }";
    check(&t, css, "width", ["1px", "2px"], false);
    // Направление письма: логическое свойство ложится на разные стороны.
    check(
        &doc("p", "q", span),
        ".a { margin-inline-start: 3px } .q { direction: rtl }",
        "margin-left",
        ["3px", "0px"],
        false,
    );
    // `writing-mode` родителя раскладки за `display: contents`: наследуемое равно.
    let mut t = doc("c", "c", span);
    t.0.extend([node(Some(0), "div", "v", ""), node(Some(0), "div", "", "")]);
    (t.0[1].parent, t.0[2].parent) = (Some(5), Some(6));
    let css = ".v { writing-mode: vertical-rl } .c { display: contents; writing-mode: horizontal-tb } .a { width: 1px }";
    check(&t, css, "display", ["inline-block", "inline"], false);
    // Пространство имён при том же имени.
    let mut t = doc("p", "p", ["math", "math"]);
    t.0[4].foreign = true;
    check(&t, ".a { display: math }", "display", ["inline", "math"], false);
    // Вид поля — по атрибуту.
    let mut t = doc("p", "p", ["input", "input"]);
    t.0[4].attrs = vec![("type", "checkbox")];
    check(&t, ".a { appearance: auto; padding-top: 3px }", "padding-top", ["3px", "0px"], false);
    // Близость корня `@scope`: те же правила в ином порядке.
    let mut t = doc("s1", "s2", span);
    t.0.extend([node(Some(0), "div", "s2", ""), node(Some(0), "div", "s1", "")]);
    (t.0[1].parent, t.0[2].parent) = (Some(5), Some(6));
    let css = "@scope (.s1) { .a { width: 1px } } @scope (.s2) { .a { width: 2px } }";
    check(&t, css, "width", ["1px", "2px"], false);
}

/// Входы, которые видны не в значениях, а в признаках стиля: адрес таблицы унаследованного `url()`,
/// признак `__qem` у взятого `inherit` поля.
#[test]
fn shared_style_keeps_marks_of_the_parent() {
    let t = Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "div", "p", ""),
        node(Some(0), "div", "q", ""),
        node(Some(1), "span", "a", ""),
        node(Some(2), "span", "a", ""),
    ]);
    let from = |url: &str, css: &str| StyleSheet::with_imports(Origin::Author, url, parse(css), &mut |_, _| None);
    let mut st = styles(vec![
        from("https://e.test/1.css", ".p { list-style-image: url(https://i.test/i.png) } .a { width: 1px }"),
        from("https://e.test/2.css", ".q { list-style-image: url(https://i.test/i.png) }"),
    ]);
    let base = [3, 4].map(|i| st.resolve(&t, i).url_base(PropertyId::ListStyleImage).map(str::to_owned));
    assert_eq!(base, ["https://e.test/1.css", "https://e.test/2.css"].map(|u| Some(u.to_owned())));

    let ua = Context { ua_sheet: true, ..CTX };
    let mut st = styles(vec![
        StyleSheet::new(Origin::UserAgent, Arc::new(parse_stylesheet(".p { margin-top: 1__qem }", &ua))),
        sheet(Origin::Author, ".q { margin-top: 1em } .a { margin-top: inherit }"),
    ]);
    let quirk = [3, 4].map(|i| {
        let s = st.resolve(&t, i);
        (text(&s, "margin-top"), s.margin_quirk(PropertyId::MarginTop))
    });
    assert_eq!(quirk, [("16px".to_owned(), true), ("16px".to_owned(), false)]);
}

/// Готовые стили не переживают смену среды: таблиц, размеров окна, шрифта корня, цвета ссылок.
#[test]
fn shared_styles_end_with_their_environment() {
    let t = Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "p", "a", ""),
        node(Some(0), "p", "a", ""),
    ]);
    let width = |st: &mut Styles, i: u32| text(&st.resolve(&t, i), "width");
    let first = parse(".a { width: 1px }");
    let author = |s: &Arc<untra_css::StyleSheet>| StyleSheet::new(Origin::Author, s.clone());
    let mut st = styles(vec![author(&first)]);
    assert_eq!(width(&mut st, 1), "1px");
    // Номера записей набора те же, правило — другое; элемент 2 ещё не вычислялся.
    st.set_sheets(&t, vec![author(&parse(".a { width: 2px }"))]);
    assert_eq!(width(&mut st, 2), "2px");

    let mut st = styles(vec![sheet(Origin::Author, ".a { width: 10vw }")]);
    assert_eq!(width(&mut st, 1), "80px");
    st.set_media(Media { viewport_width: 400.0, ..MEDIA });
    assert_eq!(width(&mut st, 2), "40px");

    let mut st = styles(vec![sheet(Origin::Author, ".a { color: -webkit-link }")]);
    let color = |st: &mut Styles, i: u32| text(&st.resolve(&t, i), "color");
    assert_eq!(color(&mut st, 1), "rgb(0, 0, 238)");
    let link = untra_css::Rgba { r: 255.0, g: 0.0, b: 0.0, a: 1.0 };
    st.set_link_colors(untra_style::LinkColors { link: Some(link), ..Default::default() });
    assert_eq!(color(&mut st, 2), "rgb(255, 0, 0)");

    // Цвета платформы: слово вычислено до них и после.
    let rgb = |r: f64| untra_css::Rgba { r, g: 0.0, b: 0.0, a: 1.0 };
    let ua = Context { ua_sheet: true, ..CTX };
    let css = parse_stylesheet(".a { color: -webkit-focus-ring-color }", &ua);
    let mut st = styles(vec![StyleSheet::new(Origin::UserAgent, Arc::new(css))]);
    st.set_focus_ring_color(rgb(1.0), rgb(1.0));
    assert_eq!(color(&mut st, 1), "rgb(1, 0, 0)");
    st.set_focus_ring_color(rgb(2.0), rgb(2.0));
    assert_eq!(color(&mut st, 2), "rgb(2, 0, 0)");
    let selection = |r| untra_style::SelectionColors { highlight: rgb(r), text: rgb(r) };
    let mut st = styles(vec![sheet(Origin::Author, ".a { color: highlight }")]);
    st.set_selection_colors(selection(1.0), selection(1.0));
    assert_eq!(color(&mut st, 1), "rgb(1, 0, 0)");
    st.set_selection_colors(selection(2.0), selection(2.0));
    assert_eq!(color(&mut st, 2), "rgb(2, 0, 0)");

    // Медиа-среда: набор правил собран заново, номера записей те же.
    let mut st = styles(vec![sheet(
        Origin::Author,
        "@media (min-width: 500px) { .a { width: 1px } } @media (max-width: 499px) { .a { width: 2px } }",
    )]);
    st.set_media_env(env(800.0, "screen"));
    assert_eq!(width(&mut st, 1), "1px");
    st.set_media_env(env(400.0, "screen"));
    assert_eq!(width(&mut st, 2), "2px");

    // База документа: `url()` зарегистрированного свойства из таблицы без адреса.
    let css = property("--u", "<url>", false, "url(i.png)") + ".a { --u: url(a.png) }";
    let mut st = styles(vec![sheet(Origin::Author, &css)]);
    st.set_document_base("http://t.test/x/");
    assert_eq!(var(&st.resolve(&t, 1), "--u").as_deref(), Some("url(\"http://t.test/x/a.png\")"));
    st.set_document_base("http://t.test/y/");
    assert_eq!(var(&st.resolve(&t, 2), "--u").as_deref(), Some("url(\"http://t.test/y/a.png\")"));

    // Метрики шрифта: другой поставщик и новая грань `@font-face`.
    let units = "ch ex lh".split(' ').map(|u| format!(".a {{ width: 2{u} }}"));
    for css in units {
        let metrics = |v: f64| {
            move |_: &ComputedStyle| Some(FontUnitMetrics { x_height: Some(v), zero_width: Some(v), cap_height: v, ideographic_width: Some(v), line_spacing: v })
        };
        let mut st = styles(vec![author(&parse(&css))]);
        st.set_font_metrics(metrics(10.0));
        assert_eq!(width(&mut st, 1), "20px", "{css}");
        st.set_font_metrics(metrics(7.0));
        assert_eq!(width(&mut st, 2), "14px", "{css}");
    }
    let mut st = styles(vec![author(&first)]);
    assert_eq!(width(&mut st, 1), "1px");
    let shared = untra_style::shared_count_for_testing;
    let (face, n) = (parse("@font-face { font-family: F; src: url(f.woff) }"), shared());
    assert!(!st.set_sheets(&t, vec![author(&first), author(&face)]), "грань сбрасывает все стили");
    assert_eq!(width(&mut st, 2), "1px");
    assert_eq!(shared(), n, "готовый стиль пережил смену граней");

    // Режим причуд: число без единицы после подстановки.
    let mut t = t;
    let mut st = styles(vec![sheet(Origin::Author, ".a { --w: 5; width: var(--w) }")]);
    t.1 = QuirksMode::Quirks;
    assert_eq!(text(&st.resolve(&t, 1), "width"), "5px");
    t.1 = QuirksMode::NoQuirks;
    assert_eq!(text(&st.resolve(&t, 2), "width"), "auto");
}

/// Интервалы, отступ и шаг табуляции в готовом стиле — те же, что при полном вычислении: у элемента и
/// его `::before`. Полное — в новом наборе, где другого элемента с теми же правилами ещё не было.
#[test]
fn shared_text_spacing_equals_full() {
    use untra_style::shared_count_for_testing as shared;
    let t = Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "div", "p", ""),
        node(Some(0), "div", "q", ""),
        node(Some(1), "span", "a", ""),
        node(Some(2), "span", "a", ""),
    ]);
    let props = ["letter-spacing", "word-spacing", "text-indent", "tab-size"];
    // Правила двух родителей и детей; взят ли стиль второго ребёнка готовым.
    let cases = [
        ("letter-spacing: 2px; word-spacing: 3px", "letter-spacing: 2px; word-spacing: 3px", "", true),
        ("text-indent: 1px hanging; tab-size: 2", "text-indent: 1px hanging; tab-size: 2", "", true),
        ("letter-spacing: 2px", "letter-spacing: 3px", "", false),
        ("letter-spacing: 2px", "letter-spacing: -2px", "word-spacing: 1px", false),
        ("word-spacing: 1px", "word-spacing: 2px", "letter-spacing: 1px", false),
        ("text-indent: 1px", "text-indent: 1px hanging", "", false),
        ("text-indent: 1px each-line", "text-indent: 1px hanging", "", false),
        ("text-indent: 10px", "text-indent: 10%", "tab-size: 3", false),
        ("tab-size: 2", "tab-size: 2px", "", false),
        // Свои значения перекрывают разное у родителей, но наследуемое всё равно другое.
        ("letter-spacing: 2px", "letter-spacing: 3px", "letter-spacing: 5px", false),
        ("font-size: 10px", "font-size: 20px", "letter-spacing: 0.1em; word-spacing: 1em", false),
        ("font-size: 10px", "font-size: 20px", "text-indent: 2em hanging; tab-size: calc(1px + 1em)", false),
        ("height: 1px", "height: 2px", "letter-spacing: 0.1em; text-indent: 2em; tab-size: 1em", true),
    ];
    for (p, q, a, hit) in cases {
        let css = format!(".p {{ {p} }} .q {{ {q} }} .a {{ width: 1px; {a} }} .a::before {{ content: 'x' }}");
        let new = || styles(vec![sheet(Origin::Author, &css)]);
        let mut st = new();
        for i in 0..4 {
            st.resolve(&t, i);
        }
        st.pseudo_box(&t, 3, Pseudo::Before).expect("бокс");
        let n = shared();
        let own = st.resolve(&t, 4);
        assert_eq!(shared() - n, u64::from(hit), "{css}");
        let before = st.pseudo_box(&t, 4, Pseudo::Before).expect("бокс");
        let mut full = new();
        let n = shared();
        let full_own = full.resolve(&t, 4);
        let full_before = full.pseudo_box(&t, 4, Pseudo::Before).expect("бокс");
        assert_eq!(shared() - n, 0, "{css}");
        for prop in props {
            assert_eq!(text(&own, prop), text(&full_own, prop), "{prop}: {css}");
            assert_eq!(text(&before, prop), text(&full_before, prop), "::before {prop}: {css}");
        }
        assert!(*own == *full_own && *before == *full_before, "{css}");
    }
}

/// Стиль корня (`rem`) и цвет `body` — входы, которых в стиле родителя не видно: их смена при
/// равном наследуемом готовый стиль не отдаёт.
#[test]
fn shared_style_reads_root_and_body() {
    let mut t = Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "body", "", ""),
        node(Some(1), "div", "p", ""),
        node(Some(1), "div", "p", ""),
        node(Some(2), "table", "", ""),
        node(Some(3), "table", "", ""),
        node(Some(2), "span", "a", ""),
        node(Some(3), "span", "a", ""),
    ]);
    let ua = Context { ua_sheet: true, ..CTX };
    let mut st = styles(vec![
        StyleSheet::new(Origin::UserAgent, Arc::new(parse_stylesheet("table { color: -internal-quirk-inherit }", &ua))),
        sheet(
            Origin::Author,
            ".p { font-size: 10px; line-height: 1; color: blue } .a { width: 2rem }
             .big { font-size: 20px } .red { color: red }",
        ),
    ]);
    let read = |st: &mut Styles, t: &Tree, i, p| text(&st.resolve(t, i), p);
    assert_eq!(read(&mut st, &t, 4, "color"), "rgb(0, 0, 0)");
    t.0[1].class = "red";
    st.invalidate(1, Change::Own);
    assert_eq!(read(&mut st, &t, 5, "color"), "rgb(255, 0, 0)");
    assert_eq!(read(&mut st, &t, 6, "width"), "32px");
    t.0[0].class = "big";
    st.invalidate(0, Change::Own);
    assert_eq!(read(&mut st, &t, 7, "width"), "40px");
}

/// `::before` и `::after` — по тем же входам, у каждого вида свой стиль.
#[test]
fn shared_pseudo_style() {
    use untra_style::shared_count_for_testing as shared;
    let t = Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "p", "a", ""),
        node(Some(0), "p", "a", ""),
        node(Some(0), "p", "a f", ""),
    ]);
    let css = ".a::before, .a::after { content: 'x'; width: 2em } .f { display: flex }";
    let mut st = styles(vec![sheet(Origin::Author, css)]);
    let first = st.pseudo_box(&t, 1, Pseudo::Before).expect("бокс");
    let n = shared();
    let second = st.pseudo_box(&t, 2, Pseudo::Before).expect("бокс");
    assert!(*first == *second);
    // Хозяин и его псевдоэлемент.
    assert_eq!(shared() - n, 2);
    let after = st.pseudo_box(&t, 2, Pseudo::After).expect("бокс");
    assert_eq!(text(&after, "width"), "32px");
    assert_eq!(shared() - n, 2);
    let item = st.pseudo_box(&t, 3, Pseudo::Before).expect("бокс");
    assert_eq!([text(&second, "display"), text(&item, "display")], ["inline", "block"]);

    // Поправка `::marker` читает хозяина.
    let css = ".a { display: list-item } .f { display: inline list-item } .a::marker { color: red }";
    let mut st = styles(vec![sheet(Origin::Author, css)]);
    let mut kind = |i| text(&st.resolve_pseudo(&t, i, Pseudo::Marker), "display");
    assert_eq!([kind(1), kind(3)], ["inline-block", "inline"]);
}

/// Условия, от которых правило псевдоэлемента перестаёт или начинает подходить: `:has()` (якорь
/// помечается и без совпадения), место среди соседей, `@container`.
#[test]
fn unmatched_pseudo_follows_its_conditions() {
    let doc = || {
        Tree::new(vec![
            node(None, "html", "", ""),
            node(Some(0), "p", "", ""),
            node(Some(0), "div", "x", ""),
            node(Some(2), "span", "", ""),
        ])
    };
    let start = |t: &Tree, css: &str| {
        let mut st = styles(vec![sheet(Origin::Author, css)]);
        st.set_media_env(env(800.0, "screen"));
        st.resolve(t, 3);
        assert!(st.pseudo_matched(t, 2, Pseudo::Before).is_none(), "{css}");
        st.baseline();
        st
    };
    let appears = |st: &mut Styles, t: &Tree| {
        let s = st.pseudo_matched(t, 2, Pseudo::Before).expect("правило подходит");
        assert_eq!(text(&s, "content"), "\"x\"");
        assert_eq!(st.refresh(t), StyleDifference::Layout);
    };

    let mut t = doc();
    let mut st = start(&t, ".x:has(.y)::before { content: 'x' }");
    t.0[3].class = "y";
    let anchors: Vec<u32> = st.has_targets(&t, 4, &[3], &[]).iter().map(|a| a.0).collect();
    assert_eq!(anchors, [2]);
    st.invalidate(2, Change::Element);
    appears(&mut st, &t);
    // И обратно: бокс исчезает.
    st.baseline();
    t.0[3].class = "";
    assert_eq!(st.has_targets(&t, 4, &[3], &[]).len(), 1);
    st.invalidate(2, Change::Element);
    let g = st.generation();
    assert!(st.pseudo_matched(&t, 2, Pseudo::Before).is_none());
    assert_eq!(st.generation() - g, 1);
    assert_eq!(st.refresh(&t), StyleDifference::Layout);

    // Первый ребёнок `p` удалён (здесь — соседи без него).
    let t = doc();
    let st = start(&t, ".x:first-child::before { content: 'x' }");
    assert!(!st.child_targets(&t, &[2], &[0], &[2, 2]).is_empty());

    let mut t = doc();
    t.0[0].size = Some((100.0, 100.0));
    let mut st = start(
        &t,
        "html { container-type: inline-size }
         @container (min-width: 300px) { .x::before { content: 'x' } }",
    );
    t.0[0].size = Some((400.0, 100.0));
    st.containers_resized(&[0]);
    appears(&mut st, &t);
}

/// Смена набора таблиц сбрасывает только элементы, с которыми совпали правила изменённых
/// таблиц (Blink `StyleEngine::ApplyRuleSetChanges`); `@font-face` — все.
#[test]
fn sheet_change_restyles_matched_elements() {
    use untra_style::recalc_count_for_testing as recalcs;
    let t = Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "div", "a", ""),
        node(Some(0), "p", "b", ""),
        node(Some(0), "span", "", ""),
        node(Some(0), "span", "", ""),
    ]);
    let (a, b) = (parse(".a { color: red }"), parse(".b { width: 7px } p::before { content: 'x' }"));
    let author = |s: &Arc<untra_css::StyleSheet>| StyleSheet::new(Origin::Author, s.clone());
    let mut st = styles(vec![author(&a)]);
    for i in 0..5 {
        st.resolve(&t, i);
    }
    st.baseline();
    let step = |st: &mut Styles, sheets: Vec<StyleSheet>, kept: bool, n: u64| {
        assert_eq!(st.set_sheets(&t, sheets), kept);
        let before = recalcs();
        st.refresh(&t);
        assert_eq!(recalcs() - before, n);
    };
    step(&mut st, vec![author(&a), author(&b)], true, 1);
    assert_eq!(text(&st.resolve(&t, 2), "width"), "7px");
    step(&mut st, vec![author(&b)], true, 1);
    assert_eq!(text(&st.resolve(&t, 1), "color"), "rgb(0, 0, 0)");
    step(&mut st, vec![author(&b)], true, 0);
    step(&mut st, vec![author(&b), sheet(Origin::Author, "@font-face { font-family: f; src: local(f) }")], false, 5);
}

/// Стиль, вычисленный впервые, различия не даёт (раскладка его не читала), прочитан он до сброса или
/// после; правила, впервые подошедшие псевдоэлементу, — раскладка, кто бы ни прочитал его первым.
#[test]
fn first_read_is_not_a_difference() {
    for sel in [".x::before", ".x::after"] {
        for read_before in [false, true] {
            let mut t = Tree::new(vec![
                node(None, "html", "", ""),
                node(Some(0), "a", "c", ""),
                node(Some(1), "span", "", ""),
                node(Some(0), "div", "", ""),
            ]);
            let mut st = styles(vec![sheet(Origin::Author, &format!(".c:hover {{ color: red }} {sel} {{ content: 'x' }}"))]);
            for i in [0, 1, 3] {
                st.resolve(&t, i);
                for p in [Pseudo::Before, Pseudo::After] {
                    assert_eq!(st.pseudo_box(&t, i, p), None);
                }
            }
            st.baseline();
            let read = |st: &mut Styles, t: &Tree| {
                st.resolve(t, 2);
                for p in [Pseudo::Before, Pseudo::After, Pseudo::Selection] {
                    st.resolve_pseudo(t, 2, p);
                    st.resolve_pseudo(t, 3, p);
                }
            };
            if read_before {
                read(&mut st, &t);
                assert_eq!(st.refresh(&t), StyleDifference::None, "{sel}");
                assert!(st.changed().is_empty(), "{sel}");
            }
            t.0[1].states = vec![UserState::Hover];
            assert!(st.state_changed(&t, 1, UserState::Hover));
            read(&mut st, &t);
            assert_eq!(st.refresh(&t), StyleDifference::Paint, "{sel}");
            assert!(!st.changed().contains(&3), "{sel}");
            st.baseline();

            t.0[3].class = "x";
            st.invalidate(3, Change::Own);
            read(&mut st, &t);
            assert_eq!(st.refresh(&t), StyleDifference::Layout, "{sel}");
            assert!(st.changed().contains(&3), "{sel}");
        }
    }
}

/// Внутри `display: none` боксов нет: смена стиля там — не различие, как и чтение; смена `display`
/// самого скрывающего элемента и показ поддерева — различие. Новый стиль при этом отдаётся.
#[test]
fn hidden_subtree_is_not_a_difference() {
    let mut t = Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "div", "hide", ""),
        node(Some(1), "p", "", ""),
        node(Some(2), "b", "", ""),
    ]);
    let css = ".hide { display: none } .w { width: 10px; color: red } .w::before { content: 'x' }";
    let mut st = styles(vec![sheet(Origin::Author, css)]);
    let read = |st: &mut Styles, t: &Tree| {
        for i in 0..4 {
            st.resolve(t, i);
            st.resolve_pseudo(t, i, Pseudo::Before);
        }
    };
    let mut step = |t: &mut Tree, idx: u32, class: &'static str| {
        read(&mut st, t);
        st.baseline();
        t.0[idx as usize].class = class;
        st.invalidate(idx, Change::Element);
        let diff = st.refresh(t);
        (diff, st.changed().contains(&2), text(&st.resolve(t, 2), "width"))
    };
    assert_eq!(step(&mut t, 2, "w"), (StyleDifference::None, false, "10px".into()));
    assert_eq!(step(&mut t, 3, "w"), (StyleDifference::None, false, "10px".into()));
    assert_eq!(step(&mut t, 1, ""), (StyleDifference::Layout, true, "10px".into()));
    assert_eq!(step(&mut t, 2, ""), (StyleDifference::Layout, true, "auto".into()));
    assert_eq!(step(&mut t, 1, "hide").0, StyleDifference::Layout);
}

/// Элементы со сменившимся стилем копятся до [`Styles::baseline`]: через чтения, `refresh` и
/// перенумерацию; вычисленный прежним стиль и псевдоэлемент без правил в список не входят.
#[test]
fn changed_elements_are_listed_until_baseline() {
    let mut t = Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "a", "c", ""),
        node(Some(1), "span", "", ""),
        node(Some(0), "p", "q", ""),
        node(Some(0), "div", "", ""),
    ]);
    let css = ".c:hover { color: red } .e { color: inherit } .q.x::before { content: 'x' }";
    let mut st = styles(vec![sheet(Origin::Author, css)]);
    let listed = |st: &Styles| {
        let mut l = st.changed().to_vec();
        l.sort_unstable();
        l.dedup();
        l
    };
    for i in 0..5 {
        st.resolve(&t, i);
    }
    assert_eq!(st.pseudo_box(&t, 3, Pseudo::Before), None);
    // Вычисленные впервые — не сменившиеся.
    assert!(st.changed().is_empty());
    st.baseline();
    assert!(st.changed().is_empty());

    // Цвет ссылки и унаследованный — у `span`; чтение раньше `refresh` ничего не теряет.
    t.0[1].states = vec![UserState::Hover];
    assert!(st.state_changed(&t, 1, UserState::Hover));
    st.resolve(&t, 1);
    assert_eq!(st.refresh(&t), StyleDifference::Paint);
    assert_eq!(st.refresh(&t), StyleDifference::None);
    assert_eq!(listed(&st), [1, 2]);

    // Равный прежнему стиль и `::before`, правила которого не подошли.
    t.0[3].class = "q e";
    st.invalidate(3, Change::Own);
    assert_eq!(st.refresh(&t), StyleDifference::None);
    assert_eq!(listed(&st), [1, 2]);

    // Вставка перед ссылкой, затем удаление `span`.
    t.0.insert(1, node(Some(0), "i", "", ""));
    t.0[3].parent = Some(2);
    st.remap(&[Some(0), None, Some(1), Some(2), Some(3), Some(4)]);
    assert_eq!(listed(&st), [2, 3]);
    t.0.remove(3);
    st.remap(&[Some(0), Some(1), Some(2), Some(4), Some(5)]);
    assert_eq!(listed(&st), [2]);

    // Псевдоэлемент — по хозяину.
    t.0[3].class = "q x";
    st.invalidate(3, Change::Own);
    assert_eq!(st.refresh(&t), StyleDifference::Layout);
    assert_eq!(listed(&st), [2, 3]);
    st.baseline();
    assert!(st.changed().is_empty());
}

/// Смена `display` и `content` создаёт бокс заново, прочего — нет (computed_style.cc:312).
#[test]
fn reattached_elements_are_listed_until_baseline() {
    let mut t = Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "div", "", ""),
        node(Some(0), "div", "", ""),
        node(Some(0), "div", "", ""),
    ]);
    let css = "div { display: block } .f { float: left; position: absolute; overflow: auto } .g { display: grid } .t::before { content: 'x' }";
    let mut st = styles(vec![sheet(Origin::Author, css)]);
    for i in 0..4 {
        st.resolve(&t, i);
    }
    // Первый стиль — не замена бокса.
    assert!(st.reattached().is_empty());
    let listed = |st: &Styles| {
        let mut l: Vec<u32> = st.reattached().iter().copied().collect();
        l.sort_unstable();
        l
    };
    st.baseline();
    for (i, class) in [(1, "f"), (2, "g"), (3, "t")] {
        t.0[i as usize].class = class;
        st.invalidate(i, Change::Own);
    }
    st.refresh(&t);
    assert_eq!(listed(&st), [2]);
    // Туда и обратно — два новых бокса.
    t.0[2].class = "";
    st.invalidate(2, Change::Own);
    st.refresh(&t);
    assert_eq!(listed(&st), [2]);
    st.remap(&[Some(0), Some(2), Some(1), Some(3)]);
    assert_eq!(listed(&st), [1]);
    st.baseline();
    assert!(st.reattached().is_empty());
}

/// `content: none` элемента: странице — `normal`, но бокс другой; потомку не достаётся, общий стиль с
/// `normal` не делит.
#[test]
fn content_none_is_another_box() {
    let mut t = Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "div", "n", ""),
        node(Some(0), "div", "m", ""),
        node(Some(0), "div", "n", ""),
        node(Some(1), "p", "", ""),
        node(Some(2), "p", "", ""),
        node(Some(0), "div", "", ""),
    ]);
    let mut st = styles(vec![sheet(Origin::Author, ".n { content: none } .m { content: normal }")]);
    let s: Vec<_> = (0..7).map(|i| st.resolve(&t, i)).collect();
    for (i, s) in s.iter().enumerate() {
        assert_eq!(text(s, "content"), "normal", "{i}");
    }
    assert!(s[1].same_box(&s[3]) && s[2].same_box(&s[6]) && s[4].same_box(&s[5]));
    for other in [2, 6] {
        assert!(!s[1].same_box(&s[other]) && *s[1] != *s[other] && !Arc::ptr_eq(&s[1], &s[other]));
    }
    st.baseline();
    for (class, to) in [("m", false), ("n", true), ("", false)] {
        t.0[1].class = class;
        st.invalidate(1, Change::Own);
        assert_eq!(st.refresh(&t), StyleDifference::Layout, "{class}");
        assert!(st.reattached().contains(&1), "{class}");
        assert_eq!(st.resolve(&t, 1).same_box(&s[1]), to, "{class}");
        st.baseline();
    }
}

/// Состояние у соседа (`.a:hover + p`) сбрасывает все стили: сосед не на цепочке предков.
#[test]
fn user_state_in_sibling_restyles_siblings() {
    let mut t = Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "div", "a", ""),
        node(Some(0), "p", "", ""),
    ]);
    let mut st = styles(vec![sheet(Origin::Author, ".a:hover + p { width: 7px }")]);
    assert_eq!(text(&st.resolve(&t, 2), "width"), "auto");
    t.0[1].states = vec![UserState::Hover];
    st.state_changed(&t, 1, UserState::Hover);
    assert_eq!(text(&st.resolve(&t, 2), "width"), "7px");
}

/// Особенность режима совместимости (quirks.md §3.6): `:hover`/`:active` без иного простого
/// селектора в составном не совпадают у не-ссылок.
#[test]
fn hover_quirk_in_quirks_mode() {
    let mut t = Tree(
        vec![node(None, "html", "", ""), node(Some(0), "div", "a", "")],
        QuirksMode::Quirks,
    );
    t.0[1].states = vec![UserState::Hover];
    let mut st = styles(vec![sheet(
        Origin::Author,
        ":hover { width: 1px } .a:hover { height: 2px }",
    )]);
    let a = st.resolve(&t, 1);
    assert_eq!(text(&a, "width"), "auto");
    assert_eq!(text(&a, "height"), "2px");
    t.1 = QuirksMode::NoQuirks;
    st.invalidate(0, Change::All);
    assert_eq!(text(&st.resolve(&t, 1), "width"), "1px");
}

/// `@scope`: корень, предел `to` (исключается с поддеревом), `:scope`, `&`; близость корня
/// решает раньше порядка, специфичность — раньше близости.
#[test]
fn scope_rules_and_proximity() {
    let t = Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "div", "a", ""),
        node(Some(1), "div", "b", ""),
        node(Some(2), "p", "", ""),
        node(Some(0), "div", "b", ""),
        node(Some(4), "div", "a", ""),
        node(Some(5), "p", "", ""),
        node(Some(0), "div", "card", ""),
        node(Some(7), "img", "", ""),
        node(Some(7), "div", "content", ""),
        node(Some(9), "img", "", ""),
    ]);
    let mut st = styles(vec![sheet(
        Origin::Author,
        "@scope (.b) { p { color: blue } }
         @scope (.a) { p { color: red } }
         p { color: green }
         div p { width: 1px }
         @scope (.a) { p { width: 2px } }
         @scope (.card) to (.content) {
           img { width: 10px }
           :scope { height: 3px }
           & > img { height: 4px }
           :scope img { margin-left: 5px }
         }",
    )]);
    assert_eq!(text(&st.resolve(&t, 3), "color"), "rgb(0, 0, 255)");
    assert_eq!(text(&st.resolve(&t, 6), "color"), "rgb(255, 0, 0)");
    // Специфичность `div p` выше `p` в области (`:where(:scope) p`).
    assert_eq!(text(&st.resolve(&t, 3), "width"), "1px");
    assert_eq!(text(&st.resolve(&t, 7), "height"), "3px");
    let img = st.resolve(&t, 8);
    assert_eq!(text(&img, "width"), "10px");
    assert_eq!(text(&img, "height"), "4px");
    assert_eq!(text(&img, "margin-left"), "5px");
    let limited = st.resolve(&t, 10);
    assert_eq!(text(&limited, "width"), "auto");
    assert_eq!(text(&limited, "margin-left"), "0px");
}

/// `@scope` без `<scope-start>`: корень — родитель владельца таблицы.
#[test]
fn implicit_scope_root_is_owner_parent() {
    let t = Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "div", "", ""),
        node(Some(1), "p", "", ""),
        node(Some(0), "p", "", ""),
    ]);
    let mut st = styles(vec![
        sheet(
            Origin::Author,
            "@scope { p { width: 1px } :scope { height: 2px } }",
        )
        .with_owner_parent(Some(1)),
    ]);
    assert_eq!(text(&st.resolve(&t, 1), "height"), "2px");
    assert_eq!(text(&st.resolve(&t, 2), "width"), "1px");
    assert_eq!(text(&st.resolve(&t, 3), "width"), "auto");
    assert_eq!(text(&st.resolve(&t, 0), "height"), "auto");
}

/// `@namespace`: `svg|foreignObject .x` проходит фильтр предков (`selectors` кладёт URI в хеши
/// предков) и совпадает только под элементом SVG.
#[test]
fn namespace_prefix_through_ancestor_filter() {
    let t = Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "foreignObject", "", ""),
        node(Some(1), "div", "x", ""),
        node(Some(0), "div", "", ""),
        node(Some(3), "div", "x", ""),
    ]);
    let mut st = styles(vec![sheet(
        Origin::Author,
        &format!("@namespace svg url({SVG}); svg|foreignObject .x {{ width: 1px }}"),
    )]);
    assert_eq!(text(&st.resolve(&t, 2), "width"), "1px");
    assert_eq!(text(&st.resolve(&t, 4), "width"), "auto");
}

/// Смена листа на лист с новым `@namespace` после обхода: фильтр предков не отказывает правилу
/// с только что объявленным пространством.
#[test]
fn sheet_change_with_new_namespace_after_traversal() {
    let t = Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "foreignObject", "", ""),
        node(Some(1), "div", "x", ""),
    ]);
    let mut st = styles(vec![sheet(Origin::Author, ".x { height: 2px }")]);
    for i in 0..3 {
        st.resolve(&t, i);
    }
    st.baseline();
    let next = sheet(
        Origin::Author,
        &format!("@namespace s url({SVG}); s|foreignObject .x {{ width: 3px }}"),
    );
    assert!(st.set_sheets(&t, vec![next]));
    st.refresh(&t);
    let x = st.resolve(&t, 2);
    assert_eq!(text(&x, "width"), "3px");
    assert_eq!(text(&x, "height"), "auto");
}

/// `[ns|attr]`, `[*|attr]`, `[|attr]` и `[attr]` (без пространства, в том числе при пространстве
/// по умолчанию: оно к атрибутам не применяется).
#[test]
fn namespaced_attribute_selectors() {
    let mut a = node(Some(0), "div", "", "");
    a.attrs = vec![("a", "1")];
    let t = Tree::new(vec![node(None, "html", "", ""), a]);
    let mut st = styles(vec![sheet(
        Origin::Author,
        &format!(
            "@namespace url({XHTML}); @namespace x url(http://example.test/x);
             [x|a] {{ width: 1px }} [*|a] {{ height: 2px }} [|a] {{ margin-top: 3px }}
             [a] {{ padding-top: 4px }}"
        ),
    )]);
    let el = st.resolve(&t, 1);
    assert_eq!(text(&el, "width"), "auto");
    assert_eq!(text(&el, "height"), "2px");
    assert_eq!(text(&el, "margin-top"), "3px");
    assert_eq!(text(&el, "padding-top"), "4px");
}

/// `@scope` в листе с `@namespace`: селектор с `:scope` без приставки `& ` разбирается заново с
/// картой листа — префикс разрешается, пространство по умолчанию остаётся у типового селектора.
#[test]
fn scope_body_with_namespaces() {
    let t = Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "div", "a", ""),
        node(Some(1), "foreignObject", "", ""),
        node(Some(0), "foreignObject", "", ""),
    ]);
    let mut st = styles(vec![sheet(
        Origin::Author,
        &format!("@namespace svg url({SVG}); @scope (.a) {{ :scope svg|foreignObject {{ width: 1px }} }}"),
    )]);
    assert_eq!(text(&st.resolve(&t, 2), "width"), "1px");
    assert_eq!(text(&st.resolve(&t, 3), "width"), "auto");
    // Пространство по умолчанию — SVG: `div` (HTML) в области не совпадает.
    let t = Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "clipPath", "a", ""),
        node(Some(1), "div", "", ""),
        node(Some(1), "foreignObject", "", ""),
    ]);
    let mut st = styles(vec![sheet(
        Origin::Author,
        &format!(
            "@namespace url({SVG});
             @scope (.a) {{ :scope div {{ height: 2px }} :scope foreignObject {{ width: 1px }} }}"
        ),
    )]);
    assert_eq!(text(&st.resolve(&t, 2), "height"), "auto");
    assert_eq!(text(&st.resolve(&t, 3), "width"), "1px");
}

/// `@container`: контейнер — ближайший предок нужного типа и имени; размер — из дерева после
/// раскладки, `style()` — по вычисленным пользовательским свойствам контейнера.
#[test]
fn container_queries() {
    let mut t = Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "div", "c", ""),
        node(Some(1), "span", "x", ""),
    ]);
    t.0[1].size = Some((400.0, 100.0));
    let mut st = styles(vec![sheet(
        Origin::Author,
        ".c { container-type: inline-size; container-name: card; --t: big; --n: 2 }
         @container (min-width: 300px) { .x { width: 1px } }
         @container card (max-width: 200px) { .x { height: 2px } }
         @container style(--t: big) { .x { margin-left: 3px } }
         @container nope (min-width: 1px) { .x { margin-right: 4px } }
         @container (min-height: 1px) { .x { margin-top: 5px } }
         @container card (inline-size > 25em) { .x { margin-bottom: 6px } }
         @container style(--n: var(--two)) { .x { padding-left: 7px } }
         @container style(--t) and (width > 1px) { @container card style(not (--t: small)) {
           .x { padding-right: 8px } } }
         @container card { .x { padding-top: 9px } }",
    )]);
    st.set_media_env(env(800.0, "screen"));
    let x = st.resolve(&t, 2);
    assert_eq!(text(&x, "width"), "1px");
    assert_eq!(text(&x, "height"), "auto");
    assert_eq!(text(&x, "margin-left"), "3px");
    assert_eq!(text(&x, "margin-right"), "0px");
    // `inline-size` не даёт контейнера для высоты.
    assert_eq!(text(&x, "margin-top"), "0px");
    // 25em шрифта контейнера (16px) = 400px — не больше.
    assert_eq!(text(&x, "margin-bottom"), "0px");
    // `var(--two)` не задан: запрос недействителен.
    assert_eq!(text(&x, "padding-left"), "0px");
    assert_eq!(text(&x, "padding-right"), "8px");
    assert_eq!(text(&x, "padding-top"), "9px");
    // Размер неизвестен (до раскладки): признаки размера ложны.
    t.0[1].size = None;
    st.invalidate(0, Change::All);
    let x = st.resolve(&t, 2);
    assert_eq!(text(&x, "width"), "auto");
    assert_eq!(text(&x, "margin-left"), "3px");
}

/// `cq*`: по каждой физической оси — ближайший предок, чей `container-type` её покрывает и чей
/// размер известен; нет такого — окно. Смена размера сбрасывает только стили с этими единицами.
#[test]
fn container_units() {
    let mut t = Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "div", "o", ""),
        node(Some(1), "div", "i", ""),
        node(Some(2), "p", "", ""),
        node(Some(2), "b", "", ""),
        node(Some(0), "p", "", ""),
    ]);
    let mut st = styles(vec![sheet(
        Origin::Author,
        ".o { container-type: size } .i { container-type: inline-size } b { width: 5px }
         p { width: 10cqw; height: 10cqh; margin-left: 10cqi; margin-top: 10cqb; padding-left: 10cqmin;
             padding-right: calc(10cqmax + 1px) }",
    )]);
    let props = ["width", "height", "margin-left", "margin-top", "padding-left", "padding-right"];
    let read = |st: &mut Styles, t: &Tree, idx| {
        let s = st.resolve(t, idx);
        props.map(|p| text(&s, p)).join(" ")
    };
    // Вне контейнеров — окно; признак потребности в размерах не ставится.
    assert_eq!(read(&mut st, &t, 5), "80px 60px 80px 60px 60px 81px");
    assert!(!st.container_units());
    // Размеров ещё нет — тоже окно, но они нужны.
    assert_eq!(read(&mut st, &t, 3), "80px 60px 80px 60px 60px 81px");
    assert!(st.container_units());
    t.0[1].size = Some((500.0, 400.0));
    st.containers_resized(&[1]);
    assert_eq!(read(&mut st, &t, 3), "50px 40px 50px 40px 40px 51px");
    t.0[2].size = Some((300.0, 90.0));
    st.containers_resized(&[2]);
    assert_eq!(read(&mut st, &t, 3), "30px 40px 30px 40px 30px 41px");
    // Письмо самого элемента меняет местами `cqi` и `cqb`.
    t.0[3].style = Some(block(&[("writing-mode", "vertical-rl", false)]));
    st.invalidate(3, Change::Element);
    assert_eq!(read(&mut st, &t, 3), "30px 40px 40px 30px 30px 41px");
    // Стиль без единиц контейнеров от их размера не зависит.
    let b = st.resolve(&t, 4);
    t.0[2].size = Some((100.0, 90.0));
    st.containers_resized(&[2]);
    assert!(Arc::ptr_eq(&b, &st.resolve(&t, 4)));
    assert_eq!(read(&mut st, &t, 3), "10px 40px 40px 10px 10px 41px");
}

/// Начальное `font-family` — стандартное семейство из профиля; родовое имя — словом.
#[test]
fn standard_font_family_from_profile() {
    let t = tree();
    let mut st = styles(vec![sheet(Origin::Author, "p { font-family: monospace }")]);
    assert_eq!(
        computed_text(&st.resolve(&t, 1), PropertyId::FontFamily, None),
        None
    );
    st.set_standard_font_family(Some("Times New Roman"));
    assert_eq!(
        text(&st.resolve(&t, 0), "font-family"),
        "\"Times New Roman\""
    );
    assert_eq!(
        text(&st.resolve(&t, 1), "font-family"),
        "\"Times New Roman\""
    );
    assert_eq!(text(&st.resolve(&t, 2), "font-family"), "monospace");
    st.set_standard_font_family(Some("serif"));
    assert_eq!(text(&st.resolve(&t, 1), "font-family"), "serif");
}

/// `ex`, `ch`, `cap`, `ic` и корневые — по метрикам первичного шрифта от поставщика
/// (css_to_length_conversion_data.cc:95–189): `ex` у шрифта без высоты x — `0.5em`, `ic` без
/// глифа — `1em`; в `font-size` — метрики шрифта родителя. Без поставщика — `0.5em`.
#[test]
fn font_relative_units_from_font_metrics() {
    let t = tree();
    let mut st = styles(vec![sheet(
        Origin::Author,
        "html { font-size: 20px } \
         div { font-family: Wide; font-size: 16px; width: 2ex; height: 1ch; margin-left: 1cap; \
               margin-right: 1ic; margin-top: 1rex; margin-bottom: 1ric; padding-top: 1rch } \
         p { font-size: 1ex; width: 1ex }",
    )]);
    assert_eq!(text(&st.resolve(&t, 1), "width"), "16px");
    assert_eq!(text(&st.resolve(&t, 2), "font-size"), "8px");
    st.set_font_metrics(|s: &ComputedStyle| {
        let size = text(s, "font-size");
        let fs: f64 = size.trim_end_matches("px").parse().ok()?;
        let family = computed_text(s, PropertyId::FontFamily, None);
        Some(if family.as_deref() == Some("Wide") {
            FontUnitMetrics {
                x_height: Some(0.75 * fs),
                zero_width: Some(0.625 * fs),
                cap_height: 0.875 * fs,
                ideographic_width: None,
                line_spacing: 0.0,
            }
        } else {
            FontUnitMetrics {
                x_height: None,
                zero_width: Some(0.5 * fs),
                cap_height: 0.5 * fs,
                ideographic_width: Some(2.0 * fs),
                line_spacing: 0.0,
            }
        })
    });
    let div = st.resolve(&t, 1);
    assert_eq!(text(&div, "width"), "24px");
    assert_eq!(text(&div, "height"), "10px");
    assert_eq!(text(&div, "margin-left"), "14px");
    assert_eq!(text(&div, "margin-right"), "16px");
    assert_eq!(text(&div, "margin-top"), "10px");
    assert_eq!(text(&div, "margin-bottom"), "40px");
    assert_eq!(text(&div, "padding-top"), "10px");
    let p = st.resolve(&t, 2);
    assert_eq!(text(&p, "font-size"), "12px");
    assert_eq!(text(&p, "width"), "9px");
}

/// `lh`/`rlh` (css_to_length_conversion_data.cc:191–222, `ComputedStyle::ComputedLineHeight`):
/// у `line-height` — от строки родителя, у прочих свойств — от своей (`UpdateLineHeight`); число —
/// от размера шрифта, `rlh` — строка корня. `normal` без метрик шрифта остаётся `lh`.
#[test]
fn line_height_units() {
    let t = tree();
    let mut st = styles(vec![sheet(
        Origin::Author,
        "html { font-size: 10px; line-height: 20px } \
         div { line-height: 1.5lh; height: 2lh; width: 1rlh } \
         p { font-size: 8px; line-height: 2; height: 1lh; width: 3rlh }",
    )]);
    let div = st.resolve(&t, 1);
    assert_eq!(text(&div, "line-height"), "30px");
    assert_eq!(text(&div, "height"), "60px");
    assert_eq!(text(&div, "width"), "20px");
    let p = st.resolve(&t, 2);
    assert_eq!(text(&p, "height"), "16px");
    assert_eq!(text(&p, "width"), "60px");
}

/// `lh`/`rlh` при `line-height: normal` — `LineSpacing` первичного шрифта (`ComputedLineHeight`,
/// computed_style.cc:2417): целое число px от поставщика метрик; здесь поставщик отдаёт
/// `line_spacing = 19` при шрифте 10px и `ceil(1.2 * size)` иначе — проверка, что берётся шрифт
/// нужного стиля (у `line-height` — родителя, у прочих свойств — свой, у `rlh` — корня).
#[test]
fn line_height_units_normal() {
    let t = tree();
    let css = "html { font-size: 10px } \
         div { height: 2lh; width: 1rlh } \
         p { font-size: 20px; height: 1lh; width: 1rlh }";
    let spacing = |s: &ComputedStyle| {
        let fs: f64 = text(s, "font-size").trim_end_matches("px").parse().ok()?;
        Some(FontUnitMetrics {
            line_spacing: if fs == 10.0 { 19.0 } else { (1.2 * fs).ceil() },
            ..FontUnitMetrics::default()
        })
    };
    // Без поставщика единица не переводится (остаётся `lh`).
    let mut st = styles(vec![sheet(Origin::Author, css)]);
    assert_eq!(text(&st.resolve(&t, 1), "height"), "2lh");
    st.set_font_metrics(spacing);
    let div = st.resolve(&t, 1);
    assert_eq!(text(&div, "height"), "38px");
    assert_eq!(text(&div, "width"), "19px");
    // p: `lh` — свой шрифт 20px (24px), `rlh` — корень (19px).
    let p = st.resolve(&t, 2);
    assert_eq!(text(&p, "height"), "24px");
    assert_eq!(text(&p, "width"), "19px");
    // Нет первичного шрифта: 0.
    st.set_font_metrics(|_: &ComputedStyle| None);
    assert_eq!(text(&st.resolve(&t, 1), "height"), "0px");
    // `line-height` в `lh` — от строки родителя (шрифт 10px: 19px), а не своего шрифта 20px.
    let mut st = styles(vec![sheet(
        Origin::Author,
        "html { font-size: 10px } p { font-size: 20px; line-height: 2lh }",
    )]);
    st.set_font_metrics(spacing);
    assert_eq!(text(&st.resolve(&t, 2), "line-height"), "38px");
}

/// Корень с заданной строкой, элемент с `normal`: `rlh` — строка корня, `lh` — шрифт элемента.
#[test]
fn line_height_units_normal_mixed() {
    let t = tree();
    let mut st = styles(vec![sheet(
        Origin::Author,
        "html { font-size: 10px; line-height: 20px } \
         div { line-height: normal; width: 1rlh; height: 1lh }",
    )]);
    st.set_font_metrics(|s: &ComputedStyle| {
        let fs: f64 = text(s, "font-size").trim_end_matches("px").parse().ok()?;
        Some(FontUnitMetrics {
            line_spacing: fs + 9.0,
            ..FontUnitMetrics::default()
        })
    });
    let div = st.resolve(&t, 1);
    assert_eq!(text(&div, "width"), "20px");
    assert_eq!(text(&div, "height"), "19px");
}

/// Число в `line-height` считается в `LayoutUnit`: размер шрифта и результат усекаются до 1/64
/// (`MinimumValueForLength(lh, LayoutUnit(ComputedSize()))`): 13.333px × 1.5 — 19.984375px (в тексте — 19.9844px).
#[test]
fn line_height_number_in_layout_units() {
    let t = tree();
    let mut st = styles(vec![sheet(
        Origin::Author,
        "html { font-size: 13.333px; line-height: 1.5 } div { height: 1lh }",
    )]);
    let div = st.resolve(&t, 1);
    assert_eq!(text(&div, "height"), "19.9844px");
}

/// `ruby` и `math` — строчные типы `display` (`IsNonAtomicInlineDisplayType`,
/// `IsAtomicInlineDisplayType`): признак исходного `display` у них не снимается.
#[test]
fn original_display_inline_type_covers_ruby_and_math() {
    let t = tree();
    for (display, inline) in [("ruby", true), ("math", true), ("block", false)] {
        let mut st = styles(vec![sheet(
            Origin::Author,
            &format!("div {{ display: {display}; position: absolute }}"),
        )]);
        let div = st.resolve(&t, 1);
        let original_inline = !matches!(
            div.extra("IsOriginalDisplayInlineType"),
            Some(Value::Ident(ValueId::False))
        );
        assert_eq!(original_inline, inline, "{display}");
    }
}

/// `__qem` листа UA вычисляется как `em` в обоих режимах документа; признак `Length::Quirk` — у
/// поля из литерала `__qem`, `inherit` его копирует, значение автора снимает, дети не наследуют.
#[test]
fn quirky_em_margins_of_ua_sheet() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(
        "../../third_party/chromium-data/third_party/blink/renderer/core/html/resources/html.css",
    );
    for mode in [QuirksMode::NoQuirks, QuirksMode::Quirks] {
        let t = Tree(
            vec![
                node(None, "html", "", ""),
                node(Some(0), "body", "", ""),
                node(Some(1), "p", "", ""),
                node(Some(1), "h1", "", ""),
                node(Some(1), "ul", "", ""),
                node(Some(1), "p", "own", ""),
                node(Some(2), "div", "", ""),
                node(Some(2), "div", "inh", ""),
                node(Some(1), "p", "vert", ""),
            ],
            mode,
        );
        let mut st = styles(vec![
            untra_style::load_user_agent_sheet(&[&path], &enabled).unwrap(),
            sheet(
                Origin::Author,
                "h1 { font-size: 20px } ul { font-size: 10px } .own { margin-top: 1em } \
                 .inh { margin-top: inherit } .vert { writing-mode: vertical-rl }",
            ),
        ]);
        let mut check = |i: u32, top: &str, bottom: &str, quirk: (bool, bool)| {
            let s = st.resolve(&t, i);
            assert_eq!(text(&s, "margin-top"), top, "{i}");
            assert_eq!(text(&s, "margin-bottom"), bottom, "{i}");
            let got = (
                s.margin_quirk(PropertyId::MarginTop),
                s.margin_quirk(PropertyId::MarginBottom),
            );
            assert_eq!(got, quirk, "{i}");
        };
        check(1, "8px", "8px", (false, false));
        check(2, "16px", "16px", (true, true));
        check(3, "13.4px", "13.4px", (true, false));
        check(4, "10px", "10px", (true, false));
        check(5, "16px", "16px", (false, true));
        check(6, "0px", "0px", (false, false));
        check(7, "16px", "0px", (true, false));
        check(8, "0px", "0px", (false, false));
        let v = st.resolve(&t, 8);
        assert_eq!(text(&v, "margin-right"), "16px");
        assert!(v.margin_quirk(PropertyId::MarginBlockStart));
        assert!(v.margin_quirk(PropertyId::MarginRight));
    }
}

/// `appearance` элементов форм: при `auto` тема сбрасывает отступы и рамку флажка и
/// переключателя и ставит базовую линию по краю рамки (layout_theme.cc:525–562); при `none`
/// авторские значения остаются, базовая линия — по умолчанию.
#[test]
fn form_controls_appearance_auto_and_none() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../third_party/chromium-data/third_party/blink/renderer/core/html/resources");
    let path = dir.join("html.css");
    let mut t = Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "input", "", ""),
        node(Some(0), "input", "none", ""),
        node(Some(0), "input", "", ""),
        node(Some(0), "input", "none", ""),
        node(Some(0), "input", "", ""),
    ]);
    t.0[1].attrs = vec![("type", "checkbox")];
    t.0[2].attrs = vec![("type", "checkbox")];
    t.0[3].attrs = vec![("type", "radio")];
    t.0[4].attrs = vec![("type", "radio")];
    t.0[5].attrs = vec![("type", "text")];
    let mut st = styles(vec![
        untra_style::load_user_agent_sheet(&[&path], &enabled).unwrap(),
        sheet(
            Origin::Author,
            "input { padding: 5px; border: 2px solid red } .none { appearance: none }",
        ),
    ]);
    let edge = |s: &ComputedStyle| s.extra("InlineBlockBaselineEdge").cloned();
    for (i, auto) in [(1, true), (2, false), (3, true), (4, false), (5, true)] {
        let s = st.resolve(&t, i);
        let widget = auto && i != 5;
        let (pad, border, e) = if widget {
            ("0px", "0px", ValueId::BorderBox)
        } else {
            ("5px", "2px", ValueId::MarginBox)
        };
        assert_eq!(text(&s, "padding-left"), pad, "{i}");
        assert_eq!(text(&s, "border-top-width"), border, "{i}");
        assert_eq!(edge(&s), Some(Value::Ident(e)), "{i}");
        let want = if auto { "auto" } else { "none" };
        assert_eq!(text(&s, "appearance"), want, "{i}");
    }
}

/// Дерево `html > div > p`; таблица автора; стиль `p`.
fn font_case(st: &mut Styles, t: &Tree) -> String {
    let s = st.resolve(t, 2);
    [
        "font-size",
        "font-family",
        "font-weight",
        "line-height",
        "font-style",
    ]
    .map(|p| text(&s, p))
    .join(" | ")
}

fn chain() -> Tree {
    Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "div", "", ""),
        node(Some(1), "p", "", ""),
    ])
}

/// Системные шрифты `font`. Ожидания — Chrome 157.0.8103.78 linux-x64 (`--headless --dump-dom`,
/// `getComputedStyle` элемента внутри `<b style="font-size:20px;font-style:italic">`).
#[test]
fn system_fonts() {
    let t = chain();
    for (kw, size) in [
        ("caption", "16px"),
        ("icon", "16px"),
        ("menu", "16px"),
        ("message-box", "16px"),
        ("small-caption", "16px"),
        ("-webkit-mini-control", "13.3333px"),
        ("-webkit-small-control", "13.3333px"),
        ("-webkit-control", "13.3333px"),
        ("status-bar", "16px"),
    ] {
        let css = format!("div {{ font: italic bold 20px/2 serif }} p {{ font: {kw} }}");
        let mut st = styles(vec![sheet(Origin::Author, &css)]);
        let want = format!("{size} | Arial | 400 | normal | normal");
        assert_eq!(font_case(&mut st, &t), want, "{kw}");
    }
    // Через `var()`; явная длина — абсолютна: `monospace` её не меняет.
    let mut st = styles(vec![sheet(
        Origin::Author,
        "div { --x: menu; font: -webkit-small-control } p { font: var(--x) }",
    )]);
    assert_eq!(text(&st.resolve(&t, 2), "font"), "16px Arial");
    let mut st = styles(vec![sheet(
        Origin::Author,
        "div { font: -webkit-small-control } p { font-family: monospace }",
    )]);
    st.set_font_settings(FontSettings {
        default_fixed_font_size: 13,
        ..FontSettings::default()
    });
    assert_eq!(text(&st.resolve(&t, 2), "font"), "13.3333px monospace");
    // Шрифт платформы.
    let mut st = styles(vec![sheet(Origin::Author, "p { font: menu }")]);
    let menu = untra_css::ValueId::from_name("menu").expect("слово");
    st.resolve(&t, 2);
    st.set_system_font(
        menu,
        Some(SystemFont {
            family: "Segoe UI".into(),
            size: 12.0,
        }),
    );
    assert_eq!(text(&st.resolve(&t, 2), "font"), "12px \"Segoe UI\"");
    st.set_system_font(menu, None);
    assert_eq!(text(&st.resolve(&t, 2), "font"), "16px Arial");
}

/// Размер при `monospace` (`DefaultFixedFontSize` 13). Ожидания — Chrome 157.0.8103.78 linux-x64,
/// как у `system_fonts`.
#[test]
fn monospace_font_size() {
    let t = chain();
    for (div, p, want) in [
        ("", "font-family: monospace", "13px"),
        ("", "font-family: monospace, monospace", "16px"),
        ("", "font-family: 'monospace'", "16px"),
        ("", "font-family: Courier, monospace", "16px"),
        ("", "font: 16px monospace", "16px"),
        ("", "font-size: large; font-family: monospace", "16px"),
        ("", "font-size: xx-small; font-family: monospace", "9px"),
        ("font-size: 20px", "font-family: monospace", "20px"),
        ("font-size: 2em", "font-family: monospace", "26px"),
        ("font-size: large", "font-family: monospace", "16px"),
        ("font-family: monospace", "font-family: serif", "16px"),
        (
            "font-family: monospace; font-size: 2em",
            "font-family: serif",
            "32px",
        ),
        ("font-family: monospace", "font-family: monospace", "13px"),
        ("", "font-family: monospace; font-size: 2em", "26px"),
        ("", "font-family: monospace; font-size: 150%", "19.5px"),
        ("", "font-family: monospace; font-size: larger", "15.6px"),
        ("font: 20px monospace", "font-family: serif", "20px"),
        ("font-family: monospace", "font-size: larger", "15.6px"),
        (
            "font-family: monospace; font-size: larger",
            "font-family: serif",
            "19.2px",
        ),
        (
            "font-size: large",
            "font-size: inherit; font-family: monospace",
            "16px",
        ),
        (
            "font-size: 30px",
            "font-size: initial; font-family: monospace",
            "13px",
        ),
        (
            "",
            "font-family: monospace; font-size: calc(100% + 0px)",
            "16px",
        ),
        (
            "",
            "font-family: monospace; font-size: calc(50% + 50%)",
            "13px",
        ),
        ("", "font-family: monospace; font-size: 1rem", "16px"),
    ] {
        let css = format!("div {{ {div} }} p {{ {p}; width: 2em }}");
        let mut st = styles(vec![sheet(Origin::Author, &css)]);
        st.set_font_settings(FontSettings {
            default_fixed_font_size: 13,
            ..FontSettings::default()
        });
        assert_eq!(text(&st.resolve(&t, 2), "font-size"), want, "{css}");
        if p == "font-family: monospace" && div.is_empty() {
            assert_eq!(text(&st.resolve(&t, 2), "width"), "26px");
        }
    }
    // Без настройки фиксированного размера — как обычный шрифт.
    let mut st = styles(vec![sheet(Origin::Author, "p { font-family: monospace }")]);
    assert_eq!(text(&st.resolve(&t, 2), "font-size"), "16px");
}

/// Стиль псевдоэлементов, `content`, `attr()`. Ожидания — Chrome 157.0.8103.78 linux-x64
/// (`--headless --dump-dom`, `getComputedStyle(p, псевдоэлемент)` у `<div><p id=t data-x=…>`;
/// размеры без раскладки — как заданы).
#[test]
fn pseudo_elements() {
    type Case<'a> = (Option<Pseudo>, &'a str, &'static str, &'a str, &'a str);
    let cases: &[Case<'_>] = &[
        (
            Some(Pseudo::Before),
            "",
            "",
            "content display color",
            "none; inline; rgb(0, 0, 0)",
        ),
        (
            Some(Pseudo::Before),
            r#"#t::before{content:"x";color:red}"#,
            "",
            "content display color",
            r#""x"; inline; rgb(255, 0, 0)"#,
        ),
        (
            Some(Pseudo::Before),
            "#t::before{color:red}",
            "",
            "content color",
            "none; rgb(255, 0, 0)",
        ),
        (
            Some(Pseudo::Before),
            "#t::before{content:normal}",
            "",
            "content",
            "none",
        ),
        (
            Some(Pseudo::Before),
            r#"#t::before{content:""}"#,
            "",
            "content",
            r#""""#,
        ),
        (
            Some(Pseudo::Before),
            r#"#t{color:blue;font-size:20px;border:3px solid;padding:4px}#t::before{content:"a";font-size:2em;border:inherit}"#,
            "",
            "color font-size border-left-width padding-left",
            "rgb(0, 0, 255); 40px; 3px; 0px",
        ),
        (
            Some(Pseudo::Before),
            r#"#t{content:"q"}#t::before{content:inherit}"#,
            "",
            "content",
            "none",
        ),
        (
            Some(Pseudo::Before),
            r#"#t::before{content:counter(a) "." counters(b,"-") counter(a,upper-roman) counters(b,".",decimal)}"#,
            "",
            "content",
            r#"counter(a) "." counters(b, "-") counter(a, upper-roman) counters(b, ".")"#,
        ),
        (
            Some(Pseudo::Before),
            r#"#t{quotes:"<" ">" "[" "]"}#t::before{content:open-quote no-open-quote close-quote no-close-quote}"#,
            "",
            "content quotes",
            r#"open-quote no-open-quote close-quote no-close-quote; "<" ">" "[" "]""#,
        ),
        (
            Some(Pseudo::Before),
            r#"#t::before{content:"x" / ""}"#,
            "",
            "content",
            r#""x" / """#,
        ),
        (
            Some(Pseudo::Before),
            r#"#t{display:flex}#t::before{content:"a"}"#,
            "",
            "display",
            "block",
        ),
        (
            Some(Pseudo::Before),
            r#"#t::before{content:"a";position:absolute}"#,
            "",
            "display",
            "block",
        ),
        (
            Some(Pseudo::Before),
            r#"#t::before{content:"a";float:left}"#,
            "",
            "display",
            "block",
        ),
        (
            Some(Pseudo::Before),
            r#"#t{display:contents}div{display:flex}#t::before{content:"z"}"#,
            "",
            "display",
            "block",
        ),
        (
            Some(Pseudo::Before),
            r#"#t::before{content:" ";display:table}"#,
            "",
            "display content",
            r#"table; " ""#,
        ),
        (
            Some(Pseudo::Before),
            r#"*{color:green}*::before{content:"a"}"#,
            "",
            "color",
            "rgb(0, 128, 0)",
        ),
        (
            Some(Pseudo::Before),
            r#"#t:before{content:"a"}#t:after{content:"b"}"#,
            "",
            "content",
            r#""a""#,
        ),
        (
            Some(Pseudo::After),
            r#"#t:before{content:"a"}#t:after{content:"b"}"#,
            "",
            "content",
            r#""b""#,
        ),
        (
            Some(Pseudo::Before),
            r#"#t{--v:"vv";--c:1}#t::before{--c:2;content:var(--v) "c"}"#,
            "",
            "content --c --v",
            r#""vvc"; 2; "vv""#,
        ),
        (
            Some(Pseudo::Before),
            r#"p::before{content:"1"}#t::before{content:"2"}p::before{content:"3"}"#,
            "",
            "content",
            r#""2""#,
        ),
        (
            Some(Pseudo::Before),
            r#"p::before{content:"1" !important}#t::before{content:"2"}"#,
            "",
            "content",
            r#""1""#,
        ),
        (
            Some(Pseudo::Before),
            r#"div > :is(p,a)::before{content:"1"}"#,
            "",
            "content",
            r#""1""#,
        ),
        (
            Some(Pseudo::Before),
            r#"#t{&::before{content:"n"}}"#,
            "",
            "content",
            r#""n""#,
        ),
        (
            Some(Pseudo::Before),
            r#"p + p::before{content:"z"}a p::before{content:"q"}"#,
            "",
            "content",
            "none",
        ),
        (
            Some(Pseudo::Before),
            r#"#t{display:none}#t::before{content:"n"}"#,
            "",
            "content display",
            r#""n"; inline"#,
        ),
        (
            Some(Pseudo::Before),
            r#"#t::before{content:"n";display:none}"#,
            "",
            "content display",
            r#""n"; none"#,
        ),
        (
            Some(Pseudo::Before),
            r#"#t::before{content:"n";display:contents}"#,
            "",
            "content display",
            r#""n"; contents"#,
        ),
        (
            Some(Pseudo::Before),
            r#"#t::before{content:"n";font-family:monospace}"#,
            "",
            "font-size",
            "13px",
        ),
        (
            Some(Pseudo::Before),
            r#"#t{color:red}#t::before{content:"a";all:initial}"#,
            "",
            "content color",
            "none; rgb(0, 0, 0)",
        ),
        (
            Some(Pseudo::Before),
            r#"#t{font-size:30px}#t::before{content:"z";width:2rem;height:2em;display:block}"#,
            "",
            "width height",
            "32px; 60px",
        ),
        (
            Some(Pseudo::Before),
            r#"#t::before{content:"[" attr(data-x) "]" attr(no)}"#,
            "v w",
            "content",
            r#""[v w]""#,
        ),
        (
            Some(Pseudo::Before),
            "#t::before{content:attr(DATA-X)}",
            "v",
            "content",
            r#""v""#,
        ),
        (
            Some(Pseudo::Before),
            "#t::before{content:attr(data-x)}",
            r#"a"b"#,
            "content",
            r#""a\"b""#,
        ),
        (
            Some(Pseudo::Marker),
            r#"#t{display:list-item}#t::marker{content:"m";color:red}"#,
            "",
            "content color display white-space",
            r#""m"; rgb(255, 0, 0); inline-block; pre"#,
        ),
        (
            Some(Pseudo::Marker),
            "#t{display:list-item}#t::marker{text-indent:4px}",
            "",
            "content text-indent",
            "normal; 0px",
        ),
        (
            Some(Pseudo::Marker),
            "#t{list-style-position:inside;display:list-item}",
            "",
            "content display margin-left margin-right white-space",
            "normal; inline; -1px; 16px; normal",
        ),
        (
            Some(Pseudo::Marker),
            "#t{list-style:inside square;display:list-item;direction:rtl;font-size:20px}",
            "",
            "margin-left margin-right",
            "20px; -1px",
        ),
        (
            Some(Pseudo::Marker),
            "#t{list-style:inside decimal;display:list-item}#t::marker{padding-left:3px;color:red;display:block}",
            "",
            "margin-left margin-right padding-left color display",
            "0px; 0px; 0px; rgb(255, 0, 0); inline",
        ),
        (
            Some(Pseudo::Marker),
            "#t{list-style:inside disclosure-open;display:list-item}",
            "",
            "margin-left margin-right",
            "0px; 6.39062px",
        ),
        (
            Some(Pseudo::Marker),
            "#t{list-style:inside;display:inline list-item}#t::marker{content:none}",
            "",
            "content display",
            "none; inline",
        ),
        (
            Some(Pseudo::FirstLetter),
            "#t::first-letter{color:red;font-size:2em;display:block;position:absolute;float:left}",
            "",
            "color font-size display position",
            "rgb(255, 0, 0); 32px; block; static",
        ),
        (
            Some(Pseudo::FirstLetter),
            r#"#t::first-letter{color:red;display:block;content:"q"}"#,
            "",
            "color display content",
            "rgb(255, 0, 0); inline; normal",
        ),
        (
            Some(Pseudo::FirstLine),
            "#t::first-line{color:red;margin-left:3px;background-color:red;display:block}",
            "",
            "color margin-left background-color display",
            "rgb(255, 0, 0); 0px; rgb(255, 0, 0); inline",
        ),
        (
            None,
            "#t{width:attr(data-x px);height:attr(no px,7px)}",
            "12.5",
            "width height",
            "12.5px; 7px",
        ),
        (
            None,
            "#t{width:50px;width:attr(data-x px)}",
            "12px",
            "width",
            "auto",
        ),
        (None, "#t{width:attr(data-x px,3px)}", " 12", "width", "3px"),
        (
            None,
            "#t{width:attr(data-x px,3px)}",
            "12 z",
            "width",
            "12px",
        ),
        (
            None,
            "#t{opacity:attr(data-x number);--q:attr(data-x %)}",
            "0.5",
            "opacity --q",
            "0.5; 0.5%",
        ),
        (
            None,
            "#t{--q:attr(data-x);--w:attr(no);--e:attr(no raw-string)}",
            "0.5",
            "--q --w --e",
            r#""0.5"; ''; "#,
        ),
        (None, r#"#t{content:"x"}"#, "", "content", r#""x""#),
        (None, "#t{content:none}", "", "content", "normal"),
        (None, "", "", "content", "normal"),
        (
            None,
            r#"div{content:"x"}#t{content:inherit}"#,
            "",
            "content",
            "normal",
        ),
        (
            None,
            "#t{counter-reset:a calc(1 + 1) b;counter-increment:c;counter-set:none}",
            "",
            "counter-reset counter-increment counter-set quotes",
            "a 2 b 0; c 1; none; auto",
        ),
        (None, r#"div{quotes:"<" ">"}"#, "", "quotes", r#""<" ">""#),
        (
            None,
            "#t{font-size:20px;list-style-image:linear-gradient(red 1em,blue);content:linear-gradient(red 1em,blue)}",
            "",
            "list-style-image content",
            "linear-gradient(rgb(255, 0, 0) 20px, rgb(0, 0, 255)); linear-gradient(rgb(255, 0, 0) 20px, rgb(0, 0, 255))",
        ),
    ];
    for &(pseudo, css, x, props, want) in cases {
        let mut p = node(Some(1), "p", "", "t");
        if !x.is_empty() {
            p.attrs.push(("data-x", x));
        }
        let t = Tree::new(vec![
            node(None, "html", "", ""),
            node(Some(0), "div", "", ""),
            p,
        ]);
        let mut st = styles(vec![sheet(Origin::Author, css)]);
        st.set_font_settings(FontSettings {
            default_fixed_font_size: 13,
            ..FontSettings::default()
        });
        let s = match pseudo {
            Some(e) => st.resolve_pseudo(&t, 2, e),
            None => st.resolve(&t, 2),
        };
        let got: Vec<String> = props
            .split(' ')
            .map(|p| match p.strip_prefix("--") {
                Some(_) => var(&s, p).unwrap_or_default(),
                None => text(&s, p),
            })
            .collect();
        assert_eq!(got.join("; "), want, "{pseudo:?} {css} [{x}]");
    }
}

/// `PseudoElementLayoutObjectIsNeeded`, `ContentPreventsBoxGeneration` Blink 157.
#[test]
fn pseudo_boxes() {
    let t = chain();
    for (pseudo, css, want) in [
        (Pseudo::Before, "", false),
        (Pseudo::Before, "p::before { color: red }", false),
        (Pseudo::Before, "p::before { content: '' }", true),
        (Pseudo::After, "p::before { content: '' }", false),
        (
            Pseudo::Before,
            "p::before { content: ''; display: none }",
            false,
        ),
        (
            Pseudo::Before,
            "div { display: none } p::before { content: '' }",
            false,
        ),
        (
            Pseudo::Before,
            "p { display: contents } p::before { content: '' }",
            true,
        ),
        (Pseudo::Marker, "", false),
        (Pseudo::Marker, "p { display: list-item }", true),
        (
            Pseudo::Marker,
            "p { display: list-item; list-style: none }",
            false,
        ),
        (
            Pseudo::Marker,
            "p { display: list-item; list-style: none } p::marker { content: 'x' }",
            true,
        ),
        (
            Pseudo::Marker,
            "p { display: list-item } p::marker { content: none }",
            false,
        ),
        (Pseudo::FirstLetter, "", false),
        (
            Pseudo::FirstLetter,
            "div::first-letter { color: red }",
            false,
        ),
        (Pseudo::FirstLetter, "p::first-letter { color: red }", true),
        (Pseudo::FirstLine, "p::first-line { color: red }", true),
    ] {
        let mut st = styles(vec![sheet(Origin::Author, css)]);
        assert_eq!(
            st.pseudo_box(&t, 2, pseudo).is_some(),
            want,
            "{pseudo:?} {css}"
        );
    }
}

#[test]
fn pseudo_cache() {
    let mut t = chain();
    let mut st = styles(vec![sheet(
        Origin::Author,
        "p::before { content: 'a' } .x::before { content: 'b' }",
    )]);
    let a = st.resolve_pseudo(&t, 2, Pseudo::Before);
    assert!(Arc::ptr_eq(&a, &st.resolve_pseudo(&t, 2, Pseudo::Before)));
    t.0[2].class = "x";
    st.invalidate(2, Change::Element);
    let b = st.resolve_pseudo(&t, 2, Pseudo::Before);
    assert_eq!(text(&b, "content"), "\"b\"");
}

/// `var()` внутри функции в значении custom property с токенами после ссылки
/// (`ConsumeUnparsedValue`: признак ссылки на любой глубине вложенности).
#[test]
fn var_inside_function_with_tail() {
    let t = tree();
    let mut st = styles(vec![sheet(
        Origin::Author,
        "div {
           --a: 4px; --e: max(var(--a), 2px); --f: calc(var(--a) + 1px);
           --g: clamp(1px, var(--a), 9px) ; --n: max(min(var(--a), 9px), var(--none, 3px));
           --h: [x var(--a) y] z;
           padding-left: var(--e); padding-right: var(--f); padding-top: var(--g);
           padding-bottom: var(--n);
         }",
    )]);
    let div = st.resolve(&t, 1);
    for (p, v) in [
        ("padding-left", "4px"),
        ("padding-right", "5px"),
        ("padding-top", "4px"),
        ("padding-bottom", "4px"),
    ] {
        assert_eq!(text(&div, p), v, "{p}");
    }
}

/// Шорткаты с `var()`: логические longhand-ы после подстановки отображаются в физические
/// (`ResolvePendingSubstitution`).
#[test]
fn var_in_logical_shorthands() {
    let t = tree();
    let mut st = styles(vec![sheet(
        Origin::Author,
        "div {
           --a: 3px; --b: 5px 6px;
           padding-inline: var(--a); margin-block: var(--b);
           inset-inline: var(--a) 1px;
           margin-inline-start: var(--a); padding: max(var(--a), 2px);
         }",
    )]);
    let div = st.resolve(&t, 1);
    for (p, v) in [
        ("margin-top", "5px"),
        ("margin-bottom", "6px"),
        ("margin-left", "3px"),
        ("left", "3px"),
        ("padding-top", "3px"),
    ] {
        assert_eq!(text(&div, p), v, "{p}");
    }
}

/// `padding-inline: var()` — логические longhand-ы сокращения отображаются в физические стороны
/// по `direction`/`writing-mode` элемента (ltr, rtl, vertical).
#[test]
fn var_padding_inline_modes() {
    let t = tree();
    // (дополнительные объявления, left, right, top, bottom)
    for (extra, sides) in [
        ("", ["3px", "7px", "0px", "0px"]),
        ("direction: rtl", ["7px", "3px", "0px", "0px"]),
        ("writing-mode: vertical-rl", ["0px", "0px", "3px", "7px"]),
        ("writing-mode: vertical-rl; direction: rtl", ["0px", "0px", "7px", "3px"]),
    ] {
        let css = format!("div {{ --p: 3px 7px; padding-inline: var(--p); {extra} }}");
        let mut st = styles(vec![sheet(Origin::Author, &css)]);
        let div = st.resolve(&t, 1);
        for (p, v) in ["padding-left", "padding-right", "padding-top", "padding-bottom"]
            .iter()
            .zip(sides)
        {
            assert_eq!(text(&div, p), v, "{p} / {extra}");
        }
    }
}

// --- `Styles::font_faces` (Blink `RuleSet::font_face_rules_` → `FontFaceCache::Add`) ---

fn face_names(st: &Styles) -> Vec<String> {
    st.font_faces()
        .iter()
        .map(|f| f.rule.family.clone())
        .collect()
}

fn ff(name: &str) -> String {
    format!("@font-face {{ font-family: {name}; src: url({name}.woff2) }}")
}

/// Порядок появления; правило без `font-family` или без `src` грани не даёт.
#[test]
fn font_faces_order_and_validity() {
    let css = format!(
        "{} @font-face {{ font-family: bad }} @font-face {{ src: url(x.woff2) }} {} {}",
        ff("a"),
        ff("b"),
        ff("c")
    );
    let st = styles(vec![StyleSheet::new(Origin::Author, parse(&css))]);
    assert_eq!(face_names(&st), ["a", "b", "c"]);
    assert!(st.font_faces().iter().all(|f| f.base.is_none()));
}

/// Грань каскада разбирается со `stable`-признаками Blink 157: оси, модификаторы `url()`,
/// `revert-rule` — общее слово CSS.
#[test]
fn font_faces_use_stable_features() {
    let css = "@font-face { font-family: a; src: url('a.woff2' cross-origin(anonymous)); font-variation-settings: 'wght' 450 } \
               @font-face { font-family: revert-rule; src: url(b.woff2) }";
    let st = styles(vec![StyleSheet::new(Origin::Author, parse(css))]);
    assert_eq!(face_names(&st), ["a"]);
    let rule = &st.font_faces()[0].rule;
    assert_eq!(rule.variation_settings, [("wght".to_owned(), untra_css::Scalar::Lit(450.0))]);
}

/// `@media` — по текущей среде; смена среды пересобирает список, `id` безусловной грани прежний.
#[test]
fn font_faces_media_and_stable_id() {
    let css = format!(
        "{} @media (min-width: 1000px) {{ {} }} @media print {{ {} }} {}",
        ff("a"),
        ff("wide"),
        ff("print"),
        ff("z")
    );
    let sheet = parse(&css);
    let mut st = styles(vec![StyleSheet::new(Origin::Author, sheet.clone())]);
    st.set_media_env(env(800.0, "screen"));
    assert_eq!(face_names(&st), ["a", "z"]);
    let ids: Vec<u64> = st.font_faces().iter().map(|f| f.id).collect();
    assert_ne!(ids[0], ids[1]);
    st.set_media_env(env(1200.0, "screen"));
    assert_eq!(face_names(&st), ["a", "wide", "z"]);
    assert_eq!(st.font_faces()[0].id, ids[0]);
    assert_eq!(st.font_faces()[2].id, ids[1]);
    st.set_media_env(env(1200.0, "print"));
    assert_eq!(face_names(&st), ["a", "wide", "print", "z"]);
    st.set_media_env(env(800.0, "screen"));
    let back: Vec<u64> = st.font_faces().iter().map(|f| f.id).collect();
    assert_eq!(back, ids);
    // Новый набор из той же разобранной таблицы — те же `id`; из новой разборки — другие.
    let mut again = styles(vec![StyleSheet::new(Origin::Author, sheet)]);
    again.set_media_env(env(800.0, "screen"));
    let same: Vec<u64> = again.font_faces().iter().map(|f| f.id).collect();
    assert_eq!(same, ids);
    let mut fresh = styles(vec![StyleSheet::new(Origin::Author, parse(&css))]);
    fresh.set_media_env(env(800.0, "screen"));
    assert!(fresh.font_faces().iter().all(|f| !ids.contains(&f.id)));
}

#[test]
fn font_faces_supports() {
    let css = format!(
        "@supports (display: grid) {{ {} }} @supports (nonsense: 1) {{ {} }} \
         @supports not (nonsense: 1) {{ {} }}",
        ff("yes"),
        ff("no"),
        ff("not")
    );
    let st = styles(vec![StyleSheet::new(Origin::Author, parse(&css))]);
    assert_eq!(face_names(&st), ["yes", "not"]);
}

/// Порядок слоёв (CSS Cascade 5 §6.4.3, `CascadeLayerMap`): по первому упоминанию, подслои раньше
/// объявлений самого слоя, безслойные — старше всех слоёв.
#[test]
fn font_faces_layers() {
    let css = format!(
        "@layer first, second; {u1} @layer second {{ {s} }} \
         @layer first {{ {f} @layer x {{ {fx} }} @layer y {{ {fy} }} }} {u2} \
         @layer second {{ @layer q {{ {sq} }} }}",
        u1 = ff("u1"),
        s = ff("s"),
        f = ff("f"),
        fx = ff("fx"),
        fy = ff("fy"),
        u2 = ff("u2"),
        sq = ff("sq")
    );
    let st = styles(vec![StyleSheet::new(Origin::Author, parse(&css))]);
    assert_eq!(face_names(&st), ["u1", "s", "f", "fx", "fy", "u2", "sq"]);
    let o: std::collections::HashMap<String, u32> = st
        .font_faces()
        .iter()
        .map(|f| (f.rule.family.clone(), f.layer_order))
        .collect();
    // first.x < first.y < first < second.q < second < безслойные.
    assert!(o["fx"] < o["fy"]);
    assert!(o["fy"] < o["f"]);
    assert!(o["f"] < o["sq"]);
    assert!(o["sq"] < o["s"]);
    assert!(o["s"] < o["u1"]);
    assert_eq!(o["u1"], o["u2"]);
}

/// Слой по умолчанию безымянных блоков и совпадение имён между таблицами.
#[test]
fn font_faces_layers_across_sheets_and_anonymous() {
    let a = parse(&format!("@layer l {{ {} }} @layer {{ {} }}", ff("l1"), ff("anon1")));
    let b = parse(&format!("@layer {{ {} }} @layer l {{ {} }}", ff("anon2"), ff("l2")));
    let st = styles(vec![
        StyleSheet::new(Origin::Author, a),
        StyleSheet::new(Origin::Author, b),
    ]);
    let o: std::collections::HashMap<String, u32> = st
        .font_faces()
        .iter()
        .map(|f| (f.rule.family.clone(), f.layer_order))
        .collect();
    assert_eq!(o["l1"], o["l2"]);
    // Безымянные слои — каждый новый; порядок по появлению: l, anon1, anon2.
    assert!(o["l1"] < o["anon1"]);
    assert!(o["anon1"] < o["anon2"]);
}

/// `@import`: грани подключённой таблицы — на месте правила, с её адресом в `base`; `layer()`
/// импорта задаёт слой; `@import` с ложным `@media` не берётся.
#[test]
fn font_faces_import() {
    let files: [(&str, String); 3] = [
        (
            "a.css",
            format!("@import \"n.css\"; {}", ff("a")),
        ),
        ("n.css", ff("n")),
        ("b.css", ff("b")),
    ];
    let mut load = |_: &str, href: &str| {
        let (name, text) = files.iter().find(|(n, _)| *n == href)?;
        Some(Imported {
            url: format!("https://e.test/css/{name}"),
            sheet: parse(text),
        })
    };
    let main = format!(
        "@import \"a.css\" layer(L); @import \"b.css\"; @import \"n.css\" print; {}",
        ff("z")
    );
    let sheet = StyleSheet::with_imports(
        Origin::Author,
        "https://e.test/main.css",
        parse(&main),
        &mut load,
    );
    let mut st = styles(vec![sheet]);
    st.set_media_env(env(800.0, "screen"));
    assert_eq!(face_names(&st), ["n", "a", "b", "z"]);
    let f = st.font_faces();
    let base = |i: usize| f[i].base.as_deref();
    assert_eq!(base(0), Some("https://e.test/css/n.css"));
    assert_eq!(base(1), Some("https://e.test/css/a.css"));
    assert_eq!(base(2), Some("https://e.test/css/b.css"));
    assert_eq!(base(3), Some("https://e.test/main.css"));
    // `layer(L)` у импорта: грани a и вложенного n — в слое L, ниже безслойных.
    assert_eq!(f[0].layer_order, f[1].layer_order);
    assert!(f[1].layer_order < f[2].layer_order);
    assert_eq!(f[2].layer_order, f[3].layer_order);
}

/// Таблицы UA и пользователя `FontFaceCache` документа не наполняют.
#[test]
fn font_faces_author_only() {
    let st = styles(vec![
        StyleSheet::new(Origin::UserAgent, parse(&ff("ua"))),
        StyleSheet::new(Origin::User, parse(&ff("user"))),
        StyleSheet::new(Origin::Author, parse(&ff("author"))),
    ]);
    assert_eq!(face_names(&st), ["author"]);
}

/// `@container` грань не отсеивает: `RuleSet::AddChildRules` (rule_set.cc:1017, 1054) передаёт
/// `@font-face` в `AddFontFaceRule` без учёта условий контейнера. (`@scope` на верхнем уровне
/// Blink тоже пропускает `@font-face` — `AllowedNestedRules`, css_parser_impl.cc:3342; `css`
/// пока разбирает тело `@scope` как вложенное и отбрасывает его — долг `css`.)
#[test]
fn font_faces_inside_container() {
    let css = format!(
        "{} @container (min-width: 1px) {{ {} }} @layer l {{ @container x {{ {} }} }}",
        ff("a"),
        ff("cq"),
        ff("lc")
    );
    let st = styles(vec![StyleSheet::new(Origin::Author, parse(&css))]);
    assert_eq!(face_names(&st), ["a", "cq", "lc"]);
}

/// Каждый shorthand Chrome 157 (`css_properties.json5`, не алиас, не дескриптор) сериализуется
/// на вычисленном стиле элемента (`all` — не shorthand со списком longhand-ов, пуст отдельно); пусто — только у shorthand-ов за выключенным признаком.
#[test]
fn every_shorthand_serializes_on_resolved_style() {
    let t = tree();
    let mut st = styles(vec![]);
    st.set_standard_font_family(Some("Times New Roman"));
    let style = st.resolve(&t, 2);
    let mut empty = Vec::new();
    let mut total = 0;
    for p in PropertyId::all() {
        if !p.is_property() || !p.is_shorthand() || p.is_alias() {
            continue;
        }
        total += 1;
        if computed_text(&style, p, None).is_none() {
            empty.push((p.name(), p.runtime_flag()));
        }
    }
    assert!(total > 60, "shorthand-ов: {total}");
    // Не перенесены только shorthand-ы за выключенными в Chrome 157 признаками (SPEC, долг).
    let off = ["CSSLineClampAsShorthand", "CSSCornersShorthand", "CSSGridLanesLayout"];
    let bad: Vec<_> = empty.iter().filter(|(_, f)| !f.is_some_and(|f| off.contains(&f))).collect();
    assert!(bad.is_empty(), "{bad:?}");
}

/// Shorthand-ы разрывов и вставок правил (`ValuesForGapDecoration*`, `ValuesForBidirectionalGap*`)
/// и `timeline-trigger` на вычисленных значениях longhand-ов.
#[test]
fn gap_decoration_and_trigger_shorthands() {
    let px = |n: f64| Value::Numeric(n, Unit::Length("px"));
    let mut s = (*ComputedStyle::initial()).clone();
    let set = |s: &mut ComputedStyle, p: &str, v: Value| s.set(PropertyId::from_name(p).unwrap(), v);
    let sh = |s: &ComputedStyle, p: &str| {
        computed_text(s, PropertyId::from_name(p).unwrap(), None).unwrap_or_default()
    };
    for d in ["column", "row"] {
        for (k, v) in [("cap-start", 1.0), ("cap-end", 2.0), ("junction-start", 3.0), ("junction-end", 4.0)] {
            set(&mut s, &format!("{d}-rule-inset-{k}"), px(v));
        }
    }
    for (p, v) in [
        ("column-rule-inset", "1px 2px / 3px 4px"),
        ("row-rule-inset", "1px 2px / 3px 4px"),
        ("rule-inset", "1px 2px / 3px 4px"),
        ("column-rule-inset-cap", "1px 2px"),
        ("rule-inset-junction", "3px 4px"),
        ("column-rule-inset-start", ""),
        ("rule-inset-start", ""),
        ("rule-break", "normal"),
    ] {
        assert_eq!(sh(&s, p), v, "{p}");
    }
    set(&mut s, "row-rule-inset-cap-end", px(5.0));
    assert_eq!(sh(&s, "rule-inset"), "");
    assert_eq!(sh(&s, "rule-inset-cap"), "");
    assert_eq!(sh(&s, "row-rule-inset-cap"), "1px 5px");
    for k in ["cap-start", "cap-end", "junction-start", "junction-end"] {
        set(&mut s, &format!("column-rule-inset-{k}"), px(7.0));
        set(&mut s, &format!("row-rule-inset-{k}"), px(7.0));
    }
    assert_eq!(sh(&s, "rule-inset"), "7px");
    assert_eq!(sh(&s, "rule-inset-start"), "7px");
    assert_eq!(sh(&s, "column-rule-inset-end"), "7px");

    assert_eq!(sh(&s, "timeline-trigger"), "none");
    set(&mut s, "timeline-trigger-name", Value::CustomIdent("--t".to_owned()));
    assert_eq!(sh(&s, "timeline-trigger"), "--t");
    assert_eq!(sh(&s, "timeline-trigger-activation-range"), "normal");
    assert_eq!(sh(&s, "timeline-trigger-active-range"), "auto");
}

fn deep() -> Tree {
    Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "div", "", ""),
        node(Some(1), "p", "", ""),
        node(Some(2), "span", "", ""),
    ])
}

/// Виды без подсветки (`GetPseudoId`, css_selector.cc:392): правило сопоставляется, стиль
/// наследуется от хозяина; без правил стиль есть всё равно (`StyleResolver::ResolveStyle`,
/// style_resolver.cc:1452; WPT `cssom/getComputedStyle-pseudo-picker.html`: `div` без правил —
/// `background-color: rgba(0, 0, 0, 0)`).
#[test]
fn pseudo_kinds_without_highlight() {
    let t = deep();
    for (sel, pseudo) in [
        ("::placeholder", Pseudo::Placeholder),
        ("::backdrop", Pseudo::Backdrop),
        ("::checkmark", Pseudo::Checkmark),
        ("::picker-icon", Pseudo::PickerIcon),
        ("::picker(select)", Pseudo::PickerSelect),
        ("::file-selector-button", Pseudo::FileSelectorButton),
        ("::details-content", Pseudo::DetailsContent),
    ] {
        let css = format!(
            "div {{ color: #ff0000 }} p{sel} {{ background-color: #00ff00; display: flex }}"
        );
        let mut st = styles(vec![sheet(Origin::Author, &css)]);
        let p = st.resolve_pseudo(&t, 2, pseudo);
        assert_eq!(text(&p, "background-color"), "rgb(0, 255, 0)", "{sel}");
        assert_eq!(text(&p, "display"), "flex", "{sel}");
        // Наследуемое — от хозяина.
        assert_eq!(text(&p, "color"), "rgb(255, 0, 0)", "{sel}");
        // Другой хозяин и другой вид правила не касаются.
        let other = st.resolve_pseudo(&t, 1, pseudo);
        assert_eq!(text(&other, "background-color"), "rgba(0, 0, 0, 0)", "{sel}");
        assert_eq!(text(&other, "display"), "inline", "{sel}");
        assert_eq!(text(&st.resolve(&t, 2), "background-color"), "rgba(0, 0, 0, 0)", "{sel}");
    }
    // `::-webkit-input-placeholder` — не `::placeholder` (`GetPseudoId` даёт `kPseudoIdNone`,
    // css_selector.cc:773): его правила вида не задают.
    let mut st = styles(vec![sheet(
        Origin::Author,
        "p::placeholder { color: #0000ff } p::-webkit-input-placeholder { color: #ff0000 }",
    )]);
    assert_eq!(text(&st.resolve_pseudo(&t, 2, Pseudo::Placeholder), "color"), "rgb(0, 0, 255)");
    // Элемент тени подсказки берёт правила обоих (одна корзина `ua_shadow_pseudo`,
    // rule_set.cc:407): равная специфичность — побеждает позднее.
    assert_eq!(text(&st.resolve_pseudo(&t, 2, Pseudo::InputPlaceholder), "color"), "rgb(255, 0, 0)");
    let mut st = styles(vec![sheet(Origin::Author, "p::placeholder { color: #0000ff }")]);
    assert_eq!(text(&st.resolve_pseudo(&t, 2, Pseudo::InputPlaceholder), "color"), "rgb(0, 0, 255)");
    // Нет раскладки: боксов эти виды не порождают.
    assert!(st.pseudo_box(&t, 2, Pseudo::Placeholder).is_none());
}

/// Неизвестные псевдоэлементы и `::picker()` без `select` правил не создают; `::highlight(a)`
/// (вид с аргументом) не затрагивает ни элемент, ни `::selection`.
#[test]
fn unknown_pseudo_elements_do_not_apply() {
    let t = deep();
    let mut st = styles(vec![sheet(
        Origin::Author,
        "p::foo { color: #ff0000 } p::picker(foo) { color: #ff0000 } p::highlight(a) { color: #ff0000 }",
    )]);
    assert_eq!(text(&st.resolve(&t, 2), "color"), "rgb(0, 0, 0)");
    for k in [Pseudo::Selection, Pseudo::PickerSelect, Pseudo::Before] {
        assert_eq!(text(&st.resolve_pseudo(&t, 2, k), "color"), "rgb(0, 0, 0)", "{k:?}");
    }
}

/// Подсветка: фильтр `kValidForHighlight` (rule_set.cc:92), наследование от родителя подсветки
/// с копированием всех свойств (`CreateNewClonedStyle`, style_resolver.cc:1580), шрифт — от
/// хозяина (`CopyHighlightPropertiesFrom`); `getComputedStyle(span, '::selection')` под
/// `p::selection` — красный (element.cc:10713).
#[test]
fn highlight_pseudo_inheritance() {
    let t = deep();
    for (sel, pseudo) in [
        ("selection", Pseudo::Selection),
        ("target-text", Pseudo::TargetText),
        ("spelling-error", Pseudo::SpellingError),
        ("grammar-error", Pseudo::GrammarError),
    ] {
        let css = format!(
            "div {{ font-size: 20px }} span {{ font-size: 10px }} \
             p::{sel} {{ color: #ff0000; background-color: #0000ff; display: flex; margin-top: 5px }}"
        );
        let mut st = styles(vec![sheet(Origin::Author, &css)]);
        let p = st.resolve_pseudo(&t, 2, pseudo);
        assert_eq!(text(&p, "color"), "rgb(255, 0, 0)", "{sel}");
        assert_eq!(text(&p, "background-color"), "rgb(0, 0, 255)", "{sel}");
        // `display` и `margin-top` — не `valid_for_highlight`: правило их не задаёт.
        assert_eq!(text(&p, "display"), "inline", "{sel}");
        assert_eq!(text(&p, "margin-top"), "0px", "{sel}");
        // Потомок: родитель подсветки — стиль вида у `p`; даже непереданное по наследованию
        // (`background-color`, `display`) берётся от него, шрифт — свой.
        let s = st.resolve_pseudo(&t, 3, pseudo);
        assert_eq!(text(&s, "color"), "rgb(255, 0, 0)", "{sel}");
        assert_eq!(text(&s, "background-color"), "rgb(0, 0, 255)", "{sel}");
        assert_eq!(text(&s, "display"), "inline", "{sel}");
        assert_eq!(text(&s, "font-size"), "10px", "{sel}");
        // Предок без правил: начальный стиль, не стиль элемента.
        let d = st.resolve_pseudo(&t, 1, pseudo);
        assert_eq!(text(&d, "background-color"), "rgba(0, 0, 0, 0)", "{sel}");
    }
}

/// `color` подсветки, не заданный ни ей, ни родителями, и `currentcolor` — цвет хозяина
/// (`StyleAdjuster`, style_adjuster.cc:1306; Chrome 157: `color_scheme.tsv` крейта `page`,
/// `input::selection` в тёмном корне); заданный — свой и у потомка.
#[test]
fn highlight_color_of_the_host() {
    let t = deep();
    for (css, want) in [
        ("", ["rgb(1, 1, 1)", "rgb(2, 2, 2)"]),
        ("div::selection { background-color: #ff0000 }", ["rgb(1, 1, 1)", "rgb(2, 2, 2)"]),
        ("p::selection { color: currentcolor }", ["rgb(1, 1, 1)", "rgb(2, 2, 2)"]),
        ("p::selection { color: #ff0000 }", ["rgb(255, 0, 0)", "rgb(255, 0, 0)"]),
        ("p::selection { color: #ff0000 } span::selection { color: currentcolor }", ["rgb(255, 0, 0)", "rgb(2, 2, 2)"]),
        ("p::selection { color: #ff0000 } span::selection { color: inherit }", ["rgb(255, 0, 0)", "rgb(255, 0, 0)"]),
    ] {
        let css = format!("p {{ color: #010101 }} span {{ color: #020202 }} {css}");
        let mut st = styles(vec![sheet(Origin::Author, &css)]);
        let got = [2, 3].map(|i| text(&st.resolve_pseudo(&t, i, Pseudo::Selection), "color"));
        assert_eq!(got, want, "{css}");
    }
}

/// Предок без правил не прерывает цепочку; без правил у всех — начальный стиль; смена
/// правил хозяина сбрасывает кэш подсветки потомка.
#[test]
fn highlight_chain_and_cache() {
    let mut t = deep();
    let mut st = styles(vec![sheet(
        Origin::Author,
        "div::selection { color: #ff0000 } .x::selection { color: #00ff00 } \
         span { background-color: #0000ff; display: inline-block }",
    )]);
    // `p` без правил — `span` наследует от `div::selection`.
    let s = st.resolve_pseudo(&t, 3, Pseudo::Selection);
    assert_eq!(text(&s, "color"), "rgb(255, 0, 0)");
    // Не `valid_for_highlight` — от хозяина-предка, не от `span`.
    assert_eq!(text(&s, "background-color"), "rgba(0, 0, 0, 0)");
    assert!(Arc::ptr_eq(&s, &st.resolve_pseudo(&t, 3, Pseudo::Selection)));
    t.0[2].class = "x";
    st.invalidate(2, Change::Element);
    let s = st.resolve_pseudo(&t, 3, Pseudo::Selection);
    assert_eq!(text(&s, "color"), "rgb(0, 255, 0)");
    // Без правил вообще — начальный стиль (`InitialStyleForElement`), а не стиль элемента.
    let mut st = styles(vec![sheet(Origin::Author, "span { background-color: #0000ff }")]);
    let s = st.resolve_pseudo(&t, 3, Pseudo::Selection);
    assert_eq!(text(&s, "background-color"), "rgba(0, 0, 0, 0)");
}

/// `::highlight(name)`: правила по имени (регистр важен, экранирование снято разбором);
/// наследование — как у прочей подсветки (`StyleHighlightData::Style`, style_highlight_data.cc:63).
#[test]
fn custom_highlight_by_name() {
    let t = deep();
    let mut st = styles(vec![sheet(
        Origin::Author,
        "div::highlight(a) { color: #00ff00 } p::highlight(b) { color: #ff0000 } \
         p::highlight(n\\61me) { color: #0000ff } p::highlight(A) { color: #123456 }",
    )]);
    let c = |st: &mut Styles, i, n| text(&st.resolve_pseudo(&t, i, Pseudo::highlight(n)), "color");
    assert_eq!(c(&mut st, 1, "a"), "rgb(0, 255, 0)");
    assert_eq!(c(&mut st, 3, "a"), "rgb(0, 255, 0)");
    assert_eq!(c(&mut st, 2, "b"), "rgb(255, 0, 0)");
    assert_eq!(c(&mut st, 1, "b"), "rgb(0, 0, 0)");
    assert_eq!(c(&mut st, 2, "name"), "rgb(0, 0, 255)");
    assert_eq!(c(&mut st, 2, "A"), "rgb(18, 52, 86)");
    assert_eq!(c(&mut st, 2, "a"), "rgb(0, 255, 0)");
    assert_eq!(c(&mut st, 2, "missing"), "rgb(0, 0, 0)");
    assert_eq!(text(&st.resolve_pseudo(&t, 2, Pseudo::Selection), "color"), "rgb(0, 0, 0)");
}

/// Нет предка с правилами вида: родитель подсветки — начальный стиль, от хозяина только
/// `CopyHighlightPropertiesFrom` (шрифт, `line-height`, переменные) и `color`; element.cc:10713-10723,
/// style_resolver.cc:1946-1951. UA-правило `html::spelling-error` не протаскивает стиль `html`.
#[test]
fn highlight_without_rules_starts_from_initial_style() {
    let t = deep();
    let mut st = styles(vec![sheet(
        Origin::Author,
        "div { display: block; width: 50px; background-color: #0000ff; color: #0000ff; \
         font-size: 20px; line-height: 30px; --v: 1 } \
         html::spelling-error { color: #ff0000 }",
    )]);
    for pseudo in [Pseudo::Selection, Pseudo::TargetText, Pseudo::GrammarError, Pseudo::highlight("x")] {
        let s = st.resolve_pseudo(&t, 1, pseudo);
        assert_eq!(text(&s, "display"), "inline", "{pseudo:?}");
        assert_eq!(text(&s, "width"), "auto", "{pseudo:?}");
        assert_eq!(text(&s, "background-color"), "rgba(0, 0, 0, 0)", "{pseudo:?}");
        // От хозяина: `color` (`highlight_color_of_the_host`), шрифт, `line-height`, переменные.
        assert_eq!(text(&s, "color"), "rgb(0, 0, 255)", "{pseudo:?}");
        assert_eq!(text(&s, "font-size"), "20px", "{pseudo:?}");
        assert_eq!(text(&s, "line-height"), "30px", "{pseudo:?}");
        assert_eq!(var(&s, "--v").as_deref(), Some("1"), "{pseudo:?}");
    }
    // Потомок корня: `color` наследуется от подсветки `html`, `display` — начальный.
    let s = st.resolve_pseudo(&t, 1, Pseudo::SpellingError);
    assert_eq!(text(&s, "color"), "rgb(255, 0, 0)");
    let s = st.resolve_pseudo(&t, 2, Pseudo::SpellingError);
    assert_eq!(text(&s, "color"), "rgb(255, 0, 0)");
    assert_eq!(text(&s, "display"), "inline");
}

/// Глубокая цепочка: разрешений стиля подсветки линейно по глубине (кэш до поиска родителя,
/// ранний выход без правил вида).
#[test]
fn highlight_resolution_is_linear_in_depth() {
    const DEPTH: u32 = 200;
    let mut nodes = vec![node(None, "html", "", "")];
    for i in 1..DEPTH {
        nodes.push(node(Some(i - 1), "div", "", ""));
    }
    let t = Tree::new(nodes);
    let leaf = DEPTH - 1;
    for (css, want) in [
        ("div { color: #ff0000 }", "rgb(255, 0, 0)"),
        ("html::selection { color: #00ff00 }", "rgb(0, 255, 0)"),
    ] {
        let mut st = styles(vec![sheet(Origin::Author, css)]);
        st.resolve(&t, leaf);
        LOCAL_NAME_CALLS.with(|c| c.set(0));
        let s = st.resolve_pseudo(&t, leaf, Pseudo::Selection);
        assert_eq!(text(&s, "color"), want, "{css}");
        let calls = LOCAL_NAME_CALLS.with(|c| c.get());
        assert!(calls <= 2 * DEPTH, "{css}: {calls} разрешений");
        // Повтор — из кэша.
        LOCAL_NAME_CALLS.with(|c| c.set(0));
        assert!(Arc::ptr_eq(&s, &st.resolve_pseudo(&t, leaf, Pseudo::Selection)));
        assert!(LOCAL_NAME_CALLS.with(|c| c.get()) <= 1, "{css}");
    }
}

#[test]
fn pseudo_matched_as_has_pseudo_element_style() {
    let t = deep();
    // Правил вида нет.
    let mut st = styles(vec![sheet(Origin::Author, "p { color: #ff0000 }")]);
    assert!(st.pseudo_matched(&t, 2, Pseudo::Placeholder).is_none());
    // Правило есть, селектор хозяину не подошёл.
    let mut st = styles(vec![sheet(
        Origin::Author,
        "div::placeholder { background-color: #00ff00 }",
    )]);
    assert!(st.pseudo_matched(&t, 2, Pseudo::Placeholder).is_none());
    // Подошло: тот же стиль, что у `resolve_pseudo`; другому хозяину — `None`.
    let mut st = styles(vec![sheet(
        Origin::Author,
        "p::placeholder { background-color: #00ff00 }",
    )]);
    let m = st.pseudo_matched(&t, 2, Pseudo::Placeholder).expect("matched");
    assert!(Arc::ptr_eq(&m, &st.resolve_pseudo(&t, 2, Pseudo::Placeholder)));
    assert_eq!(text(&m, "background-color"), "rgb(0, 255, 0)");
    assert!(st.pseudo_matched(&t, 1, Pseudo::Placeholder).is_none());
    // Кому нужно правило с объявленным `content` (element_rule_collector.cc:1384), кому нет;
    // `getComputedStyle` стиль отдаёт всегда.
    for (name, p, needs) in [
        ("before", Pseudo::Before, true),
        ("after", Pseudo::After, true),
        ("checkmark", Pseudo::Checkmark, true),
        ("picker-icon", Pseudo::PickerIcon, true),
        ("marker", Pseudo::Marker, false),
        ("backdrop", Pseudo::Backdrop, false),
        ("placeholder", Pseudo::Placeholder, false),
        ("first-line", Pseudo::FirstLine, false),
        ("first-letter", Pseudo::FirstLetter, false),
        ("selection", Pseudo::Selection, false),
        ("target-text", Pseudo::TargetText, false),
        ("spelling-error", Pseudo::SpellingError, false),
        ("grammar-error", Pseudo::GrammarError, false),
        ("highlight(a)", Pseudo::highlight("a"), false),
        ("picker(select)", Pseudo::PickerSelect, false),
        ("file-selector-button", Pseudo::FileSelectorButton, false),
        ("details-content", Pseudo::DetailsContent, false),
    ] {
        for origin in [Origin::Author, Origin::UserAgent] {
            let css = |more: &str| format!("p::{name} {{ color: #00ff00 }} {more}");
            let mut st = styles(vec![sheet(origin, &css(""))]);
            assert_eq!(st.pseudo_matched(&t, 2, p).is_some(), !needs, "{name}");
            assert_eq!(text(&st.resolve_pseudo(&t, 2, p), "color"), "rgb(0, 255, 0)", "{name}");
            // Бит ставит одно правило с любым `content`, стиль — по всем подошедшим.
            let mut st = styles(vec![sheet(origin, &css(&format!("p::{name} {{ content: none }}")))]);
            let s = st.pseudo_matched(&t, 2, p).expect(name);
            assert_eq!(text(&s, "color"), "rgb(0, 255, 0)", "{name}");
        }
    }
    let mut st = styles(vec![sheet(Origin::Author, "p::before { color: #00ff00 }")]);
    assert!(st.pseudo_box(&t, 2, Pseudo::Before).is_none());
    // Хозяин `display: none`.
    let mut st = styles(vec![sheet(
        Origin::Author,
        "p { display: none } p::placeholder { color: #00ff00 }",
    )]);
    assert!(st.pseudo_matched(&t, 2, Pseudo::Placeholder).is_none());
}

/// Элемент тени: ребёнок корня хозяина `host` (область `host + 1`).
fn shadow_node(host: u32, tag: &'static str, class: &'static str) -> Node {
    Node {
        in_root: true,
        scope: host + 1,
        ..node(Some(host), tag, class, "")
    }
}

/// Таблица автора теневого корня хозяина `host`.
fn shadow_sheet(host: u32, text: &str) -> StyleSheet {
    sheet(Origin::Author, text).with_tree_scope(host + 1)
}

/// `html` → `div#host.box` (хозяин) → тень: `div.inner`, `slot` → назначенный ему светлый `p`.
fn shadow_tree() -> Tree {
    let mut host = node(Some(0), "div", "box", "host");
    host.host = true;
    let mut light = node(Some(3), "p", "", "");
    light.dom = Some(1);
    light.slot = Some(3);
    Tree::new(vec![
        node(None, "html", "", ""),
        host,
        shadow_node(1, "div", "inner"),
        shadow_node(1, "slot", ""),
        light,
    ])
}

#[test]
fn shadow_rules_stay_in_their_tree() {
    // CSS Scoping 1 §3: правила документа не достают до элементов тени, правила тени — до
    // документа; UA — везде.
    let t = shadow_tree();
    let mut st = styles(vec![
        sheet(Origin::UserAgent, "div { padding-left: 4px }"),
        sheet(Origin::Author, "div { margin-top: 1px } .inner { margin-left: 1px }"),
        shadow_sheet(1, "div { margin-top: 2px } p { margin-left: 2px } .box { margin-right: 2px }"),
    ]);
    let host = st.resolve(&t, 1);
    let inner = st.resolve(&t, 2);
    let light = st.resolve(&t, 4);
    assert_eq!(text(&host, "margin-top"), "1px");
    assert_eq!(text(&host, "margin-right"), "0px");
    assert_eq!(text(&inner, "margin-top"), "2px");
    assert_eq!(text(&inner, "margin-left"), "0px");
    assert_eq!(text(&inner, "padding-left"), "4px");
    assert_eq!(text(&light, "margin-left"), "0px");
}

#[test]
fn host_rules_and_tree_context() {
    // `:host` — только хозяин; у обычных объявлений побеждает внешний контекст (документ), у
    // важных — внутренний (тень), раньше специфичности (CSS Scoping 1 §3.3, Cascade 5 §6.2).
    let t = shadow_tree();
    let mut st = styles(vec![
        sheet(
            Origin::Author,
            "div { margin-top: 1px; padding-top: 1px !important } div { padding-left: 1px }",
        ),
        shadow_sheet(
            1,
            ":host { margin-top: 5px; margin-left: 5px; padding-top: 5px !important }
             :host(#host) { padding-left: 5px !important; margin-bottom: 5px }
             :host(.other) { margin-right: 5px }
             :host.box { padding-right: 5px }
             :host div { padding-bottom: 6px }
             :host { color: #00ff00 }",
        ),
    ]);
    let host = st.resolve(&t, 1);
    assert_eq!(text(&host, "margin-top"), "1px");
    assert_eq!(text(&host, "margin-left"), "5px");
    assert_eq!(text(&host, "padding-top"), "5px");
    assert_eq!(text(&host, "padding-left"), "5px");
    assert_eq!(text(&host, "margin-bottom"), "5px");
    assert_eq!(text(&host, "margin-right"), "0px");
    // Хозяин без признаков: класс в составном с `:host` не совпадает.
    assert_eq!(text(&host, "padding-right"), "0px");
    // Комбинатор от ребёнка корня к хозяину; `:host` внутри тени — не у себя.
    let inner = st.resolve(&t, 2);
    assert_eq!(text(&inner, "padding-bottom"), "6px");
    assert_eq!(text(&inner, "margin-left"), "0px");
    assert_eq!(text(&inner, "color"), "rgb(0, 255, 0)");
}

#[test]
fn slotted_rules() {
    // `::slotted()` — назначенным узлам слотов тени; внешний контекст (документ) побеждает в
    // обычных; без `::slotted` правила тени светлых узлов не достают.
    let t = shadow_tree();
    let mut st = styles(vec![
        sheet(Origin::Author, "p { margin-top: 1px; padding-top: 1px !important }"),
        shadow_sheet(
            1,
            "::slotted(p) { margin-top: 3px; margin-left: 3px; padding-top: 3px !important }
             slot::slotted(*) { margin-right: 3px }
             div::slotted(p) { margin-bottom: 3px }
             ::slotted(div) { padding-left: 3px }",
        ),
    ]);
    let light = st.resolve(&t, 4);
    assert_eq!(text(&light, "margin-top"), "1px");
    assert_eq!(text(&light, "margin-left"), "3px");
    assert_eq!(text(&light, "padding-top"), "3px");
    assert_eq!(text(&light, "margin-right"), "3px");
    assert_eq!(text(&light, "margin-bottom"), "0px");
    assert_eq!(text(&light, "padding-left"), "0px");
    // Сам слот `::slotted` не стилизует.
    assert_eq!(text(&st.resolve(&t, 3), "margin-right"), "0px");
}

#[test]
fn layers_are_per_tree() {
    // Порядок слоёв — свой у каждой области: `b, a` документа не меняет порядок тени.
    let t = shadow_tree();
    let mut st = styles(vec![
        sheet(Origin::Author, "@layer b, a;"),
        shadow_sheet(1, "@layer a { div { margin-top: 1px } } @layer b { div { margin-top: 2px } }"),
    ]);
    assert_eq!(text(&st.resolve(&t, 2), "margin-top"), "2px");
}

#[test]
fn shadow_matching_is_linear_in_nesting() {
    // Вложенные тени глубины `d`: в каждой — свой хозяин и таблица. Правила сопоставляются только
    // в своей области, поэтому работа на элемент не растёт с глубиной.
    fn calls(d: u32) -> u32 {
        let mut nodes = vec![node(None, "html", "", ""), node(Some(0), "div", "", "")];
        let mut sheets = vec![sheet(Origin::Author, "div { margin-top: 1px } :host { margin-left: 1px }")];
        for host in 1..d {
            nodes[host as usize].host = true;
            nodes.push(shadow_node(host, "div", ""));
            sheets.push(shadow_sheet(
                host,
                "div { margin-top: 1px } :host { margin-left: 1px } :host div { color: #00ff00 }",
            ));
        }
        let t = Tree::new(nodes);
        let mut st = styles(sheets);
        MATCH_CALLS.with(|c| c.set(0));
        for i in 0..t.0.len() as u32 {
            st.resolve(&t, i);
        }
        MATCH_CALLS.with(|c| c.get())
    }
    let (a, b) = (calls(20), calls(40));
    assert!(b <= 2 * a + 8, "{a} → {b}");
}

/// Генератор документа и таблицы для проверки фильтра предков: детерминированный (LCG),
/// классы из пула в смешанном регистре, вложенность до дюжины уровней.
mod filter {
    use super::*;
    use selectors::context::SelectorCaches;
    use selectors::matching::{MatchingForInvalidation, MatchingMode, NeedsSelectorFlags, matches_selector};

    struct Rng(u64);
    impl Rng {
        fn next(&mut self, n: usize) -> usize {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((self.0 >> 33) as usize) % n
        }
    }

    fn leak(s: String) -> &'static str {
        Box::leak(s.into_boxed_str())
    }

    /// Теги: HTML и SVG (с заглавными буквами в имени).
    const TAGS: [&str; 10] =
        ["div", "span", "a", "p", "ul", "li", "section", "foreignObject", "linearGradient", "clipPath"];

    /// Документ с тенями: каждый `shadow`-й элемент — хозяин; его тень — `div` со `slot` внутри,
    /// прежние дети хозяина назначены слоту (плоский родитель — слот, DOM-родитель — хозяин).
    fn document(r: &mut Rng, n: usize, quirks: QuirksMode, classes: usize, shadow: usize) -> Tree {
        let mut nodes = vec![node(None, "html", "", ""), node(Some(0), "body", "", "")];
        for i in 2..n {
            let parent = if r.next(4) == 0 { r.next(i) } else { i - 1 - r.next(i.min(6)) };
            let words: Vec<String> = (0..r.next(4))
                .map(|_| {
                    let k = r.next(classes);
                    if quirks == QuirksMode::Quirks && k.is_multiple_of(3) { format!("C{k}") } else { format!("c{k}") }
                })
                .collect();
            let id = if r.next(10) == 0 {
                let k = r.next(20);
                leak(if quirks == QuirksMode::Quirks && k.is_multiple_of(2) { format!("I{k}") } else { format!("i{k}") })
            } else {
                ""
            };
            nodes.push(node(Some(parent as u32), TAGS[r.next(TAGS.len())], leak(words.join(" ")), id));
        }
        let hosts: Vec<usize> = if shadow == 0 { Vec::new() } else { (2..n).step_by(shadow).collect() };
        for &h in &hosts {
            let root = nodes.len() as u32;
            nodes[h].host = true;
            // `own_shadow_scope` = индекс хозяина + 1: область тени `h + 1`.
            let mut inner = shadow_node(h as u32, "div", leak(format!("c{}", r.next(classes))));
            inner.scope = h as u32 + 1;
            nodes.push(inner);
            let mut slot = shadow_node(h as u32, "slot", "");
            slot.in_root = false;
            slot.parent = Some(root);
            nodes.push(slot);
            for node in nodes.iter_mut().take(n).filter(|x| x.parent == Some(h as u32)) {
                node.parent = Some(root + 1);
                node.dom = Some(h as u32);
                node.slot = Some(root + 1);
            }
        }
        Tree(nodes, quirks)
    }

    /// Селектор: плоская запись для прямого сопоставления и, если нужно, вложенная запись
    /// правила (`внешний { вложенный }`) с тем же смыслом.
    struct Sel {
        flat: String,
        nested: Option<(String, String)>,
    }

    fn selector(r: &mut Rng, classes: usize) -> Sel {
        let c = |r: &mut Rng| format!(".c{}", r.next(classes));
        let t = |r: &mut Rng| TAGS[r.next(TAGS.len())].to_string();
        let flat = |flat: String| Sel { flat, nested: None };
        match r.next(19) {
            0 => flat(c(r)),
            1 => flat(format!("{} {}", c(r), c(r))),
            2 => flat(format!("{} > {}", c(r), c(r))),
            3 => flat(format!("{} {} {}", c(r), c(r), c(r))),
            4 => flat(format!("{} {} {}", t(r), c(r), t(r))),
            5 => flat(format!("#i{} {}", r.next(20), c(r))),
            6 => flat(format!("{} + {}", c(r), c(r))),
            7 => flat(format!("{} ~ {} {}", c(r), c(r), t(r))),
            8 => flat(format!(":is({}, {}) {}", c(r), c(r), c(r))),
            9 => flat(format!(":where({} {}) {}", c(r), t(r), c(r))),
            10 => flat(format!("{}:not({}) {}", c(r), c(r), c(r))),
            11 => flat(format!("* {}", c(r))),
            12 => flat(format!("{} {}::before", c(r), c(r))),
            13 => flat(format!("{} > {} {}", t(r), t(r), c(r))),
            14 => flat(format!("[data-x] {}", c(r))),
            15 => {
                let (a, b) = (c(r), c(r));
                Sel { flat: format!("{a} {b}"), nested: Some((a, format!("& {b}"))) }
            }
            16 => {
                let (a, b, x) = (c(r), c(r), t(r));
                Sel { flat: format!("{b} {x} {a}"), nested: Some((a, format!("{b} {x} &"))) }
            }
            17 => flat(format!("#I{} {}", r.next(20), c(r))),
            _ => flat(format!("{} {}:first-child", c(r), t(r))),
        }
    }

    fn with_content(pseudo: bool, rule: usize) -> bool {
        pseudo && rule.is_multiple_of(2)
    }

    /// Правила `selectors` по одному на запись: свойство и победитель определяются
    /// специфичностью и порядком, ожидание — прямое сопоставление без фильтра.
    fn check(quirks: QuirksMode, seed: u64, n: usize, rules: usize, classes: usize, shadow: usize, shuffled: bool) {
        let mut r = Rng(seed);
        let t = document(&mut r, n, quirks, classes, shadow);
        let mut css = String::new();
        let mut parsed = Vec::new();
        for i in 0..rules {
            let sel = selector(&mut r, classes);
            let s = sel.flat;
            let list = untra_css::parse_selector_list(&s).unwrap_or_else(|| panic!("{s}"));
            let prop = ["margin-top", "margin-left", "padding-top"][i % 3];
            let pseudo = s.contains("::before");
            let prop = if pseudo { "padding-left" } else { prop };
            // Половина правил `::before` — без `content`: стиль даёт, `HasPseudoElementStyle` — нет.
            let content = if with_content(pseudo, i) { "; content: 'x'" } else { "" };
            match sel.nested {
                Some((outer, inner)) => css.push_str(&format!("{outer} {{ {inner} {{ {prop}: {}px{content} }} }}\n", i + 1)),
                None => css.push_str(&format!("{s} {{ {prop}: {}px{content} }}\n", i + 1)),
            }
            parsed.push((list, prop, pseudo));
        }
        let mut sheets = vec![sheet(Origin::Author, &css)];
        // Та же таблица в каждой тени: элементы тени получают её правила, как документ — свои.
        for (h, node) in t.0.iter().enumerate() {
            if node.host {
                sheets.push(shadow_sheet(h as u32, &css));
            }
        }
        let mut st = styles(sheets);
        let mut caches = SelectorCaches::default();
        let (mut hits, mut pseudo_hits) = (0, 0);
        // Порядок обхода: по номерам или вперемешку (цепочки предков соседних вызовов `walk`
        // тогда не имеют общего начала и меняются целиком).
        let mut order: Vec<u32> = (0..t.0.len() as u32).collect();
        if shuffled {
            for k in (1..order.len()).rev() {
                order.swap(k, r.next(k + 1));
            }
        }
        for i in order {
            let mut winner: std::collections::HashMap<&str, (u32, usize)> = std::collections::HashMap::new();
            let mut boxed = false;
            for (k, (list, prop, pseudo)) in parsed.iter().enumerate() {
                let mode = if *pseudo { MatchingMode::ForStatelessPseudoElement } else { MatchingMode::Normal };
                let mut cx = MatchingContext::new(
                    mode,
                    None,
                    &mut caches,
                    quirks,
                    NeedsSelectorFlags::No,
                    MatchingForInvalidation::No,
                );
                let sel = &list.slice()[0];
                if matches_selector(sel, 0, None, El(&t, i), &mut cx) {
                    boxed |= with_content(*pseudo, k);
                    let key = (untra_css::specificity(sel), k);
                    let w = winner.entry(*prop).or_insert((0, usize::MAX));
                    if w.1 == usize::MAX || key > *w {
                        *w = (key.0, key.1);
                    }
                }
            }
            let want = |p: &str| winner.get(p).map_or("0px".to_string(), |w| format!("{}px", w.1 + 1));
            let el = st.resolve(&t, i);
            for p in ["margin-top", "margin-left", "padding-top"] {
                assert_eq!(text(&el, p), want(p), "element {i} {p}");
            }
            hits += winner.keys().filter(|p| **p != "padding-left").count();
            // Без подошедших правил с `content` стиля нет; с ними он тот же, что у `resolve_pseudo`.
            let m = st.pseudo_matched(&t, i, Pseudo::Before);
            let b = st.resolve_pseudo(&t, i, Pseudo::Before);
            assert_eq!(text(&b, "padding-left"), want("padding-left"), "::before of {i}");
            assert_eq!(m.is_some(), boxed, "::before of {i}");
            assert!(m.is_none_or(|m| *m == *b), "::before of {i}");
            pseudo_hits += usize::from(winner.contains_key("padding-left"));
        }
        assert!(hits > n / 4 && pseudo_hits > 0, "тест вырожден: {hits} {pseudo_hits}");
    }

    #[test]
    fn ancestor_filter_keeps_matches() {
        check(QuirksMode::NoQuirks, 7, 400, 300, 24, 0, false);
        check(QuirksMode::NoQuirks, 99, 400, 300, 12, 0, false);
        check(QuirksMode::NoQuirks, 7, 400, 300, 24, 0, true);
    }

    #[test]
    fn ancestor_filter_keeps_matches_in_shadow_trees() {
        check(QuirksMode::NoQuirks, 11, 400, 300, 12, 7, false);
        check(QuirksMode::Quirks, 23, 400, 300, 12, 9, false);
        check(QuirksMode::NoQuirks, 11, 400, 300, 12, 7, true);
    }

    #[test]
    fn ancestor_filter_keeps_matches_in_quirks() {
        check(QuirksMode::Quirks, 5, 400, 300, 24, 0, false);
        check(QuirksMode::Quirks, 5, 400, 300, 24, 0, true);
    }

    /// Цена каскада всех элементов: время и число обращений сопоставления к дереву.
    #[test]
    #[ignore = "замер"]
    fn bench_cascade() {
        let mut r = Rng(1);
        let t = document(&mut r, 3000, QuirksMode::NoQuirks, 120, 0);
        let css: String = (0..4000)
            .map(|i| format!("{} {{ margin-top: {}px }}\n", selector(&mut r, 120).flat, i % 90))
            .collect();
        let mut st = styles(vec![sheet(Origin::Author, &css)]);
        MATCH_CALLS.with(|c| c.set(0));
        let at = std::time::Instant::now();
        for i in 0..t.0.len() as u32 {
            st.resolve(&t, i);
        }
        println!("cascade {} ms, tree calls {}", at.elapsed().as_millis(), MATCH_CALLS.with(|c| c.get()));
    }
}

/// Анимированные значения в каскаде (`StyleTree::animations`). Ожидания — style_cascade_test.cc
/// Blink и WPT, источник — у теста.
mod animations {
    use super::*;

    /// Заданное значение longhand-а `prop` из объявления `decl: v` (`decl` — он сам или шорткат).
    fn specified(prop: PropertyId, decl: &str, v: &str) -> Value {
        block(&[(decl, v, false)])
            .declarations()
            .find(|d| d.property.resolve() == prop)
            .unwrap_or_else(|| panic!("{decl}: {v}"))
            .value
            .clone()
    }

    /// Кадры `from` → `to` с заменой; `None` — нейтральный.
    pub fn anim(p: &str, from: Option<&str>, to: Option<&str>, fraction: f64) -> AnimatedDecl {
        let standard = PropertyId::from_name(p).filter(|_| !p.starts_with("--"));
        let end = |v: Option<&str>| {
            let op = if v.is_some() {
                Composite::Replace
            } else {
                Composite::Add
            };
            let value = |v: &str| match standard {
                Some(prop) => specified(prop, p, v),
                // Как в `CustomDeclaration`.
                None => match ValueId::from_name(v).map(Value::Ident) {
                    Some(wide) if wide.is_css_wide() => wide,
                    _ => Value::Unparsed(v.to_owned()),
                },
            };
            (v.map(value), op)
        };
        let ((from, from_composite), (to, to_composite)) = (end(from), end(to));
        AnimatedDecl {
            prop: standard.map_or_else(|| AnimatedProp::Custom(p.into()), AnimatedProp::from),
            from,
            to,
            from_composite,
            to_composite,
            fraction,
            origin: AnimationOrigin::Animation,
        }
    }

    /// `html` → `div.p` → `div.t` → `span.c`; анимирован `div.t`.
    pub fn tree(anims: Vec<AnimatedDecl>) -> Tree {
        let mut t = node(Some(1), "div", "t", "");
        t.anims = vec![(None, anims)];
        Tree::new(vec![
            node(None, "html", "", ""),
            node(Some(0), "div", "p", ""),
            t,
            node(Some(2), "span", "c", ""),
        ])
    }

    /// Стиль `div.t` при таблице автора `css`.
    pub fn animated(css: &str, anims: Vec<AnimatedDecl>) -> Arc<ComputedStyle> {
        styles(vec![sheet(Origin::Author, css)]).resolve(&tree(anims), 2)
    }

    /// `AuthorImportantWinOverAnimations` (:2634).
    #[test]
    fn important_wins_over_animation() {
        let s = animated(
            ".t { width: 40px; height: 40px !important }",
            vec![
                anim("width", Some("10px"), Some("20px"), 0.5),
                anim("height", Some("10px"), Some("20px"), 0.5),
            ],
        );
        assert_eq!(text(&s, "width"), "15px");
        assert_eq!(text(&s, "height"), "40px");
    }

    /// Анимация другого свойства `content: none` элемента не теряет, анимация `content` — заменяет.
    /// `none` здесь заново даёт правило; без победителя — [`neutral_content_frame_keeps_none`].
    #[test]
    fn content_none_survives_other_animation() {
        let plain = animated(".t { content: none }", vec![]);
        let width = animated(".t { content: none }", vec![anim("width", Some("10px"), Some("20px"), 0.5)]);
        assert_eq!(text(&width, "width"), "15px");
        assert!(plain.same_box(&width));
        let content = animated(".t { content: none }", vec![anim("content", Some("normal"), Some("normal"), 0.5)]);
        assert!(!plain.same_box(&content) && content.same_box(&animated("", vec![])));
    }

    /// Нейтральный кадр `content` значения не даёт (`CSSDefaultInterpolationType`): пока действует он,
    /// остаётся базовое `none`, хотя правило под анимацией не применяется; от второго кадра — своё.
    #[test]
    fn neutral_content_frame_keeps_none() {
        let css = ".t { content: none }";
        let plain = animated(css, vec![]);
        for (from, to, fraction, kept) in [
            (None, Some("\"x\""), 0.25, true),
            (None, Some("\"x\""), 0.75, false),
            (Some("\"x\""), None, 0.75, true),
            (Some("\"x\""), None, 0.25, false),
            (Some("var(--no)"), Some("var(--no)"), 0.25, false),
        ] {
            let s = animated(css, vec![anim("content", from, to, fraction)]);
            assert_eq!(s.same_box(&plain), kept, "{from:?} -> {to:?}, {fraction}");
        }
    }

    /// `TransitionsWinOverAuthorImportant` (:2662); анимация того же свойства — ниже перехода
    /// (`CascadeOrigin`), порядок в срезе не важен.
    #[test]
    fn transition_wins_over_everything() {
        let transition = AnimatedDecl {
            origin: AnimationOrigin::Transition,
            ..anim("width", Some("10px"), Some("20px"), 0.5)
        };
        let other = anim("width", Some("100px"), Some("200px"), 0.5);
        for css in [".t { width: 20px !important }", ".t { width: 20px }"] {
            let s = animated(css, vec![transition.clone(), other.clone()]);
            assert_eq!(text(&s, "width"), "15px", "{css}");
        }
    }

    /// css-properties-values-api/animation/custom-property-animation-*.html и Chrome 157:
    /// зарегистрированное свойство интерполируется по типу синтаксиса, `var()` видит итог.
    #[test]
    fn registered_custom_property() {
        let cases = [
            ("<length>", "0px", "1em", "2em", 0.5, "15px"),
            ("<integer>", "0", "-1", "-4", 0.5, "-3"),
            ("<angle>", "0deg", "0turn", "1turn", 0.25, "90deg"),
            (
                "<length-percentage>",
                "0px",
                "10px",
                "50%",
                0.5,
                "calc(25% + 5px)",
            ),
            (
                "<color>",
                "red",
                "rgb(0, 0, 0)",
                "rgb(100, 200, 50)",
                0.5,
                "rgb(50, 100, 25)",
            ),
            (
                "<length>#",
                "0px",
                "10px, 20px",
                "20px, 40px",
                0.5,
                "15px, 30px",
            ),
            ("<length>+", "0px", "10px", "20px 40px", 0.4, "10px"),
            (
                "<length> | <color>",
                "0px",
                "10px",
                "red",
                0.51,
                "rgb(255, 0, 0)",
            ),
            ("*", "0", "10px", "20px", 0.4, "10px"),
        ];
        for (syntax, initial, from, to, f, expected) in cases {
            let css = format!(
                "@property --x {{ syntax: \"{syntax}\"; inherits: false; initial-value: {initial} }}
                .t {{ font-size: 10px; --y: var(--x) }}"
            );
            let s = animated(&css, vec![anim("--x", Some(from), Some(to), f)]);
            assert_eq!(
                untra_style::computed_custom_text(&s, "--x").as_deref(),
                Some(expected),
                "{syntax}"
            );
            assert_eq!(
                untra_style::computed_custom_text(&s, "--y").as_deref(),
                Some(expected),
                "{syntax}"
            );
        }
    }

    /// `AnimateLogicalProperty` (:2584).
    #[test]
    fn logical_property() {
        let d = anim("margin-inline-start", Some("10px"), Some("20px"), 0.0);
        let s = animated(".t { margin-left: 1000px }", vec![d]);
        assert_eq!(text(&s, "margin-left"), "10px");
    }

    /// `RevertInKeyframe` (:1926): до таблицы UA, минуя автора; css/css-cascade/revert-layer-010
    /// .html: `revert-layer` — до победителя автора.
    #[test]
    fn revert_in_keyframes() {
        let t = tree(vec![
            anim("margin-left", Some("0px"), Some("revert"), 0.5),
            anim("width", Some("50px"), Some("revert-layer"), 0.5),
        ]);
        let mut st = styles(vec![
            sheet(Origin::UserAgent, ".t { margin-left: 100px; width: 7px }"),
            sheet(Origin::Author, ".t { margin-left: 8px; width: 150px }"),
        ]);
        let s = st.resolve(&t, 2);
        assert_eq!(text(&s, "margin-left"), "50px");
        assert_eq!(text(&s, "width"), "100px");
    }

    /// `AnimateStandardPropertyWithVar` (:2719), `AnimatePendingSubstitutionValue` (:2848).
    #[test]
    fn substitution_in_keyframes() {
        let margin = AnimatedDecl {
            from: Some(specified(PropertyId::MarginLeft, "margin", "var(--from)")),
            to: Some(specified(PropertyId::MarginLeft, "margin", "var(--to)")),
            ..anim("margin-left", Some("0px"), Some("0px"), 0.5)
        };
        let s = animated(
            ".t { --from: 10px; --to: 20px }",
            vec![
                anim("width", Some("var(--from)"), Some("var(--to)"), 0.5),
                margin,
            ],
        );
        assert_eq!(text(&s, "width"), "15px");
        assert_eq!(text(&s, "margin-left"), "15px");
    }

    /// `EmRespondsToAnimatedFontSize` (:2692): и объявления, и кадры других свойств, и `em` детей.
    #[test]
    fn em_responds_to_animated_font_size() {
        let t = tree(vec![
            anim("height", Some("10em"), Some("10em"), 0.5),
            anim("font-size", Some("10px"), Some("20px"), 0.5),
        ]);
        let mut st = styles(vec![sheet(Origin::Author, ".t, .c { width: 10em }")]);
        let s = st.resolve(&t, 2);
        assert_eq!(text(&s, "width"), "150px");
        assert_eq!(text(&s, "height"), "150px");
        assert_eq!(text(&st.resolve(&t, 3), "width"), "150px");
    }

    /// css/css-fonts/animations/font-size-interpolation-001.html: родитель — 30px, элемент — 10px.
    #[test]
    fn font_size_keyframes() {
        for (from, at, expect) in [
            (None, -2.0, "0px"),
            (None, -0.3, "7px"),
            (None, 0.6, "16px"),
            (Some("initial"), -2.0, "8px"),
            (Some("initial"), 0.3, "17.2px"),
            (Some("inherit"), -2.0, "50px"),
            (Some("inherit"), 0.3, "27px"),
        ] {
            let s = animated(
                ".p { font-size: 30px } .t { font-size: 10px }",
                vec![anim("font-size", from, Some("20px"), at)],
            );
            assert_eq!(text(&s, "font-size"), expect, "{from:?} at {at}");
        }
    }

    /// css/css-position/animations/left-interpolation.html (`inherit`, родитель — 30px),
    /// css/css-color/animation/opacity-interpolation.html (нейтральный над 0.1; `initial` — 1,
    /// кадр не зажат до применения).
    #[test]
    fn neutral_inherit_and_initial_keyframes() {
        let css = ".p { left: 30px } .t { left: 10px; opacity: 0.1 }";
        for (p, from, to, at, expect) in [
            ("left", Some("inherit"), "20px", -0.3, "33px"),
            ("left", Some("inherit"), "20px", 0.5, "25px"),
            ("opacity", None, "0.2", -0.3, "0.07"),
            ("opacity", None, "0.2", 1.5, "0.25"),
            ("opacity", Some("initial"), "0.2", 0.0, "1"),
        ] {
            let s = animated(css, vec![anim(p, from, Some(to), at)]);
            assert_eq!(text(&s, p), expect, "{p}: {from:?} at {at}");
        }
    }

    /// web-animations/animation-model/combining-effects/effect-composition.html: поверх базового
    /// значения и поверх нижележащей анимации.
    #[test]
    fn composition() {
        let css = ".t { margin-left: 10px }";
        for op in [Composite::Add, Composite::Accumulate] {
            let over = AnimatedDecl {
                from_composite: op,
                to_composite: op,
                ..anim("margin-left", Some("0px"), Some("10px"), 0.5)
            };
            let s = animated(css, vec![over.clone()]);
            assert_eq!(text(&s, "margin-left"), "15px");
            let under = anim("margin-left", Some("10px"), Some("20px"), 0.5);
            let s = animated(css, vec![under, over]);
            assert_eq!(text(&s, "margin-left"), "20px");
        }
    }

    /// `color` наследуется детьми анимированным, `currentcolor` остаётся словом и берёт его (CSS
    /// Color 4 §6.4; css/css-transitions/currentcolor-animation-001.html); точка цвета —
    /// css/css-color/animation/color-interpolation.html.
    #[test]
    fn children_inherit_animated_color() {
        let t = tree(vec![anim(
            "color",
            Some("rgb(0, 0, 0)"),
            Some("rgb(255, 165, 0)"),
            0.6,
        )]);
        let css = ".t { color: red; background-color: currentcolor }";
        let mut st = styles(vec![sheet(Origin::Author, css)]);
        let (s, child) = (st.resolve(&t, 2), st.resolve(&t, 3));
        assert_eq!(text(&s, "color"), "rgb(153, 99, 0)");
        assert_eq!(text(&s, "background-color"), "rgb(153, 99, 0)");
        assert_eq!(text(&child, "color"), "rgb(153, 99, 0)");
    }

    /// css/css-animations/inheritance-pseudo-element.html: `1em`, `100%` и `inherit` в кадрах
    /// псевдоэлемента — от его хозяина (5px). Анимация хозяина псевдоэлементу не передаётся, а
    /// псевдоэлемент без правил не анимируется (style_resolver.cc:1451-1455).
    #[test]
    fn pseudo_elements() {
        for v in ["5px", "1em", "100%", "inherit"] {
            let mut t = tree(vec![anim("width", Some("70px"), Some("70px"), 0.5)]);
            let size = || vec![anim("font-size", Some(v), Some(v), 0.5)];
            t.0[2].anims.push((Some(Pseudo::After), size()));
            t.0[2].anims.push((Some(Pseudo::Before), size()));
            let css = ".p { font-size: 30px } .t { font-size: 5px }
                .t::after { content: ''; display: block; width: 1em; font-size: 9px }";
            let mut st = styles(vec![sheet(Origin::Author, css)]);
            let after = st.resolve_pseudo(&t, 2, Pseudo::After);
            assert_eq!(text(&after, "font-size"), "5px", "{v}");
            assert_eq!(text(&after, "width"), "5px", "{v}");
            assert!(st.pseudo_matched(&t, 2, Pseudo::Before).is_none());
            assert_eq!(text(&st.resolve(&t, 2), "width"), "70px");
        }
    }

    /// Анимация `content` бокса не заводит, если `content` нет ни в одном подошедшем правиле
    /// (`HasPseudoElementStyle` ставят только правила), а заведённый — снимает и возвращает.
    #[test]
    fn animated_content_and_pseudo_box() {
        for (rule, value, boxed) in [
            ("color: red", "'x'", false),
            ("content: none", "'x'", true),
            ("content: 'x'", "none", false),
            ("content: 'x'", "'y'", true),
        ] {
            let mut t = tree(Vec::new());
            t.0[2].anims.push((Some(Pseudo::Before), vec![anim("content", Some(value), Some(value), 0.5)]));
            let mut st = styles(vec![sheet(Origin::Author, &format!(".t::before {{ {rule} }}"))]);
            assert_eq!(st.pseudo_box(&t, 2, Pseudo::Before).is_some(), boxed, "{rule} {value}");
        }
    }

    /// `StyleAdjuster` — и после анимаций (style_resolver.cc:1460): анимированный `position`
    /// делает `display` блочным.
    #[test]
    fn adjusted_after_animation() {
        let d = anim("position", Some("absolute"), Some("absolute"), 0.5);
        let s = animated(".t { display: inline }", vec![d]);
        assert_eq!(text(&s, "display"), "block");
    }

    /// Новая выборка после `invalidate` видна элементу, его детям и псевдоэлементу; соседу с теми
    /// же правилами анимация не достаётся. Элемент без анимаций пересчитывается один раз, как и
    /// анимированный.
    #[test]
    fn samples_do_not_leak_through_caches() {
        use untra_style::recalc_count_for_testing as recalcs;
        let at = |f: f64| vec![(None, vec![anim("width", Some("10px"), Some("20px"), f)])];
        let mut t = tree(Vec::new());
        t.0[2].anims = at(0.0);
        t.0.push(node(Some(1), "div", "t", ""));
        let css = ".t { width: 1px } .c, .t::before { content: ''; width: inherit }";
        let mut st = styles(vec![sheet(Origin::Author, css)]);
        let widths = |st: &mut Styles, t: &Tree| {
            let own = [2, 3, 4].map(|i| text(&st.resolve(t, i), "width"));
            (own, text(&st.resolve_pseudo(t, 2, Pseudo::Before), "width"))
        };
        let expect = |w: &str| ([w, w, "1px"].map(str::to_owned), w.to_owned());
        assert_eq!(widths(&mut st, &t), expect("10px"));
        t.0[2].anims = at(0.5);
        st.invalidate(2, Change::Own);
        let n = recalcs();
        assert_eq!(widths(&mut st, &t), expect("15px"));
        // Элемент, ребёнок и псевдоэлемент; сосед — из кэша.
        assert_eq!(recalcs() - n, 3);
        t.0[2].anims.clear();
        st.invalidate(2, Change::Own);
        assert_eq!(widths(&mut st, &t), expect("1px"));
    }

    /// Cascade 5 §6.1, `CascadeOrigin`: важные объявления агента и пользователя — над анимацией, их
    /// обычные — под ней; переход (`TransitionsWinOverAuthorImportant`, :2662) — над всеми.
    #[test]
    fn important_of_agent_and_user() {
        for origin in [Origin::UserAgent, Origin::User] {
            let size = |css: &str, kind: AnimationOrigin| {
                let d = AnimatedDecl {
                    origin: kind,
                    ..anim("width", Some("10px"), Some("20px"), 0.5)
                };
                let s = styles(vec![sheet(origin, css)]).resolve(&tree(vec![d]), 2);
                text(&s, "width")
            };
            let important = ".t { width: 40px !important }";
            assert_eq!(size(important, AnimationOrigin::Animation), "40px");
            assert_eq!(size(important, AnimationOrigin::Transition), "15px");
            assert_eq!(
                size(".t { width: 40px }", AnimationOrigin::Animation),
                "15px"
            );
        }
    }

    /// css/css-animations/animation-important-001.html: `::before` и (у незарегистрированного)
    /// `--length-2`.
    #[test]
    fn important_of_pseudo_and_custom() {
        let grey = |p| anim(p, Some("rgb(10, 10, 10)"), Some("rgb(20, 20, 20)"), 0.5);
        let mut t = tree(vec![
            anim("--length-1", Some("20px"), Some("20px"), 0.5),
            anim("--length-2", Some("20px"), Some("20px"), 0.5),
        ]);
        let pseudo = vec![grey("background-color"), grey("color")];
        t.0[2].anims.push((Some(Pseudo::Before), pseudo));
        let css = ".t::before { color: rgb(0, 128, 0) !important; content: ' ' }
            .t { --length-1: 10px; --length-2: 10px !important }";
        let mut st = styles(vec![sheet(Origin::Author, css)]);
        let before = st.resolve_pseudo(&t, 2, Pseudo::Before);
        assert_eq!(text(&before, "color"), "rgb(0, 128, 0)");
        assert_eq!(text(&before, "background-color"), "rgb(15, 15, 15)");
        let s = st.resolve(&t, 2);
        assert_eq!(var(&s, "--length-1").as_deref(), Some("20px"));
        assert_eq!(var(&s, "--length-2").as_deref(), Some("10px"));
    }

    /// `RemUnit` (:1503) и `lh` (CSS Values 4 §6.1.1): от анимированного размера корня, своего
    /// размера и своего `line-height`.
    #[test]
    fn rem_and_lh_respond_to_animation() {
        let mut t = tree(vec![anim("font-size", Some("10px"), Some("20px"), 0.5)]);
        let root = vec![anim("font-size", Some("5px"), Some("15px"), 0.5)];
        t.0[0].anims = vec![(None, root)];
        let css = ".t { font-size: 1px; line-height: 2; width: 10rem; height: 1lh }";
        let s = styles(vec![sheet(Origin::Author, css)]).resolve(&t, 2);
        assert_eq!(text(&s, "width"), "100px");
        assert_eq!(text(&s, "height"), "30px");
        let s = animated(
            ".t { line-height: 1px; height: 2lh }",
            vec![anim("line-height", Some("10px"), Some("20px"), 0.5)],
        );
        assert_eq!(text(&s, "height"), "30px");
    }

    /// Новая выборка только у псевдоэлемента: `invalidate` хозяина сбрасывает и его запись.
    #[test]
    fn pseudo_only_sample_change() {
        let at = |f: f64| {
            let d = anim("width", Some("10px"), Some("20px"), f);
            vec![(Some(Pseudo::After), vec![d])]
        };
        let mut t = tree(Vec::new());
        let css = ".t::after { content: ''; width: 1px }";
        let mut st = styles(vec![sheet(Origin::Author, css)]);
        let mut width = |t: &Tree| {
            st.invalidate(2, Change::Own);
            let s = st.resolve_pseudo(t, 2, Pseudo::After);
            (text(&s, "width"), s.base_style().map(|b| text(b, "width")))
        };
        assert_eq!(width(&t), ("1px".into(), None));
        t.0[2].anims = at(0.0);
        assert_eq!(width(&t), ("10px".into(), Some("1px".into())));
        t.0[2].anims = at(0.5);
        assert_eq!(width(&t), ("15px".into(), Some("1px".into())));
        t.0[2].anims.clear();
        assert_eq!(width(&t), ("1px".into(), None));
    }

    /// Поправки `StyleAdjuster` после второго прохода (style_resolver.cc:1436-1468) дают то же, что
    /// после первого: анимация `opacity` не меняет других свойств ребёнка flex-контейнера и
    /// виджета, отступ флажка остаётся сброшенным и при анимации `padding-left`.
    #[test]
    fn repeated_adjustments() {
        let css = ".p { display: flex } .t { display: inline; padding: 5px; border: 2px solid }";
        for tag in ["div", "input"] {
            let style = |anims: Vec<AnimatedDecl>| {
                let mut t = tree(anims);
                t.0[2].tag = tag;
                t.0[2].attrs = vec![("type", "checkbox")];
                let sheets = vec![
                    sheet(Origin::UserAgent, "input { appearance: auto }"),
                    sheet(Origin::Author, css),
                ];
                styles(sheets).resolve(&t, 2)
            };
            let plain = style(Vec::new());
            let s = style(vec![
                anim("opacity", Some("0"), Some("1"), 0.5),
                anim("padding-left", Some("10px"), Some("20px"), 0.5),
            ]);
            assert_eq!(text(&plain, "display"), "block", "{tag}");
            assert_eq!(text(&s, "opacity"), "0.5", "{tag}");
            let padding = if tag == "input" { "0px" } else { "15px" };
            assert_eq!(text(&s, "padding-left"), padding, "{tag}");
            for p in PropertyId::all().filter(|p| p.is_longhand() && !p.is_alias()) {
                if !matches!(p.name(), "opacity" | "padding-left") {
                    assert_eq!(s.get(p), plain.get(p), "{tag}: {}", p.name());
                }
            }
            let name = "IsOriginalDisplayInlineType";
            assert_eq!(s.extra(name), plain.extra(name), "{tag}");
        }
    }

    /// `AnimationBaseComputedStyle` (style_resolver_test.cc:198) и `GetBaseComputedStyleOrThis`
    /// (css_animations.cc:3234): базовый стиль — без анимаций и с поправками, есть только при
    /// действующей анимации; его смена под анимацией видна, хотя сам стиль прежний.
    #[test]
    fn base_style() {
        let base = |s: &ComputedStyle, p: &str| s.base_style().map(|b| text(b, p));
        let mut t = tree(vec![anim("opacity", None, Some("0"), 0.5)]);
        let css = "html { font-size: 10px } .p { font-size: 20px }
            .t { width: 1px }";
        let mut st = styles(vec![sheet(Origin::Author, css)]);
        let s = st.resolve(&t, 2);
        assert_eq!(text(&s, "font-size"), "20px");
        assert_eq!(base(&s, "font-size").as_deref(), Some("20px"));
        assert_eq!(text(&s, "opacity"), "0.5");
        assert_eq!(base(&s, "opacity").as_deref(), Some("1"));
        // Базовый стиль не наследуется и не копится.
        assert!(st.resolve(&t, 3).base_style().is_none());
        assert!(s.base_style().unwrap().base_style().is_none());

        t.0[2].anims = vec![(None, vec![anim("width", Some("7px"), Some("7px"), 0.5)])];
        st.invalidate(2, Change::Own);
        let s = st.resolve(&t, 2);
        assert_eq!(base(&s, "width").as_deref(), Some("1px"));
        t.0[2].style = Some(block(&[("width", "3px", false)]));
        st.invalidate(2, Change::Own);
        let s = st.resolve(&t, 2);
        assert_eq!(text(&s, "width"), "7px");
        assert_eq!(base(&s, "width").as_deref(), Some("3px"));
        // Анимация, которая ничего не меняет, и её конец.
        t.0[2].anims = vec![(None, vec![anim("width", Some("3px"), Some("3px"), 0.5)])];
        st.invalidate(2, Change::Own);
        assert!(st.resolve(&t, 2).base_style().is_none());
        t.0[2].anims.clear();
        st.invalidate(2, Change::Own);
        let s = st.resolve(&t, 2);
        assert_eq!((text(&s, "width"), base(&s, "width")), ("3px".into(), None));
    }

    /// css/css-variables/variable-animation-{from-to,to-only}.html: `--value` и цвет через `var()`
    /// у элемента и у ребёнка; между кадрами — переключение на половине
    /// (css_default_interpolation_type.h:69).
    #[test]
    fn custom_property_flips() {
        let css = ".t { --value: blue; color: var(--value) } .c { color: var(--value) }";
        let mut st = styles(vec![sheet(Origin::Author, css)]);
        for from in [Some("blue"), None] {
            for (at, value, color) in [
                (0.0, "blue", "rgb(0, 0, 255)"),
                (0.49, "blue", "rgb(0, 0, 255)"),
                (0.5, "green", "rgb(0, 128, 0)"),
                (1.0, "green", "rgb(0, 128, 0)"),
            ] {
                let t = tree(vec![anim("--value", from, Some("green"), at)]);
                st.invalidate(0, Change::All);
                for i in [2, 3] {
                    let s = st.resolve(&t, i);
                    assert_eq!(
                        var(&s, "--value").as_deref(),
                        Some(value),
                        "{from:?} at {at}"
                    );
                    assert_eq!(text(&s, "color"), color, "{from:?} at {at}");
                }
            }
        }
    }

    /// css/css-variables/variable-animation-guaranteed-invalid.html: 50px → `initial` (на 50%) →
    /// 100px.
    #[test]
    fn custom_property_guaranteed_invalid() {
        for (from, to, at, value, width) in [
            (None, "initial", 0.48, Some("50px"), "50px"),
            (None, "initial", 0.5, None, "auto"),
            (Some("initial"), "100px", 0.48, None, "auto"),
            (Some("initial"), "100px", 0.5, Some("100px"), "100px"),
        ] {
            let s = animated(
                ".t { --width: 50px; width: var(--width) }",
                vec![anim("--width", from, Some(to), at)],
            );
            assert_eq!(
                var(&s, "--width").as_deref(),
                value,
                "{from:?} → {to} at {at}"
            );
            assert_eq!(text(&s, "width"), width, "{from:?} → {to} at {at}");
        }
    }

    /// css/css-variables/variable-animation-substitute-{into-keyframe,within-keyframe,
    /// within-keyframe-fallback,within-keyframe-multiple}.html: кадр видит `--*` других шагов.
    #[test]
    fn custom_property_within_keyframe() {
        let css = ".t { color: red; --my: red; --end: red }";
        for steps in [
            vec![("--end", "green")],
            vec![("--end", "var(--nonexistent, green)")],
            vec![("--my", "green"), ("--end", "var(--my)")],
        ] {
            for (at, color) in [(0.0, "rgb(0, 0, 255)"), (1.0, "rgb(0, 128, 0)")] {
                let mut anims = vec![anim("color", Some("blue"), Some("var(--end)"), at)];
                anims.extend(steps.iter().map(|(p, v)| anim(p, None, Some(v), at)));
                assert_eq!(
                    text(&animated(css, anims), "color"),
                    color,
                    "{steps:?} at {at}"
                );
            }
        }
        let into = anim("color", Some("blue"), Some("var(--end)"), 1.0);
        let s = animated(".t { color: red; --end: green }", vec![into]);
        assert_eq!(text(&s, "color"), "rgb(0, 128, 0)");
    }

    /// `AnimatingVarReferences` (:2533), `RevertToCustomPropertyInKeyframe` (:1946),
    /// `…Unset` (:1969), `RevertToCycleInKeyframe` (:2050) — у незарегистрированных свойств:
    /// вместо середины пары — её конец, вместо начального значения — guaranteed-invalid.
    #[test]
    fn custom_property_keywords_and_references() {
        let x = |user: &str, author: &str, to: &str| {
            let t = tree(vec![anim("--x", Some("0px"), Some(to), 0.5)]);
            let sheets = vec![sheet(Origin::User, user), sheet(Origin::Author, author)];
            let s = styles(sheets).resolve(&t, 2);
            (var(&s, "--x"), var(&s, "--y"))
        };
        let some = |v: &str| Some(v.to_owned());
        let refs = ".t { --to: 20px; --y: var(--x) }";
        assert_eq!(x("", refs, "var(--to)"), (some("20px"), some("20px")));
        let (user, author) = (".t { --x: 100px }", ".t { --x: 1000px }");
        assert_eq!(x(user, author, "revert").0, some("100px"));
        assert_eq!(x(user, author, "revert-layer").0, some("1000px"));
        let parent = ".p { --x: 1px } .t { --x: 10000px }";
        assert_eq!(x("", parent, "revert").0, some("1px"));
        let cycle = ".t { --x: var(--y); --y: var(--x) }";
        assert_eq!(x(cycle, ".t { --x: 200px }", "revert").0, None);
    }

    /// Циклы через кадры (CSS Variables 1 §2.3; `CascadeResolver::DetectCycle`): кадр в цикле —
    /// `unset` (css_default_interpolation_type.cc:38-50), прочие свойства цикла недействительны;
    /// цикл виден и через невыбранный кадр (`EnsureValidConversion` разрешает оба).
    #[test]
    fn custom_property_cycles() {
        for (at, value) in [(0.0, "5px"), (1.0, "2px")] {
            let own = anim("--x", Some("var(--x)"), Some("2px"), at);
            let s = animated(".p { --x: 5px } .t { --x: 1px }", vec![own]);
            assert_eq!(var(&s, "--x").as_deref(), Some(value), "{at}");
            let pair = anim("--x", Some("var(--y)"), Some("2px"), at);
            let s = animated(".p { --x: 5px } .t { --y: var(--x) }", vec![pair]);
            assert_eq!(var(&s, "--x").as_deref(), Some(value), "{at}");
            assert_eq!(var(&s, "--y"), None, "{at}");
        }
    }

    /// `SubstituteAnimationTainted…` (:2244-2285), `IndirectlyAnimationTainted` (:2289),
    /// `AnimationTaintedFallback` (:2301): значение из кадра недействительно в свойствах, от
    /// которых зависят анимации, — и у ребёнка, который его унаследовал.
    #[test]
    fn animation_tainted() {
        let child = |x: &str, css: &str, p: &str| {
            let t = tree(vec![anim("--x", Some(x), Some(x), 0.5)]);
            let s = styles(vec![sheet(Origin::Author, css)]).resolve(&t, 3);
            text(&s, p)
        };
        for (x, css, p, expect) in [
            (
                "15px",
                ".c { --y: var(--x); width: var(--y) }",
                "width",
                "15px",
            ),
            (
                "1s",
                ".c { animation-delay: var(--x) }",
                "animation-delay",
                "0s",
            ),
            (
                "20s",
                ".c { --y: var(--x); animation-duration: var(--y) }",
                "animation-duration",
                "0s",
            ),
            (
                "20s",
                ".c { animation-duration: var(--x, 1s) }",
                "animation-duration",
                "1s",
            ),
        ] {
            assert_eq!(child(x, css, p), expect, "{css}");
        }
        // `animation-*` самого элемента второй проход не трогает (`kNotAnimation`,
        // style_resolver.cc:2826): значение — от базового `--x`.
        let x = anim("--x", Some("2s"), Some("2s"), 0.5);
        let s = animated(".t { --x: 1s; animation-duration: var(--x) }", vec![x]);
        assert_eq!(var(&s, "--x").as_deref(), Some("2s"));
        assert_eq!(text(&s, "animation-duration"), "1s");
    }
}

fn property(name: &str, syntax: &str, inherits: bool, initial: &str) -> String {
    format!("@property {name} {{ syntax: \"{syntax}\"; inherits: {inherits}; initial-value: {initial} }}\n")
}

/// Зарегистрированные свойства: вычисление по синтаксису (значения сняты с Chrome 157).
#[test]
fn registered_values_computed() {
    let t = tree();
    let types = [
        ("--len", "<length>", "3px"),
        ("--pc", "<length-percentage>", "0px"),
        ("--p", "<percentage>", "0%"),
        ("--int", "<integer>", "0"),
        ("--num", "<number>", "0"),
        ("--deg", "<angle>", "0deg"),
        ("--s", "<time>", "0s"),
        ("--x", "<resolution>", "1dppx"),
        ("--col", "<color>", "black"),
        ("--list", "<length>+", "0px"),
        ("--comma", "<length>#", "0px"),
        ("--tr", "<transform-list>", "scale(1)"),
        ("--id", "red | <color>", "red"),
        ("--any", "*", "x"),
    ];
    let rules: String = types.iter().map(|(n, s, i)| property(n, s, false, i)).collect();
    let get = |name: &str, value: &str| {
        let css = format!("{rules} div {{ font-size: 20px; {name}: {value} }}");
        let mut st = styles(vec![sheet(Origin::Author, &css)]);
        var(&st.resolve(&t, 1), name).unwrap_or_default()
    };
    for (name, value, expect) in [
        ("--len", "2em", "40px"),
        ("--len", " 1in ", "96px"),
        ("--len", "calc(1em + 2px)", "22px"),
        ("--len", "10vw", "80px"),
        ("--len", "2rem", "32px"),
        ("--len", "red", "3px"),
        ("--len", "10%", "3px"),
        ("--pc", "calc(10% + 20%)", "30%"),
        ("--pc", "calc(1% + 1em)", "calc(1% + 20px)"),
        ("--p", "calc(1% * 0)", "0%"),
        ("--int", "calc(2.6)", "3"),
        ("--num", "calc(1 / 4)", "0.25"),
        ("--deg", "0.5turn", "180deg"),
        ("--s", "100ms", "0.1s"),
        ("--x", "192dpi", "2dppx"),
        ("--col", "lime", "rgb(0, 255, 0)"),
        ("--col", "currentcolor", "currentcolor"),
        ("--col", "Canvas", "rgb(255, 255, 255)"),
        ("--col", "light-dark(lime, red)", "rgb(0, 255, 0)"),
        ("--list", "1em  2px", "20px 2px"),
        ("--comma", "1em,2px", "20px, 2px"),
        (
            "--tr",
            "rotate(100grad) translateX(calc(1em + 2%))",
            "rotate(90deg) translateX(calc(2% + 20px))",
        ),
        ("--id", "red", "red"),
        ("--id", "blue", "rgb(0, 0, 255)"),
        ("--any", " 1em  a ", "1em  a"),
        ("--len", "var(--missing)", "3px"),
        ("--any", "var(--missing)", ""),
        ("--any", "initial", "x"),
    ] {
        assert_eq!(get(name, value), expect, "{name}: {value}");
    }
}

/// Наследование по `inherits`, начальное значение без объявлений, перечисление имён.
#[test]
fn registered_inheritance_and_initial() {
    let t = tree();
    let css = property("--yes", "<length>", true, "1px")
        + &property("--no", "<length>", false, "2px")
        + "@property --any { syntax: \"*\"; inherits: false }
           div { font-size: 10px; --yes: 1em; --no: 2em; --any: a }
           p { font-size: 50px; margin-top: var(--no); margin-left: var(--yes);
               margin-right: var(--any, 9px) }";
    let mut st = styles(vec![sheet(Origin::Author, &css)]);
    let html = st.resolve(&t, 0);
    assert_eq!(var(&html, "--yes").as_deref(), Some("1px"));
    assert_eq!(var(&html, "--no").as_deref(), Some("2px"));
    let mut names: Vec<&str> = html.custom_property_names().collect();
    names.sort_unstable();
    assert_eq!(names, ["--no", "--yes"]);
    let div = st.resolve(&t, 1);
    assert_eq!(var(&div, "--no").as_deref(), Some("20px"));
    assert_eq!(var(&div, "--any").as_deref(), Some("a"));
    let p = st.resolve(&t, 2);
    assert_eq!(var(&p, "--yes").as_deref(), Some("10px"));
    assert_eq!(var(&p, "--no").as_deref(), Some("2px"));
    assert_eq!(var(&p, "--any"), None);
    assert_eq!(text(&p, "margin-top"), "2px");
    assert_eq!(text(&p, "margin-left"), "10px");
    assert_eq!(text(&p, "margin-right"), "9px");

    // `inherit` берёт и ненаследуемое, `unset` и негодное — по `inherits`.
    for (value, yes, no) in [
        ("inherit", "10px", "20px"),
        ("unset", "10px", "2px"),
        ("initial", "1px", "2px"),
        ("revert", "10px", "2px"),
        ("red", "10px", "2px"),
    ] {
        let css = format!("{css} p {{ --yes: {value}; --no: {value} }}");
        let mut st = styles(vec![sheet(Origin::Author, &css)]);
        let p = st.resolve(&t, 2);
        assert_eq!(var(&p, "--yes").as_deref(), Some(yes), "{value}");
        assert_eq!(var(&p, "--no").as_deref(), Some(no), "{value}");
    }
}

/// Цикл через шрифт: типизированное значение в `em` под `font-size: var()` недействительно, без
/// регистрации — нет; `1lh` под `line-height` недействительно и у `*`.
#[test]
fn registered_font_cycles() {
    let t = tree();
    let css = property("--len", "<length>", false, "3px")
        + "@property --any { syntax: \"*\"; inherits: false }";
    let of = |own: &str| {
        let mut st = styles(vec![sheet(Origin::Author, &format!("{css} div {{ {own} }}"))]);
        st.resolve(&t, 1)
    };
    let s = of("--len: 2em; font-size: var(--len)");
    assert_eq!((text(&s, "font-size"), var(&s, "--len")), ("16px".into(), Some("3px".into())));
    let s = of("--len: 2em; --b: var(--len); font-size: var(--b)");
    assert_eq!((text(&s, "font-size"), var(&s, "--len")), ("16px".into(), Some("3px".into())));
    let s = of("--any: 2em; font-size: var(--any)");
    assert_eq!((text(&s, "font-size"), var(&s, "--any")), ("32px".into(), Some("2em".into())));
    let s = of("--len: 30px; font-size: var(--len)");
    assert_eq!(text(&s, "font-size"), "30px");
    let s = of("--len: 1lh; line-height: var(--len)");
    assert_eq!((text(&s, "line-height"), var(&s, "--len")), ("normal".into(), Some("3px".into())));
    let s = of("--any: 1lh; line-height: var(--any)");
    assert_eq!((text(&s, "line-height"), var(&s, "--any")), ("normal".into(), None));
    // Размер через одно свойство, длина от него — через другое.
    let s = of("--size: 30px; font-size: var(--size); --len: 2em; margin-top: var(--len)");
    assert_eq!((text(&s, "margin-top"), var(&s, "--len")), ("60px".into(), Some("60px".into())));
}

/// Какое правило `@property` действует: последнее; слои; `@media`; теневое дерево — нет.
/// `CSS.registerProperty` главнее. Смена реестра пересчитывает стили.
#[test]
fn registry_follows_sheets_and_script() {
    let t = tree();
    let len = |v: &str| property("--len", "<length>", false, v);
    let initial = |st: &mut Styles| var(&st.resolve(&t, 1), "--len");
    for (css, expect) in [
        (len("1px") + &len("2px"), Some("2px")),
        (format!("{} @layer a {{ {} }}", len("1px"), len("2px")), Some("1px")),
        (
            format!("@layer a, b; @layer b {{ {} }} @layer a {{ {} }}", len("1px"), len("2px")),
            Some("1px"),
        ),
        (len("1px") + "@property --len { syntax: \"<length>\"; inherits: true }", Some("1px")),
        (format!("@supports (color: red) {{ {} }}", len("1px")), Some("1px")),
        (format!("@media print {{ {} }}", len("1px")), None),
    ] {
        let mut st = styles(vec![sheet(Origin::Author, &css)]);
        assert_eq!(initial(&mut st).as_deref(), expect, "{css}");
    }

    let mut st = styles(Vec::new());
    assert_eq!(initial(&mut st), None);
    st.set_sheets(&t, vec![sheet(Origin::Author, &len("1px"))]);
    assert_eq!(initial(&mut st).as_deref(), Some("1px"));
    let syntax = untra_css::Syntax::parse("<length>").unwrap();
    let script = untra_style::Registration {
        initial: syntax.parse_value("10vw", false, &CTX),
        syntax,
        inherits: false,
    };
    st.set_registered([("--len".to_owned(), script)].into());
    assert_eq!(initial(&mut st).as_deref(), Some("80px"));
    st.set_media(Media { viewport_width: 400.0, ..MEDIA });
    assert_eq!(initial(&mut st).as_deref(), Some("40px"));
    st.set_registered(Default::default());
    assert_eq!(initial(&mut st).as_deref(), Some("1px"));
    st.set_sheets(&t, Vec::new());
    assert_eq!(initial(&mut st), None);

    let shadow = sheet(Origin::Author, &len("1px")).with_tree_scope(1);
    assert_eq!(initial(&mut styles(vec![shadow])), None);
}

/// `url()` синтаксиса `<url>` — абсолютный: в объявлении — от таблицы, в `initial-value` — от
/// документа (Chrome 157: таблица в `sub/`, начальное — без него); смена базы документа видна
/// начальным после следующей смены регистраций. `<image>` — как записан.
#[test]
fn registered_urls() {
    let t = tree();
    let css = property("--u", "<url>", false, "url(i.png)")
        + &property("--img", "<image>", false, "url(i.png)")
        + "div { --u: url(a.png); --img: url(a.png) }";
    let url = "http://t.test/d/s.css";
    let s = StyleSheet::with_imports(Origin::Author, url, parse(&css), &mut |_, _| None);
    let mut st = styles(vec![s]);
    st.set_document_base("http://t.test/index.html");
    let html = st.resolve(&t, 0);
    assert_eq!(var(&html, "--u").as_deref(), Some("url(\"http://t.test/i.png\")"));
    assert_eq!(var(&html, "--img").as_deref(), Some("url(\"i.png\")"));
    let div = st.resolve(&t, 1);
    assert_eq!(var(&div, "--u").as_deref(), Some("url(\"http://t.test/d/a.png\")"));
    assert_eq!(var(&div, "--img").as_deref(), Some("url(\"a.png\")"));

    st.set_document_base("http://t.test/z/");
    let initial = |st: &mut Styles| var(&st.resolve(&t, 0), "--u");
    assert_eq!(initial(&mut st).as_deref(), Some("url(\"http://t.test/i.png\")"));
    let late = untra_style::Registration {
        syntax: untra_css::Syntax::universal(),
        inherits: false,
        initial: None,
    };
    st.set_registered([("--late".to_owned(), late)].into());
    assert_eq!(initial(&mut st).as_deref(), Some("url(\"http://t.test/z/i.png\")"));
}

/// `cqi`/`cqb` типизированного свойства — по режиму письма самого элемента
/// (style_resolver_state.cc:241); числа — Chrome 157, контейнер 400×200.
#[test]
fn registered_container_axis() {
    let css = property("--x", "<length>", false, "0px")
        + &property("--y", "<length>", false, "0px")
        + ".c { container-type: size } .v { writing-mode: vertical-rl }
           .h { writing-mode: horizontal-tb } p { --x: 10cqi; --y: 10cqb }";
    let mut c = node(Some(0), "div", "c", "");
    c.size = Some((400.0, 200.0));
    let t = Tree::new(vec![
        node(None, "html", "", ""),
        c,
        node(Some(1), "p", "v", ""),
        node(Some(1), "p", "", ""),
        node(Some(1), "div", "v", ""),
        node(Some(4), "p", "", ""),
        node(Some(4), "p", "h", ""),
    ]);
    let mut st = styles(vec![sheet(Origin::Author, &css)]);
    for (idx, x, y) in [(2, "20px", "40px"), (3, "40px", "20px"), (5, "20px", "40px"), (6, "40px", "20px")] {
        let s = st.resolve(&t, idx);
        assert_eq!(var(&s, "--x").as_deref(), Some(x), "{idx}");
        assert_eq!(var(&s, "--y").as_deref(), Some(y), "{idx}");
    }
}

/// Интервалы текста: `text-indent` со словами, `tab-size` числом и длиной, `word-spacing: normal` —
/// нулевая длина (`WordSpacing::CSSValueFromComputedStyleInternal`).
#[test]
fn text_spacing_values() {
    let t = tree();
    let mut st = styles(vec![sheet(
        Origin::Author,
        "div { font-size: 20px; text-indent: each-line 2em hanging; tab-size: 2em; word-spacing: normal }
         p { tab-size: calc(1 + 2); word-spacing: calc(1em + 10%) }",
    )]);
    let div = st.resolve(&t, 1);
    for (p, v) in [
        ("text-indent", "40px hanging each-line"),
        ("tab-size", "40px"),
        ("word-spacing", "0px"),
        ("letter-spacing", "normal"),
    ] {
        assert_eq!(text(&div, p), v, "{p}");
    }
    let p = st.resolve(&t, 2);
    for (prop, v) in [("tab-size", "3"), ("word-spacing", "calc(10% + 20px)")] {
        assert_eq!(text(&p, prop), v, "{prop}");
    }
}

/// Документ с тремя хозяевами теней (1, 5, 9: тень — `div.inner` и `slot` с назначенным `p.x`) и
/// двумя `section` (13, 15) с `b.x`.
fn shared_sheet_tree() -> Tree {
    let mut nodes = vec![node(None, "html", "", "")];
    // Контейнер запросов.
    nodes[0].size = Some((300.0, 100.0));
    for _ in 0..3 {
        let at = nodes.len() as u32;
        let mut host = node(Some(0), "div", "box", "");
        host.host = true;
        let mut light = node(Some(at + 2), "p", "x", "");
        light.dom = Some(at);
        light.slot = Some(at + 2);
        nodes.extend([host, shadow_node(at, "div", "inner"), shadow_node(at, "slot", ""), light]);
    }
    for _ in 0..2 {
        let at = nodes.len() as u32;
        nodes.extend([node(Some(0), "section", "", ""), node(Some(at), "b", "x", "")]);
    }
    Tree::new(nodes)
}

/// Набор, собранный из готовых правил таблиц, даёт те же стили, что собранный с нуля: одна
/// таблица в разных областях и дважды в одной, другой порядок таблиц, снятие, смена среды.
#[test]
fn shared_sheet_rules_match_a_fresh_set() {
    let t = shared_sheet_tree();
    let [a, b, media, tree, implicit, import] = [
        "@layer a, b; @layer b { .inner, .x { order: 1 } .inner { z-index: 5 !important } }
         @property --p { syntax: '<number>'; inherits: true; initial-value: 1 }",
        "@layer c { .inner, .x { order: 2 } } @layer a { .inner, .x { order: 3; z-index: 6 !important } }
         @layer { .inner { flex-grow: 4 } } @layer { .inner { flex-grow: 5 } }
         @layer a { @property --p { syntax: '<number>'; inherits: true; initial-value: 2 }
                    @font-face { font-family: f; src: local(f) } }",
        "@media (min-width: 600px) { .inner { width: 1px } :host { height: 2px } @layer m { .x { width: 3px } } }
         @media print { .x { height: 4px } } .x::before { content: 'm'; order: 9 }",
        ":host { margin-top: 1px } :host(.box)::after { content: 'h' } ::slotted(.x) { margin-left: 2px }
         :host-context(html) { margin-right: 3px } .inner { counter-reset: n } [class] + slot { order: 7 }
         @container (min-width: 200px) { .inner { left: 1px } @container (min-width: 900px) { .inner { left: 2px } } }",
        "@scope { .x { padding-left: 1px } } @scope (.box) to (p) { .x, p { padding-right: 2px } }",
        "@import 'i' layer(a); .x { bottom: 1px } .inner { bottom: 2px }",
    ]
    .map(parse);
    let imported = parse(".x, .inner { bottom: 3px; right: 3px } @media (min-width: 600px) { .inner { top: 4px } }");
    let ua = parse("html { container-type: inline-size } div, section, p { display: block } .x { bottom: 9px; top: 9px }");
    let at = |s: &Arc<untra_css::StyleSheet>, scope: u32| StyleSheet::new(Origin::Author, s.clone()).with_tree_scope(scope);
    let owned = |parent: u32| at(&implicit, 0).with_owner_parent(Some(parent));
    let import = |scope: u32| {
        StyleSheet::with_imports(Origin::Author, "https://a.test/", import.clone(), &mut |_, _| {
            Some(Imported { url: "https://a.test/i".into(), sheet: imported.clone() })
        })
        .with_tree_scope(scope)
    };
    let sets: [&dyn Fn() -> Vec<StyleSheet>; 9] = [
        &Vec::new,
        &|| vec![at(&a, 2), at(&b, 2)],
        // Другой порядок в другой области, та же область ещё раз.
        &|| vec![at(&a, 2), at(&b, 2), at(&b, 6), at(&a, 6), at(&a, 10), at(&b, 10)],
        &|| vec![at(&a, 0), at(&b, 0), at(&a, 2), at(&b, 2), at(&tree, 2), at(&tree, 10), at(&tree, 0)],
        &|| vec![at(&b, 0), at(&media, 0), at(&a, 0), at(&media, 2), at(&tree, 2), at(&media, 2), at(&media, 6)],
        &|| vec![owned(13), at(&media, 0), owned(15), import(0), import(6), at(&a, 6)],
        &|| vec![owned(15), import(6), at(&tree, 6), import(2), at(&b, 2)],
        &|| vec![at(&a, 0), owned(1), at(&a, 0), at(&b, 6), at(&a, 6), at(&b, 6)],
        &|| vec![at(&a, 0)],
    ];
    let with_ua = |sheets: Vec<StyleSheet>| {
        let mut all = vec![StyleSheet::new(Origin::UserAgent, ua.clone())];
        all.extend(sheets);
        all
    };
    let props: Vec<PropertyId> = PropertyId::all().filter(|p| p.is_longhand() && !p.is_alias()).collect();
    let same = |st: &mut Styles, sheets: Vec<StyleSheet>, e: &MediaEnv, at: &str| {
        let mut fresh = styles(sheets);
        fresh.set_media_env(e.clone());
        for i in 0..t.0.len() as u32 {
            for pseudo in [None, Some(Pseudo::Before), Some(Pseudo::After)] {
                let [got, want] = [&mut *st, &mut fresh].map(|s| match pseudo {
                    None => s.resolve(&t, i),
                    Some(p) => s.resolve_pseudo(&t, i, p),
                });
                for &p in &props {
                    assert_eq!(got.get(p), want.get(p), "{at}: {i} {pseudo:?} {}", p.name());
                }
            }
        }
        let faces = |s: &Styles| s.font_faces().iter().map(|f| (f.id, f.layer_order)).collect::<Vec<_>>();
        assert_eq!(faces(st), faces(&fresh), "{at}");
        assert_eq!(st.has_registry(), fresh.has_registry(), "{at}");
        for name in ["x", "box", "inner"] {
            assert_eq!(st.class_reach(name), fresh.class_reach(name), "{at}: {name}");
        }
    };
    let (wide, narrow) = (env(800.0, "screen"), env(500.0, "screen"));
    let mut st = styles(with_ua(Vec::new()));
    st.set_media_env(wide.clone());
    // Каждый набор после каждого.
    for (i, from) in sets.iter().enumerate() {
        for (j, to) in sets.iter().enumerate() {
            for (sheets, n) in [(from, i), (to, j)] {
                st.set_sheets(&t, with_ua(sheets()));
                st.refresh(&t);
                same(&mut st, with_ua(sheets()), &wide, &format!("{i} -> {j}: {n}"));
            }
        }
        for e in [&narrow, &env(800.0, "print"), &wide] {
            st.set_media_env(e.clone());
            st.refresh(&t);
            same(&mut st, with_ua(sets[8]()), e, &format!("{i}: {} {}", e.media_type, e.viewport.width));
            // Набор с медиа-списками меняет среду с готовыми правилами прежней.
            st.set_sheets(&t, with_ua(from()));
            st.refresh(&t);
            same(&mut st, with_ua(from()), e, &format!("{i}: {} {} набор", e.media_type, e.viewport.width));
            let mut next = Styles::new_after(&st, with_ua(sets[4]()), MEDIA);
            same(&mut next, with_ua(sets[4]()), e, &format!("{i}: {} {} новые", e.media_type, e.viewport.width));
            st.set_media_env(wide.clone());
            st.refresh(&t);
            same(&mut st, with_ua(from()), &wide, &format!("{i}: обратно"));
            st.set_sheets(&t, with_ua(sets[8]()));
        }
    }
}

/// Слои области — по первому появлению во всех её таблицах, а не по каждой; неявный корень
/// `@scope` у каждого владельца таблицы свой.
#[test]
fn shared_sheet_rules_keep_place_of_their_tree() {
    let t = shared_sheet_tree();
    let a = parse("@layer a, b; @layer b { .inner { order: 1 } }");
    let b = parse("@layer c { .inner { order: 2 } } @layer a { .inner { order: 3 } }");
    let scoped = parse("@scope { .x { width: 1px } }");
    let at = |s: &Arc<untra_css::StyleSheet>, scope: u32| StyleSheet::new(Origin::Author, s.clone()).with_tree_scope(scope);
    let owned = |parent: u32| at(&scoped, 0).with_owner_parent(Some(parent));
    let mut st = styles(vec![owned(13), at(&a, 2), at(&b, 2), at(&b, 6), at(&a, 6)]);
    // `a`, `b`, `c` и `c`, `a`, `b`: побеждает последний.
    assert_eq!(text(&st.resolve(&t, 2), "order"), "2");
    assert_eq!(text(&st.resolve(&t, 6), "order"), "1");
    assert_eq!([14, 16].map(|i| text(&st.resolve(&t, i), "width")), ["1px", "auto"]);
    st.set_sheets(&t, vec![owned(13), owned(15), at(&b, 2), at(&a, 2)]);
    st.refresh(&t);
    assert_eq!(text(&st.resolve(&t, 2), "order"), "1");
    assert_eq!(text(&st.resolve(&t, 6), "order"), "0");
    assert_eq!([14, 16].map(|i| text(&st.resolve(&t, i), "width")), ["1px", "1px"]);
}

/// Правила таблицы строятся один раз на содержимое (Blink `StyleSheetContents::EnsureRuleSet`): новая
/// тень с уже принятой таблицей записей не добавляет, смена среды перестраивает только таблицы, у
/// которых сменился результат медиа-списка.
#[test]
fn sheet_rules_are_built_once() {
    let built = Styles::built_entries_for_testing;
    let hosts = 40;
    let mut nodes = vec![node(None, "html", "", "")];
    for _ in 0..hosts {
        let at = nodes.len() as u32;
        let mut host = node(Some(0), "div", "box", "");
        host.host = true;
        nodes.extend([host, shadow_node(at, "div", "inner")]);
    }
    let t = Tree::new(nodes);
    let common = parse(".inner { width: 1px } p, span { height: 2px } :host { order: 3 }");
    let media = parse("@media (min-width: 600px) { .inner { left: 1px } } .inner { top: 1px }");
    let at = |s: &Arc<untra_css::StyleSheet>, scope: u32| StyleSheet::new(Origin::Author, s.clone()).with_tree_scope(scope);
    let adopted = |n: u32| (0..n).map(|h| at(&common, 2 * h + 2)).collect::<Vec<_>>();
    let mut st = styles(Vec::new());
    st.set_media_env(env(800.0, "screen"));
    let start = built();
    for n in 1..=hosts {
        st.set_sheets(&t, adopted(n));
        st.refresh(&t);
        assert_eq!(text(&st.resolve(&t, 2 * n), "width"), "1px");
    }
    assert_eq!(built() - start, 4, "{hosts} теней с одной таблицей");
    let mut with_media = adopted(hosts);
    with_media.push(at(&media, 2));
    // Новый набор стилей документа — те же правила.
    let start = built();
    let mut st = Styles::new_after(&st, with_media, MEDIA);
    assert_eq!(built() - start, 2);
    st.set_media_env(env(700.0, "screen"));
    assert_eq!(built() - start, 2, "результаты медиа-списков те же");
    st.set_media_env(env(500.0, "screen"));
    assert_eq!(built() - start, 3, "сменились у одной таблицы");
    assert_eq!([2, 4].map(|i| text(&st.resolve(&t, i), "left")), ["auto", "auto"]);
    assert_eq!([2, 4].map(|i| text(&st.resolve(&t, i), "top")), ["1px", "auto"]);
}

/// `ClampLineWidth` и `ConvertOutlineOffset` усекают в физических px; смена плотности
/// пересчитывает готовые стили. Прочие числа Chrome 157 — `page/tests/it/line_widths.tsv`.
#[test]
fn line_widths_follow_density() {
    let t = tree();
    let mut st = styles(vec![sheet(
        Origin::Author,
        "div { border: 5px solid; outline: 0.3px solid; outline-offset: -5px } p { border-width: inherit; border-style: solid; outline-style: solid }",
    )]);
    let read = |st: &mut Styles| {
        let (div, p) = (st.resolve(&t, 1), st.resolve(&t, 2));
        [
            text(&div, "border-top-width"),
            text(&div, "outline-width"),
            text(&div, "outline-offset"),
            text(&p, "border-top-width"),
            text(&p, "outline-width"),
        ]
    };
    assert_eq!(read(&mut st), ["5px", "1px", "-5px", "5px", "3px"]);
    st.set_layout_zoom(1.5);
    assert_eq!(read(&mut st), ["4.66667px", "0.666667px", "-4.66667px", "4.66667px", "2.66667px"]);
    st.set_layout_zoom(1.0);
    assert_eq!(read(&mut st), ["5px", "1px", "-5px", "5px", "3px"]);
}

/// Разных таблиц вдвое больше — вопрос о классе, `id`, атрибуте и состоянии пользователя стоит
/// столько же, а сборка набора
/// с одним разбором у разных владельцев (`@scope` без корня) — вдвое больше.
#[test]
fn sheet_count_keeps_costs_linear() {
    let visits = Styles::sheet_visits_for_testing;
    let t = shared_sheet_tree();
    let cost = |n: u32| {
        let own = (0..n).map(|i| sheet(Origin::Author, &format!(".c{i} .x {{ width: 1px }}"))).collect();
        let st = styles(own);
        st.class_reach("first");
        let start = visits();
        for i in 0..n {
            assert_eq!(st.class_reach(&format!("c{i}")), untra_style::Reach::Element);
            st.id_reach("no");
            st.attribute_reach("no");
        }
        let ask = visits() - start;
        let own = (0..n).map(|i| sheet(Origin::Author, &format!(".h{i}:hover .x {{ width: 1px }}"))).collect();
        let mut hover = styles(own);
        hover.refresh(&t);
        let start = visits();
        for _ in 0..n {
            assert!(!hover.state_changed(&t, 1, UserState::Hover));
            hover.user_state_in_has(&t, 1, UserState::Focus);
        }
        let states = visits() - start;
        let scoped = parse("@scope { .x { width: 1px } }");
        let owned = |n: u32| {
            let at = |i| StyleSheet::new(Origin::Author, scoped.clone()).with_owner_parent(Some(i));
            (0..n).map(at).collect::<Vec<_>>()
        };
        let start = visits();
        let mut st = styles(owned(n));
        st.set_sheets(&t, owned(n + 1));
        st.refresh(&t);
        (ask, states, visits() - start)
    };
    let ((ask, states, build), (ask2, states2, build2)) = (cost(200), cost(400));
    println!("вопросы {ask} и {ask2}, состояния {states} и {states2}, сборка {build} и {build2}");
    assert!(ask2 <= 2 * ask, "вопросы: {ask} и {ask2}");
    assert!(states > 0 && states2 <= 2 * states, "состояния: {states} и {states2}");
    assert!(build > 0 && build2 <= 2 * build + 4, "сборка: {build} и {build2}");
}

/// `ApplyInertness` (style_resolver.cc:544): `interactivity: inert` потомок не снимает, модальный
/// корень выходит из инертности, если она не задана ему самому, корень документа при нём инертен.
#[test]
fn inertness() {
    let mut t = Tree::new(vec![
        node(None, "html", "", ""),
        node(Some(0), "div", "i", ""),
        node(Some(1), "p", "auto", ""),
        node(Some(1), "dialog", "", ""),
        node(Some(3), "p", "", ""),
        node(Some(0), "div", "", ""),
        node(Some(5), "dialog", "i", ""),
        node(Some(5), "dialog", "", ""),
    ]);
    let css = ".i { interactivity: inert } .auto { interactivity: auto } p::before { content: 'x' }";
    let mut st = styles(vec![sheet(Origin::Author, css)]);
    let read = |st: &mut Styles, t: &Tree| {
        let own: Vec<u32> = (0..8).filter(|&i| st.resolve(t, i).is_inert()).collect();
        let before: Vec<u32> = [2, 4].into_iter().filter(|&i| st.pseudo_box(t, i, Pseudo::Before).expect("бокс").is_inert()).collect();
        (own, before)
    };
    assert_eq!(read(&mut st, &t), (vec![1, 2, 3, 4, 6], vec![2, 4]));
    // Модальный диалог в инертном родителе.
    t.0[3].modal = true;
    st.invalidate(0, Change::Own);
    st.invalidate(3, Change::Own);
    assert_eq!(read(&mut st, &t), (vec![0, 1, 2, 5, 6, 7], vec![2]));
    // Инертность задана самому модальному; затем — модальный с теми же входами, что у обычного.
    t.0[3].modal = false;
    t.0[6].modal = true;
    st.invalidate(3, Change::Own);
    st.invalidate(6, Change::Own);
    assert_eq!(read(&mut st, &t).0, (0..8).collect::<Vec<_>>());
    t.0[6].modal = false;
    t.0[7].modal = true;
    st.invalidate(6, Change::Own);
    st.invalidate(7, Change::Own);
    assert_eq!(read(&mut st, &t).0, (0..7).collect::<Vec<_>>());
}

/// Инертность — после анимаций (style_resolver.cc:1471): действует слово из кадра, а уходящий к
/// `display: none` (`BaseData`) инертен.
#[test]
fn inertness_after_animation() {
    use animations::{anim, animated};
    let frame = |p: &str, from: &str, to: &str, at: f64| vec![anim(p, Some(from), Some(to), at)];
    assert!(animated("", frame("interactivity", "auto", "inert", 0.75)).is_inert());
    assert!(!animated(".t { interactivity: inert }", frame("interactivity", "inert", "auto", 0.75)).is_inert());
    assert!(animated(".p { interactivity: inert }", frame("interactivity", "inert", "auto", 0.75)).is_inert());
    // Доля 0.25, а не 0.5: на 0.5 `display` здесь уже `none` (в Blink — ещё `block`), стиль равен
    // базовому, и признака ухода нет — долг, см. `display_none_flips_at_the_end`.
    assert!(animated(".t { display: none }", frame("display", "block", "none", 0.25)).is_inert());
    assert!(!animated(".t { display: block }", frame("display", "block", "none", 0.25)).is_inert());
}

/// Blink `CSSDisplayNonInterpolableValue::Display` (css_display_interpolation_type.cc:33): к
/// `none` и от него посередине не переключается — уходящий виден (и инертен) до конца.
#[test]
#[ignore = "долг: `display` анимируется общим переключением на доле 0.5, а не на краю; на pc/main 5d9b6425b так же; ожидание снято на Chrome 157 (cft-win64)"]
fn display_none_flips_at_the_end() {
    use animations::{anim, animated};
    let at = |from: &str, to: &str, f: f64| animated(".t { display: none }", vec![anim("display", Some(from), Some(to), f)]);
    for f in [0.5, 0.99] {
        let s = at("block", "none", f);
        assert_eq!((text(&s, "display").as_str(), s.is_inert()), ("block", true), "{f}");
    }
    assert_eq!(text(&at("none", "block", 0.01), "display"), "block");
}
