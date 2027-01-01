//! `@font-face`: дескрипторы по `AtRuleDescriptorParser::ParseFontFaceDescriptor` и
//! `FontFace::Create`/`GetFontSelectionCapabilities` Blink 157. Таблицы `wpt_*` — из WPT
//! refs/wpt-157/css/css-fonts/parsing/{font-face-src-format,font-face-src-list,font-face-src-local,
//! font-face-src-tech,font-face-metric-overrides,font-face-size-adjust,font-face-width}.html и
//! css/css-fonts/font-face-sign-function.html (там проверяется непустой `src`/значение
//! дескриптора, здесь — что грань разобрана и дескриптор принят). Остальные ожидания выведены из
//! исходников Blink 157 (`at_rule_descriptor_parser.cc`, `font_face.cc`); сверки с Chrome нет.

use untra_css::{Context, FontDisplay, FontFaceEnv, FontFaceRule, FontSrc, ResolvedFontFace, Rule, parse_stylesheet};

fn stable(f: &str) -> bool {
    matches!(f, "CSSURLRequestModifiers" | "FontVariationSettingsDescriptor" | "CSSRevertRule" | "FontStyleObliqueZeroDegreeAsNormal")
}
const CTX: Context = Context { enabled: &stable, ua_sheet: false, quirks: false };

const ENV: FontFaceEnv = FontFaceEnv {
    root_font_size: 16.0,
    ex: 8.0,
    ch: 8.0,
    line_height: 18.0,
    cap: 11.0,
    ic: 16.0,
    viewport_width: 1000.0,
    viewport_height: 500.0,
};

fn face(block: &str) -> Option<ResolvedFontFace> {
    FontFaceRule::parse(block, &CTX).map(|f| f.resolve(&ENV))
}

const BASE: &str = "font-family: A; src: url(a.woff2);";

#[test]
fn rule_accessor() {
    let sheet = parse_stylesheet("@font-face { font-family: 'X Y'; src: url(x.woff) } a{}", &CTX);
    let Rule::Unparsed(r) = &sheet.rules[0] else { panic!() };
    let f = r.font_face(&CTX).unwrap().resolve(&ENV);
    assert_eq!(f.family, "X Y");
    assert_eq!(f.weight.min, 400.0);
    assert_eq!(f.stretch.max, 100.0);
    assert_eq!(f.display, FontDisplay::Auto);
    assert!(f.covers('я'));
    let Rule::Style(_) = &sheet.rules[1] else { panic!() };
}

#[test]
fn requires_family_and_src() {
    assert!(face("src: url(a)").is_none());
    assert!(face("font-family: A").is_none());
    assert!(face("font-family: serif; src: url(a)").is_none());
    assert!(face("font-family: inherit; src: url(a)").is_none());
    assert_eq!(face("font-family: Open Sans; src: url(a)").unwrap().family, "Open Sans");
}

#[test]
fn src_list() {
    let f = face(
        "font-family:A; src: local(Arial), local('B C'), url('a.woff2') format('woff2') tech(variations), \
         url(b.eot) format(embedded-opentype), url(c.svg) format(svg), url(d.ttf) format(truetype), url(e) bogus, url(f.woff) format(woff)",
    )
    .unwrap();
    let urls: Vec<_> = f
        .src
        .iter()
        .map(|s| match s {
            FontSrc::Local(n) => format!("local:{n}"),
            FontSrc::Url { url, format, tech, .. } => format!("{url}|{format:?}|{tech:?}"),
        })
        .collect();
    assert_eq!(
        urls,
        [
            "local:Arial",
            "local:B C",
            "a.woff2|Some(\"woff2\")|[\"variations\"]",
            "d.ttf|Some(\"truetype\")|[]",
            "f.woff|Some(\"woff\")|[]",
        ]
    );
}

#[test]
fn src_all_invalid_keeps_previous() {
    let f = face("font-family:A; src: url(a); src: url(b) format(svg); src: foo").unwrap();
    assert_eq!(f.src.len(), 1);
}

