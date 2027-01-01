//! Запросы контейнера `@container`. Ожидания сверены с кодом Blink 157:
//! `container_query_parser.cc` (и его `container_query_parser_test.cc`),
//! `media_query_parser.cc` (`ConsumeFeature`, `ConsumeStyleFeatureRange`),
//! `conditional_parser.cc`, `container_query.cc`, `css_container_rule.cc`.

use untra_css::{Condition, Context, ContainerQuerySet, QueryFunction, Rule, parse_stylesheet};

fn flags(f: &str) -> bool {
    matches!(f, "CSSContainerStyleQueriesRange" | "CSSScrolledContainerQueries")
}
const CTX: Context = Context {
    enabled: &flags,
    ua_sheet: false,
    quirks: false,
};

fn cq(text: &str) -> Option<String> {
    ContainerQuerySet::parse(text, &CTX).map(|s| s.css_text())
}

fn same(text: &str) {
    assert_eq!(cq(text).as_deref(), Some(text), "{text}");
}

/// `MediaQueryExpNode::HasUnknown`.
fn has_unknown(c: &Condition) -> bool {
    match c {
        Condition::Unknown(_) => true,
        Condition::Feature(_) => false,
        Condition::Not(c) | Condition::Nested(c) | Condition::Function(_, c) => has_unknown(c),
        Condition::And(a, b) | Condition::Or(a, b) => has_unknown(a) || has_unknown(b),
    }
}

/// Запрос допустим, но содержит `<general-enclosed>` (как `"<unknown>"` в
/// `container_query_parser_test.cc`).
fn unknown(text: &str) {
    let set = ContainerQuerySet::parse(text, &CTX).unwrap_or_else(|| panic!("{text}"));
    let c = set.queries[0].condition.as_ref().expect(text);
    assert!(has_unknown(c), "{text}: {c:?}");
    assert_eq!(set.css_text(), text);
}

fn invalid(text: &str) {
    assert_eq!(cq(text), None, "{text} должно быть недопустимо");
}

#[test]
fn size_queries() {
    for t in [
        "(width)",
        "(min-width: 100px)",
        "(width > 100px)",
        "(width: 100px)",
        "(not (width))",
        "((not (width)) and (width))",
        "((width) and (width))",
        "((width) or ((width) and (not (width))))",
        "((width > 100px) and (width > 200px))",
        "((width) and (width) and (width))",
        "((width) or (width) or (width))",
        "not (width)",
        "(width) and (height)",
        "(width) or (height)",
        "(inline-size > 30em)",
        "(min-block-size: 10px)",
        "(10px < width <= 20px)",
        "(orientation: portrait)",
        "(orientation > portrait)",
        "(aspect-ratio: 16 / 9)",
        "(block-size >= 0px)",
    ] {
        same(t);
    }
    assert_eq!(cq("(\\77 idth)").as_deref(), Some("(width)"));
    assert_eq!(cq("(min\\2d width: 100px)").as_deref(), Some("(min-width: 100px)"));
    assert_eq!(cq("(WIDTH>10PX)").as_deref(), Some("(width > 10px)"));
    assert_eq!(cq("(aspect-ratio: 2)").as_deref(), Some("(aspect-ratio: 2 / 1)"));
    assert_eq!(cq("(width: 0)").as_deref(), Some("(width: 0)"));

    for t in [
        "(min-width)",
        "((width) or (width) and (width))",
        "((width) and (width) or (width))",
        "((width) and (height) 50px)",
        "((width) and (height 50px))",
        "((width) and 50px (height))",
        "foo(width)",
        "size(width)",
        "(color)",
        "(min-orientation: portrait)",
        "(width: 10%)",
        "(device-width: 10px)",
        "(stuck: top)",
        "(--foo: bar)",
    ] {
        unknown(t);
    }
    invalid("(width) and");
    invalid("(width) (height)");
}

#[test]
fn names_and_lists() {
    same("foo");
    same("foo (width)");
    same("Foo (width > 1px)");
    same("foo, bar (width)");
    same("size (width)");
    assert_eq!(cq("  foo   (width)  ").as_deref(), Some("foo (width)"));
    for t in ["", "none", "none (width)", "not", "and (width)", "or", "initial (width)", "foo,", "foo bar", "10px", "foo, , bar"] {
        invalid(t);
    }

    let set = ContainerQuerySet::parse("foo (width)", &CTX).unwrap();
    assert_eq!(set.container_name(), "foo");
    assert_eq!(set.container_query(), "(width)");
    let set = ContainerQuerySet::parse("a, b", &CTX).unwrap();
    assert_eq!(set.container_name(), "");
    assert_eq!(set.container_query(), "");
    let set = ContainerQuerySet::parse("(width)", &CTX).unwrap();
    assert_eq!(set.container_name(), "");
}

