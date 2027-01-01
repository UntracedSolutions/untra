//! Пространство имён `CSS`: `escape` (CSSOM «serialize an identifier», Blink
//! `SerializeIdentifier`) и обе перегрузки `supports` (Blink `DOMWindowCSS`).
#![forbid(unsafe_code)]

use std::time::Duration;
use untra_page::{LoadOptions, Page, RunLimits, Url};

fn load(html: &str) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/page.html").expect("URL теста")),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 1000, max_time: Duration::from_secs(5) });
    p
}

fn ev(p: &mut Page, src: &str) -> String {
    p.evaluate(src).unwrap_or_else(|e| format!("ошибка: {e}"))
}

#[test]
fn escape_serializes_identifier() {
    let mut p = load("<!DOCTYPE html><body>");
    let got = ev(
        &mut p,
        r#"JSON.stringify([
            CSS.escape(''), CSS.escape('1a'), CSS.escape('-'), CSS.escape('--'), CSS.escape('--a'),
            CSS.escape('-1a'), CSS.escape('a1b'), CSS.escape('\0b'), CSS.escape('\x01\x1f\x7f'),
            CSS.escape('ä#.x y'), CSS.escape('hello\\world'), CSS.escape('\x80\xA0\u{1D306}'),
            CSS.escape(123), CSS.escape(null), CSS.escape('_a-b')
        ])"#,
    );
    let want = [
        "", "\\\\31 a", "\\\\-", "--", "--a", "-\\\\31 a", "a1b", "\u{FFFD}b", "\\\\1 \\\\1f \\\\7f ",
        "ä\\\\#\\\\.x\\\\ y", "hello\\\\\\\\world", "\u{80}\u{A0}\u{1D306}", "\\\\31 23", "null", "_a-b",
    ];
    let want = format!("[{}]", want.iter().map(|s| format!("\"{s}\"")).collect::<Vec<_>>().join(","));
    assert_eq!(got, want);
}

#[test]
fn supports_overloads() {
    let mut p = load("<!DOCTYPE html><body>");
    let got = ev(
        &mut p,
        r#"[
            CSS.supports('display', 'grid'), CSS.supports('DISPLAY', 'grid'),
            CSS.supports('display', 'grid !important'), CSS.supports('color', 'red;'),
            CSS.supports('no-such', '1'), CSS.supports('--x', ''), CSS.supports('--x', ' a ( ) '),
            CSS.supports('display', 'grid', 'ignored'),
            CSS.supports('display: grid'), CSS.supports('(display: grid)'),
            CSS.supports('(display: grid) and (not (display: no-such))'),
            CSS.supports('display: grid) or (color: nope'),
            CSS.supports('selector(a > b)'), CSS.supports('selector(::no-such)'),
            CSS.supports('font-tech(color-colrv1)'), CSS.supports('font-tech(color-svg)'),
            CSS.supports('font-format(woff2)'), CSS.supports('font-format(svg)'),
            CSS.supports('at-rule(@container)'), CSS.supports('at-rule(@charset)'),
            CSS.supports('at-rule(@nope)'), CSS.supports('named-feature(anchor-position-follows-transforms)'),
            CSS.supports('garbage'), CSS.supports(''), CSS.supports('(foo(bar))'),
        ].join()"#,
    );
    assert_eq!(
        got,
        "true,true,false,false,false,false,true,true,\
         true,true,true,true,true,false,\
         true,false,true,false,true,false,false,true,\
         false,false,false"
    );
}

#[test]
fn supports_standard_mode_in_quirks_document() {
    // Blink: `CSS.supports` разбирает в `kHTMLStandardMode` и в документе с quirks.
    let mut p = load("<body>");
    let got = ev(
        &mut p,
        "[document.compatMode, CSS.supports('width', '10'), CSS.supports('width: 10'), \
          CSS.supports('width', '10px')].join()",
    );
    assert_eq!(got, "BackCompat,false,false,true");
}

#[test]
fn namespace_shape_and_arguments() {
    let mut p = load("<!DOCTYPE html><body>");
    let got = ev(
        &mut p,
        r#"const err = (f) => { try { f(); return 'нет'; } catch (e) { return e.constructor.name + ': ' + e.message; } };
        [
            Object.prototype.toString.call(CSS), CSS.escape.length, CSS.supports.length,
            CSS.escape.name, CSS.supports.name,
            err(() => CSS.escape()), err(() => CSS.supports()),
            CSS.escape.call(null, 'a b'), CSS.supports.call(undefined, 'color', 'red'),
        ].join('\n')"#,
    );
    let want = [
        "[object CSS]",
        "1",
        "1",
        "escape",
        "supports",
        "TypeError: Failed to execute 'escape' on 'CSS': 1 argument required, but only 0 present.",
        "TypeError: Failed to execute 'supports' on 'CSS': 1 argument required, but only 0 present.",
        "a\\ b",
        "true",
    ];
    assert_eq!(got, want.join("\n"));
}

#[test]
fn matches_chrome_157() {
    // Значение — `./x chrome` (Chrome 157.0.8103.78) для того же выражения. `clip-path` не
    // сверяется: свойство в крейте css пока не разбирается.
    let mut p = load("<!DOCTYPE html><body>");
    let got = ev(
        &mut p,
        r#"JSON.stringify([CSS.escape('1a'), CSS.escape('-'), CSS.escape('--a'), CSS.escape('a\0b\x01 #.'), CSS.escape('-9x'),
        CSS.supports('-webkit-backdrop-filter', 'blur(4px)'),
        CSS.supports('selector(::-webkit-scrollbar)'), CSS.supports('display: grid'), CSS.supports('garbage ( x')])"#,
    );
    assert_eq!(got, "[\"\\\\31 a\",\"\\\\-\",\"--a\",\"a\u{FFFD}b\\\\1 \\\\ \\\\#\\\\.\",\"-\\\\39 x\",false,true,true,false]");
}
