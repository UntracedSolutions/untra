//! `box-shadow`, `text-shadow` и `-webkit-box-shadow`: списки WPT (`box-shadow-{valid,invalid}`,
//! `text-shadow-{valid,invalid}`) и съёмка Chrome 157.0.8103.78 `fixtures/shadows.tsv` —
//! свойство, значение, заданное (пусто — отвергнуто), вычисленное (проверяет `untra-style`).

use untra_css::{Context, DeclarationBlock, PropertyId, Sep, Value, parse_value};

fn off(_: &str) -> bool {
    false
}
const CTX: Context = Context {
    enabled: &off,
    ua_sheet: false,
    quirks: false,
};
/// Длина без единицы и цвет без `#` в quirks тоже отвергаются.
const QUIRKS: Context = Context { quirks: true, ..CTX };

fn id(prop: &str) -> PropertyId {
    PropertyId::from_name(prop).expect(prop)
}

fn ser(prop: &str, value: &str, ctx: &Context) -> Option<String> {
    let mut b = DeclarationBlock::new();
    b.set(id(prop), value, false, ctx).then(|| b.value(id(prop), &off))
}

#[track_caller]
fn check(prop: &str, value: &str, want: Option<&str>) {
    for ctx in [&CTX, &QUIRKS] {
        assert_eq!(ser(prop, value, ctx).as_deref(), want, "{prop}: {value}");
    }
}

#[test]
fn as_chrome() {
    for line in include_str!("../fixtures/shadows.tsv").lines() {
        let [prop, value, specified, _] = line.split('\t').collect::<Vec<_>>()[..] else { panic!("{line}") };
        let want = (!specified.is_empty()).then_some(specified);
        check(prop, value, want);
        if prop == "box-shadow" {
            check("-webkit-box-shadow", value, want);
        }
    }
}

/// Список — и из одной тени; части тени — в порядке вывода.
#[test]
fn value_shape() {
    for (prop, value, n) in [("box-shadow", "inset 1px 2px 3px 4px red", 6), ("text-shadow", "1px 2px", 2)] {
        let (_, v) = parse_value(id(prop), value, &CTX).expect(value).remove(0);
        let Value::List(Sep::Comma, items) = v else { panic!("{prop}: {v:?}") };
        assert!(matches!(&items[..], [Value::List(Sep::Space, parts)] if parts.len() == n), "{items:?}");
    }
}

#[test]
fn wpt_box_shadow_valid() {
    for (value, want) in [
        ("none", "none"),
        ("1px 2px", "1px 2px"),
        ("red 1px 2px 3px -4px inset", "red 1px 2px 3px -4px inset"),
        ("inset 1px 2px red", "red 1px 2px inset"),
        ("1px -2px inset, red -3px 4px", "1px -2px inset, red -3px 4px"),
        ("inset 1px -2px, -3px 4px red", "1px -2px inset, red -3px 4px"),
        ("4px 4px green", "green 4px 4px"),
        ("green -4px 4px", "green -4px 4px"),
        ("-4px 4px 0 green", "green -4px 4px 0px"),
        ("green -4px 4px 0", "green -4px 4px 0px"),
        ("-4px 4px 0 0 green", "green -4px 4px 0px 0px"),
        ("green -4px 4px 0 0", "green -4px 4px 0px 0px"),
        ("4px -4px inset", "4px -4px inset"),
        ("inset 4px -4px", "4px -4px inset"),
        ("4px -4px 0 inset", "4px -4px 0px inset"),
        ("inset 4px -4px 0", "4px -4px 0px inset"),
        ("4px -4px 0 0 inset", "4px -4px 0px 0px inset"),
        ("inset 4px -4px 0 0", "4px -4px 0px 0px inset"),
        ("4px -4px green inset", "green 4px -4px inset"),
        ("4px -4px inset green", "green 4px -4px inset"),
        ("inset green 4px -4px", "green 4px -4px inset"),
        ("green inset 4px -4px", "green 4px -4px inset"),
        ("green 4px -4px inset", "green 4px -4px inset"),
        ("inset 4px -4px green", "green 4px -4px inset"),
        ("inset green 4px -4px 0", "green 4px -4px 0px inset"),
        ("green inset 4px -4px 0", "green 4px -4px 0px inset"),
        ("4px -4px 0 green inset", "green 4px -4px 0px inset"),
        ("4px -4px 0 inset green", "green 4px -4px 0px inset"),
        ("green 4px -4px 0 inset", "green 4px -4px 0px inset"),
        ("inset 4px -4px 0 green", "green 4px -4px 0px inset"),
        ("inset green 4px -4px 0 0", "green 4px -4px 0px 0px inset"),
        ("green inset 4px -4px 0 0", "green 4px -4px 0px 0px inset"),
        ("4px -4px 0 0 green inset", "green 4px -4px 0px 0px inset"),
        ("4px -4px 0 0 inset green", "green 4px -4px 0px 0px inset"),
        ("green 4px -4px 0 0 inset", "green 4px -4px 0px 0px inset"),
        ("inset 4px -4px 0 0 green", "green 4px -4px 0px 0px inset"),
        ("1px 1px calc(-1px)", "1px 1px calc(-1px)"),
        ("1px 1px calc(1em - 2px)", "1px 1px calc(1em - 2px)"),
    ] {
        check("box-shadow", value, Some(want));
    }
}

