//! Грамматики OpenType-настроек, подгонки размера и палитр шрифта, правила `@font-feature-values`
//! и `@font-palette-values`. Ожидания — WPT 157 `css/css-fonts/parsing` (font-feature-settings,
//! font-variation-settings, font-size-adjust, font-language-override, font-synthesis, font-palette,
//! font-palette-values, font_feature_values) и код Blink 157; где WPT новее 157 (число палитр в
//! `palette-mix()`, опущенное `in`), ожидается поведение Blink.

use untra_css::{
    Context, DeclarationBlock, PropertyId, Rule, UnparsedRule, parse_stylesheet, parse_value,
};

const CTX: Context = Context { enabled: &|_| true, ua_sheet: false, quirks: false };

/// Сериализация значения longhand-а; `None` — недопустимо.
fn parse(prop: &str, text: &str) -> Option<String> {
    let id = PropertyId::from_name(prop).expect(prop);
    let v = parse_value(id, text, &CTX)?;
    assert_eq!(v.len(), 1, "{prop}: {text}");
    Some(v[0].1.css_text())
}

#[track_caller]
fn valid(prop: &str, cases: &[(&str, &str)]) {
    for (text, want) in cases {
        assert_eq!(parse(prop, text).as_deref(), Some(*want), "{prop}: {text}");
    }
}

#[track_caller]
fn same(prop: &str, cases: &[&str]) {
    for text in cases {
        assert_eq!(parse(prop, text).as_deref(), Some(*text), "{prop}: {text}");
    }
}

#[track_caller]
fn invalid(prop: &str, cases: &[&str]) {
    for text in cases {
        assert_eq!(parse(prop, text), None, "{prop}: {text}");
    }
}

#[test]
fn feature_settings() {
    same(
        "font-feature-settings",
        &["normal", "\"dlig\"", "\"smcp\", \"swsh\" 2", "\"c2sc\", \"smcp\"", "\"hist\" 0", "\"PKRN\" -1"],
    );
    valid(
        "font-feature-settings",
        &[
            ("'dlig' 1", "\"dlig\""),
            ("\"dlig\" on", "\"dlig\""),
            ("\"liga\" off", "\"liga\" 0"),
            ("\"tnum\" 1, 'hist' 1", "\"tnum\", \"hist\""),
            ("\"dlig\" calc(1)", "\"dlig\" calc(1)"),
            ("\"dlig\", \"dlig\" 0", "\"dlig\", \"dlig\" 0"),
        ],
    );
    invalid(
        "font-feature-settings",
        &[
            "normal, \"dlig\"",
            "\"dli\"",
            "\"dligg\"",
            "\"dl\u{e9}g\"",
            "dlig",
            "\"dlig\" 1.5",
            "\"dlig\" 1px",
            "\"dlig\" 1 1",
            "\"dlig\" auto",
            "\"dlig\",",
            "1 \"dlig\"",
        ],
    );
}

#[test]
fn variation_settings() {
    same(
        "font-variation-settings",
        &["normal", "\"wght\" 700", "\"wght\" 1", "\"AB@D\" 0.5", "\"wght\" -1.5, \"XHGT\" 0.7", "\"wght\" calc(1)"],
    );
    valid("font-variation-settings", &[("'wght' 700", "\"wght\" 700")]);
    invalid(
        "font-variation-settings",
        &["\"wght\"", "\"wght\" on", "\"wght\" 1px", "\"wght\" 10%", "\"wg\" 1", "\"wght\" 1, ", "wght 1", "none"],
    );
}

#[test]
fn size_adjust() {
    same(
        "font-size-adjust",
        &["none", "0.5", "0", "from-font", "cap-height 0.5", "ch-width from-font", "ic-width 1", "ic-height 2", "calc(0.5)"],
    );
    valid("font-size-adjust", &[("ex-height 0.5", "0.5"), ("ex-height from-font", "from-font")]);
    invalid(
        "font-size-adjust",
        &["-0.5", "auto", "ex-height", "cap-height none", "none none", "0.5 cap-height", "from-font from-font", "10%", "1px"],
    );
}

#[test]
fn language_override() {
    same("font-language-override", &["normal", "\"KSW\"", "\"en\""]);
    valid("font-language-override", &[("'ENG '", "\"ENG\""), ("\"1 \"", "\"1\"")]);
    invalid(
        "font-language-override",
        &["\"\"", "\"    \"", "\"ENGL \"", "\"turkish\"", "\"\u{e9}\"", "KSW", "auto", "normal \"KSW\"", "\"a\" \"b\""],
    );
}

fn synthesis_longhands(text: &str) -> Option<String> {
    let v = parse_value(PropertyId::from_name("font-synthesis").unwrap(), text, &CTX)?;
    Some(v.iter().map(|(p, v)| format!("{}:{}", p.name(), v.css_text())).collect::<Vec<_>>().join(" "))
}

