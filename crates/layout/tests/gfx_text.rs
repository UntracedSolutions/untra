//! `GfxText`: раскладка с настоящими шрифтами профиля и сверка ширин span с эталоном Chrome (`geom.json`).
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
use std::cell::RefCell;
use std::ops::RangeInclusive;
use std::rc::Rc;

use untra_gfx::{
    FaceDescriptors, Font, FontQuery, FontSelectionCapabilities, FontSelectionRange, FontSelectionRequest, Fonts,
    MetricsOverride, WebFace, WebFontQuery,
};
use untra_layout::{
    Child, FaceLookup, FontSelector, GfxText, Layout, LayoutTree, LayoutUnit, TextMeasure, Viewport, layout,
};
use untra_style::{Media, StyleTree, Styles};

#[path = "gfx_text/spacing.rs"]
mod spacing;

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
    quirks: QuirksMode,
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
            quirks: QuirksMode::NoQuirks,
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
        self.quirks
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

fn gfx() -> GfxText {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../profile/examples/linux-x64-cft157-ref.json"
    );
    let text = std::fs::read_to_string(path).unwrap();
    crate::testfonts::setup();
    GfxText::new(&untra_profile::load(&text).unwrap().fonts).unwrap()
}

fn run(t: &Tree, m: &dyn TextMeasure) -> Layout {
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
    layout(t, &mut styles, viewport, m)
}

#[test]
fn heading_and_span_have_height() {
    let m = gfx();
    let mut t = Tree::new("display: block");
    let body = t.el(0, "body", "display: block; margin: 8px");
    let h1 = t.el(
        body,
        "h1",
        "display: block; font-size: 32px; font-weight: bold; margin: 21px 0",
    );
    t.add_text(h1, "hi");
    let span = t.el(body, "span", "display: inline");
    t.add_text(span, "Hello, world");
    let l = run(&t, &m);
    let r = l.border_box(h1).unwrap();
    assert!(
        r.size.height > LayoutUnit::ZERO && r.size.height >= LayoutUnit::from_f32(32.0),
        "{r:?}"
    );
    let s = l.border_box(span).unwrap();
    assert!(
        s.size.width > LayoutUnit::ZERO && s.size.height > LayoutUnit::ZERO,
        "{s:?}"
    );
}

/// Ширины span (`white-space: pre`) — эталон Chrome; расхождения перечисляются, тест требует точного
/// совпадения.
#[test]
fn span_widths_match_chrome() {
    let path = std::env::var("UNTRA_GEOM_REF").unwrap_or_else(|_| {
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../reference/linux-x64/chrome-157.0.8103.78/geom.json"
        )
        .into()
    });
    let v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let m = gfx();
    let (mut n, mut bad) = (0, Vec::new());
    for (k, val) in v["items"].as_object().unwrap() {
        let p: Vec<&str> = k.splitn(5, '|').collect();
        let css = format!(
            "display: inline; white-space: pre; font-family: \"{}\"; font-size: {}; font-weight: {}; font-style: {}",
            p[0], p[1], p[2], p[3]
        );
        let mut t = Tree::new("display: block");
        let body = t.el(0, "body", "display: block; margin: 0");
        let span = t.el(body, "span", &css);
        t.add_text(span, Box::leak(p[4].to_string().into_boxed_str()));
        let l = run(&t, &m);
        n += 1;
        let (w, h) = (
            val[0].as_f64().unwrap() as f32,
            val[1].as_f64().unwrap() as f32,
        );
        let got = l.border_box(span).map(|r| (r.size.width, r.size.height));
        if got != Some((LayoutUnit::from_f32(w), LayoutUnit::from_f32(h))) {
            bad.push(format!("{k}: ждали ({w}, {h}), got {got:?}"));
        }
    }
    assert!(
        bad.is_empty(),
        "{}/{n} не совпало:\n{}",
        bad.len(),
        bad.iter().take(15).cloned().collect::<Vec<_>>().join("\n")
    );
}

