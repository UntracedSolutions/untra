//! Разбор селекторов и специфичность. Ожидания — Selectors 4 §17 и CSS Nesting §3.2, упаковка
//! Chrome (`id << 16 | класс << 8 | тип`, насыщение части на 255), `CSSSelectorParser` Blink 157
//! (словарь псевдоклассов и псевдоэлементов, флаги атрибутов).

use cssparser::{Parser as CssParser, ToCss};
use selectors::parser::ParseRelative;
use untra_css::{
    nested_specificity, parent_specificity, parse_selector_list, parse_selectors, specificity,
};

/// Специфичность каждого селектора списка.
fn spec(text: &str) -> Vec<u32> {
    let list = parse_selector_list(text).unwrap_or_else(|| panic!("не разобрался: {text}"));
    list.slice().iter().map(specificity).collect()
}

const ID: u32 = 1 << 16;
const CLASS: u32 = 1 << 8;
const TYPE: u32 = 1;

#[test]
fn simple_specificity() {
    assert_eq!(spec("*"), [0]);
    assert_eq!(spec("div"), [TYPE]);
    assert_eq!(spec(".a"), [CLASS]);
    assert_eq!(spec("#a"), [ID]);
    assert_eq!(spec("[href]"), [CLASS]);
    assert_eq!(spec(":hover"), [CLASS]);
    assert_eq!(spec(":root"), [CLASS]);
    assert_eq!(spec(":nth-child(2n+1)"), [CLASS]);
    assert_eq!(spec("div.a#b"), [ID + CLASS + TYPE]);
    assert_eq!(spec("ul li > a + span ~ em"), [5 * TYPE]);
    assert_eq!(spec("a::before"), [2 * TYPE]);
    assert_eq!(spec("div, .a, #b"), [TYPE, CLASS, ID]);
}

#[test]
fn functional_specificity() {
    // :is/:not/:has — наибольшая специфичность аргумента; :where — ноль.
    assert_eq!(spec(":is(#a, .b, c)"), [ID]);
    assert_eq!(spec(":not(.a, #b)"), [ID]);
    assert_eq!(spec(":where(#a, .b)"), [0]);
    assert_eq!(spec("div:where(#a) .c"), [TYPE + CLASS]);
    assert_eq!(spec(":has(> .a #b)"), [ID + CLASS]);
    // :nth-child(… of S): псевдокласс плюс наибольшая из S.
    assert_eq!(spec(":nth-child(2n of #a, .b)"), [ID + CLASS]);
    assert_eq!(spec(":is(:is(.a .b), #c div)"), [ID + TYPE]);
}

#[test]
fn specificity_saturates_per_component() {
    let text = ".a".repeat(300);
    assert_eq!(spec(&text), [0xff * CLASS]);
    let text = format!("#x{}", ".a".repeat(256));
    assert_eq!(spec(&text), [ID + 0xff * CLASS]);
}

#[test]
fn attributes() {
    for ok in [
        "[a]", "[a=b]", "[a='b c']", "[a~=b]", "[a|=b]", "[a^=b]", "[a$=b]", "[a*=b]",
        "[a=b i]", "[a=b I]", "[*|a]", "[|a=b]",
    ] {
        assert!(parse_selector_list(ok).is_some(), "{ok}");
    }
    // Флаг `s` Chrome 157 не принимает, в том числе внутри :is/:not/:has/:nth-child.
    for bad in [
        "[a=b s]", ":is([a=b s])", ":not([a=b S])", ":has([a=b s])", ":nth-child(1 of [a=b s])",
        "[a=b x]", "[a b]", "[a=]", "[=b]", "[ns|a]", "[a=b i i]",
    ] {
        assert!(parse_selector_list(bad).is_none(), "{bad}");
    }
}