#[test]
fn synthesis() {
    let want = |w: &str, s: &str, c: &str| {
        Some(format!("font-synthesis-weight:{w} font-synthesis-style:{s} font-synthesis-small-caps:{c}"))
    };
    assert_eq!(synthesis_longhands("none"), want("none", "none", "none"));
    assert_eq!(synthesis_longhands("weight"), want("auto", "none", "none"));
    assert_eq!(synthesis_longhands("style"), want("none", "auto", "none"));
    assert_eq!(synthesis_longhands("small-caps weight"), want("auto", "none", "auto"));
    assert_eq!(synthesis_longhands("small-caps style weight"), want("auto", "auto", "auto"));
    for bad in ["auto", "weight none", "none weight", "weight weight", "position", "weight, style", "weight 1"] {
        assert_eq!(synthesis_longhands(bad), None, "{bad}");
    }
}

/// WPT `css-fonts/parsing/font-synthesis-valid.html`: shorthand выводится частями со значением
/// `auto` в порядке weight, style, small-caps.
#[test]
fn synthesis_shorthand_text() {
    let id = |n: &str| PropertyId::from_name(n).unwrap();
    for (text, want) in [
        ("none", "none"),
        ("style", "style"),
        ("small-caps weight", "weight small-caps"),
        ("small-caps style weight", "weight style small-caps"),
        ("inherit", "inherit"),
    ] {
        let mut b = DeclarationBlock::new();
        assert!(b.set(id("font-synthesis"), text, false, &CTX), "{text}");
        assert_eq!(b.css_text(CTX.enabled), format!("font-synthesis: {want};"), "{text}");
    }
    let mut b = DeclarationBlock::new();
    assert!(b.set(id("font-synthesis"), "weight style", false, &CTX));
    assert!(b.set(id("font-synthesis-weight"), "none", false, &CTX));
    assert_eq!(b.css_text(CTX.enabled), "font-synthesis: style;");
}

#[test]
fn palette() {
    same("font-palette", &["normal", "light", "dark", "--pitchfork", "--"]);
    invalid("font-palette", &["none", "pitchfork", "\"--a\"", "normal none", "--a, --b", "1"]);
}

#[test]
fn palette_mix() {
    same(
        "font-palette",
        &[
            "palette-mix(in oklab, light, dark)",
            "palette-mix(in lch longer hue, --a 30%, --b 70%)",
            "palette-mix(in srgb, palette-mix(in oklch, normal, --a), dark)",
        ],
    );
    valid(
        "font-palette",
        &[
            ("palette-mix(in srgb, 30% light, dark)", "palette-mix(in srgb, light 30%, dark 70%)"),
            ("palette-mix(in srgb, light, dark 20%)", "palette-mix(in srgb, light 80%, dark 20%)"),
            ("palette-mix(in srgb, light 50%, dark)", "palette-mix(in srgb, light, dark)"),
            ("palette-mix(in srgb, light 20%, dark 20%)", "palette-mix(in srgb, light 20%, dark 20%)"),
            ("palette-mix(in hsl shorter hue, light, dark)", "palette-mix(in hsl, light, dark)"),
            ("palette-mix(in xyz, light, dark)", "palette-mix(in xyz-d65, light, dark)"),
        ],
    );
    invalid(
        "font-palette",
        &[
            "palette-mix()",
            "palette-mix(light, dark)",
            "palette-mix(in srgb, light)",
            "palette-mix(in srgb, light, dark, normal)",
            "palette-mix(in srgb light, dark)",
            "palette-mix(in foo, light, dark)",
            "palette-mix(in srgb longer hue, light, dark)",
            "palette-mix(in hsl longer, light, dark)",
            "palette-mix(in srgb, light -1%, dark)",
            "palette-mix(in srgb, light, dark 101%)",
            "palette-mix(in srgb, 10% light 10%, dark)",
            "palette-mix(in srgb, red, dark)",
        ],
    );
}

/// Вложенность не должна удваивать время разбора на каждом уровне.
#[test]
fn palette_mix_nesting_is_linear() {
    let mut text = String::from("bad");
    for _ in 0..40 {
        text = format!("palette-mix(in srgb, {text}, dark)");
    }
    assert_eq!(parse("font-palette", &text), None);
}

#[test]
fn declared_in_block() {
    let mut b = DeclarationBlock::new();
    let id = PropertyId::from_name("font-feature-settings").unwrap();
    assert!(b.set(id, "\"tnum\" 1", false, &CTX));
    assert_eq!(b.css_text(CTX.enabled), "font-feature-settings: \"tnum\";");
}

