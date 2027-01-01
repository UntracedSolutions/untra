//! Строка `syntax`, начальное значение и правило `@property`. Таблицы `VALID`/`INVALID` — из WPT
//! refs/wpt-157/css/css-properties-values-api/register-property-syntax-parsing.html,
//! правила — из at-property-cssom.html и at-property.html там же.

use untra_css::{Context, Rule, Syntax, SyntaxType, parse_stylesheet};

fn stable(f: &str) -> bool {
    matches!(f, "CSSRevertRule")
}
const CTX: Context = Context { enabled: &stable, ua_sheet: false, quirks: false };

/// Принимает ли `registerProperty` такую пару (`ConvertInitial`).
fn accepted(syntax: &str, initial: &str) -> bool {
    Syntax::parse(syntax)
        .and_then(|s| s.parse_value(initial, false, &CTX))
        .is_some_and(|v| v.is_computationally_independent(&CTX))
}

const VALID: &[(&str, &str)] = &[
    ("*", "a"),
    (" * ", "b"),
    ("<length>", "2px"),
    (" <number>", "5"),
    ("<percentage> ", "10%"),
    ("<color>+", "red"),
    (" <length>+ | <percentage>", "2px 8px"),
    (" <length>+ | <color>#", "red, blue"),
    ("<length>|<percentage>|<length-percentage>", "2px"),
    ("<color> | <image> | <url> | <integer> | <angle>", "red"),
    ("<time> | <resolution> | <transform-list> | <custom-ident>", "red"),
    ("\t<color>\n|   foo", "foo"),
    ("*", ":> hello"),
    ("*", "([ brackets ]) { yay (??)}"),
    ("*", "yep 'this is valid too'"),
    ("*", "unmatched opening bracket is valid :("),
    ("*", "\""),
    ("*", "default"),
    ("<length>", "0"),
    ("<length>", "10px /*:)*/"),
    ("<length>", " calc(-2px)"),
    ("<length>", "calc(2px*4 + 10px)"),
    ("<length>", "7.1e-4cm"),
    ("<length>", "calc(7in - 12px)"),
    ("<length>+", "2px 7px calc(8px)"),
    ("<length>#", "2px, 7px, calc(8px)"),
    ("<percentage>", "-9.3e3%"),
    ("<length-percentage>", "-54%"),
    ("<length-percentage>", "0"),
    ("<length-percentage>", "calc(-11px + 10.4%)"),
    ("<length>", "10vmin"),
    ("<percentage> | <length>+", "calc(100vh - 10px) 30px"),
    ("<number>", "-109"),
    ("<number>", "2.3e4"),
    ("<number>", "calc(1 / 2)"),
    ("<integer>", "-109"),
    ("<integer>", "19"),
    ("<integer>", "calc(1)"),
    ("<integer>", "calc(1 + 2)"),
    ("<integer>", "calc(3.1415)"),
    ("<integer>", "calc(3.1415 + 3.1415)"),
    ("<angle>", "10deg"),
    ("<angle>", "20.5rad"),
    ("<angle>", "calc(50grad + 3.14159rad)"),
    ("<time>", "2s"),
    ("<time>", "calc(2s - 9ms)"),
    ("<resolution>", "10dpi"),
    ("<resolution>", "3dPpX"),
    ("<transform-function>", "translateX(2px)"),
    ("<transform-function>|<integer>", "5"),
    ("<transform-function>|<integer>", "scale(2)"),
    ("<transform-function>+", "translateX(2px) rotate(42deg)"),
    ("<transform-list>", "scale(2)"),
    ("<transform-list>", "translateX(2px) rotate(20deg)"),
    ("<string>", "'foo bar'"),
    ("<string>", " 'foo bar' "),
    ("<string>", "'foo bar"),
    ("<string>", "'\"foo\" bar'"),
    ("<string>", "\"bar baz\""),
    ("<string>", "\"bar 'baz'\""),
    ("<string>", "\"bar 'baz'"),
    ("<string>+", "'foo' 'bar'"),
    ("<string>#", "'foo', 'bar'"),
    ("<string>+ | <string>#", "'foo' 'bar'"),
    ("<string>+ | <string>#", " 'foo' 'bar'"),
    ("<string>+ | <string>#", "'foo' \"bar\""),
    ("<string>+ | <string>#", "'foo' \"bar"),
    ("<string># | <string>+", "'foo', 'bar'"),
    ("<string># | <string>+", "'foo', 'bar' "),
    ("<string># | <string>+", "\"foo\", 'bar'"),
    ("<string># | <string>+", "\"foo\", 'bar"),
    ("<color>", "rgb(12, 34, 56)"),
    ("<color>", "lightgoldenrodyellow"),
    ("<image>", "url(a)"),
    ("<image>", "linear-gradient(yellow, blue)"),
    ("<image>", "light-dark(none, none)"),
    ("<url>", "url(a)"),
    ("<color>+", "yellow blue"),
    ("<color>+", "yellow blue "),
    ("<color>+ | <color>", "yellow blue"),
    ("<color> | <color>+", "yellow blue"),
    ("<color># | <color>", "yellow, blue"),
    ("<color> | <color>#", "yellow, blue"),
    ("<color># | <color>+", "yellow blue"),
    ("<color>+ | <color>#", "yellow, blue"),
    ("<color>+ | yellow", "yellow blue"),
    ("yellow", "yellow"),
    ("yellow | <color>+", "yellow blue"),
    ("<color># | yellow", "yellow, blue"),
    ("yellow | <color>#", "yellow, blue"),
    ("<transform-list> | <transform-function> ", "scale(2) rotate(90deg)"),
    ("<transform-function> | <transform-list>", "scale(2) rotate(90deg)"),
    ("<transform-list> | <transform-function>+ ", "scale(2) rotate(90deg)"),
    ("<transform-function>+ | <transform-list>", "scale(2) rotate(90deg)"),
    ("<transform-list> | <transform-function># ", "scale(2) rotate(90deg)"),
    ("<transform-function># | <transform-list>", "scale(2) rotate(90deg)"),
    ("<transform-list> | <transform-function># ", "scale(2), rotate(90deg)"),
    ("<transform-function># | <transform-list>", "scale(2), rotate(90deg)"),
    ("<transform-list>", "scale(2) rotate(90deg) "),
    ("<integer>+ | <percentage>+ | <length>+ ", "1"),
    ("<integer>+ | <percentage>+ | <length>+ ", "1 1"),
    ("<integer>+ | <percentage>+ | <length>+ ", "1%"),
    ("<integer>+ | <percentage>+ | <length>+ ", "1% 1%"),
    ("<integer>+ | <percentage>+ | <length>+ ", "1px"),
    ("<integer>+ | <percentage>+ | <length>+ ", "1px 1px"),
    ("banana", "banana"),
    ("bAnAnA", "bAnAnA"),
    ("ba-na-nya", "ba-na-nya"),
    ("banana", "banan\\61"),
    ("banan\\61", "banana"),
    ("<custom-ident>", "banan\\61"),
    ("big | bigger | BIGGER", "bigger"),
    ("foo+|bar", "foo foo foo"),
    ("banana\t", "banana"),
    ("\nbanana\r\n", "banana"),
    ("ba\x0c\n|\tna\r|nya", "nya"),
    ("null", "null"),
    ("undefined", "undefined"),
    ("array", "array"),
    ("\\1F914", "🤔"),
    ("hmm\\1F914", "hmm🤔"),
    ("\\1F914hmm", "🤔hmm"),
    ("\\1F914 hmm", "🤔hmm"),
    ("\\1F914\\1F914", "🤔🤔"),
];