#[test]
fn url_modifiers() {
    let f = face("font-family:A; src: url('a' cross-origin(use-credentials))").unwrap();
    let FontSrc::Url { modifiers, .. } = &f.src[0] else { panic!() };
    assert!(modifiers.cross_origin.is_some());
}

#[test]
fn weight_stretch_style() {
    let f = face(&format!("{BASE} font-weight: 700 400; font-stretch: 75% 125%; font-style: oblique 20deg 10deg")).unwrap();
    assert_eq!((f.weight.min, f.weight.max), (400.0, 700.0));
    assert_eq!((f.stretch.min, f.stretch.max), (75.0, 125.0));
    assert_eq!((f.slope.min, f.slope.max), (10.0, 20.0));
    let f = face(&format!("{BASE} font-weight: bold; font-stretch: condensed; font-style: italic")).unwrap();
    assert_eq!((f.weight.min, f.stretch.min, f.slope.min), (700.0, 75.0, 14.0));
    let f = face(&format!("{BASE} font-weight: auto; font-style: oblique")).unwrap();
    assert!(f.weight.auto);
    assert_eq!(f.slope.min, 14.0);
}

#[test]
fn invalid_values_ignored_last_valid_wins() {
    let f = face(&format!("{BASE} font-weight: 300; font-weight: 0; font-weight: bolder; font-style: oblique 91deg; font-stretch: 50")).unwrap();
    assert_eq!(f.weight.min, 300.0);
    assert_eq!(f.slope.min, 0.0);
    assert_eq!(f.stretch.min, 100.0);
    let f = face(&format!("{BASE} font-weight: 700 !important")).unwrap();
    assert_eq!(f.weight.min, 400.0);
}

#[test]
fn unicode_range_display() {
    let f = face(&format!("{BASE} unicode-range: U+0-7F, U+4??, u+1F600; font-display: swap")).unwrap();
    assert_eq!(f.unicode_range, [(0, 0x7f), (0x400, 0x4ff), (0x1f600, 0x1f600)]);
    assert!(f.covers('a') && f.covers('я') && !f.covers('あ'));
    assert!(f.intersects("あa"));
    assert_eq!(f.display, FontDisplay::Swap);
    let f = face(&format!("{BASE} unicode-range: U+10FFFF-0; font-display: bogus")).unwrap();
    assert!(f.unicode_range.is_empty());
    assert_eq!(f.display, FontDisplay::Auto);
}

#[test]
fn metrics() {
    let f = face(&format!("{BASE} ascent-override: 90%; descent-override: normal; line-gap-override: 0%; size-adjust: 105%")).unwrap();
    assert_eq!(f.ascent_override, Some(90.0));
    assert_eq!(f.descent_override, None);
    assert_eq!(f.line_gap_override, Some(0.0));
    assert_eq!(f.size_adjust, Some(105.0));
    let f = face(&format!("{BASE} size-adjust: 100%; ascent-override: -1%")).unwrap();
    assert_eq!(f.size_adjust, None);
    assert_eq!(f.ascent_override, None);
}

#[test]
fn settings() {
    let f = face(&format!("{BASE} font-feature-settings: 'liga' off, 'ss01', 'kern' 2; font-variation-settings: 'wght' 450.5, 'wdth' 80")).unwrap();
    assert_eq!(f.feature_settings, [("liga".into(), 0), ("ss01".into(), 1), ("kern".into(), 2)]);
    assert_eq!(f.variation_settings, [("wght".into(), 450.5), ("wdth".into(), 80.0)]);
    let f = face(&format!("{BASE} font-feature-settings: 'abcde'")).unwrap();
    assert!(f.feature_settings.is_empty());
}

fn src_ok(src: &str) -> bool {
    face(&format!("font-family: A; src: {src}")).is_some()
}

fn check(table: &[(&str, bool)]) {
    for (src, valid) in table {
        assert_eq!(src_ok(src), *valid, "src: {src}");
    }
}