fn rules(text: &str) -> Vec<UnparsedRule> {
    parse_stylesheet(text, &CTX)
        .rules
        .into_iter()
        .map(|r| match r {
            Rule::Unparsed(u) => u,
            other => panic!("{other:?}"),
        })
        .collect()
}

fn feature_text(body: &str) -> String {
    let r = rules(&format!("@font-feature-values f {{ {body} }}"));
    assert_eq!(r.len(), 1, "{body}");
    r[0].font_feature_values().unwrap().css_text()
}

#[test]
fn feature_values_prelude() {
    for (prelude, want) in [("foo", "foo"), ("\"foo bar\", baz", "\"foo bar\", baz"), ("a b , c", "\"a b\", c")] {
        let r = rules(&format!("@font-feature-values {prelude} {{ }}"));
        assert_eq!(r[0].font_feature_values().unwrap().font_family(), want, "{prelude}");
    }
    for bad in ["", "serif", "a, serif", "a,", "1", "a 1", "inherit"] {
        assert!(rules(&format!("@font-feature-values {bad} {{ }}")).is_empty(), "{bad}");
    }
    // Отброшенное правило не съедает следующее.
    assert_eq!(rules("@font-feature-values serif { } @font-feature-values a { }").len(), 1);
}

#[test]
fn feature_values_body() {
    let cases = [
        ("", "@font-feature-values f { }"),
        ("@styleset { a: 1 2 3; }", "@font-feature-values f { @styleset { a: 1 2 3; } }"),
        ("@swash { a: 1 }", "@font-feature-values f { @swash { a: 1; } }"),
        ("@SWASH { a: 1; b: 2 }", "@font-feature-values f { @swash { a: 1; b: 2; } }"),
        // Порядок видов — порядок cssText.
        (
            "@styleset { s: 1 } @annotation { a: 0 } @character-variant { c: 1 2 }",
            "@font-feature-values f { @annotation { a: 0; } @character-variant { c: 1 2; } @styleset { s: 1; } }",
        ),
        // Одинаковые блоки объединяются, повтор имени перекрывает.
        ("@swash { a: 1; b: 1 } @swash { a: 2 }", "@font-feature-values f { @swash { a: 2; b: 1; } }"),
        ("@swash { a: calc(1 + 2) }", "@font-feature-values f { @swash { a: 3; } }"),
        ("@swash { a: 1;; b: 2; }", "@font-feature-values f { @swash { a: 1; b: 2; } }"),
        // Снято с Chrome 157.
        ("@swash { a: 4294967296 }", "@font-feature-values f { @swash { a: 2147483647; } }"),
        ("@swash { a: calc(1e30) }", "@font-feature-values f { @swash { a: 2147483647; } }"),
        ("@swash { a: calc(1.6) }", "@font-feature-values f { @swash { a: 2; } }"),
        ("@swash { a: calc(-3) }", "@font-feature-values f { @swash { a: 0; } }"),
    ];
    for (body, want) in cases {
        assert_eq!(feature_text(body), want, "{body}");
    }
}

/// Много имён в одном блоке и во многих: последнее значение побеждает, место — первое.
#[test]
fn feature_values_many_names() {
    const N: u32 = 200_000;
    let block: String = (0..N).map(|i| format!("n{i}: 1;")).collect();
    let blocks: String = (0..N).map(|i| format!("@swash {{ n{i}: {i} }}")).collect();
    let r = rules(&format!("@font-feature-values f {{ @swash {{ {block} n0: 7 }} {blocks} @styleset {{ {block} n0: 7 }} }}"));
    let f = r[0].font_feature_values().unwrap();
    assert!(f.aliases("swash").iter().map(|(n, v)| (n.clone(), v[0])).eq((0..N).map(|i| (format!("n{i}"), i))));
    let styleset = f.aliases("styleset");
    assert_eq!(styleset.len(), N as usize);
    assert_eq!((styleset[0].0.as_str(), &styleset[0].1[..]), ("n0", &[7][..]));
}

#[test]
fn feature_values_invalid_block_is_dropped() {
    let empty = "@font-feature-values f { }";
    for body in [
        "@swash { a: 1 2 }",
        "@stylistic { a: 1 2 }",
        "@ornaments { a: 1 2 }",
        "@annotation { a: 1 2 }",
        "@character-variant { a: 1 2 3 }",
        "@styleset { a: -1 }",
        "@styleset { a: 1.5 }",
        "@styleset { a: 1px }",
        "@styleset { a: b }",
        "@styleset { a: }",
        "@styleset { a 1 }",
        "@styleset { 1: 1 }",
        "@styleset { b: 1; a: x }",
        "@styleset { a: 1, 2 }",
        "@unknown { a: 1 }",
        "@unknown;",
        "a: 1; @swash { a: 1 }",
        "div { color: red }",
    ] {
        assert_eq!(feature_text(body), empty, "{body}");
    }
    // Верный блок рядом с неверным остаётся.
    assert_eq!(
        feature_text("@styleset { a: x } @unknown; div { } @swash { a: 1 }"),
        "@font-feature-values f { @swash { a: 1; } }"
    );
}