const INVALID: &[(&str, &str)] = &[
    ("<color>#", "yellow blue"),
    ("banana,nya", "banana"),
    ("<\\6c ength>", "10px"),
    ("<banana>", "banana"),
    ("<Number>", "10"),
    ("<length", "10px"),
    ("<LENGTH>", "10px"),
    ("< length>", "10px"),
    ("<length >", "10px"),
    ("<length> +", "10px"),
    ("<transform-list>+", "scale(2)"),
    ("<transform-list>#", "scale(2)"),
    ("<length>++", "10px"),
    ("<length>##", "10px"),
    ("<length>+#", "10px"),
    ("<length>#+", "10px"),
    ("<length> | *", "10px"),
    ("<length>+", "2px,7px,calc(8px)"),
    ("<length>#", "2px 7px calc(8px)"),
    ("*|banana", "banana"),
    ("|banana", "banana"),
    ("*+", "banana"),
    ("|", "banana"),
    (" |", "banana"),
    ("||", "banana"),
    ("foo bar", "foo bar"),
    ("foo foo foo", "foo foo foo"),
    ("foo § bar", "foo § bar"),
    ("foo \\1F914 bar", "foo \\1F914 bar"),
    ("<length> <number>", "0px 0"),
    ("<length> <length> <length>", "0px 0px 0px"),
    ("<integer>+ | <percentage>+ | <length>+ ", "1 1%"),
    ("<integer>+ | <percentage>+ | <length>+ ", "1% 1"),
    ("<integer>+ | <percentage>+ | <length>+ ", "1px 1"),
    ("<integer>+ | <percentage>+ | <length>+ ", "1 1px"),
    ("<integer>+ | <percentage>+ | <length>+ ", "1px 1%"),
    ("<integer>+ | <percentage>+ | <length>+ ", "1% 1px"),
    ("initial", "initial"),
    ("inherit", "inherit"),
    ("unset", "unset"),
    ("revert", "revert"),
    ("revert-layer", "revert-layer"),
    ("default", "default"),
    ("<length>|initial", "10px"),
    ("<length>|INHERIT", "10px"),
    ("<percentage>|unsEt", "2%"),
    ("<color>|REVert", "red"),
    ("<integer>|deFAUlt", "1"),
    ("*", "initial"),
    ("*", "inherit"),
    ("*", "unset"),
    ("*", "revert"),
    ("*", "revert-layer"),
    ("<custom-ident>", "initial"),
    ("<custom-ident>", "inherit"),
    ("<custom-ident>", "unset"),
    ("<custom-ident>", "revert"),
    ("<custom-ident>", "revert-layer"),
    ("<custom-ident>", "default"),
    ("<custom-ident>+", "foo initial bar"),
    ("<custom-ident>+", "foo inherit bar"),
    ("<custom-ident>+", "foo unset bar"),
    ("<custom-ident>+", "foo revert bar"),
    ("<custom-ident>+", "foo revert-layer bar"),
    ("<custom-ident>+", "foo default bar"),
    ("*", ")"),
    ("*", "([)]"),
    ("*", "whee!"),
    ("*", "\"\n"),
    ("*", "url(moo '')"),
    ("*", "semi;colon"),
    ("*", "var(invalid var ref)"),
    ("*", "var(--foo)"),
    ("banana", "bAnAnA"),
    ("<length>", "var(--moo)"),
    ("<length>", "10"),
    ("<length>", "10%"),
    ("<length>", "calc(5px + 10%)"),
    ("<length>", "10em"),
    ("<length>", "calc(4px + 3em)"),
    ("<length>", "calc(4px + calc(8 * 2em))"),
    ("<length>+", "calc(2ex + 16px)"),
    ("<length>+", "10px calc(20px + 4rem)"),
    ("<length>+", ""),
    ("<length>#", ""),
    ("<length>", "10px;"),
    ("<length-percentage>", "calc(2px + 10% + 7ex)"),
    ("<percentage>", "0"),
    ("<integer>", "1.0"),
    ("<integer>", "1e0"),
    ("<number>|foo", "foo var(--foo, bla)"),
    ("Foo | bar", "foo"),
    ("Foo | bar", "Bar"),
    ("<angle>", "0"),
    ("<angle>", "10%"),
    ("<time>", "2px"),
    ("<resolution>", "10"),
    ("<resolution>", "-5.3dpcm"),
    ("<transform-function>", "scale()"),
    ("<transform-list>", "scale()"),
    ("<transform-list>+", "translateX(2px) rotate(20deg)"),
    ("<color>", "fancy-looking"),
    ("<image>", "banana.png"),
    ("<image>", "none"),
    ("<url>", "banana.png"),
    ("<string>", "foo bar'"),
    ("<string>", "foo bar\""),
    ("<string>", "\"foo\" bar"),
    ("<string>", "'foo' 2px"),
    ("<string>", "foo"),
    ("<string>", "1"),
    ("<string>", "1px"),
    ("<string>", "calc(1 + 2)"),
    ("<string>", "rgb(255, 99, 71)"),
    ("<string>+", "foo 'bar'"),
    ("<string>#", "foo, 'bar'"),
    ("<string># | <string>+", "foo', 'bar'"),
];