#[test]
fn wpt_src_format() {
    check(&[
        ("url(\"foo.ttf\")", true),
        ("url(\"foo.ttf\"), url(\"bar.ttf\")", true),
        ("url(\"foo.ttf\") format()", false),
        ("url(\"foo.ttf\") dummy()", false),
        ("url(\"foo.ttf\") format(\"woff\") dummy()", false),
        ("url(\"foo.ttf\") dummy() format(\"woff\")", false),
        ("url(\"foo.ttf\") format(\"collection\")", true),
        ("url(\"foo.ttf\") format(\"opentype\", \"truetype\")", false),
        ("url(\"foo.ttf\") format(woff2)", true),
        ("url(\"foo.ttf\") format(opentype, truetype)", false),
        ("url(\"foo.ttf\") format(opentype truetype)", false),
        ("url(\"foo.ttf\") format(auto)", false),
        ("url(\"foo.ttf\") format(default)", false),
        ("url(\"foo.ttf\") format(none)", false),
        ("url(\"foo.ttf\") format(xyzzy)", false),
        ("url(\"foo.ttf\") format(\"embedded-opentype\"), url(\"bar.html\")", true),
        ("url(\"foo.ttf\") format(svg), url(\"bar.html\")", true),
        ("url(\"foo.ttf\") format(xyzz 200px), url(\"bar.html\")", true),
        ("url(\"foo.ttf\") dummy(xyzzy), url(\"bar.html\")", true),
        ("url(\"foo.ttf\") format(), url(\"bar.html\")", true),
    ]);
}

#[test]
fn wpt_src_list() {
    check(&[
        ("local(inherit), url(foo.ttf)", true),
        ("local(\"myfont\"), local(unset)", true),
        ("local(), url(foo.ttf)", true),
        ("local(12px monospace), url(foo.ttf)", true),
        ("local(\"myfont\") format(opentype), url(foo.ttf)", true),
        ("url(not a valid url/bar.ttf), url(foo.ttf)", true),
        ("url(foo.ttf) format(bad), url(foo.ttf)", true),
        ("url(foo.ttf) tech(unknown), url(foo.ttf)", true),
        ("url(foo.ttf) tech(color-COLRv0) otherfunc(othervalue), url(foo.ttf)", true),
        ("url(foo.ttf), url(something.ttf) format(broken)", true),
        ("/* an empty component */, url(foo.ttf)", true),
        ("local(\"\"), url(foo.ttf), unparseable-garbage, local(\"another font name\")", true),
        ("local(), local(initial)", false),
        ("local(\"textfont\") format(opentype), local(\"emoji\") tech(color-COLRv0)", false),
        ("local(), /*empty*/, url(should be quoted.ttf), junk", false),
        ("url(foo.ttf) format(unknown), url(bar.ttf) tech(broken)", false),
        ("url(foo.ttf) tech(color-COLRv0) otherfunc(othervalue), junk", false),
    ]);
}

#[test]
fn wpt_src_local() {
    check(&[
        ("local(A) dummy()", false),
        ("dummy() local(A)", false),
        ("local(  A  )", true),
        ("local(   A  B   )", true),
        ("local(default)", false),
        ("local(inherit)", false),
        ("local(revert)", false),
        ("local(unset)", false),
        ("local(default A)", true),
        ("local(unset A)", true),
        ("local(\"default\")", true),
        ("local(\"unset\")", true),
    ]);
    let f = face("font-family: A; src: local(   A  B   )").unwrap();
    assert_eq!(f.src, [FontSrc::Local("A B".into())]);
}