#[test]
fn pseudo_classes_and_elements() {
    for ok in [
        ":checked", ":DISABLED", ":-webkit-any-link", ":focus-visible", ":lang(en, fr-CA)",
        ":dir(rtl)", ":state(x)", "::before", "::-webkit-scrollbar", "::part(x)", ":target-current",
        "::highlight(x)", ":host", ":host(.a)", "::slotted(span)", "a:is()", ":where()",
        ":first-child", ":last-of-type", ":nth-last-child(odd)", ":empty", ":scope",
    ] {
        assert!(parse_selector_list(ok).is_some(), "{ok}");
    }
    for bad in [
        ":unknown", "::unknown", ":dir(up)", ":lang()", "::before::after", "::before.a",
        ":checked()", "::highlight",
    ] {
        assert!(parse_selector_list(bad).is_none(), "{bad}");
    }
}

#[test]
fn syntax_errors() {
    for bad in ["", " ", "div,", ",div", "a >", "> a", "a >> b", "#1a", ".", "a[", "a)", "a {}", "!"] {
        assert!(parse_selector_list(bad).is_none(), "{bad:?}");
    }
    // Список неделим: одна ошибка — недопустим весь.
    assert!(parse_selector_list("div, :unknown").is_none());
    // В :is/:where список прощающий.
    assert_eq!(spec(":is(:unknown, .a)"), [CLASS]);
}

#[test]
fn serialization() {
    let ser = |t: &str| parse_selector_list(t).unwrap().to_css_string();
    assert_eq!(ser("DIV > .a#b"), "DIV > .a#b");
    assert_eq!(ser("[a=b i]"), "[a=\"b\" i]");
    assert_eq!(ser(":LANG(EN)"), ":lang(EN)");
    assert_eq!(ser("a::BEFORE"), "a::before");
    assert_eq!(ser(":is(.a,  #b)"), ":is(.a, #b)");
}

#[test]
fn pseudo_classes_follow_blink_157_dictionary() {
    // Нет в словаре Blink 157 или за признаком не в статусе `stable` (`CSSMediaElementPseudos`,
    // `CSSPseudoHasSlotted` — `experimental`).
    for bad in [
        ":target-within", ":local-link", ":closed", ":scope-unused", ":playing", ":paused",
        ":seeking", ":buffering", ":muted", ":stalled", ":volume-locked", ":has-slotted",
    ] {
        assert!(parse_selector_list(bad).is_none(), "{bad}");
    }
}

#[test]
fn webkit_and_internal_pseudo_elements() {
    // Любое `::-webkit-*` — `kPseudoWebKitCustomElement` (`ParsePseudoType`).
    for ok in ["::-webkit-foo", "input::-webkit-anything-at-all", "::-WEBKIT-Scrollbar"] {
        assert!(parse_selector_list(ok).is_some(), "{ok}");
    }
    // `-webkit-*` с типом псевдокласса через `::`, функциональная форма, одно двоеточие,
    // `::-internal-*` у автора — ошибка.
    for bad in [
        "::-webkit-autofill", "::-webkit-any-link", "::-webkit-full-screen", "::-webkit-foo()",
        ":-webkit-foo", "::-internal-media-controls-overlay-cast-button", "::-internal-x",
    ] {
        assert!(parse_selector_list(bad).is_none(), "{bad}");
    }
}

#[test]
fn functional_pseudo_elements() {
    for ok in [
        "::picker(select)", "select::picker(SELECT)", "::scroll-button(up)", "::scroll-button(*)",
        "::scroll-button(inline-end)", "::view-transition-group(*)", "::highlight(x)",
        "::column", "::search-text", "::select-listbox",
    ] {
        assert!(parse_selector_list(ok).is_some(), "{ok}");
    }
    for bad in [
        "::scroll-button", "::scroll-button(sideways)", "::scroll-button(up down)", "::picker",
        "::picker()", "::picker(input)", "::picker(select select)", "::view-transition-group",
        "::highlight(*)", "::highlight(a b)",
    ] {
        assert!(parse_selector_list(bad).is_none(), "{bad}");
    }
}

#[test]
fn host_context() {
    assert!(parse_selector_list(":host-context(.a)").is_some());
    assert!(parse_selector_list(":host-context(div.a#b)").is_some());
    for bad in [":host-context()", ":host-context(.a .b)", ":host-context(.a, .b)", ":host-context(::before)", ":host-context"] {
        assert!(parse_selector_list(bad).is_none(), "{bad}");
    }
}

