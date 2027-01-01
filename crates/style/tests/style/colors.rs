//! Цвета в `getComputedStyle` против съёмки Linux Chrome 157.0.8103.78 (`--headless --dump-dom`):
//! `data/colors.tsv` — значение, `color` при родителе `rgb(10, 20, 30)`, `background-color` при
//! том же `color` и при `color: rgb(200, 0, 0)`; `data/color_uses.tsv` — градиенты, анимации,
//! `--*`, наследование и прочие цветовые свойства при `color: rgb(200, 0, 0)`.

use super::*;
use untra_style::SelectionColors;

/// Значения, которые `css` отдаёт не так, как Blink, — `style` их не исправит.
const CSS_LIMITS: &[&str] = &[
    // Серые `hsl()` и `hwb()` `css` хранит в sRGB: оттенка исходной записи уже нет.
    "color-mix(in hsl, hsl(120 0% 50%), red)",
    "hsl(from hsl(120 0% 50%) calc(h + 10) 50% l)",
    "hwb(from hwb(120 60% 60%) h 0 0)",
    // `sibling-index()` в цвете `css` не принимает.
    "rgb(calc(sibling-index() * 20) 0 0)",
    "color-mix(in srgb, red calc(sibling-index() * 10%), blue)",
];

/// Свойства, которых `css` ещё не разбирает.
const UNPARSED: &[&str] = &["caret-color", "accent-color"];

/// Нижележащая функция от `currentcolor` в Blink остаётся `InterpolableStyleColor`, и доля
/// `currentcolor` кадра подставляется до перевода в Oklab, а не после; у нас функция — уже цвет.
const DEFERRED_UNDERLYING: (&str, &str, f64) = ("color-mix(in srgb, currentcolor, blue)", "currentcolor", 0.5);

/// Числа — до единицы шестой значащей цифры (`Color` считает в `f32`, порядок сложения в Skia
/// нам не виден), остальной текст — точно.
fn same(a: &str, b: &str) -> bool {
    fn split(s: &str) -> (String, Vec<&str>) {
        let number = |c: char| c.is_ascii_digit() || matches!(c, '.' | '-' | '+');
        let (mut frame, mut nums, mut rest) = (String::new(), Vec::new(), s);
        while let Some(i) = rest.find(|c: char| c.is_ascii_digit() || c == '-') {
            let n = rest[i..].find(|c| !number(c)).unwrap_or(rest.len() - i);
            frame += &rest[..i];
            frame.push('#');
            nums.push(&rest[i..i + n]);
            rest = &rest[i + n..];
        }
        (frame + rest, nums)
    }
    let ((fa, na), (fb, nb)) = (split(a), split(b));
    fa == fb
        && na.len() == nb.len()
        && na.iter().zip(&nb).all(|(x, y)| {
            x == y
                || x.contains('.') | y.contains('.')
                    && x.parse::<f64>().ok().zip(y.parse::<f64>().ok()).is_some_and(|(x, y)| {
                        let unit = 10f64.powf(x.abs().max(y.abs()).max(1e-6).log10().floor() - 5.0);
                        (x - y).abs() <= unit * 1.01
                    })
        })
}

fn check(bad: Vec<String>) {
    assert!(bad.is_empty(), "{} расхождений:\n{}", bad.len(), bad.join("\n"));
}

fn computed(css: &str, idx: u32) -> Arc<ComputedStyle> {
    styles(vec![sheet(Origin::Author, css)]).resolve(&animations::tree(vec![]), idx)
}

#[test]
fn values_as_chrome() {
    let mut bad = Vec::new();
    for line in include_str!("data/colors.tsv").lines() {
        let [value, color, bg, bg_red] = line.split('\t').collect::<Vec<_>>()[..] else { panic!("{line}") };
        let css = format!(
            ".p {{ color: rgb(10, 20, 30) }} .t {{ color: {value}; }} .c {{ color: rgb(10, 20, 30); background-color: {value} }}"
        );
        let mut st = styles(vec![sheet(Origin::Author, &css)]);
        let t = animations::tree(vec![]);
        let red = computed(&format!(".t {{ color: rgb(200, 0, 0); background-color: {value} }}"), 2);
        let limit = CSS_LIMITS.contains(&value);
        for (what, got, want) in [
            ("color", text(&st.resolve(&t, 2), "color"), color),
            ("bg", text(&st.resolve(&t, 3), "background-color"), bg),
            ("bg/red", text(&red, "background-color"), bg_red),
        ] {
            if same(&got, want) == limit {
                bad.push(format!("{value} [{what}]\n    {got}\n    {want}"));
            }
        }
    }
    check(bad);
}