#[test]
fn wpt_src_tech() {
    check(&[
        ("url(\"foo.ttf\") tech()", false),
        ("url(\"foo.ttf\") tech(features-opentype)", true),
        ("url(\"foo.ttf\") tech(features-aat)", true),
        ("url(\"foo.ttf\") tech(color-COLRv0)", true),
        ("url(\"foo.ttf\") tech(color-COLRv1)", true),
        ("url(\"foo.ttf\") tech(color-sbix)", true),
        ("url(\"foo.ttf\") tech(color-CBDT)", true),
        ("url(\"foo.ttf\") tech(variations)", true),
        ("url(\"foo.ttf\") tech(palettes)", true),
        ("url(\"foo.ttf\") tech(\"features-opentype\")", false),
        ("url(\"foo.ttf\") tech(features-opentype, color-COLRv0, variations, palettes)", true),
        ("url(\"foo.ttf\") tech(features-opentype color-COLRv0 variations palettes)", false),
        ("url(\"foo.ttf\") tech(feature-opentype)", false),
        ("url(\"foo.ttf\") tech(auto)", false),
        ("url(\"foo.ttf\") tech(xyzzy, features-opentype)", false),
        ("url(\"foo.ttf\") tech(features-opentype, xyzzy)", false),
        ("url(\"foo.ttf\") format(opentype) tech(features-opentype)", true),
        ("url(\"foo.ttf\") tech(features-opentype) format(opentype)", false),
        ("url(\"foo.ttf\") tech(color-SVG, features-graphite), url(\"bar.html\")", true),
        ("url(\"foo.ttf\") dummy(\"opentype\") tech(variations)", false),
        ("url(\"foo.ttf\") format(opentype) tech(features-opentype) dummy(something)", false),
        ("url(\"foo.ttf\") format(dummy), url(\"foo.ttf\") tech(variations)", true),
        ("url(\"foo.ttf\") tech(color), url(\"bar.html\")", true),
        // `ConsumeFontTechIdent` не знает `avar2`: элемент пропускается.
        ("url(\"foo.ttf\") tech(avar2)", false),
        ("url(\"foo.ttf\") tech(avar2), url(\"bar.ttf\")", true),
    ]);
    // Допустимое слово `color-SVG` отвергается как неподдерживаемое: остаётся второй элемент.
    let f = face("font-family:A; src: url(a) tech(color-SVG), url(b)").unwrap();
    assert_eq!(f.src.len(), 1);
}

#[test]
fn wpt_metric_overrides_and_size_adjust() {
    for d in ["ascent-override", "descent-override", "line-gap-override"] {
        let get = |v: &str| {
            let f = face(&format!("{BASE} {d}: {v}")).unwrap();
            match d {
                "ascent-override" => f.ascent_override,
                "descent-override" => f.descent_override,
                _ => f.line_gap_override,
            }
        };
        assert_eq!(get("normal"), None);
        assert_eq!(get("0%"), Some(0.0));
        assert_eq!(get("110%"), Some(110.0));
        assert_eq!(get("100000000000%"), Some(1e11));
        assert_eq!(get("-1%"), None);
        assert_eq!(get("10px"), None);
    }
    // Неверное значение оставляет прежнее (50%); 100% хранится как `None`.
    for (v, want) in [("100%", None), ("0%", Some(0.0)), ("110%", Some(110.0)), ("100000000000%", Some(1e11)), ("-100%", Some(50.0)), ("-1%", Some(50.0))] {
        let f = face(&format!("{BASE} size-adjust: 50%; size-adjust: {v}")).unwrap();
        assert_eq!(f.size_adjust, want, "size-adjust: {v}");
    }
}

#[test]
fn wpt_font_width() {
    for d in ["font-width", "font-stretch"] {
        for (v, lo, hi) in [("normal", 100.0, 100.0), ("condensed", 75.0, 75.0), ("125%", 125.0, 125.0), ("75% 125%", 75.0, 125.0)] {
            let f = face(&format!("{BASE} {d}: {v}")).unwrap();
            assert_eq!((f.stretch.min, f.stretch.max), (lo, hi), "{d}: {v}");
        }
        assert!(face(&format!("{BASE} {d}: auto")).unwrap().stretch.auto);
        for v in ["-1%", "125", "condensed expanded normal", "normal, expanded"] {
            let f = face(&format!("{BASE} font-stretch: 150%; {d}: {v}")).unwrap();
            assert_eq!(f.stretch.min, 150.0, "{d}: {v}");
        }
    }
}

