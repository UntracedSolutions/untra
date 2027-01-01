//! Разбор таблицы стилей. Ожидания сверены с `css_parser_impl.cc` Blink 157 (CSS Syntax 3,
//! CSS Nesting, `@import`/`@layer`/`@supports`/`@media`).

use cssparser::ToCss;
use untra_css::{Context, Rule, parse_stylesheet};

fn off(_: &str) -> bool {
    false
}
fn stable(f: &str) -> bool {
    matches!(f, "CSSSupportsForImportRules" | "CSSURLRequestModifiers" | "CSSFunctions")
}
const CTX: Context = Context {
    enabled: &off,
    ua_sheet: false,
    quirks: false,
};
const STABLE: Context = Context {
    enabled: &stable,
    ua_sheet: false,
    quirks: false,
};

fn dump(r: &Rule) -> String {
    match r {
        Rule::Style(s) => {
            let mut parts = Vec::new();
            let d = s.declarations.css_text(&off);
            if !d.is_empty() {
                parts.push(d);
            }
            parts.extend(s.rules.iter().map(dump));
            format!("{}{{{}}}", s.selectors.to_css_string(), parts.join(" "))
        }
        Rule::NestedDeclarations(d) => format!("[{}]", d.css_text(&off)),
        Rule::Media(m) => format!("@media {}{{{}}}", m.media.media_text(), list(&m.rules)),
        Rule::Supports(s) => format!("@supports {} {}{{{}}}", s.condition, s.supported, list(&s.rules)),
        Rule::Import(i) => format!(
            "@import {} {:?} {:?} {} {}",
            i.href,
            i.layer,
            i.supports,
            i.supported,
            i.media.media_text()
        ),
        Rule::Namespace(n) => format!("@namespace {:?} {}", n.prefix, n.uri),
        Rule::LayerStatement(names) => format!("@layer {names:?}"),
        Rule::LayerBlock(l) => format!("@layer {:?}{{{}}}", l.name, list(&l.rules)),
        Rule::Unparsed(u) => format!("@{} {} {:?}", u.name, u.prelude, u.block),
    }
}

fn list(rules: &[Rule]) -> String {
    rules.iter().map(dump).collect::<Vec<_>>().join(" ")
}

fn sheet_with(text: &str, ctx: &Context) -> Vec<String> {
    parse_stylesheet(text, ctx).rules.iter().map(dump).collect()
}

fn sheet(text: &str) -> Vec<String> {
    sheet_with(text, &CTX)
}

#[test]
fn style_rules() {
    assert_eq!(sheet("a { color: red; } b{}"), ["a{color: red;}", "b{}"]);
    assert_eq!(sheet("a, .b > c { display: block }"), ["a, .b > c{display: block;}"]);
    assert_eq!(sheet("p { font-size: 12px }"), ["p{font-size: 12px;}"]);
    assert_eq!(sheet("<!-- a{} -->"), ["a{}"]);
    assert_eq!(sheet("a { color: red"), ["a{color: red;}"]);
    assert_eq!(sheet("a { color: red; ; ; }"), ["a{color: red;}"]);
    assert_eq!(sheet("/* c */ a /* d */ { /* e */ color: /* f */ red }"), ["a{color: red;}"]);
}

#[test]
fn invalid_parts_are_dropped() {
    assert_eq!(sheet("a { color: foo; display: block }"), ["a{display: block;}"]);
    assert_eq!(sheet("a { colr: red; display: block }"), ["a{display: block;}"]);
    assert_eq!(sheet("a { color: red !ie; display: block }"), ["a{display: block;}"]);
    assert_eq!(sheet("a:foo { color: red } b { color: red }"), ["b{color: red;}"]);
    assert_eq!(sheet("a; b { color: red } c {}"), ["c{}"]);
    assert_eq!(sheet("a {} } b {}"), ["a{}"]);
    assert_eq!(sheet("--x: {a:b} b {}"), ["b{}"]);
    assert_eq!(sheet("--x: {a:b}; b {} c {}"), ["c{}"]);
    assert_eq!(sheet("a"), Vec::<String>::new());
    assert_eq!(sheet("@foo bar { a{} } b{}"), ["b{}"]);
    assert_eq!(sheet("@foo; b{}"), ["b{}"]);
    assert_eq!(sheet("@charset \"utf-8\"; a{}"), ["a{}"]);
}

#[test]
fn cascade_order_inside_block() {
    assert_eq!(sheet("a { display: block; display: flex }"), ["a{display: flex;}"]);
    assert_eq!(
        sheet("a { display: block !important; display: flex }"),
        ["a{display: block !important;}"]
    );
    assert_eq!(
        sheet("a { color: red !important; display: block; color: blue }"),
        ["a{display: block; color: red !important;}"]
    );
}