/// `data/filters.tsv` — схема (или `inherit`: значение у родителя), свойство, значение, итог при
/// `color: rgb(1, 2, 3)`, `font-size: 20px` и родителе `rgb(9, 8, 7)`, `10px`.
#[test]
fn filters_as_chrome() {
    let mut bad = Vec::new();
    for line in include_str!("data/filters.tsv").lines() {
        let [scheme, prop, value, want] = line.split('\t').collect::<Vec<_>>()[..] else { panic!("{line}") };
        let (parent, own) = match scheme {
            "inherit" => (format!("{prop}: {value}"), format!("{prop}: inherit")),
            _ => (String::new(), format!("color-scheme: {scheme}; {prop}: {value}")),
        };
        let css = format!(
            ".p {{ color: rgb(9, 8, 7); font-size: 10px; {parent} }} \
             .t {{ color: rgb(1, 2, 3); font-size: 20px; {own} }}"
        );
        let got = text(&computed(&css, 2), prop);
        if !same(&got, want) {
            bad.push(format!("{line}\n    {got}"));
        }
    }
    check(bad);
}

fn uses(kind: &str) -> Vec<Vec<&'static str>> {
    let rows: Vec<Vec<_>> = include_str!("data/color_uses.tsv")
        .lines()
        .map(|l| l.split('\t').collect::<Vec<_>>())
        .filter(|r| r[0] == kind)
        .map(|r| r[1..].to_vec())
        .collect();
    assert!(!rows.is_empty(), "{kind}");
    rows
}

#[test]
fn gradient_stops_as_chrome() {
    let mut bad = Vec::new();
    for r in uses("gradient") {
        let s = computed(&format!(".t {{ color: rgb(200, 0, 0); background-image: {} }}", r[0]), 2);
        let got = text(&s, "background-image");
        if !same(&got, r[1]) {
            bad.push(format!("{}\n    {got}\n    {}", r[0], r[1]));
        }
    }
    check(bad);
}

#[test]
fn other_properties_as_chrome() {
    let mut bad = Vec::new();
    for r in uses("misc").into_iter().filter(|r| r[2] != "-") {
        let with = |c: &str| match r[0] {
            "scrollbar-color" => format!("{c} {c}"),
            "text-shadow" => format!("{c} 1px 2px 3px"),
            _ => c.to_owned(),
        };
        let parsed = PropertyId::from_name(r[0]).is_some_and(|p| untra_css::parse_value(p, &with("red"), &CTX).is_some());
        assert_ne!(parsed, UNPARSED.contains(&r[0]), "{}: список UNPARSED устарел", r[0]);
        if !parsed {
            continue;
        }
        let value = with(r[1]);
        let got = text(&computed(&format!(".t {{ color: rgb(200, 0, 0); {}: {value} }}", r[0]), 2), r[0]);
        if !same(&got, r[2]) {
            bad.push(format!("{}: {value}\n    {got}\n    {}", r[0], r[2]));
        }
    }
    check(bad);
}

/// Тени против съёмки Chrome 157 (`crates/css/tests/fixtures/shadows.tsv`): длины в `px`,
/// пропущенные части, цвет.
#[test]
fn shadows_as_chrome() {
    let mut bad = Vec::new();
    for line in include_str!("../../../css/tests/fixtures/shadows.tsv").lines() {
        let [prop, value, _, want] = line.split('\t').collect::<Vec<_>>()[..] else { panic!("{line}") };
        let css = format!(
            ".p {{ color: rgb(18, 52, 86); font-size: 10px; line-height: 20px }} \
             .t {{ --c: blue; --s: 1px 2px red; {prop}: {value} }}"
        );
        let got = text(&computed(&css, 2), prop);
        if !same(&got, want) {
            bad.push(format!("{prop}: {value}\n    {got}\n    {want}"));
        }
    }
    check(bad);
}