#[test]
fn wpt_sign_function_and_calc() {
    // css-fonts/font-face-sign-function.html: font-weight/font-width из calc() с rem.
    let f = face(&format!("{BASE} font-weight: calc(sign(1rem - 1px) * 400); font-width: calc(sign(1rem - 1px) * 100%)")).unwrap();
    assert_eq!((f.weight.min, f.stretch.min), (400.0, 100.0));
    // Границы `font-weight` у calc() не проверяются при разборе, а сбрасывают всё к обычному.
    let f = face(&format!("{BASE} font-stretch: 75%; font-style: italic; font-weight: calc(2000)")).unwrap();
    assert_eq!((f.weight.min, f.stretch.min, f.slope.min), (400.0, 100.0, 0.0));
    // font_face.cc: проверка `from < 1 || to > 1000` идёт до перестановки концов.
    let f = face(&format!("{BASE} font-weight: calc(2000) 500")).unwrap();
    assert_eq!((f.weight.min, f.weight.max), (500.0, 2000.0));
    let f = face(&format!("{BASE} font-weight: 500 calc(0)")).unwrap();
    assert_eq!((f.weight.min, f.weight.max), (0.0, 500.0));
    let f = face(&format!("{BASE} font-stretch: 75%; font-weight: calc(0) 500")).unwrap();
    assert_eq!((f.weight.min, f.weight.max, f.stretch.min), (400.0, 400.0, 100.0));
    let f = face(&format!("{BASE} font-weight: calc(100 + 200) calc(500 * 2)")).unwrap();
    assert_eq!((f.weight.min, f.weight.max), (300.0, 1000.0));
    let f = face(&format!("{BASE} font-stretch: calc(50% + 25%); size-adjust: calc(10% * 3)")).unwrap();
    assert_eq!(f.stretch.min, 75.0);
    assert_eq!(f.size_adjust, Some(30.0));
    // Угол: литерал вне ±90 недопустим, calc() — нет.
    let f = face(&format!("{BASE} font-style: oblique calc(30deg + 1turn)")).unwrap();
    assert_eq!(f.slope.min, 390.0);
    let f = face(&format!("{BASE} font-style: oblique 0.25turn")).unwrap();
    assert_eq!(f.slope.min, 90.0);
    assert!(face(&format!("{BASE} font-style: oblique 91deg; font-style: italic")).unwrap().slope.min == 14.0);
    let f = face(&format!("{BASE} font-feature-settings: 'kern' calc(1 + 1); font-variation-settings: 'wght' calc(0.5 * 3)")).unwrap();
    assert_eq!(f.feature_settings, [("kern".into(), 2)]);
    assert_eq!(f.variation_settings, [("wght".into(), 1.5)]);
}

#[test]
fn calc_with_relative_units_resolved_by_env() {
    // `FontFace::EnsureLengthResolver`: em/rem — размер шрифта корня документа, не 16px.
    let rule = FontFaceRule::parse(
        &format!("{BASE} font-weight: calc(sign(1rem - 1px) * 400); font-stretch: calc(1rem / 1px * 5%); size-adjust: calc(1vw / 1px * 10%); font-feature-settings: 'kern' calc(1ex / 1px)"),
        &CTX,
    )
    .unwrap();
    let f = rule.resolve(&ENV);
    assert_eq!((f.weight.min, f.stretch.min, f.size_adjust), (400.0, 80.0, None));
    assert_eq!(f.feature_settings, [("kern".into(), 8)]);
    let env = FontFaceEnv { root_font_size: 20.0, ex: 10.0, viewport_width: 500.0, ..ENV };
    let f = rule.resolve(&env);
    assert_eq!((f.stretch.min, f.size_adjust), (100.0, Some(50.0)));
    assert_eq!(f.feature_settings, [("kern".into(), 10)]);
}