#[test]
fn style_queries() {
    for t in [
        "style(--foo: bar)",
        "style(--Foo)",
        "style(--foo: inherit)",
        "style(--foo: )",
        "style((--a: 1) and (--b))",
        "style(not (--a))",
        "style(--a < 10px)",
        "style(1px < --a <= 2px)",
        "style(10px >= --a > 1px)",
        "style(1px = --a < 2px)",
        "style(--foo: bar) and (width)",
        "(style(--x))",
        "not style(--x)",
    ] {
        same(t);
    }
    assert_eq!(cq("STYLE(--foo:bar)").as_deref(), Some("style(--foo: bar)"));
    assert_eq!(cq("style(--foo: bar !important)").as_deref(), Some("style(--foo: bar)"));
    assert_eq!(cq("style( --foo : bar )").as_deref(), Some("style(--foo: bar)"));

    for t in [
        "style(color: red)",
        "style(--foo: bar !foo)",
        "style(--foo: a; b)",
        "style(1px < --a > 2px)",
        "style(1px < )",
        "style(--a <)",
        "style()",
        "style(--)",
        "(style((--x) foo))",
    ] {
        unknown(t);
    }
    // Запрос внутри функции разобран, но блок не исчерпан: позиция остаётся перед функцией,
    // и весь prelude недопустим.
    invalid("style((--x) foo)");
    invalid("style(--x) foo");

    let set = ContainerQuerySet::parse("style(--a: 1)", &CTX).unwrap();
    assert!(matches!(
        &set.queries[0].condition,
        Some(Condition::Function(QueryFunction::Style, _))
    ));
    // Без `CSSContainerStyleQueriesRange` диапазонов стилей нет.
    let off = Context {
        enabled: &|_| false,
        ua_sheet: false,
        quirks: false,
    };
    let set = ContainerQuerySet::parse("style(--a < 1)", &off).unwrap();
    assert!(matches!(&set.queries[0].condition, Some(Condition::Unknown(_))));
}

#[test]
fn scroll_state_queries() {
    for t in [
        "scroll-state(stuck)",
        "scroll-state(stuck: top)",
        "scroll-state(stuck: inline-end)",
        "scroll-state(snapped: x)",
        "scroll-state(snapped: both)",
        "scroll-state(scrollable: block)",
        "scroll-state(scrolled: y)",
        "scroll-state((stuck: top) or (snapped: none))",
        "scroll-state(not (scrollable))",
    ] {
        same(t);
    }
    assert_eq!(cq("scroll-state(STUCK: TOP)").as_deref(), Some("scroll-state(stuck: top)"));
    for t in [
        "scroll-state(stuck: x)",
        "scroll-state(snapped: top)",
        "scroll-state(width)",
        "scroll-state(stuck > top)",
        "scroll-state(--foo)",
        "scroll-state(fallback: none)",
    ] {
        unknown(t);
    }
    let off = Context {
        enabled: &|_| false,
        ua_sheet: false,
        quirks: false,
    };
    let set = ContainerQuerySet::parse("scroll-state(scrolled: y)", &off).unwrap();
    assert!(matches!(&set.queries[0].condition, Some(Condition::Unknown(_))));
}

#[test]
fn anchored_queries() {
    for t in [
        "anchored(fallback)",
        "anchored(fallback: none)",
        "anchored(fallback: --foo)",
        "anchored(fallback: flip-x)",
        "anchored(fallback: --foo flip-block flip-x)",
        "anchored(fallback: top)",
        "anchored(fallback: left top)",
        "anchored(fallback: span-all top)",
        "anchored(fallback: any)",
    ] {
        same(t);
    }
    assert_eq!(
        cq("anchored(fallback: flip-x --foo)").as_deref(),
        Some("anchored(fallback: --foo flip-x)")
    );
    assert_eq!(cq("anchored(fallback: top left)").as_deref(), Some("anchored(fallback: left top)"));
    assert_eq!(cq("anchored(fallback: any top)").as_deref(), Some("anchored(fallback: top)"));
    assert_eq!(cq("anchored(fallback: center center)").as_deref(), Some("anchored(fallback: center)"));
    for t in [
        "anchored(fallback: foo)",
        "anchored(fallback: left right)",
        // Обе части вертикальны — пара несовместима (`IsCompatiblePair`).
        "anchored(fallback: top top)",
        "anchored(fallback: flip-x flip-x)",
        "anchored(fallback: --a --b)",
        "anchored(width)",
        "anchored(fallback: 1px)",
    ] {
        unknown(t);
    }
}

fn container(r: &Rule) -> (String, usize) {
    let Rule::Unparsed(u) = r else { panic!("{r:?}") };
    let c = u.container().expect("container");
    (c.queries.css_text(), c.rules.len())
}

#[test]
fn container_rule() {
    let sheet = parse_stylesheet(
        "@container foo (width > 10px) { a { color: red } b { color: blue } } c { color: red }",
        &CTX,
    );
    assert_eq!(sheet.rules.len(), 2);
    assert_eq!(container(&sheet.rules[0]), ("foo (width > 10px)".into(), 2));
    let Rule::Unparsed(u) = &sheet.rules[0] else { unreachable!() };
    assert_eq!(u.name, "container");
    assert_eq!(u.prelude, "foo (width > 10px)");

    // Недопустимый prelude отбрасывает правило вместе с блоком.
    let sheet = parse_stylesheet("@container (width) foo { a { color: red } } c { color: red }", &CTX);
    assert_eq!(sheet.rules.len(), 1);
    assert!(matches!(sheet.rules[0], Rule::Style(_)));
    let sheet = parse_stylesheet("@container none { a { color: red } } c { color: red }", &CTX);
    assert_eq!(sheet.rules.len(), 1);

    // Без блока правило отбрасывается.
    let sheet = parse_stylesheet("@container foo; c { color: red }", &CTX);
    assert_eq!(sheet.rules.len(), 1);

    // Вложенное правило: тело — объявления и правила.
    let sheet = parse_stylesheet("a { @container (width) { color: red; b { color: blue } } }", &CTX);
    let Rule::Style(s) = &sheet.rules[0] else { panic!() };
    assert_eq!(container(&s.rules[0]), ("(width)".into(), 2));

    // Прочие неразобранные правила `container()` не дают.
    let sheet = parse_stylesheet("@font-face { font-family: x }", &CTX);
    let Rule::Unparsed(u) = &sheet.rules[0] else { panic!() };
    assert!(u.container().is_none());
}