#[test]
fn feature_values_edit() {
    let mut r = rules("@font-feature-values f { @swash { a: 1 } }").remove(0);
    let deleted = r.edit_font_feature_values(|f| {
        f.set_alias("styleset", "b c", vec![1, 2]);
        f.set_font_family(" x , , y z ");
        (f.delete_alias("swash", "a"), f.delete_alias("swash", "a"))
    });
    assert_eq!(deleted, Some((true, false)));
    let f = r.font_feature_values().unwrap();
    assert_eq!(f.css_text(), "@font-feature-values x, \"y z\" { @styleset { b\\ c: 1 2; } }");
    assert_eq!(f.max_values("character-variant"), Some(2));
    // Текст правила согласован с правкой.
    let again = rules(&format!("@font-feature-values {} {{{}}}", r.prelude, r.block.as_deref().unwrap()));
    assert_eq!(again[0].font_feature_values(), Some(f));
}

fn palette_text(body: &str) -> String {
    let r = rules(&format!("@font-palette-values --A {{ {body} }}"));
    assert_eq!(r.len(), 1, "{body}");
    r[0].font_palette_values().unwrap().css_text()
}

#[test]
fn palette_values_prelude() {
    for bad in ["", "A", "--A --B", "\"--A\"", "1"] {
        assert!(rules(&format!("@font-palette-values {bad} {{ }}")).is_empty(), "{bad}");
    }
    assert_eq!(rules("@font-palette-values -- { }")[0].font_palette_values().unwrap().name(), "--");
}

#[test]
fn palette_values_descriptors() {
    for (body, want) in [
        ("", "{ }"),
        ("font-family: a;", "{ font-family: a; }"),
        ("font-family: foo, bar, baz", "{ font-family: foo, bar, baz; }"),
        ("base-palette: light;", "{ base-palette: light; }"),
        ("BASE-PALETTE: 3;", "{ base-palette: 3; }"),
        // Снято с Chrome 157: литерал прижат к `int`, `calc()` печатается как есть.
        ("base-palette: 2147483648;", "{ base-palette: 2147483647; }"),
        ("base-palette: 99999999999999999999;", "{ base-palette: 2147483647; }"),
        ("base-palette: calc(4294967296);", "{ base-palette: calc(4.29497e+09); }"),
        ("base-palette: calc(-3);", "{ base-palette: calc(-3); }"),
        ("override-colors: 4294967296 red", "{ override-colors: 2147483647 red; }"),
        ("override-colors: 3 rgb(1, 2, 3), 4 #123;", "{ override-colors: 3 rgb(1, 2, 3), 4 rgb(17, 34, 51); }"),
        ("override-colors: 0 green", "{ override-colors: 0 green; }"),
        (
            "override-colors: 0 color-mix(in lch, red, blue)",
            "{ override-colors: 0 color-mix(in lch, red, blue); }",
        ),
        // Порядок вывода не зависит от записи; неверное объявление не сбрасывает прежнее.
        ("base-palette: 1; font-family: a; base-palette: x", "{ font-family: a; base-palette: 1; }"),
        ("base-palette: 1; base-palette: 2", "{ base-palette: 2; }"),
    ] {
        assert_eq!(palette_text(body), format!("@font-palette-values --A {want}"), "{body}");
    }
}

#[test]
fn palette_values_invalid_descriptors() {
    for body in [
        "font-family: a, serif",
        "font-family: 1",
        "font: 12px a",
        "base-palette: 1 2",
        "base-palette: ident",
        "base-palette: \"a\" \"b\"",
        "base-palette: ",
        "base-palette: -1",
        "base-palette: initial",
        "base-palette: 1 !important",
        "base-palette: sibling-index()",
        "override-colors: ident #123",
        "override-colors: 0 \"red\"",
        "override-colors: 0 #123, 1",
        "override-colors: ",
        "override-colors: 0 #123 1",
        "override-colors: 0",
        "override-colors: -1 #123",
        "override-colors: inherit",
        "override-colors: 0 canvas",
        "override-colors: 0 currentcolor",
        "override-colors: 0 light-dark(white, black)",
        "override-colors: 0 color-mix(in lch, red, canvas)",
        "override-colors: 0 light-dark(white, currentcolor)",
        "override-colors: 0 color-mix(in lch, red, color-mix(in lch, currentcolor, black))",
    ] {
        assert_eq!(palette_text(body), "@font-palette-values --A { }", "{body}");
    }
}