fn webfont_data(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/../gfx/tests/data/webfont/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

/// Дескрипторы граней страницы замера `chrome157.json` (как в тесте `gfx`): файл и `@font-face`.
fn chrome_face(family: &str) -> (&'static str, FaceDescriptors) {
    let plain = FaceDescriptors::default();
    match family {
        "roboto" => ("roboto-regular.woff2", plain),
        "katex" => ("KaTeX_Main-Regular.woff2", plain),
        "katexttf" => ("KaTeX_Main-Regular.ttf", plain),
        "katexwoff" => ("KaTeX_Main-Regular.woff", plain),
        "inter" => (
            "Inter-VF.subset.ttf",
            FaceDescriptors {
                capabilities: FontSelectionCapabilities {
                    weight: FontSelectionRange::new(100.0, 900.0),
                    ..FontSelectionCapabilities::default()
                },
                ..plain
            },
        ),
        "robotoadj" => (
            "roboto-regular.woff2",
            FaceDescriptors {
                size_adjust: Some(0.9),
                metrics_override: MetricsOverride { ascent: Some(0.8), descent: Some(0.2), line_gap: Some(0.1) },
                ..plain
            },
        ),
        _ => unreachable!("{family}"),
    }
}

/// Грань семейства документа: `unicode-range` и состояние.
struct DocFace {
    family: &'static str,
    web: Rc<WebFace>,
    desc: Rc<FaceDescriptors>,
    range: Option<RangeInclusive<u32>>,
    loading: bool,
}

/// `FontSelector` документа: грани с конца, первая с символом в `unicode-range`
/// (`CSSSegmentedFontFace::GetFontData`), и журнал вызовов.
#[derive(Default)]
struct TestSelector {
    faces: Vec<DocFace>,
    log: RefCell<Vec<String>>,
    /// Семейства, у которых загрузка уже идёт (`SegmentedFontData::IsLoading`).
    loading_families: Vec<&'static str>,
    /// Все грани сейчас грузятся (переключается между проходами одним селектором).
    all_loading: std::cell::Cell<bool>,
    /// Семейства вызовов `has_family`.
    has_family: RefCell<Vec<String>>,
}

impl TestSelector {
    fn is_loading(&self, f: &DocFace) -> bool {
        f.loading || self.all_loading.get()
    }

    fn add(
        &mut self,
        fonts: &Fonts,
        family: &'static str,
        file: &str,
        desc: FaceDescriptors,
        range: Option<RangeInclusive<u32>>,
        loading: bool,
    ) {
        self.faces.push(DocFace {
            family,
            web: Rc::new(fonts.web_typeface(&webfont_data(file)).unwrap()),
            desc: Rc::new(desc),
            range,
            loading,
        });
    }

    fn calls(&self) -> Vec<String> {
        self.log.borrow().clone()
    }
}

impl FontSelector for TestSelector {
    fn faces(&self, family: &str, _: &FontSelectionRequest, c: char) -> Vec<FaceLookup> {
        self.log.borrow_mut().push(format!("face {family} {c}"));
        self.faces
            .iter()
            .rev()
            .filter(|f| {
                f.family.eq_ignore_ascii_case(family) && f.range.as_ref().is_none_or(|r| r.contains(&(c as u32)))
            })
            .map(|f| if self.is_loading(f) { FaceLookup::Loading } else { FaceLookup::Ready(f.web.clone(), f.desc.clone()) })
            .collect()
    }

    fn loaded_face(&self, family: &str, _: &FontSelectionRequest) -> Option<(Rc<WebFace>, Rc<FaceDescriptors>)> {
        self.faces
            .iter()
            .rev()
            .find(|f| f.family.eq_ignore_ascii_case(family) && !self.is_loading(f))
            .map(|f| (f.web.clone(), f.desc.clone()))
    }

    fn will_use_range(&self, family: &str, _: &FontSelectionRequest, text: &str) {
        self.log.borrow_mut().push(format!("range {family} {text}"));
    }

    fn has_family(&self, family: &str) -> bool {
        self.has_family.borrow_mut().push(family.to_string());
        self.faces.iter().any(|f| f.family.eq_ignore_ascii_case(family))
    }

    /// Журнал: `range …` и `run <семейство> <число грузящихся диапазонов прогона до вызова>`;
    /// не загруженные грани семейства дописывают свои диапазоны.
    fn will_use_range_in_run(
        &self,
        family: &str,
        request: &FontSelectionRequest,
        text: &str,
        loading: &mut Vec<Vec<(u32, u32)>>,
    ) {
        self.will_use_range(family, request, text);
        self.log.borrow_mut().push(format!("run {family} {}", loading.len()));
        for f in self.faces.iter().filter(|f| f.family.eq_ignore_ascii_case(family) && self.is_loading(f)) {
            let r = f.range.clone().unwrap_or(0..=char::MAX as u32);
            loading.push(vec![(*r.start(), *r.end())]);
        }
    }

    fn is_loading(&self, family: &str, _: &FontSelectionRequest) -> bool {
        self.loading_families.iter().any(|f| f.eq_ignore_ascii_case(family))
    }
}

/// Ширина и высота span (`white-space: pre`) со стилем `css` и текстом `text`.
fn span_box(m: &dyn TextMeasure, css: &str, text: &'static str) -> (LayoutUnit, LayoutUnit) {
    let mut t = Tree::new("display: block");
    let body = t.el(0, "body", "display: block; margin: 0");
    let css = format!("display: inline; white-space: pre; {css}");
    let span = t.el(body, "span", &css);
    t.add_text(span, text);
    let r = run(&t, m).border_box(span).unwrap();
    (r.size.width, r.size.height)
}

fn standard(fonts: &Fonts, size: f32, weight: u16, italic: bool) -> Font<'_> {
    fonts
        .font(&FontQuery { families: &["-webkit-standard"], size_px: size, weight, italic })
        .unwrap()
}

fn content_height(f: &Font) -> LayoutUnit {
    let m = f.metrics();
    LayoutUnit::from_f32(m.ascent.round() + m.descent.round())
}

fn web_font<'a>(fonts: &'a Fonts, f: &DocFace, size: f32, weight: f32, slope: f32) -> Font<'a> {
    let q = WebFontQuery {
        computed_size: size,
        specified_size: size,
        request: FontSelectionRequest::new(weight, 100.0, slope),
        italic_keyword: false,
        synthesis_weight: true,
        synthesis_style: true,
        optical_sizing: true,
        variation_settings: &[],
    };
    fonts.web_font(&f.web, &f.desc, &q)
}

