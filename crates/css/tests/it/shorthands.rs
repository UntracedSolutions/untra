//! Сокращения `src/parse/shorthands.rs`: `fixtures/shorthands.tsv` снят с Chrome 157.0.8103.78
//! (CfT Linux), `fixtures/shorthand_blocks.tsv` — с него же.

use untra_css::{Context, DeclarationBlock, Initial, PropertyId, parse_declaration_list};

fn off(_: &str) -> bool {
    false
}
fn trigger(flag: &str) -> bool {
    flag == "TimelineTrigger"
}
const CTX: Context = Context { enabled: &trigger, ua_sheet: false, quirks: false };

fn id(name: &str) -> PropertyId {
    PropertyId::from_name(name).unwrap_or_else(|| panic!("нет свойства {name}"))
}

fn text(block: &DeclarationBlock, prop: &str) -> String {
    block.value(id(prop), &trigger)
}

/// Текст части; `initial` — начальным значением: `text-wrap: stable wrap` Chrome пишет как `stable`,
/// и `wrap` при повторном разборе становится `initial`.
fn part_text(block: &DeclarationBlock, part: PropertyId) -> String {
    match (block.value(part, &trigger), part.initial()) {
        (t, Some(Initial::Keyword(k))) if t == "initial" => k.to_string(),
        (t, _) => t,
    }
}

fn css_text(source: &str) -> String {
    parse_declaration_list(source, &CTX).css_text(&trigger)
}

/// Части, пропущенные в сокращении. По исходнику Blink 157, с браузера не снято
/// (`shorthands_custom.cc`: `BorderInlineStart::ParseShorthand`, `BorderLeft::ParseShorthand`,
/// `WhiteSpace::ParseShorthand`; `style_property_serializer.cc`: `GetShorthandValue`).
#[test]
fn omitted_parts() {
    for (prop, value, want, parts) in [
        ("border-inline-start", "1px solid", "1px solid", ["1px", "solid", "initial"]),
        ("border-inline-end", "none", "none", ["initial", "none", "initial"]),
        ("border-block-start", "red", "red", ["initial", "initial", "red"]),
        ("border-block-end", "medium none currentcolor", "medium none currentcolor", ["medium", "none", "currentcolor"]),
        ("border-left", "1px solid", "1px solid", ["1px", "solid", "currentcolor"]),
    ] {
        let mut block = DeclarationBlock::new();
        assert!(block.set(id(prop), value, false, &CTX), "{prop}: {value}");
        assert_eq!(text(&block, prop), want, "{prop}: {value}");
        assert_eq!(block.css_text(&trigger), format!("{prop}: {want};"));
        for (suffix, want) in ["width", "style", "color"].into_iter().zip(parts) {
            assert_eq!(text(&block, &format!("{prop}-{suffix}")), want, "{prop}: {value} — {suffix}");
        }
    }
    for (value, collapse, wrap) in [
        ("preserve", "preserve", "initial"),
        ("wrap", "initial", "wrap"),
        ("nowrap", "collapse", "nowrap"),
        ("preserve nowrap", "preserve", "nowrap"),
    ] {
        let block = parse_declaration_list(&format!("white-space: {value}"), &CTX);
        assert_eq!(text(&block, "white-space-collapse"), collapse, "{value}");
        assert_eq!(text(&block, "text-wrap-mode"), wrap, "{value}");
    }
}

/// Запятые между частями рамки: `ConsumeBorderShorthand` их пропускает, жадный разбор сторон —
/// нет. По исходнику Blink 157, с браузера не снято.
#[test]
fn border_commas() {
    for prop in ["border", "border-block", "border-inline"] {
        for (value, want) in [
            ("1px, solid, red", "1px solid red"),
            ("1px solid, red", "1px solid red"),
            ("1px solid,", "1px solid"),
        ] {
            assert_eq!(css_text(&format!("{prop}: {value}")), format!("{prop}: {want};"), "{value}");
        }
        for value in [", 1px solid", "1px,, solid", "1px, solid, red, blue"] {
            assert_eq!(css_text(&format!("{prop}: {value}")), "", "{prop}: {value}");
        }
    }
    for prop in ["border-top", "border-inline-start", "outline"] {
        assert_eq!(css_text(&format!("{prop}: 1px, solid")), "", "{prop}");
    }
}

