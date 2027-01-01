//! `@keyframes`: разбор, правка через `keyframes_mut` и согласованность `block`/`prelude`
//! (Blink `css_keyframes_rule.cc`, `css_keyframe_rule.cc`).

use untra_css::{Context, Rule, UnparsedRule, parse_keyframe_declaration_list, parse_stylesheet};

fn off(_: &str) -> bool {
    false
}
const CTX: Context = Context { enabled: &off, ua_sheet: false, quirks: false };

fn rule(src: &str) -> UnparsedRule {
    match parse_stylesheet(src, &CTX).rules.into_iter().next() {
        Some(Rule::Unparsed(u)) => u,
        _ => panic!("не at-правило"),
    }
}

#[test]
fn parse_and_serialize() {
    let u = rule("@keyframes foo { from { color: red } 50%, 75% { color: blue } }");
    let k = u.keyframes().unwrap();
    assert_eq!(k.name(), "foo");
    assert_eq!(k.keyframes().len(), 2);
    assert_eq!(k.keyframes()[0].key_text(), "0%");
    assert_eq!(k.keyframes()[1].key_text(), "50%, 75%");
    assert_eq!(
        k.css_text(&off),
        "@keyframes foo { \n  0% { color: red; }\n  50%, 75% { color: blue; }\n}"
    );
}

#[test]
fn mutation_keeps_block_in_sync() {
    let mut u = rule("@keyframes foo { from { color: red } to { color: blue } }");
    {
        let mut k = u.keyframes_mut().unwrap();
        assert!(k.keyframes_mut()[0].set_key_text("10%"));
        assert!(!k.keyframes_mut()[0].set_key_text("bogus"));
        assert!(k.append_rule("50% { color: green }", &CTX));
        assert!(!k.append_rule("nonsense", &CTX));
        assert!(k.delete_rule("100%"));
        assert!(!k.delete_rule("100%"));
        k.set_name("bar");
    }
    assert_eq!(u.prelude, "bar");
    let b = u.block.as_deref().unwrap();
    assert!(b.contains("10% { color: red; }") && b.contains("50% { color: green; }"), "{b}");
    assert!(!b.contains("100%") && !b.contains("blue"), "{b}");
}

fn kept_names(src: &str) -> Vec<String> {
    parse_stylesheet(src, &CTX)
        .rules
        .iter()
        .filter_map(|r| match r {
            Rule::Unparsed(u) => u.keyframes().map(|k| k.name().to_string()),
            _ => None,
        })
        .collect()
}

/// Ожидания: WPT css/cssom/CSSKeyframesRule.html (порядок, findRule последнего совпавшего,
/// deleteRule без совпадения) и `StyleRuleKeyframes::FindKeyframeIndex`
/// (css_keyframes_rule.cc:81-94, поиск с конца).
#[test]
fn find_append_delete_like_wpt_cssom() {
    let mut u = rule("@keyframes foo { 0% { top: 0px; } 100% { top: 200px; } }");
    {
        let mut k = u.keyframes_mut().unwrap();
        assert!(k.append_rule("50% { top: 100px; }", &CTX));
        assert!(k.append_rule("0% { top: 50px; }", &CTX));
        assert_eq!(k.keyframes().len(), 4);
        assert_eq!(k.keyframes()[2].css_text(&off), "50% { top: 100px; }");
        assert_eq!(k.keyframes()[3].css_text(&off), "0% { top: 50px; }");
        // findRule: последний совпавший; `from` — те же ключи, что `0%`.
        assert_eq!(k.find_keyframe_index("50%"), Some(2));
        assert_eq!(k.find_keyframe_index("0%"), Some(3));
        assert_eq!(k.find_keyframe_index("from"), Some(3));
        assert_eq!(k.find_keyframe_index("70%"), None);
        assert_eq!(k.find_keyframe_index("bogus"), None);
        // deleteRule("100%") и без совпадения ("80%").
        assert!(k.delete_rule("100%"));
        assert!(!k.delete_rule("80%"));
        assert_eq!(k.keyframes().len(), 3);
        // deleteRule("0%") удаляет последний совпавший, первый остаётся.
        assert!(k.delete_rule("0%"));
        assert_eq!(k.keyframes().len(), 2);
        assert_eq!(k.keyframes()[0].css_text(&off), "0% { top: 0px; }");
        assert_eq!(k.keyframes()[1].css_text(&off), "50% { top: 100px; }");
    }
    let b = u.block.as_deref().unwrap();
    assert!(b.contains("0% { top: 0px; }") && b.contains("50% { top: 100px; }"), "{b}");
    assert!(!b.contains("200px") && !b.contains("top: 50px"), "{b}");
}