#[test]
fn shadow_and_pseudo_element_specificity() {
    // `kPseudoHost`/`kPseudoHostContext` — псевдокласс плюс аргумент; `kPseudoSlotted` — тип плюс
    // аргумент; `::view-transition-*(*)` — ноль.
    assert_eq!(spec(":host"), [CLASS]);
    assert_eq!(spec(":host(.a)"), [2 * CLASS]);
    assert_eq!(spec(":host-context(div.a#b)"), [ID + 2 * CLASS + TYPE]);
    assert_eq!(spec("::slotted(.a)"), [CLASS + TYPE]);
    assert_eq!(spec("::view-transition-group(*)"), [0]);
    assert_eq!(spec("::view-transition-group(x)"), [TYPE]);
    assert_eq!(spec("::picker(select)"), [TYPE]);
    assert_eq!(spec("::-webkit-foo"), [TYPE]);
    // Переполнение типа насыщает только его часть.
    assert_eq!(spec(&"a ".repeat(300)), [0xff * TYPE]);
}

#[test]
fn case_flag_in_shadow_selectors() {
    for bad in ["::slotted([a=b s])", ":host([a=b s])", ":host-context([a=b s])"] {
        assert!(parse_selector_list(bad).is_none(), "{bad}");
    }
    for ok in ["::slotted([a=b i])", ":host([a=b i])", ":host-context([a=b i])"] {
        assert!(parse_selector_list(ok).is_some(), "{ok}");
    }
}

#[test]
fn functional_serialization() {
    let ser = |t: &str| parse_selector_list(t).unwrap().to_css_string();
    assert_eq!(ser("::picker(SELECT)"), "::picker(select)");
    assert_eq!(ser("::scroll-button(UP)"), "::scroll-button(up)");
    assert_eq!(ser(":host-context(.a)"), ":host-context(.a)");
    assert_eq!(ser("::view-transition-new( x )"), "::view-transition-new(x)");
}

#[test]
fn chrome_157_stable_pseudo_classes() {
    // Без признака или за признаком `stable` в 157 (`CSSScrollMarkerTargetBeforeAfter`,
    // `UnboundedElement`, `NavigationSourcePseudoClass`); состояния полосы прокрутки допустимы
    // и вне `::-webkit-scrollbar*` (после него — `scrollbar_part_states`).
    for ok in [
        ":active-view-transition", ":interest-source", ":interest-target",
        ":-webkit-full-page-media", ":-webkit-full-screen-ancestor", ":target-before",
        ":target-after", ":unbounded", ":navigation-source", ":granted", ":window-inactive",
        ":horizontal", ":vertical", ":decrement", ":increment", ":start", ":end",
        ":double-button", ":single-button", ":no-button", ":corner-present", ":HORIZONTAL",
    ] {
        assert!(parse_selector_list(ok).is_some(), "{ok}");
        if !ok.contains("::") {
            assert_eq!(spec(ok), [CLASS], "{ok}");
        }
    }
    assert_eq!(spec("div:horizontal:decrement"), [2 * CLASS + TYPE]);
}

/// Псевдоклассы после частей полосы прокрутки (`IsPseudoClassValidAfterPseudoElement`,
/// css_selector_parser.cc:1204): только её состояния, в том числе внутри `:not()`.
#[test]
fn scrollbar_part_states() {
    let ser = |t: &str| parse_selector_list(t).map(|l| l.to_css_string());
    for part in [
        "resizer", "scrollbar", "scrollbar-button", "scrollbar-corner", "scrollbar-thumb",
        "scrollbar-track", "scrollbar-track-piece",
    ] {
        for state in [
            "enabled", "disabled", "hover", "active", "horizontal", "vertical", "decrement",
            "increment", "start", "end", "double-button", "single-button", "no-button",
            "corner-present", "window-inactive",
        ] {
            let s = format!("div::-webkit-{part}:{state}");
            assert_eq!(ser(&s), Some(s));
        }
        for bad in ["focus", "focus-within", "focus-visible", "checked", "first-child", "root", "lang(en)", "has(a)"] {
            let s = format!("::-webkit-{part}:{bad}");
            assert_eq!(ser(&s), None, "{s}");
        }
    }
    let s = "::-webkit-scrollbar-button:single-button:vertical:not(:hover)";
    assert_eq!(ser(s).as_deref(), Some(s));
    assert_eq!(spec("a::-webkit-scrollbar:horizontal"), [CLASS + 2 * TYPE]);
    for bad in ["::-webkit-scrollbar:not(:focus)", "::-webkit-scrollbar .a", "::before:horizontal", "::before:enabled"] {
        assert_eq!(ser(bad), None, "{bad}");
    }
}