/// Свойства SVG против съёмки Chrome 157 (`crates/css/tests/fixtures/svg.tsv`):
/// отвергнутое значение — начальное.
#[test]
fn svg_as_chrome() {
    let mut bad = Vec::new();
    for line in include_str!("../../../css/tests/fixtures/svg.tsv").lines() {
        let [prop, value, _, want] = line.split('\t').collect::<Vec<_>>()[..] else { panic!("{line}") };
        let css = format!(".t {{ color: rgb(1, 2, 3); font-size: 20px; {prop}: {value} }}");
        let got = text(&computed(&css, 2), prop);
        if got != want {
            bad.push(format!("{prop}: {value}\n    {got}\n    {want}"));
        }
    }
    check(bad);
}

/// Анимация свойств SVG (`data/svg_anim.tsv`, та же съёмка, Web Animations): свойство,
/// кадры, доля, вычисленное. В файле нет пар, чей тип интерполяции ещё не перенесён (SPEC, «Долги»).
#[test]
fn svg_animation_as_chrome() {
    let mut bad = Vec::new();
    for line in include_str!("data/svg_anim.tsv").lines() {
        let [prop, from, to, at, want] = line.split('\t').collect::<Vec<_>>()[..] else { panic!("{line}") };
        let frame = animations::anim(prop, Some(from), Some(to), at.parse().unwrap());
        let got = text(&animations::animated(".t { color: rgb(1, 2, 3); font-size: 20px }", vec![frame]), prop);
        if got != want {
            bad.push(format!("{prop}: {from} -> {to}, {at}\n    {got}\n    {want}"));
        }
    }
    check(bad);
}

/// Начальное значение и наследование (`data/svg_inherit.tsv`, та же съёмка): свойство, значение у
/// родителя, начальное, значение ребёнка, оно же при `inherit`.
#[test]
fn svg_inheritance_as_chrome() {
    let mut bad = Vec::new();
    for line in include_str!("data/svg_inherit.tsv").lines() {
        let [prop, value, initial, kid, forced] = line.split('\t').collect::<Vec<_>>()[..] else { panic!("{line}") };
        let base = ".p { color: rgb(1, 2, 3); font-size: 10px } .t { color: rgb(1, 2, 3); font-size: 20px }";
        for (rule, want) in [
            (String::new(), initial),
            (format!(".p {{ {prop}: {value} }}"), kid),
            (format!(".p {{ {prop}: {value} }} .t {{ {prop}: inherit }}"), forced),
        ] {
            let got = text(&computed(&format!("{base} {rule}"), 2), prop);
            if got != want {
                bad.push(format!("{prop}: {value} [{rule}]\n    {got}\n    {want}"));
            }
        }
    }
    check(bad);
}

/// `currentcolor` тени наследуется словом: цвет — от `color` того, кто наследует; длина — уже в `px`.
#[test]
fn inherited_shadow_takes_own_color() {
    let css = ".p { color: rgb(200, 0, 0); font-size: 20px; text-shadow: 1em 2px; box-shadow: 1px 1px } \
               .t { color: rgb(0, 0, 200); font-size: 10px; box-shadow: inherit }";
    let s = computed(css, 2);
    assert_eq!(text(&s, "text-shadow"), "rgb(0, 0, 200) 20px 2px 0px");
    assert_eq!(text(&s, "box-shadow"), "rgb(0, 0, 200) 1px 1px 0px 0px");
}

#[test]
fn inheritance_as_chrome() {
    let mut bad = Vec::new();
    for r in uses("inherit") {
        let css = format!(
            ".p {{ color: {0}; border-top-color: {0} }} \
             .t {{ background-color: currentcolor; border-top-color: inherit }}",
            r[0]
        );
        let mut st = styles(vec![sheet(Origin::Author, &css)]);
        let t = animations::tree(vec![]);
        let (p, e, k) = (st.resolve(&t, 1), st.resolve(&t, 2), st.resolve(&t, 3));
        let got = [
            text(&p, "color"),
            text(&e, "color"),
            text(&k, "color"),
            text(&e, "background-color"),
            text(&e, "border-top-color"),
        ];
        for (got, want) in got.iter().zip(&r[1..]) {
            if !same(got, want) {
                bad.push(format!("{}\n    {got}\n    {want}", r[0]));
            }
        }
    }
    check(bad);
}