#[test]
fn font_selection_value_truncates_and_clamps() {
    // `FontSelectionValue(float)`: ClampTo<int16_t>(x * 4) — усечение к нулю и зажим.
    let f = face(&format!("{BASE} font-weight: 400.375 1000; font-stretch: 10000%")).unwrap();
    assert_eq!(f.weight.min, 400.25);
    assert_eq!(f.stretch.min, 8191.75);
    let f = face(&format!("{BASE} font-style: oblique calc(-10.125deg)")).unwrap();
    assert_eq!(f.slope.min, -10.0);
}

#[test]
fn container_units_without_container_use_small_viewport() {
    let rule = FontFaceRule::parse(
        &format!("{BASE} font-weight: calc(1cqw / 1px * 100); font-stretch: calc(1cqh / 1px * 100%); size-adjust: calc(1cqmin / 1px * 100%)"),
        &CTX,
    )
    .unwrap();
    let env = FontFaceEnv { viewport_width: 300.0, viewport_height: 200.0, ..ENV };
    let f = rule.resolve(&env);
    assert_eq!((f.weight.min, f.stretch.min, f.size_adjust), (300.0, 200.0, Some(200.0)));
}

#[test]
fn oblique_limit_is_raw_number() {
    // `IsAngleWithinLimits` сравнивает число в единице записи; градусы — только в resolve.
    assert!(face(&format!("{BASE} font-style: oblique 100grad")).unwrap().slope.min == 0.0);
    let f = face(&format!("{BASE} font-style: oblique 2rad")).unwrap();
    assert_eq!(f.slope.min, 114.5); // 114.59° с шагом 0.25
    let f = face(&format!("{BASE} font-style: oblique 0.3turn")).unwrap();
    assert_eq!(f.slope.min, 108.0);
    assert!(face(&format!("{BASE} font-style: oblique 0deg 100grad; font-style: italic")).unwrap().slope.min == 14.0);
}

#[test]
fn revert_rule_is_css_wide() {
    let off = |f: &str| f == "CSSURLRequestModifiers";
    let ctx_off = Context { enabled: &off, ua_sheet: false, quirks: false };
    assert!(face("font-family: revert-rule; src: url(a.woff2)").is_none());
    assert!(face("font-family: A; src: local(revert-rule)").is_none());
    assert!(face("font-family: Revert-Rule; src: url(a.woff2)").is_none());
    assert!(face("font-family: revert-rule x; src: url(a.woff2)").is_some());
    assert!(FontFaceRule::parse("font-family: revert-rule; src: url(a.woff2)", &ctx_off).is_some());
    assert!(FontFaceRule::parse("font-family: A; src: local(revert-rule)", &ctx_off).is_some());
}