/// Ширины и высоты Chrome 157 (`chrome157.json`, `getBoundingClientRect` у `<span>` со шрифтом из
/// `@font-face`) — через раскладку с селектором документа; допуск как в тесте `gfx` (1/64 px на
/// FreeType против Fontations, ADR 085), высота точно. У Inter нет глифа пробела: его меряет
/// запасной шрифт того же веса и наклона (`-webkit-standard`), как у Blink.
#[test]
fn webfont_widths_match_chrome() {
    let m = gfx();
    let cases: Vec<serde_json::Value> =
        serde_json::from_slice(&webfont_data("chrome157.json")).unwrap();
    let mut checked = 0;
    for c in &cases {
        let family = c["family"].as_str().unwrap();
        // Open Sans и Merriweather — только в замере ADR (лицензия файлов не указана).
        if family == "opensans" || family == "merri" {
            continue;
        }
        let (file, desc) = chrome_face(family);
        let mut sel = TestSelector::default();
        let family: &'static str = Box::leak(family.to_string().into_boxed_str());
        sel.add(m.fonts(), family, file, desc, None, false);
        let doc = m.with_selector(&sel);
        let css = format!(
            "font-family: {family}; font-size: {}px; font-weight: {}; font-style: {}",
            c["size"], c["weight"], c["style"].as_str().unwrap()
        );
        let text: &'static str = Box::leak(c["text"].as_str().unwrap().to_string().into_boxed_str());
        let (w, h) = span_box(&doc, &css, text);
        let want = c["width"].as_f64().unwrap();
        assert!((f64::from(w.to_f32()) - want).abs() <= 1.0 / 64.0, "{c}: ширина {w:?}");
        assert_eq!(f64::from(h.to_f32()), c["height"].as_f64().unwrap(), "{c}: высота");
        checked += 1;
    }
    assert_eq!(checked, 64);
}

const LATIN_AB: RangeInclusive<u32> = 0x61..=0x62;

/// `unicode-range` (CSS Fonts 4 §4.5): символы вне диапазона грани меряет следующее семейство
/// списка (здесь — `-webkit-standard`), остальные — грань; ширина — сумма по отрезкам.
#[test]
fn unicode_range_splits_runs_between_families() {
    let m = gfx();
    let mut sel = TestSelector::default();
    sel.add(m.fonts(), "Web", "roboto-regular.woff2", FaceDescriptors::default(), Some(LATIN_AB), false);
    let doc = m.with_selector(&sel);
    let (w, h) = span_box(&doc, "font-family: Web; font-size: 20px", "abcab");
    let web = web_font(m.fonts(), &sel.faces[0], 20.0, 400.0, 0.0);
    let std = standard(m.fonts(), 20.0, 400, false);
    let want = web.width("ab") + std.width("c") + web.width("ab");
    assert_eq!(w, LayoutUnit::from_f32_ceil(want));
    // Первичный шрифт — первая грань, у которой в диапазоне пробел: пробела в `a-b` нет, значит
    // метрики строки — стандартного шрифта.
    assert_eq!(h, content_height(&std));
}

/// Две грани одного семейства с непересекающимися `unicode-range`: каждая берёт свои символы.
#[test]
fn faces_of_one_family_split_by_range() {
    let m = gfx();
    let mut sel = TestSelector::default();
    sel.add(m.fonts(), "Web", "roboto-regular.woff2", FaceDescriptors::default(), Some(0x61..=0x62), false);
    sel.add(m.fonts(), "Web", "KaTeX_Main-Regular.woff2", FaceDescriptors::default(), Some(0x63..=0x64), false);
    let doc = m.with_selector(&sel);
    let (w, _) = span_box(&doc, "font-family: Web; font-size: 16px", "abcd");
    let roboto = web_font(m.fonts(), &sel.faces[0], 16.0, 400.0, 0.0);
    let katex = web_font(m.fonts(), &sel.faces[1], 16.0, 400.0, 0.0);
    assert_eq!(w, LayoutUnit::from_f32_ceil(roboto.width("ab") + katex.width("cd")));
}

/// Грань грузится (`Loading`): текст и метрики строки — запасного шрифта (следующее семейство),
/// как `DeterminePrimarySimpleFontDataCore` пропускает временный шрифт. Загрузка — через
/// `will_use_range` с текстом прогона.
#[test]
fn loading_face_uses_fallback_font_and_metrics() {
    let m = gfx();
    let mut sel = TestSelector::default();
    sel.add(m.fonts(), "Web", "roboto-regular.woff2", FaceDescriptors::default(), None, true);
    let doc = m.with_selector(&sel);
    let (w, h) = span_box(&doc, "font-family: Web, \"DejaVu Sans Mono\"; font-size: 16px", "Hello");
    let mono = m
        .fonts()
        .font(&FontQuery { families: &["DejaVu Sans Mono"], size_px: 16.0, weight: 400, italic: false })
        .unwrap();
    assert_eq!(w, LayoutUnit::from_f32_ceil(mono.width("Hello")));
    assert_eq!(h, content_height(&mono));
    assert!(sel.calls().contains(&"range Web Hello".to_string()), "{:?}", sel.calls());
}

/// Загруженные грани по символам помнятся весь проход раскладки: вызовов `faces` для символов
/// текста столько же при 40 абзацах, сколько при одном (react.dev до правки: 5,8 млн вызовов на
/// проход — на каждый символ каждого замера). Пробел не считается: его спрашивает и первичный
/// шрифт строки (`primary`, метрики), а тот грузящиеся грани учитывает и не запоминается.
#[test]
fn selector_faces_are_asked_once_per_pass() {
    let m = gfx();
    let mut sel = TestSelector::default();
    sel.add(m.fonts(), "Web", "roboto-regular.woff2", FaceDescriptors::default(), None, false);
    let doc = m.with_selector(&sel);
    let faces_for = |n: usize| {
        sel.log.borrow_mut().clear();
        let mut t = Tree::new("display: block");
        let body = t.el(0, "body", "display: block; margin: 0; width: 200px; font-family: Web; font-size: 16px");
        for _ in 0..n {
            let p = t.el(body, "p", "display: block");
            t.add_text(p, "the quick brown fox jumps over the lazy dog");
        }
        run(&t, &doc);
        sel.calls().iter().filter(|l| l.strip_prefix("face Web ").is_some_and(|c| !c.trim().is_empty())).count()
    };
    let one = faces_for(1);
    assert!(one > 0);
    assert_eq!(faces_for(40), one);
}