const FRACTIONS: [f64; 4] = [0.0, 0.25, 0.5, 0.9];

#[test]
fn animations_as_chrome() {
    let mut bad = Vec::new();
    for r in uses("anim") {
        for (f, want) in FRACTIONS.iter().zip(&r[3..]) {
            let css = ".p { color: rgb(10, 20, 30); background-color: oklch(0.6 0.1 50) } .t { color: rgb(200, 0, 0) }";
            let s = animations::animated(css, vec![animations::anim(r[0], Some(r[1]), Some(r[2]), *f)]);
            let got = text(&s, r[0]);
            if !same(&got, want) {
                bad.push(format!("{}: {} -> {} @{f}\n    {got}\n    {want}", r[0], r[1], r[2]));
            }
        }
    }
    check(bad);
}

#[test]
fn composition_as_chrome() {
    let mut bad = Vec::new();
    for (name, op) in [("add", Composite::Add), ("accumulate", Composite::Accumulate)] {
        for r in uses(name) {
            for (f, want) in [0.0, 0.5].iter().zip(&r[3..]) {
                let mut a = animations::anim("background-color", Some(r[1]), Some(r[2]), *f);
                (a.from_composite, a.to_composite) = (op, op);
                // Съёмка ставит базу через `style.setProperty` — быстрым разбором, с байтом альфы.
                let mut t = animations::tree(vec![a]);
                t.0[2].style = Some(block(&[("background-color", r[0], false)]));
                let s = styles(vec![sheet(Origin::Author, ".t { color: rgb(200, 0, 0) }")]).resolve(&t, 2);
                let got = text(&s, "background-color");
                if same(&got, want) == ((r[0], r[1], *f) == DEFERRED_UNDERLYING) {
                    bad.push(format!("{name} {}: {} -> {} @{f}\n    {got}\n    {want}", r[0], r[1], r[2]));
                }
            }
        }
    }
    check(bad);
}

/// Зарегистрированное `--*` с синтаксисом `<color>`.
#[test]
fn registered_as_chrome() {
    let mut bad = Vec::new();
    let rules = "@property --c { syntax: \"<color>\"; inherits: false; initial-value: oklch(0.5 0.1 100) } \
                 @property --l { syntax: \"<color>+\"; inherits: false; initial-value: color-mix(in srgb, red, blue) }";
    for r in uses("custom") {
        let css = format!("{rules} .t {{ color: rgb(200, 0, 0); font-size: 10px; --c: {0}; --l: {0} }}", r[0]);
        let s = computed(&css, 2);
        for (name, want) in [("--c", r[1]), ("--l", r[2])] {
            let got = var(&s, name).unwrap_or_default();
            if !same(&got, want) {
                bad.push(format!("{name}: {}\n    {got}\n    {want}", r[0]));
            }
        }
    }
    for r in uses("custom-anim") {
        for (f, want) in FRACTIONS.iter().zip(&r[2..]) {
            let s = animations::animated(
                &format!("{rules} .t {{ color: rgb(200, 0, 0) }}"),
                vec![animations::anim("--c", Some(r[0]), Some(r[1]), *f)],
            );
            let got = var(&s, "--c").unwrap_or_default();
            if !same(&got, want) {
                bad.push(format!("--c: {} -> {} @{f}\n    {got}\n    {want}", r[0], r[1]));
            }
        }
    }
    check(bad);
}

fn selection(h: [f64; 4], t: [f64; 4]) -> SelectionColors {
    let c = |[r, g, b, a]: [f64; 4]| untra_css::Rgba { r, g, b, a };
    SelectionColors { highlight: c(h), text: c(t) }
}