/// `CSSParser::ParseKeyframeRule`: ровно одно правило кадра, иначе `appendRule` ничего не делает.
#[test]
fn append_rule_rejects_non_keyframe_text() {
    let mut u = rule("@keyframes foo { from { top: 0px } }");
    let mut k = u.keyframes_mut().unwrap();
    for bad in ["nonsense", "50%", "50% { top: 1px } 60% { top: 2px }", "50% { top: 1px } junk", "bogus { top: 1px }", "@media print {}", ""] {
        assert!(!k.append_rule(bad, &CTX), "{bad:?}");
    }
    assert_eq!(k.keyframes().len(), 1);
}

/// `ConsumeKeyframesRule` (css_parser_impl.cc:1555-1573): имя — идентификатор или непустая строка.
/// `IsValidIdentAnimationName` (css_parsing_utils.cc:4568) отвергает `none`, `default`, CSS-wide
/// слова; строки с такими словами допустимы (WPT css-animations/parsing/animation-name-edge-cases.html).
#[test]
fn names_string_and_forbidden() {
    assert_eq!(kept_names("@keyframes \"a b\" { to { top: 1px } }"), ["a b"]);
    assert_eq!(kept_names("@keyframes foo { }"), ["foo"]);
    for bad in ["none", "default", "initial", "inherit", "unset", "revert", "revert-layer", "NONE", "\"\"", "1", "foo bar", "10px"] {
        assert!(kept_names(&format!("@keyframes {bad} {{ to {{ top: 1px }} }}")).is_empty(), "{bad}");
    }
    for ok in ["none", "default", "initial", "inherit", "unset", "revert", "revert-layer", "string"] {
        assert_eq!(kept_names(&format!("@keyframes \"{ok}\" {{ to {{ top: 1px }} }}")), [ok], "{ok}");
    }
    // Недопустимое правило не мешает следующему.
    assert_eq!(kept_names("@keyframes none { to { top: 1px } } @keyframes ok { }"), ["ok"]);
    // cssText: имя через SerializeIdentifier (css_keyframes_rule.cc:179-187), без кавычек.
    let u = rule("@keyframes \"a b\" { }");
    assert_eq!(u.keyframes().unwrap().css_text(&off), "@keyframes a\\ b { \n}");
    let u = rule("@keyframes \"none\" { }");
    assert_eq!(u.keyframes().unwrap().css_text(&off), "@keyframes none { \n}");
}

/// Имя сеттером (`CSSKeyframesRule.name`, css_keyframes_rule.cc:110-117) не проверяется и попадает
/// в `prelude` через `SerializeIdentifier`.
#[test]
fn set_name_updates_prelude() {
    let mut u = rule("@keyframes foo { }");
    u.keyframes_mut().unwrap().set_name("a b");
    assert_eq!(u.keyframes().unwrap().name(), "a b");
    assert_eq!(u.prelude, "a\\ b");
}

/// `ConsumeDeclarationValue` (css_parser_impl.cc, `allow_important_annotation` ложно для
/// `StyleRule::kKeyframe`): объявление с `!important` в кадре отбрасывается целиком; прочие
/// остаются. Запрещённые `animation-*` — WPT keyframes-allowed-properties.html.
#[test]
fn important_and_animation_properties_in_frame() {
    let u = rule(
        "@keyframes foo { from { color: red !important; margin-top: 10px; animation-name: bar; animation-timing-function: ease } }",
    );
    let k = u.keyframes().unwrap();
    let d = k.keyframes()[0].declarations();
    let names: Vec<_> = d.declarations().map(|d| d.property.name()).collect();
    assert_eq!(names, ["margin-top", "animation-timing-function"]);
    assert!(d.declarations().all(|d| !d.important));
}