/// Ширина текста шрифтом стиля замеряется один раз за проход: прогонов по шрифтам (`run Web` —
/// `will_use_range_in_run`) при 40 одинаковых абзацах столько же, сколько при одном, а ширины
/// абзацев те же.
#[test]
fn text_width_is_measured_once_per_pass() {
    let m = gfx();
    let mut sel = TestSelector::default();
    sel.add(m.fonts(), "Web", "roboto-regular.woff2", FaceDescriptors::default(), None, false);
    let doc = m.with_selector(&sel);
    let runs_for = |n: usize| {
        sel.log.borrow_mut().clear();
        let mut t = Tree::new("display: block");
        let body = t.el(0, "body", "display: block; margin: 0; width: 200px; font-family: Web; font-size: 16px");
        let mut ps = Vec::new();
        for _ in 0..n {
            let p = t.el(body, "p", "display: block; margin: 0");
            let span = t.el(p, "span", "display: inline");
            t.add_text(span, "the quick brown fox jumps over the lazy dog");
            ps.push(span);
        }
        let l = run(&t, &doc);
        let widths: Vec<_> = ps.iter().map(|&s| l.border_box(s).unwrap().size).collect();
        assert!(widths.iter().all(|w| *w == widths[0]));
        (sel.calls().iter().filter(|c| c.starts_with("run Web")).count(), widths[0])
    };
    let (one, w) = runs_for(1);
    assert!(one > 0);
    assert_eq!(runs_for(40), (one, w));
}

/// Список шрифтов стиля разбирается один раз за проход: семейств, которых нет ни у документа, ни
/// в профиле, спрашивается столько же при 40 абзацах, сколько при одном (docs.python.org: 13
/// таких семейств перед `sans-serif`, подбор на каждый замер метрик строки), а размеры те же.
#[test]
fn font_list_is_resolved_once_per_pass() {
    let m = gfx();
    let mut sel = TestSelector::default();
    sel.add(m.fonts(), "Web", "roboto-regular.woff2", FaceDescriptors::default(), None, false);
    let doc = m.with_selector(&sel);
    let asked_for = |family: &str, n: usize| {
        sel.has_family.borrow_mut().clear();
        let mut t = Tree::new("display: block");
        let style = format!("display: block; margin: 0; width: 200px; font-family: {family}; font-size: 16px");
        let body = t.el(0, "body", &style);
        let mut ps = Vec::new();
        for _ in 0..n {
            let p = t.el(body, "p", "display: block; margin: 0");
            let span = t.el(p, "span", "display: inline");
            t.add_text(span, "the quick brown fox jumps over the lazy dog");
            ps.push(span);
        }
        let l = run(&t, &doc);
        let boxes: Vec<_> = ps.iter().map(|&s| l.border_box(s).unwrap()).collect();
        assert!(boxes.iter().all(|b| b.size == boxes[0].size));
        let absent = sel.has_family.borrow().iter().filter(|f| f.starts_with("Absent")).count();
        (absent, boxes[0].size)
    };
    for family in ["Absent1, Absent2, Web", "Absent1, Absent2, \"DejaVu Sans Mono\"", "Absent1, Absent2"] {
        let (one, size) = asked_for(family, 1);
        assert!(one > 0, "{family}");
        assert_eq!(asked_for(family, 40), (one, size), "{family}");
    }
}

/// Память граней живёт один проход: один селектор, состояние граней меняется между проходами
/// (грузится -> загружен -> грузится), три прохода — каждый видит текущее состояние.
#[test]
fn face_memory_ends_with_pass() {
    let m = gfx();
    let mono = m
        .fonts()
        .font(&FontQuery { families: &["DejaVu Sans Mono"], size_px: 16.0, weight: 400, italic: false })
        .unwrap();
    let mut sel = TestSelector::default();
    sel.add(m.fonts(), "Web", "roboto-regular.woff2", FaceDescriptors::default(), None, false);
    let web = web_font(m.fonts(), &sel.faces[0], 16.0, 400.0, 0.0);
    let (fallback, loaded) = (LayoutUnit::from_f32_ceil(mono.width("Hello")), LayoutUnit::from_f32_ceil(web.width("Hello")));
    assert_ne!(fallback, loaded);
    let mut widths = Vec::new();
    for loading in [true, false, true] {
        sel.all_loading.set(loading);
        let doc = m.with_selector(&sel);
        widths.push(span_box(&doc, "font-family: Web, \"DejaVu Sans Mono\"; font-size: 16px", "Hello").0);
    }
    assert_eq!(widths, [fallback, loaded, fallback]);
}