/// `Highlight` и `HighlightText` без цвета: `getComputedStyle` отдаёт слово, фон не рисуется, прочее
/// рисуется цветом текста.
#[test]
fn selection_words_without_colors() {
    let used = |s: &ComputedStyle, p| untra_style::used_color(s, p).map(|c| [c.r, c.g, c.b, c.a].map(f64::round));
    for word in ["highlight", "highlighttext"] {
        let s = computed(&format!(".t {{ color: rgb(200, 0, 0); background-color: {word}; border-top-color: {word} }}"), 2);
        assert_eq!((text(&s, "background-color"), text(&s, "border-top-color")), (word.into(), word.into()));
        assert_eq!(used(&s, PropertyId::BackgroundColor), None);
        assert_eq!(used(&s, PropertyId::BorderTopColor), Some([200.0, 0.0, 0.0, 1.0]));
        let s = computed(&format!(".t {{ color: {word} }}"), 2);
        assert_eq!(text(&s, "color"), word);
        assert_eq!(used(&s, PropertyId::Color), Some([0.0, 0.0, 0.0, 1.0]));
    }
}

/// С цветами слова — цвет в каждом месте, где стоит цвет, и у наследника; светлая схема — светлый.
/// Значения Linux — съёмка Chrome (`system_words.tsv`).
#[test]
fn selection_words_with_colors() {
    let css = "@property --c { syntax: \"<color>\"; inherits: false; initial-value: highlight } \
        .p { color: highlighttext } \
        .t { background-color: Highlight; border-top-color: color-mix(in srgb, highlight, highlight); \
             background-image: linear-gradient(highlight, highlighttext); --c: highlight }";
    let linux = selection([0.0, 65.0, 198.0, 0.8], [255.0, 255.0, 255.0, 1.0]);
    let mut st = styles(vec![sheet(Origin::Author, css)]);
    st.set_selection_colors(linux, selection([1.0, 2.0, 3.0, 1.0], [4.0, 5.0, 6.0, 1.0]));
    // Начальные значения `@property` вычисляет реестр: он собирается с базой документа.
    st.set_document_base("");
    let t = animations::tree(vec![]);
    let (p, e, k) = (st.resolve(&t, 1), st.resolve(&t, 2), st.resolve(&t, 3));
    let [h, w] = ["highlight", "highlighttext"].map(|word| {
        let line = include_str!("data/system_words.tsv").lines().find(|l| l.split('\t').next() == Some(word)).unwrap();
        line.split('\t').nth(1).unwrap()
    });
    assert_eq!([text(&p, "color"), text(&e, "color"), text(&k, "color")], [w; 3]);
    assert_eq!(text(&e, "background-color"), h);
    assert_eq!(text(&e, "background-image"), format!("linear-gradient({h}, {w})"));
    assert_eq!(var(&e, "--c").as_deref(), Some(h));
    assert_eq!(var(&k, "--c").as_deref(), Some(h));
    assert_eq!(text(&e, "border-top-color"), "color(srgb 0 0.254902 0.776471 / 0.8)");
    let bytes = |c: Option<untra_css::Rgba>| c.map(|c| [c.r, c.g, c.b, c.a * 255.0].map(f64::round));
    assert_eq!(bytes(untra_style::used_color(&e, PropertyId::BackgroundColor)), Some([0.0, 65.0, 198.0, 204.0]));
    let attr = |c| bytes(untra_style::paint_color(&Value::Ident(ValueId::Highlight), None, Default::default(), c, None));
    assert_eq!((attr(Some(linux)), attr(None)), (Some([0.0, 65.0, 198.0, 204.0]), None));
}

/// Цвет внутри составного значения: системное слово — по схеме, `currentcolor` — от `current`.
#[test]
fn part_color_takes_the_scheme() {
    let part = |id, current, dark| {
        untra_style::part_color(&Value::Ident(id), current, dark).map(|c| [c.r, c.g, c.b, c.a].map(f64::round))
    };
    let red = untra_css::Rgba { r: 255.0, g: 0.0, b: 0.0, a: 1.0 };
    assert_eq!(part(ValueId::Canvastext, None, false), Some([0.0, 0.0, 0.0, 1.0]));
    assert_eq!(part(ValueId::Canvastext, None, true), Some([255.0, 255.0, 255.0, 1.0]));
    assert_eq!(part(ValueId::Canvas, Some(red), true), Some([18.0, 18.0, 18.0, 1.0]));
    assert_eq!(part(ValueId::Currentcolor, Some(red), true), Some([255.0, 0.0, 0.0, 1.0]));
    assert_eq!((part(ValueId::Currentcolor, None, true), part(ValueId::Inset, Some(red), true)), (None, None));
}