/// В WPT допустимы, но Chrome 157 их отвергает: слово синтаксиса у него не начинается с дефиса
/// (`IsNameStartCodePoint` в `ConsumeSyntaxComponent`; проверено `CSS.registerProperty`).
const REJECTED_BY_CHROME: &[(&str, &str)] = &[
    ("--foo", "--foo"),
    ("--foo | <color>", "--foo"),
    ("--foo | <color>", "red"),
    ("--foo+", "--foo --foo"),
    ("--a | --b | --c", "--b"),
];

#[test]
fn wpt_syntax_and_initial_value() {
    let wrong: Vec<_> = VALID
        .iter()
        .filter(|(s, v)| !accepted(s, v))
        .chain(INVALID.iter().chain(REJECTED_BY_CHROME).filter(|(s, v)| accepted(s, v)))
        .collect();
    assert!(wrong.is_empty(), "{wrong:?}");
}

#[test]
fn independence_of_nested_lengths() {
    // `CSSFunctionValue` — список: длины в аргументах учитываются; в градиенте — нет.
    assert!(!accepted("<transform-function>", "translateX(1em)"));
    assert!(!accepted("<transform-list>", "scale(2) translateX(calc(1px + 1rem))"));
    assert!(!accepted("<length>", "1cqw"));
    assert!(!accepted("<length>", "1lh"));
    assert!(accepted("<image>", "linear-gradient(red 1em, blue)"));
    assert!(accepted("<length>", "calc(1dvh + 1in)"));
}