/// `None` (грани нет): следующее семейство списка; вызовы — по порядку, `will_use_range` до `face`
/// для каждого семейства документа, а до семейств, которых прогон не достиг, дело не доходит.
#[test]
fn none_goes_to_next_family_and_call_order() {
    let m = gfx();
    let mut sel = TestSelector::default();
    // Первое семейство покрывает только `a`; второе — всё, третье не должно быть спрошено.
    sel.add(m.fonts(), "First", "roboto-regular.woff2", FaceDescriptors::default(), Some(0x61..=0x61), false);
    sel.add(m.fonts(), "Second", "KaTeX_Main-Regular.woff2", FaceDescriptors::default(), None, false);
    sel.add(m.fonts(), "Third", "roboto-regular.woff2", FaceDescriptors::default(), None, false);
    let doc = m.with_selector(&sel);
    let (w, _) = span_box(&doc, "font-family: First, Second, Third; font-size: 16px", "ab");
    let roboto = web_font(m.fonts(), &sel.faces[0], 16.0, 400.0, 0.0);
    let katex = web_font(m.fonts(), &sel.faces[1], 16.0, 400.0, 0.0);
    assert_eq!(w, LayoutUnit::from_f32_ceil(roboto.width("a") + katex.width("b")));
    let log = sel.calls();
    let pos = |s: &str| log.iter().position(|l| l == s).unwrap_or_else(|| panic!("{s}: {log:?}"));
    assert!(pos("range First ab") < pos("face First a"));
    assert!(pos("face First a") < pos("range Second b"));
    assert!(pos("range Second b") < pos("face Second b"));
    assert!(log.iter().all(|l| !l.contains("Third")), "{log:?}");
}

/// Запасной шрифт берёт вес и наклон запроса; `oblique` — наклонное начертание.
#[test]
fn fallback_takes_weight_and_slant_of_request() {
    let m = gfx();
    let mut sel = TestSelector::default();
    sel.add(m.fonts(), "Web", "roboto-regular.woff2", FaceDescriptors::default(), Some(0x61..=0x62), false);
    let doc = m.with_selector(&sel);
    for (style, italic) in [("italic", true), ("oblique 10deg", true), ("normal", false)] {
        let css = format!("font-family: Web; font-size: 16px; font-weight: 700; font-style: {style}");
        let (w, _) = span_box(&doc, &css, "xyz");
        let want = standard(m.fonts(), 16.0, 700, italic).width("xyz");
        assert_eq!(w, LayoutUnit::from_f32_ceil(want), "{style}");
    }
}

/// Родовое имя не ищется среди граней документа (`CSSFontSelector::GetFontData`), а без граней
/// замер совпадает с `GfxText` без селектора.
#[test]
fn generic_family_skips_document_faces() {
    let m = gfx();
    let mut sel = TestSelector::default();
    sel.add(m.fonts(), "monospace", "roboto-regular.woff2", FaceDescriptors::default(), None, false);
    let doc = m.with_selector(&sel);
    let a = span_box(&doc, "font-family: monospace; font-size: 16px", "abc Жж");
    let b = span_box(&m, "font-family: monospace; font-size: 16px", "abc Жж");
    assert_eq!(a, b);
    assert!(sel.calls().is_empty(), "{:?}", sel.calls());
}

/// Блинк перебирает все грани семейства (`FontFallbackIterator`): грузящаяся грань с высшим
/// приоритетом пропускается, текст берёт готовая грань ниже.
#[test]
fn loading_face_is_skipped_for_ready_face_of_same_family() {
    let m = gfx();
    let mut sel = TestSelector::default();
    sel.add(m.fonts(), "Web", "roboto-regular.woff2", FaceDescriptors::default(), None, false);
    sel.add(m.fonts(), "Web", "KaTeX_Main-Regular.woff2", FaceDescriptors::default(), None, true);
    let doc = m.with_selector(&sel);
    let (w, h) = span_box(&doc, "font-family: Web; font-size: 16px", "Hello");
    let roboto = web_font(m.fonts(), &sel.faces[0], 16.0, 400.0, 0.0);
    assert_eq!(w, LayoutUnit::from_f32_ceil(roboto.width("Hello")));
    assert_eq!(h, content_height(&roboto));
    assert!(sel.calls().contains(&"range Web Hello".to_string()), "{:?}", sel.calls());
}

/// Дыра: у грани с высшим приоритетом нет глифа — символ берёт следующая грань семейства.
#[test]
fn face_without_glyph_hands_over_to_next_face_of_family() {
    let m = gfx();
    let mut sel = TestSelector::default();
    sel.add(m.fonts(), "Web", "roboto-regular.woff2", FaceDescriptors::default(), None, false);
    sel.add(m.fonts(), "Web", "KaTeX_Main-Regular.woff2", FaceDescriptors::default(), None, false);
    assert!(!sel.faces[1].web.has_glyph('Ж') && sel.faces[0].web.has_glyph('Ж'));
    let doc = m.with_selector(&sel);
    let (w, _) = span_box(&doc, "font-family: Web; font-size: 16px", "aЖb");
    let roboto = web_font(m.fonts(), &sel.faces[0], 16.0, 400.0, 0.0);
    let katex = web_font(m.fonts(), &sel.faces[1], 16.0, 400.0, 0.0);
    assert_eq!(w, LayoutUnit::from_f32_ceil(katex.width("a") + roboto.width("Ж") + katex.width("b")));
}

/// Грань пробела грузится — метрики строки даёт другая загруженная грань семейства
/// (`font_fallback_list.cc:128-134`).
#[test]
fn primary_uses_loaded_face_when_space_face_loads() {
    let m = gfx();
    let mut sel = TestSelector::default();
    sel.add(m.fonts(), "Web", "roboto-regular.woff2", FaceDescriptors::default(), Some(0x61..=0x62), false);
    sel.add(m.fonts(), "Web", "KaTeX_Main-Regular.woff2", FaceDescriptors::default(), None, true);
    let doc = m.with_selector(&sel);
    let (_, h) = span_box(&doc, "font-family: Web; font-size: 16px", "xyz");
    let roboto = web_font(m.fonts(), &sel.faces[0], 16.0, 400.0, 0.0);
    assert_eq!(h, content_height(&roboto));
}