/// Без этих слов цвета выделения не меняют ни стилей, ни числа пересчётов.
#[test]
fn selection_colors_cost_nothing_without_the_words() {
    use untra_style::recalc_count_for_testing as recalcs;
    let t = animations::tree(vec![]);
    let run = |set: bool| {
        let mut st = styles(vec![sheet(Origin::Author, ".p { color: red } .t { background-color: canvas }")]);
        if set {
            st.set_selection_colors(selection([1.0; 4], [2.0; 4]), selection([3.0; 4], [4.0; 4]));
        }
        let n = recalcs();
        let all: Vec<_> = (0..4).map(|i| st.resolve(&t, i)).collect();
        (recalcs() - n, all)
    };
    let ((n, a), (m, b)) = (run(false), run(true));
    assert_eq!(n, m);
    assert!(a.iter().zip(&b).all(|(a, b)| a == b));
}

/// `color` анимируется раньше прочих свойств, каким бы по порядку ни шёл его эффект: `currentcolor`
/// кадра — уже анимированный цвет.
#[test]
fn animated_color_comes_first() {
    let frame = |p: &str, from: &str, to: &str| animations::anim(p, Some(from), Some(to), 0.5);
    let bg = || frame("background-color", "currentcolor", "currentcolor");
    let color = || frame("color", "red", "blue");
    for anims in [vec![bg(), color()], vec![color(), bg()]] {
        let s = animations::animated(".t { color: lime }", anims);
        assert_eq!(text(&s, "color"), "rgb(128, 0, 128)");
        assert_eq!(text(&s, "background-color"), "rgb(128, 0, 128)");
    }
    let s = animations::animated(".t { color: lime }", vec![bg()]);
    assert_eq!(text(&s, "background-color"), "rgb(0, 255, 0)");
}