/// `CSSFontFaceRule.cssText` (Blink `CSSFontFaceRule::cssText` → `AsText` набора дескрипторов):
/// имя семейства без кавычек, когда кавычки не нужны (`SerializeFontFamily`), `url()` — строкой,
/// из повторов — последний в порядке последнего вхождения, `font-width` — как `font-stretch`.
#[test]
fn rule_css_text() {
    let text = |b: &str| FontFaceRule::rule_css_text(b, &CTX);
    assert_eq!(text(r#"font-family:"font";src:url("https://")"#), r#"@font-face { font-family: font; src: url("https://"); }"#);
    assert_eq!(text(""), "@font-face { }");
    assert_eq!(text("bogus: 1; font-weight: nope"), "@font-face { }");
    assert_eq!(
        text("src: local(A), url(a.woff2) format(woff2); font-family: B; src: url(b.woff); font-width: 50%"),
        r#"@font-face { font-family: B; src: url("b.woff"); font-stretch: 50%; }"#
    );
}

/// Текст дескрипторов. Источник — съёмка CfT 157.0.8103.78 (`insertRule` → `cssRules[0].cssText`);
/// "" — дескриптор отброшен.
#[test]
fn descriptor_text_matches_chrome() {
    for (name, value, want) in [
        ("font-variant", "normal", "normal"),
        ("font-variant", "small-caps", "small-caps"),
        ("font-variant", "ALL", "all"),
        ("font-variant", "all, normal", ""),
        ("font-variant", "normal, all", ""),
        ("font-variant", "normal, small-caps", "normal, small-caps"),
        ("font-variant", "normal,", "normal"),
        ("font-variant", ", normal", "normal"),
        ("font-variant", "normal,,small-caps", "normal, small-caps"),
        ("font-variant", "normal small-caps", ""),
        ("font-variant", "titling-caps", ""),
        ("font-style", "oblique 0deg", "normal"),
        ("font-style", "oblique 0rad", "normal"),
        ("font-style", "oblique -0deg", "normal"),
        ("font-style", "oblique 0deg 0deg", "normal"),
        ("font-style", "oblique 0deg 10deg", "oblique 0deg 10deg"),
        ("font-style", "oblique calc(0deg)", "oblique calc(0deg)"),
        ("font-style", "oblique 10deg 10deg", "oblique 10deg 10deg"),
        ("font-weight", "500 500", "500 500"),
        ("font-weight", "calc(100.5*3 + 800)", "calc(1101.5)"),
        ("font-stretch", "100% 100%", "100% 100%"),
        ("font-feature-settings", "'abcd' calc(1)", "\"abcd\" calc(1)"),
        ("font-feature-settings", "'abcd' calc(1 + 1)", "\"abcd\" calc(2)"),
        ("font-feature-settings", "'abcd' calc(1.6)", "\"abcd\" calc(1.6)"),
        ("font-feature-settings", "'abcd' sign(1em - 1px)", "\"abcd\" sign(1em - 1px)"),
        ("font-feature-settings", "'abcd' on, 'efgh' off, 'ijkl' 3", "\"abcd\", \"efgh\" 0, \"ijkl\" 3"),
        ("font-feature-settings", "'abcd' -1", "\"abcd\" -1"),
        ("font-variation-settings", "'abcd' calc(1 + 1.5)", "\"abcd\" calc(2.5)"),
        ("font-variation-settings", "'abcd' 1.25, 'efgh' on", "\"abcd\" 1.25, \"efgh\" 1"),
        ("font-variation-settings", "'abcd'", "\"abcd\" 1"),
        ("src", "url(a) format('WOFF2') tech(variations, variations, palettes)", "url(\"a\") format(\"WOFF2\") tech(variations, palettes)"),
        ("src", "local(A  B), local('C')", "local(\"A B\"), local(\"C\")"),
        ("size-adjust", "normal", ""),
        ("size-adjust", "calc(50% + 50%)", "calc(100%)"),
        ("ascent-override", "normal", "normal"),
        ("line-gap-override", "calc(-10%)", "calc(-10%)"),
        ("font-family", "a  b", "\"a b\""),
        ("font-family", "'serif'", "\"serif\""),
    ] {
        let got = FontFaceRule::rule_css_text(&format!("{name}: {value}"), &CTX);
        let want = if want.is_empty() { "@font-face { }".to_owned() } else { format!("@font-face {{ {name}: {want}; }}") };
        assert_eq!(got, want, "{name}: {value}");
    }
}

/// `new FontFace('a', 'url(x)', { variant })` и запись `variant` — та же съёмка CfT 157: `bogus` и
/// пустая строка — SyntaxError.
#[test]
fn variant_descriptor_is_settable() {
    let mut f = FontFaceRule::parse(BASE, &CTX).unwrap();
    let before = f.clone();
    for (v, ok) in [("normal", true), ("all", true), ("normal, small-caps", true), ("bogus", false), ("", false)] {
        assert_eq!(f.set_descriptor("font-variant", v, &CTX), ok, "{v}");
        assert_eq!(FontFaceRule::descriptor_text("font-variant", v, &CTX).is_some(), ok, "{v}");
    }
    assert_eq!(f, before);
}

#[test]
fn tree_counting_is_not_accepted() {
    let f = face(&format!("{BASE} font-weight: 700; font-weight: calc(sibling-index() * 100)")).unwrap();
    assert_eq!(f.weight.min, 700.0);
}
