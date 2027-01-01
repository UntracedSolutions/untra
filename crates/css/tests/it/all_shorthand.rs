//! Сокращённое свойство `all` в блоке деклараций; ожидания — WPT `css/cssom`:
//! `cssstyledeclaration-all-shorthand`, `cssstyledeclaration-csstext-all-shorthand`,
//! `cssstyledeclaration-removeProperty-all`, `serialize-all-longhands`.

use untra_css::{Context, DeclarationBlock, PropertyId as Id, parse_declaration_list};

fn off(_: &str) -> bool {
    false
}
const CTX: Context = Context {
    enabled: &off,
    ua_sheet: false,
    quirks: false,
};

fn block(text: &str) -> DeclarationBlock {
    parse_declaration_list(text, &CTX)
}
fn get(b: &DeclarationBlock, name: &str) -> String {
    b.value(Id::from_name(name).unwrap(), &off)
}
fn set(b: &mut DeclarationBlock, name: &str, v: &str) {
    assert!(b.set(Id::from_name(name).unwrap(), v, false, &CTX), "{name}: {v}");
}
fn text(t: &str) -> String {
    block(t).css_text(&off)
}

#[test]
fn get_value() {
    assert_eq!(get(&block("width: 50px"), "all"), "");
    assert_eq!(get(&block("all: revert"), "all"), "revert");
    assert_eq!(get(&block("all: revert; width: 50px"), "all"), "");
    assert_eq!(get(&block("width: 50px; all: revert"), "width"), "revert");
    assert_eq!(get(&block("width: 50px; all: revert"), "all"), "revert");
    let b = block("all: revert; width: 50px; all: unset");
    assert_eq!((get(&b, "width"), get(&b, "all")), ("unset".into(), "unset".into()));
    let b = block("width: 50px; all: revert; width: 100px");
    assert_eq!((get(&b, "width"), get(&b, "all")), ("100px".into(), "".into()));
}

#[test]
fn set_property() {
    let mut b = block("");
    set(&mut b, "all", "revert");
    assert_eq!((get(&b, "width"), get(&b, "color")), ("revert".into(), "revert".into()));
    let mut b = block("all: revert");
    set(&mut b, "width", "50px");
    assert_eq!((get(&b, "width"), get(&b, "all")), ("50px".into(), "".into()));
    let mut b = block("all: revert; width: 50px");
    set(&mut b, "all", "unset");
    assert_eq!((get(&b, "width"), get(&b, "all")), ("unset".into(), "unset".into()));
    let mut b = block("width: 50px; all: revert");
    set(&mut b, "width", "100px");
    assert_eq!((get(&b, "width"), get(&b, "all")), ("100px".into(), "".into()));
    let mut b = block("all: revert");
    set(&mut b, "margin", "initial");
    assert_eq!((get(&b, "margin"), get(&b, "all")), ("initial".into(), "".into()));
    let mut b = block("margin: initial");
    set(&mut b, "all", "revert");
    assert_eq!((get(&b, "margin"), get(&b, "all")), ("revert".into(), "revert".into()));
}

#[test]
fn shorthands() {
    let b = block("all: revert; margin: initial");
    assert_eq!((get(&b, "margin"), get(&b, "all")), ("initial".into(), "".into()));
    let b = block("margin: initial; all: revert");
    assert_eq!((get(&b, "margin"), get(&b, "all")), ("revert".into(), "revert".into()));
    let b = block("margin-top: 10px; all: revert");
    assert_eq!(get(&b, "margin"), "revert");
    assert_eq!(get(&b, "font"), "revert");
    let b = block("margin-top:10px; margin-right:20px; all: revert; margin-bottom:30px; margin-left:40px");
    assert_eq!((get(&b, "margin"), get(&b, "all")), ("".into(), "".into()));
}

#[test]
fn remove() {
    let mut b = block("width: 50px; color: green; direction: rtl");
    b.remove(Id::from_name("all").unwrap());
    assert_eq!((get(&b, "width"), get(&b, "color"), get(&b, "direction")), ("".into(), "".into(), "rtl".into()));
    let mut b = block("all: revert");
    b.remove(Id::from_name("all").unwrap());
    assert_eq!(get(&b, "all"), "");
    let mut b = block("width: 40px");
    b.remove(Id::from_name("all").unwrap());
    assert_eq!(b.declarations().count(), 0);
}

#[test]
fn css_text() {
    assert_eq!(text("all: inherit"), "all: inherit;");
    assert_eq!(text("width: 100px; all: inherit; height: inherit"), "all: inherit;");
    assert_eq!(
        text("direction: ltr; all: inherit; unicode-bidi: plaintext"),
        "direction: ltr; all: inherit; unicode-bidi: plaintext;"
    );
    assert_eq!(
        text("width: 100px; --a: a; all: inherit; --b: b; height: inherit"),
        "--a: a; all: inherit; --b: b;"
    );
    let mut t = String::from("all: inherit; ");
    for id in untra_css::computable(&off).iter().filter(|p| **p != Id::All && (p.affected_by_all() || matches!(**p, Id::Direction | Id::UnicodeBidi))) {
        t += &format!("{}: inherit; ", id.name());
    }
    assert_eq!(text(&t), "all: inherit; direction: inherit; unicode-bidi: inherit;");
    assert!(text("--foo: bar; all: initial").contains("--foo: bar"));
}

#[test]
fn css_text_expands_when_longhand_differs() {
    let t = text("all: revert; margin-top: 10px; margin-right: 10px; margin-bottom: 10px; margin-left: 10px");
    assert!(t.contains("margin: 10px;") && t.contains("color: revert;") && !t.contains("all:"), "{t}");
    assert_eq!(get(&block("all: revert; width: 50px"), "all"), "");
    assert_eq!(text("all: revert !important; width: 50px"), "all: revert !important;");
}