#[test]
fn active_view_transition_type() {
    let ser = |t: &str| parse_selector_list(t).unwrap().to_css_string();
    assert_eq!(ser(":active-view-transition-type(a)"), ":active-view-transition-type(a)");
    assert_eq!(ser(":ACTIVE-VIEW-TRANSITION-TYPE( Foo ,b )"), ":active-view-transition-type(Foo, b)");
    assert_eq!(spec(":active-view-transition-type(a, b)"), [CLASS]);
    for bad in [
        ":active-view-transition-type()", ":active-view-transition-type(a,)",
        ":active-view-transition-type(a b)", ":active-view-transition-type(1)",
        ":active-view-transition-type(*)", ":active-view-transition-type",
    ] {
        assert!(parse_selector_list(bad).is_none(), "{bad}");
    }
}

#[test]
fn webkit_any() {
    // Составные селекторы через запятую; специфичность — один псевдокласс.
    let ser = |t: &str| parse_selector_list(t).unwrap().to_css_string();
    assert_eq!(spec(":-webkit-any(a)"), [CLASS]);
    assert_eq!(spec("div:-webkit-any(#a, .b.c)"), [CLASS + TYPE]);
    assert_eq!(spec(":-WEBKIT-ANY(#a#b)"), [CLASS]);
    assert_eq!(ser(":-webkit-any(a,  .b)"), ":-webkit-any(a, .b)");
    for bad in [
        ":-webkit-any()", ":-webkit-any(a b)", ":-webkit-any(a > b)", ":-webkit-any(::before)",
        ":-webkit-any(a,)", ":-webkit-any(:unknown)", ":-webkit-any([a=b s])", ":-webkit-any",
    ] {
        assert!(parse_selector_list(bad).is_none(), "{bad}");
    }
}

/// Список селекторов вложенного правила (относительные — с неявным `&`).
fn nested(text: &str, parent: u32) -> Vec<u32> {
    let mut p = CssParser::new(text);
    let list = parse_selectors(&mut p, ParseRelative::ForNesting)
        .unwrap_or_else(|| panic!("не разобрался: {text}"));
    list.slice().iter().map(|s| nested_specificity(s, parent)).collect()
}

fn parent_of(text: &str, outer: u32) -> u32 {
    let mut p = CssParser::new(text);
    let list = parse_selectors(&mut p, ParseRelative::ForNesting).unwrap();
    parent_specificity(&list, outer)
}

#[test]
fn nesting_selector_specificity() {
    // Вне вложенного правила `&` — ноль.
    assert_eq!(spec("&"), [0]);
    assert_eq!(spec("&.a"), [CLASS]);
    // `&` — наибольшая специфичность списка родителя (как `:is()`), явный и неявный.
    let top = parent_of("#a, .x y", 0);
    assert_eq!(top, ID);
    assert_eq!(nested("&", top), [ID]);
    assert_eq!(nested("& .b", top), [ID + CLASS]);
    assert_eq!(nested("> .b", top), [ID + CLASS]);
    assert_eq!(nested("&.b, &&", top), [ID + CLASS, 2 * ID]);
    assert_eq!(nested(":is(&) span", top), [ID + TYPE]);
    assert_eq!(nested(":where(&) span", top), [TYPE]);
    // Вложенность в два уровня: вклад `&` родителя уже включает деда.
    let mid = parent_of("& .b, i", top);
    assert_eq!(mid, ID + CLASS);
    assert_eq!(nested("&:hover", mid), [ID + 2 * CLASS]);
    // Насыщение по частям и с `&`.
    let full = parent_of(&".a".repeat(255), 0);
    assert_eq!(full, 0xff * CLASS);
    assert_eq!(nested("&.b#c", full), [ID + 0xff * CLASS]);
}

