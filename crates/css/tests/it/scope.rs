//! `@scope`: `StyleScope::Consume`, `CSSScopeRule` (`start`, `end`, `PreludeText`).

use untra_css::{Context, Rule, parse_stylesheet};

fn off(_: &str) -> bool {
    false
}
const CTX: Context = Context {
    enabled: &off,
    ua_sheet: false,
    quirks: false,
};

fn scope(css: &str) -> Option<(String, Option<String>, Option<String>, usize)> {
    let sheet = parse_stylesheet(css, &CTX);
    let r = sheet.rules.first()?;
    let Rule::Unparsed(u) = r else { panic!("{r:?}") };
    let s = u.scope()?;
    Some((s.prelude_text(), s.start_text(), s.end_text(), s.rules.len()))
}

#[test]
fn scope_prelude() {
    let (p, s, e, n) = scope("@scope (.a) to (.b > img) { img { x: y } }").unwrap();
    assert_eq!((p.as_str(), s.as_deref(), e.as_deref(), n), ("(.a) to (.b > img)", Some(".a"), Some(".b > img"), 1));
    let (p, s, e, _) = scope("@scope (.a, #b) { }").unwrap();
    assert_eq!((p.as_str(), s.as_deref(), e), ("(.a, #b)", Some(".a, #b"), None));
    let (p, s, e, _) = scope("@scope to (.x) { }").unwrap();
    assert_eq!((p.as_str(), s, e.as_deref()), ("to (.x)", None, Some(".x")));
    let (p, s, e, _) = scope("@scope { a { color: red } }").unwrap();
    assert_eq!((p.as_str(), s, e), ("", None, None));
}

#[test]
fn scope_invalid() {
    for css in [
        "@scope (.a) to { }",
        "@scope (.a) (.b) { }",
        "@scope (:) { }",
        "@scope () { }",
        "@scope (.a::before) { }",
        "@scope foo { }",
        "@scope (.a) to (.b) to (.c) { }",
        "@scope (.a);",
    ] {
        assert!(parse_stylesheet(css, &CTX).rules.is_empty(), "{css}");
    }
}