#[test]
fn value_keeps_matched_component() {
    let syntax = Syntax::parse("tomato | <color># | <length>").unwrap();
    let ty = |v: &str| syntax.parse_value(v, false, &CTX).map(|v| v.ty);
    assert_eq!(ty("tomato"), Some(SyntaxType::Ident("tomato".into())));
    assert_eq!(ty("tomato, red"), Some(SyntaxType::Color));
    assert_eq!(ty("2em"), Some(SyntaxType::Length));
    assert_eq!(ty("2em 3em"), None);
    let url = Syntax::parse("<url>").unwrap();
    assert!(url.parse_value("url(a)", false, &CTX).is_some());
    assert!(url.parse_value("url(a)", true, &CTX).is_none());
}

fn rules(css: &str) -> Vec<String> {
    parse_stylesheet(css, &CTX)
        .rules
        .iter()
        .filter_map(|r| match r {
            Rule::Unparsed(u) => u.property().map(|p| p.css_text()),
            _ => None,
        })
        .collect()
}

#[test]
fn at_property_rules() {
    let one = |css: &str| rules(css).pop();
    assert_eq!(
        one("@property --valid-reverse { initial-value: 0px; inherits: true; syntax: \"<length>\"; }").as_deref(),
        Some("@property --valid-reverse { syntax: \"<length>\"; inherits: true; initial-value: 0px; }")
    );
    assert_eq!(
        one("@property --valid-whitespace { syntax: \" <color># \"; inherits: false; initial-value: red, blue; }")
            .as_deref(),
        Some("@property --valid-whitespace { syntax: \" <color># \"; inherits: false; initial-value: red, blue; }")
    );
    assert_eq!(
        one("@property --tab\\9 tab { syntax: \"*\"; inherits: true; }").as_deref(),
        Some("@property --tab\\9 tab { syntax: \"*\"; inherits: true; }")
    );
    assert_eq!(
        one("@property --e { syntax: \"I\\\\ dent|none\"; inherits: false; initial-value: I\\ dent; }").as_deref(),
        Some("@property --e { syntax: \"I\\\\ dent|none\"; inherits: false; initial-value: I\\ dent; }")
    );
    // Последний верный дескриптор; неверный не отменяет предыдущий.
    assert_eq!(
        one("@property --x { syntax: \"<length>\"; syntax: \"<nope>\"; inherits: true; inherits: maybe; \
             initial-value: 1px; initial-value: 2px; initial-value: 3px !important; foo: bar }")
            .as_deref(),
        Some("@property --x { syntax: \"<length>\"; inherits: true; initial-value: 2px; }")
    );
}

