//! `border-image`: значения и текст блока против съёмки Chrome 157.0.8103.78 (CfT Linux); текст,
//! который собирает блок, разбирается обратно в те же пять значений — по нему `dom` считает стиль
//! атрибута `style`.

use untra_css::{Context, DeclarationBlock, PropertyId, parse_declaration_list};

fn off(_: &str) -> bool {
    false
}
const CTX: Context = Context { enabled: &off, ua_sheet: false, quirks: false };

fn id(name: &str) -> PropertyId {
    PropertyId::from_name(name).expect(name)
}

/// Блок, записанный по одному объявлению, и его текст после повторного разбора.
fn round_trip(decls: &[(&str, &str)]) {
    let mut block = DeclarationBlock::new();
    for (prop, value) in decls {
        assert!(block.set(id(prop), value, false, &CTX), "{prop}: {value} отклонено");
    }
    let text = block.css_text(&off);
    let again = parse_declaration_list(&text, &CTX);
    for &part in id("border-image").longhands() {
        assert!(block.property_value(part).is_some(), "{decls:?}: нет {}", part.name());
        assert_eq!(again.property_value(part), block.property_value(part), "{decls:?}\n{text}: {}", part.name());
    }
    assert_eq!(again.css_text(&off), text, "{decls:?}");
}

#[test]
fn text_parses_back() {
    for value in [
        "none",
        "url(a.png)",
        "url(a.png) 1",
        "url(a.png) 30% fill",
        "url(a.png) 30 / 10px",
        "url(a.png) 30 / 10px / 5px",
        "url(a.png) 30 / / 5px",
        "url(a.png) 1 2 3 4 fill / 1 2px 3% auto / 1 2px 3 4px round space",
        // Порядок слагаемых — как при записи: иначе деревья `calc()` различны при равном тексте.
        "round 30 / calc(10% + 1px) / 1em url(a.png)",
        "linear-gradient(red, blue) 30 round",
        "30 / 10px",
        "stretch",
    ] {
        round_trip(&[("border-image", value)]);
    }
}

/// `border` сбрасывает все пять частей, и блок пишет их сокращением.
#[test]
fn part_after_border_parses_back() {
    for (part, value) in [
        ("border-image-source", "url(a.png)"),
        ("border-image-slice", "30 fill"),
        ("border-image-width", "7px auto"),
        ("border-image-outset", "2px 1"),
        ("border-image-repeat", "round space"),
    ] {
        round_trip(&[("border", "5px solid red"), (part, value)]);
        round_trip(&[("border", "5px solid red"), ("border-image-source", "url(b.png)"), (part, value)]);
    }
}

/// `fixtures/border_image.tsv`: свойство, значение, `CSS.supports`, заданные значения свойства и его
/// частей, затем вычисленные (их сверяет `page`).
#[test]
fn values_as_chrome() {
    let mut bad = Vec::new();
    for line in include_str!("../fixtures/border_image.tsv").lines() {
        let row: Vec<_> = line.split('\t').collect();
        let parts = if row[0].ends_with("-image") && row[0] != "-webkit-border-image" { id(row[0]).longhands() } else { &[] };
        let want = &row[2..4 + parts.len()];
        let mut b = DeclarationBlock::new();
        let mut got = vec![if b.set(id(row[0]), row[1], false, &CTX) { "1" } else { "0" }.to_string()];
        got.push(b.value(id(row[0]), &off));
        got.extend(parts.iter().map(|&part| b.value(part, &off)));
        if got != want {
            bad.push(format!("{}: {}\n  есть {got:?}\n  надо {want:?}", row[0], row[1]));
        }
    }
    assert!(bad.is_empty(), "{} расхождений:\n{}", bad.len(), bad.join("\n"));
}

/// `fixtures/border_image_scenes.tsv`: где основа (`attr` — атрибут `style`), основа, свойство,
/// значение, прежний источник, атрибут после записи, вычисленные. Где Chrome блок не изменил,
/// атрибут остаётся прежним текстом — это сторона `dom`, её сверяет `page`.
#[test]
fn block_text_as_chrome() {
    let mut bad = Vec::new();
    for line in include_str!("../fixtures/border_image_scenes.tsv").lines() {
        let row: Vec<_> = line.split('\t').collect();
        if row[0] != "attr" || row[5] == row[1] {
            continue;
        }
        let mut b = parse_declaration_list(row[1], &CTX);
        assert!(b.set(id(row[2]), row[3], false, &CTX), "{line}");
        let got = b.css_text(&off);
        if got != row[5] {
            bad.push(format!("{} + {}: {}\n  есть {got}\n  надо {}", row[1], row[2], row[3], row[5]));
        }
    }
    assert!(bad.is_empty(), "{} расхождений:\n{}", bad.len(), bad.join("\n"));
}