#[test]
fn nesting() {
    assert_eq!(
        sheet("a { color: red; & > b { display: block } display: flex; }"),
        ["a{color: red; & > b{display: block;} [display: flex;]}"]
    );
    assert_eq!(
        sheet("a { & b { color: red } }"),
        ["a{& b{color: red;}}"]
    );
    assert_eq!(sheet("a { :foo { color: red } color: blue }"), ["a{color: blue;}"]);
    assert_eq!(sheet("a { 1px; color: red }"), ["a{color: red;}"]);
    assert_eq!(
        sheet("a { @media screen { color: red; & b { color: blue } } }"),
        ["a{@media screen{[color: red;] & b{color: blue;}}}"]
    );
    assert_eq!(sheet("a { @layer x; color: red }"), ["a{color: red;}"]);
    assert_eq!(sheet("a { @import \"x\"; color: red }"), ["a{color: red;}"]);
    let s = parse_stylesheet("a { b:hover { color: red } c { color: blue } }", &CTX);
    let Rule::Style(a) = &s.rules[0] else {
        panic!("ожидалось правило стиля");
    };
    assert_eq!(a.rules.len(), 2);
    assert!(a.rules.iter().all(|r| matches!(r, Rule::Style(_))));
}

#[test]
fn media() {
    assert_eq!(
        sheet("@media screen and (min-width: 100px) { a { color: red } }"),
        ["@media screen and (min-width: 100px){a{color: red;}}"]
    );
    assert_eq!(sheet("@media screen and { a{} }"), ["@media not all{a{}}"]);
    assert_eq!(sheet("@media { a{} }"), ["@media {a{}}"]);
    assert_eq!(sheet("@media screen; a{}"), ["a{}"]);
    assert_eq!(sheet("@media screen { color: red } a{}"), ["@media screen{}", "a{}"]);
    assert_eq!(
        sheet("@media print { @media (color) { a{} } }"),
        ["@media print{@media (color){a{}}}"]
    );
}

#[test]
fn supports() {
    assert_eq!(
        sheet("@supports (display: flex) { a{} }"),
        ["@supports (display: flex) true{a{}}"]
    );
    assert_eq!(sheet("@supports (foo: bar) { a{} }"), ["@supports (foo: bar) false{a{}}"]);
    assert_eq!(
        sheet("@supports   (display:flex)\n  and  (color:red) {}"),
        ["@supports (display:flex) and (color:red) true{}"]
    );
    assert_eq!(sheet("@supports foo { a{} } b{}"), ["b{}"]);
    assert_eq!(sheet("@supports (display: flex) junk { a{} } b{}"), ["b{}"]);
}

#[test]
fn layers() {
    assert_eq!(
        sheet("@layer a, b.c; @layer { a{} } @layer d { }"),
        ["@layer [[\"a\"], [\"b\", \"c\"]]", "@layer []{a{}}", "@layer [\"d\"]{}"]
    );
    assert_eq!(sheet("@layer a b; x{}"), ["x{}"]);
    assert_eq!(sheet("@layer a, b {} x{}"), ["x{}"]);
    assert_eq!(sheet("@layer; x{}"), ["x{}"]);
    assert_eq!(sheet("@layer a .b; x{}"), ["x{}"]);
}

#[test]
fn import() {
    assert_eq!(
        sheet_with(
            "@import url(a.css) layer(x.y) supports(display: flex) screen;",
            &STABLE
        ),
        ["@import a.css Some([\"x\", \"y\"]) Some(\"display: flex\") true screen"]
    );
    assert_eq!(
        sheet_with("@import 'b.css' layer supports((foo: bar)) print, (color)", &STABLE),
        ["@import b.css Some([]) Some(\"(foo: bar)\") false print, (color)"]
    );
    assert_eq!(sheet_with("@import \"a\" supports(foo: bar); x{}", &STABLE), ["x{}"]);
    // Без признака `supports()` — часть медиа-списка.
    assert_eq!(
        sheet("@import \"a\" supports(display: flex);"),
        ["@import a None None true supports(display: flex)"]
    );
    assert_eq!(sheet("@import \"a\" layer(1x);"), ["@import a None None true layer(1x)"]);
    assert_eq!(sheet("@import a.css; x{}"), ["x{}"]);
    assert_eq!(sheet("@import \"a\" {} x{}"), ["x{}"]);
}

#[test]
fn import_modifiers() {
    let s = parse_stylesheet(
        "@import url(\"a.css\" cross-origin(anonymous) integrity(\"sha\") referrer-policy(no-referrer));",
        &STABLE,
    );
    let Rule::Import(i) = &s.rules[0] else {
        panic!("ожидался @import");
    };
    assert_eq!(i.href, "a.css");
    assert_eq!(i.modifiers.cross_origin.map(|v| v.name()), Some("anonymous"));
    assert_eq!(i.modifiers.integrity.as_deref(), Some("sha"));
    assert_eq!(i.modifiers.referrer_policy.map(|v| v.name()), Some("no-referrer"));
    assert!(sheet_with("@import url(\"a\" cross-origin(x)); b{}", &STABLE) == ["b{}"]);
    assert!(sheet_with("@import url(\"a\" integrity(\"x\") integrity(\"y\")); b{}", &STABLE) == ["b{}"]);
    assert!(sheet("@import url(\"a\" integrity(\"x\")); b{}") == ["b{}"]);
}