#[test]
fn state_pseudo_class() {
    let ser = |t: &str| parse_selector_list(t).map(|l| l.to_css_string());
    assert_eq!(ser(":state(foo)").as_deref(), Some(":state(foo)"));
    assert_eq!(ser("x-a:state(Foo)").as_deref(), Some("x-a:state(Foo)"));
    assert_eq!(ser(":state(--x)").as_deref(), Some(":state(--x)"));
    assert_eq!(ser(":state()"), None);
    assert_eq!(ser(":state(a b)"), None);
    assert_eq!(ser(":state(1)"), None);
    assert_eq!(spec(":state(foo)"), [CLASS]);
}

#[test]
fn nesting_with_pseudo_element() {
    let ser = |t: &str| parse_selector_list(t).map(|l| l.to_css_string());
    assert_eq!(ser("&::before").as_deref(), Some("&::before"));
    assert_eq!(ser("&:hover::after").as_deref(), Some("&:hover::after"));
    assert_eq!(ser("::before &"), None);
    let top = ID;
    assert_eq!(nested("&::before", top), [ID + TYPE]);
    assert_eq!(nested("::before", top), [ID + TYPE]);
    assert_eq!(nested("&.b::after", top), [ID + CLASS + TYPE]);
}

#[test]
fn target_pseudo_class() {
    use untra_css::PseudoClass;
    let text = parse_selector_list("a:target, :TARGET").expect("разобрался").to_css_string();
    assert_eq!(text, "a:target, :target");
    let list = parse_selector_list(":target").expect("разобрался");
    let sel = list.slice().first().expect("один селектор");
    assert!(
        sel.iter_raw_match_order().any(|c| matches!(
            c,
            selectors::parser::Component::NonTSPseudoClass(PseudoClass::Target)
        )),
        "`:target` — PseudoClass::Target, не Never"
    );
    assert!(parse_selector_list(":target-within").is_none());
}

#[test]
fn deep_nesting_is_rejected() {
    assert!(parse_selector_list(&":is(".repeat(100_000)).is_none());
    assert!(parse_selector_list(&format!("{}a{}", ":is(".repeat(100_000), ")".repeat(100_000))).is_none());
}

#[test]
fn parent_specificity_skips_pseudo_elements() {
    // `CSSSelector::Specificity`: селекторы с псевдоэлементом `&` не учитывают.
    assert_eq!(parent_of("#x::before, .a", 0), CLASS);
    assert_eq!(nested(".b", parent_of("#x::before, .a", 0)), [2 * CLASS]);
}

// `@namespace` и сериализация (WPT css/cssom/serialize-namespaced-type-selectors.html,
// selectorSerialize.html; `CSSSelector::SelectorText`, `CSSSelectorParser::DetermineNamespace`).
fn sheet_selector(src: &str) -> Option<String> {
    use untra_css::{Context, Rule, parse_stylesheet};
    fn off(_: &str) -> bool {
        false
    }
    let ctx = Context { enabled: &off, ua_sheet: false, quirks: false };
    let sheet = parse_stylesheet(&format!("{src}{{ font-size: 1em; }}"), &ctx);
    match sheet.rules.last()? {
        Rule::Style(s) => Some(s.selectors.to_css_string()),
        _ => None,
    }
}