/// Игнорируемый по умолчанию символ в начале кластера не требует `unicode-range`.
#[test]
fn default_ignorable_needs_no_unicode_range() {
    let m = gfx();
    let mut sel = TestSelector::default();
    sel.add(m.fonts(), "Web", "roboto-regular.woff2", FaceDescriptors::default(), Some(LATIN_AB), false);
    let doc = m.with_selector(&sel);
    let (w, _) = span_box(&doc, "font-family: Web; font-size: 16px", "\u{200D}ab");
    let web = web_font(m.fonts(), &sel.faces[0], 16.0, 400.0, 0.0);
    assert_eq!(w, LayoutUnit::from_f32_ceil(web.width("ab")));
    assert!(sel.calls().iter().all(|l| l != "face Web \u{200D}"), "{:?}", sel.calls());
}

/// `oblique 0deg` — прямое начертание.
#[test]
fn oblique_zero_is_upright() {
    let m = gfx();
    let mut sel = TestSelector::default();
    sel.add(m.fonts(), "Web", "roboto-regular.woff2", FaceDescriptors::default(), Some(0x61..=0x62), false);
    let doc = m.with_selector(&sel);
    let (w, _) = span_box(&doc, "font-family: Web; font-size: 16px; font-style: oblique 0deg", "xyz");
    assert_eq!(w, LayoutUnit::from_f32_ceil(standard(m.fonts(), 16.0, 400, false).width("xyz")));
}

fn profile_font<'a>(fonts: &'a Fonts, family: &'static str) -> Font<'a> {
    fonts.font(&FontQuery { families: &[family], size_px: 16.0, weight: 400, italic: false }).unwrap()
}

/// Символ, которого нет в `lacking`, но есть у `has` (перебор по cmap: профиль задаёт семейства,
/// а покрытие — файлы шрифтов).
fn char_only_in(lacking: &Font, has: impl Fn(char) -> bool) -> char {
    ('\u{100}'..='\u{2FFF}').find(|&c| !lacking.has_glyph(c) && has(c)).expect("нужен символ с таким покрытием")
}

/// `font-family: A, B`: символ без глифа в A уходит к B (`FontFallbackIterator`,
/// `HarfBuzzShaper::ExtractShapeResults`), покрытые — остаются у A; ширина — сумма отрезков.
#[test]
fn profile_font_without_glyph_hands_over_to_next_family() {
    let m = gfx();
    let um = profile_font(m.fonts(), "Ubuntu Mono");
    let dv = profile_font(m.fonts(), "DejaVu Sans");
    let c = char_only_in(&um, |c| dv.has_glyph(c));
    let text: &'static str = Box::leak(format!("ab{c}ab").into_boxed_str());
    let (w, _) = span_box(&m, "font-family: 'Ubuntu Mono', 'DejaVu Sans'; font-size: 16px", text);
    assert_eq!(w, LayoutUnit::from_f32_ceil(um.width("ab") + dv.width(&c.to_string()) + um.width("ab")));
}

/// Дыру некому взять (U+10FFFE нет ни в одном шрифте профиля, в том числе в стандартном,
/// который идёт после списка семейств) — первый выданный шрифт шейпит весь текст одним
/// отрезком (`first_candidate_`): ширина целого текста, кернинг через дыру сохраняется.
#[test]
fn hole_without_next_font_stays_with_first_in_one_run() {
    let m = gfx();
    let um = profile_font(m.fonts(), "Ubuntu Mono");
    let text = "ab\u{10FFFE}ab";
    assert!(!um.has_glyph('\u{10FFFE}'));
    let (w, _) = span_box(&m, "font-family: 'Ubuntu Mono'; font-size: 16px", text);
    assert_eq!(w, LayoutUnit::from_f32_ceil(um.width(text)));
}

/// Дыра — кластер с глифом `.notdef` после формирования (`ExtractShapeResults`), а не «нет в
/// cmap»: HarfBuzz собирает «e + U+0301» сам, U+2000–U+200A и U+202F рисует глифом пробела,
/// U+2011 — как U+2010. Такой текст остаётся у первого шрифта одним отрезком (ширина целой
/// строки), даже когда у второго шрифта глиф в cmap есть.
#[test]
fn shaping_covered_text_stays_with_first_font() {
    let m = gfx();
    let um = profile_font(m.fonts(), "Ubuntu Mono");
    let mut checked = 0;
    for c in ['\u{202F}', '\u{2009}', '\u{200A}', '\u{2011}', '\u{301}'] {
        let text: &'static str = Box::leak(format!("e{c}b {c}").into_boxed_str());
        if !um.notdef_ranges(text).is_empty() {
            continue;
        }
        checked += 1;
        let (w, _) = span_box(&m, "font-family: 'Ubuntu Mono', 'DejaVu Sans'; font-size: 16px", text);
        assert_eq!(w, LayoutUnit::from_f32_ceil(um.width(text)), "{c:?}");
    }
    assert!(checked > 0);
    // Время en-US: U+202F перед PM.
    let text = "3:05\u{202F}PM";
    let (w, _) = span_box(&m, "font-family: 'Ubuntu Mono', 'DejaVu Sans'; font-size: 16px", text);
    if um.notdef_ranges(text).is_empty() {
        assert_eq!(w, LayoutUnit::from_f32_ceil(um.width(text)));
    }
}

/// Пустая строка — один пустой отрезок первого шрифта (контракт `GfxText::runs`).
#[test]
fn empty_text_has_one_empty_run() {
    let m = gfx();
    let style = untra_style::ComputedStyle::initial();
    let runs = m.runs("", &style);
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].0, 0..0);
}