/// `@-webkit-keyframes`: тот же разбор, `cssText` с префиксом (css_keyframes_rule.cc:179-184).
#[test]
fn webkit_prefixed() {
    let u = rule("@-webkit-keyframes foo { from { top: 0px } }");
    let k = u.keyframes().unwrap();
    assert!(k.is_vendor_prefixed());
    assert_eq!(k.css_text(&off), "@-webkit-keyframes foo { \n  0% { top: 0px; }\n}");
    assert!(!rule("@keyframes foo { }").keyframes().unwrap().is_vendor_prefixed());
}

/// Ключи: `ConsumeKeyframeKeyList` (css_parser_impl.cc:3600-3645) — проценты 0..100, `from`/`to`
/// без учёта регистра, имя диапазона с любым процентом (`ConsumeTimelineRangeNameAndPercent`);
/// WPT keyframe-selectors.html: `-10%` и `120%` недопустимы.
#[test]
fn key_lists_and_timeline_ranges() {
    use untra_css::{RangeName, parse_key_list};
    let text = |s: &str| parse_key_list(s).map(|v| v.len());
    assert_eq!(text("from, 50%, TO"), Some(3));
    assert_eq!(text("-10%"), None);
    assert_eq!(text("120%"), None);
    assert_eq!(text("bogus"), None);
    assert_eq!(text("50%,"), None);
    assert_eq!(text("50% 60%"), None);
    let u = rule(
        "@keyframes foo { entry 10%, exit 60% { top: 1px } COVER 50% { top: 2px } contain 150% { top: 3px } entry-crossing -10% { top: 4px } exit-crossing 0% { top: 5px } }",
    );
    let k = u.keyframes().unwrap();
    let keys: Vec<_> = k.keyframes().iter().map(|f| f.key_text()).collect();
    assert_eq!(keys, ["entry 10%, exit 60%", "cover 50%", "contain 150%", "entry-crossing -10%", "exit-crossing 0%"]);
    assert_eq!(k.keyframes()[0].keys()[0].range, Some(RangeName::Entry));
    assert_eq!(k.keyframes()[0].keys()[1].range, Some(RangeName::Exit));
    assert_eq!(k.keyframes()[1].keys()[0].offset, 0.5);
    // Неверное имя диапазона или имя без процента: кадр отброшен, остальные целы.
    let u = rule("@keyframes foo { bogus 10% { top: 1px } entry { top: 2px } entry 10px { top: 3px } to { top: 4px } }");
    assert_eq!(u.keyframes().unwrap().keyframes().len(), 1);
    let mut u = rule("@keyframes foo { to { top: 4px } }");
    let mut k = u.keyframes_mut().unwrap();
    assert!(k.keyframes_mut()[0].set_key_text("exit 20%"));
    assert_eq!(k.keyframes()[0].key_text(), "exit 20%");
    assert_eq!(k.find_keyframe_index("exit 20%"), Some(0));
    assert_eq!(k.find_keyframe_index("entry 20%"), None);
}

/// `CSSKeyframeRule.style.cssText=`: режим кадра отбрасывает `!important` и свойства, недопустимые
/// в кадре (`IsValidForKeyframe`); обычный разбор их оставляет.
#[test]
fn keyframe_declaration_list_drops_invalid() {
    let text = "animation-duration: 2s; animation-timing-function: ease-in; animation-name: foo; opacity: .3; transition: none";
    let b = parse_keyframe_declaration_list(text, &CTX);
    assert_eq!(b.css_text(&off), "animation-timing-function: ease-in; opacity: 0.3; transition: none;");
    assert_eq!(parse_keyframe_declaration_list("opacity: .6 !important", &CTX).css_text(&off), "");
    let plain = untra_css::parse_declaration_list("opacity: .6 !important; animation-duration: 2s", &CTX);
    assert_eq!(plain.css_text(&off), "animation-duration: 2s; opacity: 0.6 !important;");
}