/// Списки цветов в анимации, съёмка Linux Chrome 157.0.8103.78 при `color: rgb(200, 0, 0)`: свойство
/// (`--s` — `<color>+`, `--h` — `<color>#`), кадры, `getComputedStyle` при долях `FRACTIONS`.
const LISTS: &str = "\
--s | red blue | blue lime | rgb(255, 0, 0) rgb(0, 0, 255) | rgb(191, 0, 64) rgb(0, 64, 191) | rgb(128, 0, 128) rgb(0, 128, 128) | rgb(26, 0, 230) rgb(0, 230, 26)
--h | red, blue | blue, lime | rgb(255, 0, 0), rgb(0, 0, 255) | rgb(191, 0, 64), rgb(0, 64, 191) | rgb(128, 0, 128), rgb(0, 128, 128) | rgb(26, 0, 230), rgb(0, 230, 26)
--s | red currentcolor | blue lime | rgb(255, 0, 0) rgb(200, 0, 0) | rgb(191, 0, 64) rgb(150, 64, 0) | rgb(128, 0, 128) rgb(100, 128, 0) | rgb(26, 0, 230) rgb(20, 230, 0)
--h | red, currentcolor | blue, lime | rgb(255, 0, 0), rgb(200, 0, 0) | rgb(191, 0, 64), rgb(150, 64, 0) | rgb(128, 0, 128), rgb(100, 128, 0) | rgb(26, 0, 230), rgb(20, 230, 0)
--s | currentcolor red | blue currentcolor | rgb(200, 0, 0) rgb(255, 0, 0) | rgb(150, 0, 64) rgb(241, 0, 0) | rgb(100, 0, 128) rgb(228, 0, 0) | rgb(20, 0, 230) rgb(206, 0, 0)
--h | currentcolor, red | blue, currentcolor | rgb(200, 0, 0), rgb(255, 0, 0) | rgb(150, 0, 64), rgb(241, 0, 0) | rgb(100, 0, 128), rgb(228, 0, 0) | rgb(20, 0, 230), rgb(206, 0, 0)
--s | red currentcolor lime | blue oklch(0.7 0.1 200) black | rgb(255, 0, 0) oklab(0.522966 0.187278 0.104815) rgb(0, 255, 0) | rgb(191, 0, 64) oklab(0.567225 0.116966 0.0700607) rgb(0, 191, 0) | rgb(128, 0, 128) oklab(0.611483 0.0466545 0.0353065) rgb(0, 128, 0) | rgb(26, 0, 230) oklab(0.682297 -0.0658445 -0.0203003) rgb(0, 26, 0)
--h | red, currentcolor, lime | blue, oklch(0.7 0.1 200), black | rgb(255, 0, 0), oklab(0.522966 0.187278 0.104815), rgb(0, 255, 0) | rgb(191, 0, 64), oklab(0.567225 0.116966 0.0700607), rgb(0, 191, 0) | rgb(128, 0, 128), oklab(0.611483 0.0466545 0.0353065), rgb(0, 128, 0) | rgb(26, 0, 230), oklab(0.682297 -0.0658445 -0.0203003), rgb(0, 26, 0)
--s | oklch(0.7 0.1 200) red | red blue | oklab(0.7 -0.0939693 -0.034202) rgb(255, 0, 0) | oklab(0.681992 -0.014257 0.00581335) rgb(191, 0, 64) | oklab(0.663983 0.0654552 0.0458287) rgb(128, 0, 128) | oklab(0.63517 0.192995 0.109853) rgb(26, 0, 230)
--h | oklch(0.7 0.1 200), red | red, blue | oklab(0.7 -0.0939693 -0.034202), rgb(255, 0, 0) | oklab(0.681992 -0.014257 0.00581335), rgb(191, 0, 64) | oklab(0.663983 0.0654552 0.0458287), rgb(128, 0, 128) | oklab(0.63517 0.192995 0.109853), rgb(26, 0, 230)
--s | rgb(10 20 30 / 0.5) transparent | currentcolor blue | rgba(10, 20, 30, 0.5) rgba(0, 0, 0, 0) | rgba(86, 12, 18, 0.624) rgba(0, 0, 255, 0.25) | rgba(137, 7, 10, 0.75) rgba(0, 0, 255, 0.5) | rgba(190, 1, 2, 0.95) rgba(0, 0, 255, 0.9)
--h | rgb(10 20 30 / 0.5), transparent | currentcolor, blue | rgba(10, 20, 30, 0.5), rgba(0, 0, 0, 0) | rgba(86, 12, 18, 0.624), rgba(0, 0, 255, 0.25) | rgba(137, 7, 10, 0.75), rgba(0, 0, 255, 0.5) | rgba(190, 1, 2, 0.95), rgba(0, 0, 255, 0.9)
--s | color-mix(in srgb, currentcolor, red) red | blue lime | oklab(0.576065 0.206294 0.115457) rgb(255, 0, 0) | oklab(0.545044 0.146605 0.00871225) rgb(191, 64, 0) | oklab(0.514023 0.0869156 -0.0980327) rgb(128, 128, 0) | oklab(0.46439 -0.00858681 -0.268825) rgb(26, 230, 0)
--h | color-mix(in srgb, currentcolor, red), red | blue, lime | oklab(0.576065 0.206294 0.115457), rgb(255, 0, 0) | oklab(0.545044 0.146605 0.00871225), rgb(191, 64, 0) | oklab(0.514023 0.0869156 -0.0980327), rgb(128, 128, 0) | oklab(0.46439 -0.00858681 -0.268825), rgb(26, 230, 0)
--s | red | blue lime | rgb(255, 0, 0) | rgb(255, 0, 0) | rgb(0, 0, 255) rgb(0, 255, 0) | rgb(0, 0, 255) rgb(0, 255, 0)
--h | red | blue, lime | rgb(255, 0, 0) | rgb(255, 0, 0) | rgb(0, 0, 255), rgb(0, 255, 0) | rgb(0, 0, 255), rgb(0, 255, 0)
--s | Canvas GrayText | currentcolor red | rgb(255, 255, 255) rgb(128, 128, 128) | rgb(241, 191, 191) rgb(160, 96, 96) | rgb(228, 128, 128) rgb(192, 64, 64) | rgb(206, 26, 26) rgb(242, 13, 13)
--h | Canvas, GrayText | currentcolor, red | rgb(255, 255, 255), rgb(128, 128, 128) | rgb(241, 191, 191), rgb(160, 96, 96) | rgb(228, 128, 128), rgb(192, 64, 64) | rgb(206, 26, 26), rgb(242, 13, 13)
";