#[test]
fn import_and_namespace_order() {
    assert_eq!(sheet("a{} @import \"b.css\";"), ["a{}"]);
    assert_eq!(
        sheet("@layer x; @import \"a\";"),
        ["@layer [[\"x\"]]", "@import a None None true "]
    );
    assert_eq!(
        sheet("@import \"a\"; @layer x; @import \"b\";"),
        ["@import a None None true ", "@layer [[\"x\"]]"]
    );
    assert_eq!(
        sheet("@namespace svg url(x); @import \"a\"; @namespace \"y\";"),
        ["@namespace Some(\"svg\") x", "@namespace None y"]
    );
    assert_eq!(sheet("a{} @namespace \"y\";"), ["a{}"]);
    assert_eq!(sheet("@charset \"x\"; @import \"a\";"), ["@import a None None true "]);
}

#[test]
fn unparsed_at_rules() {
    assert_eq!(
        sheet("@font-face { font-family: x } @keyframes k { from {} } @import \"a\";"),
        ["@font-face  Some(\" font-family: x \")", "@keyframes k Some(\" from {} \")"]
    );
    assert_eq!(sheet("@font-face; a{}"), ["a{}"]);
    assert_eq!(
        sheet("a { @container (width > 1px) { color: red } }"),
        ["a{@container (width > 1px) Some(\" color: red \")}"]
    );
    assert_eq!(sheet("a { @font-face {} color: red }"), ["a{color: red;}"]);
    assert_eq!(sheet("@function --f() {} a{}"), ["a{}"]);
    assert_eq!(sheet_with("@function --f() {}", &STABLE), ["@function --f() Some(\"\")"]);
}

#[test]
fn blink_feature_only_in_ua_sheet() {
    fn feats(f: &str) -> bool {
        f == "CSSAnchorPositioning"
    }
    let ua = Context { enabled: &feats, ua_sheet: true, quirks: false };
    let author = Context { enabled: &feats, ua_sheet: false, quirks: false };
    let run = |c: &Context, t: &str| {
        let s = parse_stylesheet(t, c);
        s.rules.iter().map(dump).collect::<Vec<_>>()
    };
    let on = "@supports blink-feature(CSSAnchorPositioning) { a{} }";
    let off = "@supports blink-feature(NoSuchFeature) { a{} }";
    assert_eq!(run(&ua, on), ["@supports blink-feature(CSSAnchorPositioning) true{a{}}"]);
    assert_eq!(run(&ua, off), ["@supports blink-feature(NoSuchFeature) false{a{}}"]);
    assert_eq!(run(&ua, "@supports blink-feature(A B) { a{} }"), ["@supports blink-feature(A B) false{a{}}"]);
    assert_eq!(run(&ua, "@supports not blink-feature(NoSuchFeature) { a{} }"), ["@supports not blink-feature(NoSuchFeature) true{a{}}"]);
    assert_eq!(run(&author, on), ["@supports blink-feature(CSSAnchorPositioning) false{a{}}"]);
}

#[test]
fn deep_blocks_do_not_overflow_the_stack() {
    let text = format!("{}a{{}}", "@media all{".repeat(100_000));
    let s = parse_stylesheet(&text, &CTX);
    assert!(s.rules.len() <= 1);
    let text = format!("{}a{{}}", "a{".repeat(100_000));
    let _ = parse_stylesheet(&text, &CTX);
}

/// Вход сайта не должен давать падения и квадратичного разбора (аудит: вложенность, `@supports`,
/// объявления во вложенных правилах).
#[test]
fn hostile_input_is_bounded() {
    use std::time::{Duration, Instant};
    let t = Instant::now();
    let sheet = parse_stylesheet(&"a:b{".repeat(5000), &CTX);
    drop(sheet);
    let deep = format!("@supports {}x:y{} {{ a {{ color: red }} }}", "(".repeat(200), ")".repeat(200));
    let _ = parse_stylesheet(&deep, &CTX);
    assert!(!untra_css::supports_condition(&format!("{}x:y{}", "(".repeat(200), ")".repeat(200)), &CTX));
    let _ = parse_stylesheet(&"a{".repeat(100_000), &CTX);
    let _ = parse_stylesheet(&"@media (".repeat(100_000), &CTX);
    let _ = parse_stylesheet(&"@supports ".repeat(50_000), &CTX);
    assert!(t.elapsed() < Duration::from_secs(20), "{:?}", t.elapsed());
}