#[test]
fn namespaced_type_selectors() {
    let ns = "@namespace ns url(ns);";
    let dflt = "@namespace url(default_ns); @namespace nsdefault url(default_ns); @namespace ns url(ns);";
    // (источник, без default, с default)
    let cases: &[(&str, &str, &str)] = &[
        ("e", "e", "e"),
        ("|e", "|e", "|e"),
        ("*|e", "e", "*|e"),
        ("*", "*", "*"),
        ("|*", "|*", "|*"),
        ("*|*", "*", "*|*"),
        ("ns|e", "ns|e", "ns|e"),
        ("ns|*", "ns|*", "ns|*"),
        ("*|e.c", "e.c", "*|e.c"),
        ("*|e[attr]", "e[attr]", "*|e[attr]"),
        ("*.c", ".c", ".c"),
        ("*::before", "::before", "::before"),
        ("|*:hover", "|*:hover", "|*:hover"),
        ("*|*.c", ".c", "*|*.c"),
        ("*|*[attr]", "[attr]", "*|*[attr]"),
        ("ns|*::before", "ns|*::before", "ns|*::before"),
    ];
    for (src, plain, with_default) in cases {
        assert_eq!(sheet_selector(&format!("{ns}{src}")).as_deref(), Some(*plain), "{src}");
        assert_eq!(sheet_selector(&format!("{dflt}{src}")).as_deref(), Some(*with_default), "default {src}");
    }
    for (src, want) in [("nsdefault|e", "e"), ("nsdefault|*", "*"), ("nsdefault|*.c", ".c"), ("nsdefault|e[attr]", "e[attr]")] {
        assert_eq!(sheet_selector(&format!("{dflt}{src}")).as_deref(), Some(want), "{src}");
    }
}

#[test]
fn unknown_prefix_invalidates_selector() {
    assert_eq!(sheet_selector("x|e"), None);
    assert_eq!(sheet_selector("@namespace ns url(ns); x|e"), None);
    assert_eq!(parse_selector_list("ns|e"), None);
}

#[test]
fn escaped_namespace_names() {
    assert_eq!(sheet_selector("*|\\\\").as_deref(), Some("\\\\"));
    assert_eq!(sheet_selector("@namespace 'blah'; *|\\\\").as_deref(), Some("*|\\\\"));
    assert_eq!(sheet_selector("|\\\\").as_deref(), Some("|\\\\"));
    assert_eq!(sheet_selector("@namespace x\\* 'blah'; x\\*|test").as_deref(), Some("x\\*|test"));
    assert_eq!(
        sheet_selector("@namespace ns\\:odd url(ns); [ns\\:odd|odd\\:name]").as_deref(),
        Some("[ns\\:odd|odd\\:name]")
    );
}

#[test]
fn selector_in_sheet_namespaces() {
    use untra_css::{Namespaces, parse_selector_list_in};
    let mut ns = Namespaces::default();
    ns.add(None, "http://www.w3.org/1999/xhtml");
    ns.add(Some("svg"), "http://www.w3.org/2000/svg");
    let ser = |t: &str| parse_selector_list_in(t, &ns).map(|l| l.to_css_string());
    assert_eq!(ser("svg|*.style1  ").as_deref(), Some("svg|*.style1"));
    assert_eq!(ser("*|*.style1").as_deref(), Some("*|*.style1"));
    assert_eq!(ser(" *.style1  ").as_deref(), Some(".style1"));
    assert_eq!(ser("nope|a"), None);
}

/// `insertRule`: правило разбирается по карте листа (`CSSParserImpl::ParseRule` со
/// `StyleSheetContents`); без неё префикс неизвестен, и правило недействительно.
#[test]
fn rule_in_sheet_namespaces() {
    use untra_css::{Context, Namespaces, Rule, parse_stylesheet, parse_stylesheet_in};
    let off = |_: &str| false;
    let ctx = Context { enabled: &off, ua_sheet: false, quirks: false };
    let mut ns = Namespaces::default();
    ns.add(Some("svg"), "http://www.w3.org/2000/svg");
    let text = "svg|a { color: red }";
    let sheet = parse_stylesheet_in(text, &ctx, &ns);
    let [Rule::Style(r)] = &sheet.rules[..] else { panic!("{:?}", sheet.rules) };
    assert_eq!(r.selectors.to_css_string(), "svg|a");
    assert!(parse_stylesheet(text, &ctx).rules.is_empty());
    // Карта не остаётся после разбора.
    assert!(parse_stylesheet(text, &ctx).rules.is_empty());
}