#[test]
fn match_chrome() {
    let mut bad = Vec::new();
    let mut rows = 0;
    for line in include_str!("../fixtures/shorthands.tsv").lines().filter(|l| !l.starts_with('#')) {
        rows += 1;
        let cols: Vec<&str> = line.split('\t').collect();
        let (prop, value, accepted) = (cols[0], cols[1], cols[2] == "1");
        let mut block = DeclarationBlock::new();
        if block.set(id(prop), value, false, &CTX) != accepted {
            bad.push(format!("{prop}: {value} — принято {}, у Chrome {accepted}", !accepted));
            continue;
        }
        let parts = id(prop).longhands();
        assert_eq!(cols.len(), 4 + parts.len(), "{line}");
        let names = std::iter::once(prop).chain(parts.iter().map(|l| l.name()));
        for (name, want) in names.zip(&cols[3..]) {
            let got = text(&block, name);
            if got != *want {
                bad.push(format!("{prop}: {value} — {name} `{got}`, у Chrome `{want}`"));
            }
        }
        // Текст сокращения разбирается обратно в те же части (`-webkit-column-break-*` пуст всегда).
        if accepted && !cols[3].is_empty() {
            let mut again = DeclarationBlock::new();
            assert!(again.set(id(prop), cols[3], false, &CTX), "{prop}: {}", cols[3]);
            for &l in parts {
                let (first, second) = (part_text(&block, l), part_text(&again, l));
                if first != second {
                    bad.push(format!("{prop}: {value} — {} `{first}`, после `{}` `{second}`", l.name(), cols[3]));
                }
            }
        }
    }
    assert!(rows > 400, "{rows}");
    assert!(bad.is_empty(), "{} расхождений:\n{}", bad.len(), bad.join("\n"));
}

/// Текст блока, значения, важность, порядок и удаление — `fixtures/shorthand_blocks.tsv`.
#[test]
fn blocks_match_chrome() {
    let mut bad = Vec::new();
    let mut rows = 0;
    for line in include_str!("../fixtures/shorthand_blocks.tsv").lines().filter(|l| !l.starts_with('#')) {
        rows += 1;
        let cols: Vec<&str> = line.split('\t').collect();
        let (mut block, prop) = match cols[0] {
            "set" => {
                let mut block = DeclarationBlock::new();
                // Пустая строка у `setProperty` — удаление, до разбора не доходит.
                if !cols[2].is_empty() {
                    block.set(id(cols[1]), cols[2], false, &CTX);
                }
                (block, cols[1])
            }
            "css" => (parse_declaration_list(cols[1], &CTX), cols[2]),
            kind => panic!("вид {kind}"),
        };
        let mut check = |what: &str, got: String, want: &str| {
            if got != want {
                bad.push(format!("{} | {} — {what} `{got}`, у Chrome `{want}`", cols[1], cols[2]));
            }
        };
        check("cssText", block.css_text(&trigger), cols[3]);
        check(prop, text(&block, prop), cols[4]);
        check("важность", if block.important(id(prop)) { "important" } else { "" }.into(), cols[5]);
        for part in &cols[6..] {
            let (name, want) = part.split_once('=').expect(line);
            let got = match name {
                "items" => block.declarations().map(|d| d.property.name()).collect::<Vec<_>>().join(","),
                "after" => {
                    block.remove(id(prop));
                    block.css_text(&trigger)
                }
                _ => text(&block, name),
            };
            check(name, got, want);
        }
    }
    assert!(rows > 100, "{rows}");
    assert!(bad.is_empty(), "{} расхождений:\n{}", bad.len(), bad.join("\n"));
}

/// Не снято: ожидание по `AllowInitialInShorthand`, `WhiteSpaceValue` и `GetShorthandValueForColumns`
/// (style_property_serializer.cc:488, 3422, 2713).
#[test]
fn initial_part_by_blink_source() {
    for (source, prop, value, want) in [
        ("white-space: nowrap; text-wrap: balance", "white-space", "normal", "white-space: normal; text-wrap-style: balance;"),
        ("white-space: pre; text-wrap: balance", "white-space", "pre-wrap", "white-space: pre-wrap; text-wrap-style: balance;"),
        ("columns: 10px 2; column-width: initial", "columns", "initial 2", "columns: initial 2;"),
    ] {
        let block = parse_declaration_list(source, &CTX);
        assert_eq!(text(&block, prop), value, "{source}");
        assert_eq!(block.css_text(&trigger), want, "{source}");
    }
}

/// `timeline-trigger*` без своего признака не существует.
#[test]
fn trigger_needs_its_flag() {
    let ctx = Context { enabled: &off, ..CTX };
    assert_eq!(parse_declaration_list("timeline-trigger: --a", &ctx).css_text(&off), "");
    assert_eq!(css_text("timeline-trigger: --a"), "timeline-trigger: --a;");
}