#[test]
fn wpt_box_shadow_invalid() {
    for value in [
        "auto",
        "1 2",
        "1% 2%",
        "1px calc(2px + 2%)",
        "1px",
        "1px 2px 3px 4px 5px",
        "red 1px 2px blue",
        "red",
        "4px red",
        "red 4px",
        "-4px red 4px",
        "red -4px 4px red",
        "-4px 4px red 0",
        "-4px 4px 0 red 0",
        "inset",
        "inset 4px",
        "4px inset",
        "4px inset -4px",
        "inset 4px -4px inset",
        "4px -4px inset 0",
        "4px -4px 0 inset 0",
        "red inset",
        "inset red",
        "4px red inset",
        "red inset 4px",
        "4px inset red",
        "inset red 4px",
        "4px red inset -4px",
        "4px inset red -4px",
        "inset 4px red -4px",
        "4px red 4px inset",
        "red 4px inset -4px",
        "4px inset -4px red",
        "4px -4px red inset 0",
        "4px -4px inset red 0",
        "inset 4px -4px red 0",
        "4px -4px red 0 inset",
        "red 4px -4px inset 0",
        "4px -4px inset 0 red",
        "1px 1px -1px",
    ] {
        check("box-shadow", value, None);
    }
}

#[test]
fn wpt_text_shadow_valid() {
    for (value, want) in [
        ("none", "none"),
        ("10px 20px", "10px 20px"),
        ("10px 20px 30px", "10px 20px 30px"),
        ("calc(1em + 2px) calc(3em + 4px) calc(5em + 6px)", "calc(1em + 2px) calc(3em + 4px) calc(5em + 6px)"),
        ("-10px 20px 30px", "-10px 20px 30px"),
        ("10px -20px 30px", "10px -20px 30px"),
        ("rgb(255, 0, 0) 10px 20px", "rgb(255, 0, 0) 10px 20px"),
        ("10px 20px 30px lime", "lime 10px 20px 30px"),
        ("10px 20px, 30px 40px", "10px 20px, 30px 40px"),
        ("lime 10px 20px 30px, blue 40px 50px", "lime 10px 20px 30px, blue 40px 50px"),
    ] {
        check("text-shadow", value, Some(want));
    }
}

#[test]
fn wpt_text_shadow_invalid() {
    for value in [
        "auto",
        "10px 20px -30px",
        "10px",
        "10px 20px 30px 40px",
        "red 10px 20px blue",
        "10% 20px",
        "10px 20% 30px",
        "lime 10px 20px 30%",
    ] {
        check("text-shadow", value, None);
    }
}