#[test]
fn invalid_at_property_rules_are_dropped() {
    for css in [
        "@property --x { }",
        "@property --x { inherits: false; initial-value: red; }",
        "@property --x { syntax: \"<color> | none\"; initial-value: red; }",
        "@property --x { syntax: \"<color> | none\"; inherits: false; }",
        "@property --x { syntax: \"<length>\"; inherits: false; initial-value: 1em; }",
        "@property --x { syntax: \"<length>\"; inherits: false; initial-value: red; }",
        "@property --x { syntax: <length>; inherits: false; initial-value: 1px; }",
        "@property x { syntax: \"*\"; inherits: false; }",
        "@property -- { syntax: \"*\"; inherits: false; }",
        "@property --x, --y { syntax: \"*\"; inherits: false; }",
    ] {
        assert_eq!(parse_stylesheet(css, &CTX).rules.len(), 0, "{css}");
        // Следующее правило не задето.
        assert_eq!(parse_stylesheet(&format!("{css} a {{ color: red }}"), &CTX).rules.len(), 1, "{css}");
    }
}

/// Значение математической функции может зависеть от окна и при разборе быть неизвестным
/// (`sign()` с `vh`); `em` — зависимость от элемента. Снято Chrome 157
/// (`CSS.registerProperty`).
#[test]
fn math_with_unknown_value_is_independent_in_every_numeric_type() {
    let off = |_: &str| false;
    let ctx = Context { enabled: &off, ua_sheet: false, quirks: false };
    for (syntax, unit) in [
        ("<length>", "px"),
        ("<number>", ""),
        ("<integer>", ""),
        ("<percentage>", "%"),
        ("<length-percentage>", "px"),
        ("<angle>", "deg"),
        ("<time>", "s"),
        ("<resolution>", "dppx"),
    ] {
        let parsed = Syntax::parse(syntax).unwrap();
        let independent = |value: &str| {
            let value = value.replace('#', unit);
            parsed
                .parse_value(&value, false, &ctx)
                .is_some_and(|v| v.is_computationally_independent(&ctx))
        };
        for value in [
            "calc(15# + (sign(100vh - 10px) * 5#))",
            "abs(sign(100vh - 10px) * 5#)",
            "round(calc(sign(100vh - 1px) * 7#), 2#)",
            "min(9#, sign(100vw - 1px) * 5#)",
            "max(1#, sign(100vh - 1px) * 5#)",
            "clamp(1#, sign(100vh - 1px) * 5#, 9#)",
            "mod(sign(100vh - 1px) * 7#, 2#)",
            "hypot(sign(100vh - 1px) * 3#, 4#)",
        ] {
            assert!(independent(value), "{syntax}: {value}");
        }
        assert!(!independent("calc(5# * sign(1em))"), "{syntax}");
    }
}