/// Шрифт профиля, не покрывающий символ, отдаёт его семейству документа ниже по списку.
#[test]
fn profile_font_without_glyph_hands_over_to_document_family() {
    let m = gfx();
    let mut sel = TestSelector::default();
    sel.add(m.fonts(), "Web", "KaTeX_Main-Regular.woff2", FaceDescriptors::default(), None, false);
    let dv = profile_font(m.fonts(), "DejaVu Sans");
    let c = char_only_in(&dv, |c| sel.faces[0].web.has_glyph(c));
    let text: &'static str = Box::leak(format!("a{c}a").into_boxed_str());
    let doc = m.with_selector(&sel);
    let (w, _) = span_box(&doc, "font-family: 'DejaVu Sans', Web; font-size: 16px", text);
    let web = web_font(m.fonts(), &sel.faces[0], 16.0, 400.0, 0.0);
    assert_eq!(w, LayoutUnit::from_f32_ceil(dv.width("a") + web.width(&c.to_string()) + dv.width("a")));
}

/// Нет шрифта ни семейств списка, ни стандартного (`FontFallbackList::GetFontData`, :185-191):
/// последний запасной (`GetLastResortFallbackFont`) — родовое семейство описания, а не
/// ничего; без родового — первое семейство профиля. Текст рисуется и меряется.
#[test]
fn last_resort_font_replaces_missing_standard() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/linux-x64-cft157-ref.json");
    let mut fonts = untra_profile::load(&std::fs::read_to_string(path).unwrap()).unwrap().fonts;
    fonts.defaults.standard = "No Such Standard".into();
    fonts.defaults.monospace = "Ubuntu Mono".into();
    crate::testfonts::setup();
    let m = GfxText::new(&fonts).unwrap();
    let um = profile_font(m.fonts(), "Ubuntu Mono");
    // Родовое `monospace` последнего запасного — шрифт из настроек профиля.
    let (w, _) = span_box(&m, "font-family: NoSuch, monospace, NoSuch2; font-size: 16px", "abc");
    assert_eq!(w, LayoutUnit::from_f32_ceil(um.width("abc")));
    // Без родового семейства: стандартного нет, Sans/Arial в профиле нет — первое семейство.
    let first = fonts.families[0].clone();
    let want = m.fonts().font(&FontQuery { families: &[first.as_str()], size_px: 16.0, weight: 400, italic: false }).unwrap();
    let (w, h) = span_box(&m, "font-family: NoSuch; font-size: 16px", "abc");
    assert!(w > px(0.0));
    assert_eq!(w, LayoutUnit::from_f32_ceil(want.width("abc")));
    assert_eq!(h, content_height(&want));
}

/// Системный запасной (`FontFallbackIterator`, kSystemFonts): символ, которого нет ни в
/// шрифте списка, ни в стандартном, берёт семейство из `fonts.fallback[<родовое слово
/// списка>]` профиля (ключ — последнее из serif, sans-serif, monospace, cursive, fantasy;
/// без него `standard`); записи нет — запасного нет и символ остаётся у первого шрифта.
/// Частный символ запасного не получает (`FontCache::FallbackFontForCharacter`).
#[test]
fn system_fallback_takes_profile_fallback_by_generic() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../profile/examples/linux-x64-cft157-ref.json");
    let mut profile = untra_profile::load(&std::fs::read_to_string(path).unwrap()).unwrap().fonts;
    crate::testfonts::setup();
    let m = GfxText::new(&profile).unwrap();
    let um = profile_font(m.fonts(), "Ubuntu Mono");
    let dv = profile_font(m.fonts(), "DejaVu Sans");
    let families = profile.families.clone();
    let owner = |c: char| {
        families.iter().find(|n| profile_font_opt(m.fonts(), n).is_some_and(|f| f.has_glyph(c))).cloned()
    };
    let c = ('\u{100}'..='\u{FFFD}')
        .find(|&c| !um.has_glyph(c) && !dv.has_glyph(c) && owner(c).is_some())
        .expect("нужен символ только у других семейств профиля");
    let owner_name = owner(c).unwrap();
    let key = format!("char:U+{:04X}", c as u32);
    let record = |names: Vec<String>| std::collections::BTreeMap::from([(key.clone(), names)]);
    let mut table = std::collections::BTreeMap::new();
    table.insert("standard".to_string(), record(vec!["No Such Family".into(), owner_name.clone()]));
    table.insert("monospace".to_string(), record(vec![owner_name.clone()]));
    profile.fallback = Some(table);
    crate::testfonts::setup();
    let m = GfxText::new(&profile).unwrap();
    let um = profile_font(m.fonts(), "Ubuntu Mono");
    let sys = profile_font_opt(m.fonts(), &owner_name).unwrap();
    let text: &'static str = Box::leak(format!("ab{c}ab").into_boxed_str());
    let with_fallback = LayoutUnit::from_f32_ceil(um.width("ab") + sys.width(&c.to_string()) + um.width("ab"));
    // Без родового слова — `standard`: первое семейство записи отсутствует, берётся второе.
    let (w, _) = span_box(&m, "font-family: 'Ubuntu Mono'; font-size: 16px", text);
    assert_eq!(w, with_fallback);
    // Родовое слово — ключ записи: у `monospace` она есть, у `sans-serif` записи нет (`standard` не наследуется).
    let (w, _) = span_box(&m, "font-family: 'Ubuntu Mono', monospace; font-size: 16px", text);
    assert_eq!(w, with_fallback);
    let (w, _) = span_box(&m, "font-family: 'Ubuntu Mono', sans-serif; font-size: 16px", text);
    assert_eq!(w, LayoutUnit::from_f32_ceil(um.width(text)));
    // Родовым описания служит последнее родовое слово (`ConvertFontFamily` обходит список с конца).
    let (w, _) = span_box(&m, "font-family: 'Ubuntu Mono', monospace, sans-serif; font-size: 16px", text);
    assert_eq!(w, LayoutUnit::from_f32_ceil(um.width(text)));
    let (w, _) = span_box(&m, "font-family: 'Ubuntu Mono', sans-serif, monospace; font-size: 16px", text);
    assert_eq!(w, with_fallback);
    // U+E000: частный символ — запасного нет, всё шейпит первый шрифт.
    let text = "ab\u{E000}ab";
    let (w, _) = span_box(&m, "font-family: 'Ubuntu Mono'; font-size: 16px", text);
    assert_eq!(w, LayoutUnit::from_f32_ceil(um.width(text)));
}