/// Кадр `--*` читается заново из вычисленного текста `rgba(10, 20, 30, 0.5)`, а запись с запятыми
/// округляет альфу до байта; Blink берёт само значение. То же и у одиночного `<color>`.
const REPARSED_ALPHA: (&str, [f64; 2]) = ("rgb(10 20 30 / 0.5)", [0.25, 0.5]);

#[test]
fn list_animations_as_chrome() {
    let css = "@property --s { syntax: \"<color>+\"; inherits: false; initial-value: red } \
               @property --h { syntax: \"<color>#\"; inherits: false; initial-value: red } \
               .t { color: rgb(200, 0, 0) }";
    let mut bad = Vec::new();
    for line in LISTS.lines() {
        let r: Vec<_> = line.split(" | ").collect();
        assert_eq!(r.len(), 3 + FRACTIONS.len(), "{line}");
        for (f, want) in FRACTIONS.iter().zip(&r[3..]) {
            let s = animations::animated(css, vec![animations::anim(r[0], Some(r[1]), Some(r[2]), *f)]);
            let got = var(&s, r[0]).unwrap_or_default();
            let limit = r[1].starts_with(REPARSED_ALPHA.0) && REPARSED_ALPHA.1.contains(f);
            if same(&got, want) == limit {
                bad.push(format!("{}: {} -> {} @{f}\n    {got}\n    {want}", r[0], r[1], r[2]));
            }
        }
    }
    check(bad);
}

fn theme(n: f64) -> untra_style::ThemeColors {
    let c = |i: f64| untra_css::Rgba { r: n + i, g: 0.0, b: 0.0, a: 1.0 };
    untra_style::ThemeColors { button_face: c(0.0), gray_text: c(1.0), link_text: c(2.0), active_text: c(3.0), visited_text: c(4.0) }
}

/// Цвета темы ОС — у своих слов и слов с тем же источником, по схеме элемента, у наследника и у
/// `@property`; прочие слова обычные. Принудительные цвета (`forced-colors`) ничего не меняют, без
/// `set_theme_colors` цвета обычные.
#[test]
fn theme_words() {
    use ValueId as K;
    let words = [
        (K::Buttonface, 0), (K::Buttonhighlight, 0), (K::Buttonshadow, 0), (K::Threedface, 0), (K::Graytext, 1),
        (K::Linktext, 2), (K::Activetext, 3), (K::Visitedtext, 4),
    ];
    let css = |word: &str, scheme: &str| format!(
        "@property --c {{ syntax: \"<color>\"; inherits: false; initial-value: {word} }} \
         .p {{ color-scheme: {scheme}; color: {word} }} .t {{ background-image: linear-gradient({word}, {word}) }}"
    );
    let t = animations::tree(vec![]);
    let got = |word: &str, scheme: &str, forced: bool, set: bool| {
        let mut st = styles(vec![sheet(Origin::Author, &css(word, scheme))]);
        st.set_media_env(MediaEnv { forced_colors: forced, ..env(800.0, "screen") });
        if set {
            st.set_theme_colors(theme(10.0), theme(20.0));
        }
        st.set_document_base("");
        let s = st.resolve(&t, 2);
        [text(&s, "color"), text(&s, "background-image"), var(&s, "--c").unwrap_or_default()]
    };
    for forced in [false, true] {
        for (id, i) in words {
            for (scheme, base) in [("light", 10), ("dark", 20)] {
                let c = format!("rgb({}, 0, 0)", base + i);
                // Начальное значение `@property` вычисляется без элемента, в светлой схеме.
                let want = [c.clone(), format!("linear-gradient({c}, {c})"), format!("rgb({}, 0, 0)", 10 + i)];
                assert_eq!(got(id.name(), scheme, forced, true), want, "{} {scheme} {forced}", id.name());
            }
        }
        for word in ["buttontext", "canvas", "inactivecaptiontext", "field"] {
            assert_eq!(got(word, "dark", forced, true), got(word, "dark", forced, false), "{word}");
        }
    }
    assert_eq!(got("buttonface", "light", false, false)[0], "rgb(239, 239, 239)");
    assert_eq!(got("linktext", "dark", false, false)[0], "rgb(158, 158, 255)");
}