fn profile_font_opt<'a>(fonts: &'a Fonts, family: &str) -> Option<Font<'a>> {
    fonts.font(&FontQuery { families: &[family], size_px: 16.0, weight: 400, italic: false })
}

/// Первичный шрифт начинает загрузку грани пробела только у первого семейства документа без
/// загруженной грани, а если у него грань уже грузится — ни у кого (`should_load_custom_font`,
/// font_fallback_list.cc:135-142): `A` после грузящейся `L` не загружается.
#[test]
fn primary_begins_load_of_first_family_only() {
    let m = gfx();
    for (loading, want_l) in [(Vec::new(), true), (vec!["L"], false)] {
        let mut sel = TestSelector::default();
        sel.add(m.fonts(), "L", "roboto-regular.woff2", FaceDescriptors::default(), None, true);
        sel.add(m.fonts(), "A", "KaTeX_Main-Regular.woff2", FaceDescriptors::default(), None, true);
        sel.loading_families = loading;
        let doc = m.with_selector(&sel);
        span_box(&doc, "font-family: L, A; font-size: 16px", "x");
        let log = sel.calls();
        assert_eq!(log.contains(&"range L  ".to_string()), want_l, "{log:?}");
        assert!(!log.contains(&"range A  ".to_string()), "{log:?}");
    }
}

/// Грузящиеся грани прогона общие для его семейств (`tracked_loading_range_sets_`,
/// font_fallback_iterator.cc:220-223): второе семейство видит диапазон грани первого.
#[test]
fn loading_ranges_shared_between_families_of_run() {
    let m = gfx();
    let mut sel = TestSelector::default();
    sel.add(m.fonts(), "L", "roboto-regular.woff2", FaceDescriptors::default(), None, true);
    sel.add(m.fonts(), "A", "KaTeX_Main-Regular.woff2", FaceDescriptors::default(), None, true);
    let doc = m.with_selector(&sel);
    span_box(&doc, "font-family: L, A; font-size: 16px", "x");
    let log = sel.calls();
    assert!(log.contains(&"run L 0".to_string()) && log.contains(&"run A 1".to_string()), "{log:?}");
}

/// Первое семейство — шрифт профиля или загруженная грань, покрывающая текст: до веб-семейства
/// дальше по списку не доходят ни первичный шрифт, ни шейпинг.
#[test]
fn later_web_family_untouched_when_first_covers_text() {
    let m = gfx();
    for first in ["\"DejaVu Sans Mono\"", "L"] {
        let mut sel = TestSelector::default();
        sel.add(m.fonts(), "L", "roboto-regular.woff2", FaceDescriptors::default(), None, false);
        sel.add(m.fonts(), "A", "KaTeX_Main-Regular.woff2", FaceDescriptors::default(), None, true);
        let doc = m.with_selector(&sel);
        span_box(&doc, &format!("font-family: {first}, A; font-size: 16px"), "x");
        let log = sel.calls();
        assert!(log.iter().all(|l| !l.contains(" A ")), "{first}: {log:?}");
    }
}

/// Метрики шрифта берутся для открытого тега и текста (`LogicalLineBuilder::HandleOpenTag`,
/// `EnsureTextMetrics`); пустой атомарный `inline-block` с веб-семейством шрифта не запрашивает
/// (`PlaceAtomicInline` берёт размеры из раскладки блока), соседний текст — запрашивает.
#[test]
fn atomic_inline_does_not_request_font() {
    let m = gfx();
    let mut sel = TestSelector::default();
    sel.add(m.fonts(), "Web", "roboto-regular.woff2", FaceDescriptors::default(), None, true);
    let doc = m.with_selector(&sel);
    let build = |text: Option<&'static str>| {
        let mut t = Tree::new("display: block");
        let body = t.el(0, "body", "display: block; margin: 0");
        let i = t.el(body, "i", "display: inline-block; width: 10px; height: 14px; font: 14px/1 Web");
        if let Some(s) = text {
            let b = t.el(body, "b", "display: inline; font: 14px Web");
            t.add_text(b, s);
        }
        let r = run(&t, &doc).border_box(i).unwrap();
        (r.size.width, r.size.height)
    };
    sel.log.borrow_mut().clear();
    build(None);
    assert!(sel.calls().iter().all(|l| !l.contains("Web")), "{:?}", sel.calls());
    sel.log.borrow_mut().clear();
    build(Some("x"));
    assert!(sel.calls().iter().any(|l| l.contains("range Web")), "{:?}", sel.calls());
}
