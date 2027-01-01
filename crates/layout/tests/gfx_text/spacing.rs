//! `letter-spacing`, `word-spacing`, `tab-size` и `text-indent`: размеры, разрывы строк и места
//! текста. Ожидания — поведение Blink (файлы и строки — у функций `text.rs` и `inline.rs`).

use untra_css::{Sep, Unit, Value, ValueId};
use untra_layout::{FontMetrics, ScrollState, text_spacing};
use untra_style::ComputedStyle;

use super::*;

/// Знак — 10 px плюс `letter-spacing`, пробел — ещё `word-spacing`; строка — 20 px.
struct Spaced;

impl Spaced {
    fn px(style: &ComputedStyle, prop: PropertyId) -> f32 {
        match style.get(prop) {
            Some(Value::Numeric(n, Unit::Length("px"))) => *n as f32,
            _ => 0.0,
        }
    }
}

impl TextMeasure for Spaced {
    fn width(&self, text: &str, style: &ComputedStyle) -> LayoutUnit {
        let (letter, word) = (Self::px(style, PropertyId::LetterSpacing), Self::px(style, PropertyId::WordSpacing));
        let spaces = text.matches(' ').count() as f32;
        px((10.0 + letter) * text.chars().count() as f32 + word * spaces)
    }
    fn metrics(&self, _: &ComputedStyle) -> FontMetrics {
        FontMetrics { ascent: px(16.0), descent: px(4.0), line_spacing: px(20.0) }
    }
}

fn doc() -> (Tree, u32) {
    let mut t = Tree::new("display: block");
    let body = t.el(0, "body", "display: block; margin: 0");
    (t, body)
}

/// Строки текстового узла `id`: левый край, верх и ширина в px.
fn lines(l: &Layout, id: u32) -> Vec<[f32; 3]> {
    l.text_rects(&ScrollState::default(), id)
        .iter()
        .map(|r| [r.offset.left.to_f32(), r.offset.top.to_f32(), r.size.width.to_f32()])
        .collect()
}

/// Строки текста `text` в блоке со стилем `css` (отступов нет).
fn text_lines(css: &str, text: &'static str) -> Vec<[f32; 3]> {
    let (mut t, body) = doc();
    let d = t.el(body, "div", &format!("display: block; {css}"));
    t.add_text(d, text);
    lines(&run(&t, &Spaced), 0)
}

fn len(v: f64) -> Value {
    Value::Numeric(v, Unit::Length("px"))
}

/// Значение `text-indent`.
fn indent(length: Value, flags: &[ValueId]) -> Value {
    if flags.is_empty() {
        return length;
    }
    let flags = flags.iter().map(|&f| Value::Ident(f));
    Value::List(Sep::Space, std::iter::once(length).chain(flags).collect())
}

/// Блок со стилем `css` и отступом `value`, в нём `text`; строки текста.
fn indented(css: &str, value: Value, text: &'static str) -> Vec<[f32; 3]> {
    let (mut t, body) = doc();
    let d = t.el(body, "div", &format!("display: block; {css}"));
    t.nodes[d as usize].style.set_value(PropertyId::TextIndent, value);
    t.add_text(d, text);
    lines(&run(&t, &Spaced), 0)
}

/// Интервал — после каждого знака, и после последнего; `word-spacing` — на пробеле.
#[test]
fn spacing_widens_text() {
    assert_eq!(text_lines("letter-spacing: 2px", "abc"), [[0.0, 0.0, 36.0]]);
    assert_eq!(text_lines("word-spacing: 5px", "a b"), [[0.0, 0.0, 35.0]]);
    assert_eq!(text_lines("letter-spacing: 2px; word-spacing: 5px", "a b c"), [[0.0, 0.0, 70.0]]);
}

/// Процент и `calc()` — от размера шрифта; интервал наследуется вычисленным значением.
#[test]
fn spacing_percent_is_of_font_size() {
    let m = gfx();
    let (mut t, body) = doc();
    let plain = t.el(body, "span", "display: inline; font-size: 20px");
    let wide = t.el(body, "span", "display: inline; font-size: 20px; letter-spacing: 10%");
    let calc = t.el(body, "span", "display: inline; font-size: 20px; letter-spacing: calc(10% + 1px)");
    for s in [plain, wide, calc] {
        t.add_text(s, "abcd");
    }
    let l = run(&t, &m);
    let w = |e| l.border_box(e).unwrap().size.width.to_f32();
    assert!((w(wide) - w(plain) - 8.0).abs() < 0.05, "{} {}", w(wide), w(plain));
    assert!((w(calc) - w(plain) - 12.0).abs() < 0.05, "{} {}", w(calc), w(plain));
}

/// Ширины прохода раскладки различают интервалы при том же шрифте и тексте.
#[test]
fn pass_widths_differ_by_spacing() {
    let m = gfx();
    let (mut t, body) = doc();
    let css = ["", "letter-spacing: 3px", "word-spacing: 7px", "letter-spacing: -1px"];
    let spans = css.map(|c| t.el(body, "div", &format!("display: block; float: left; {c}")));
    for s in spans {
        t.add_text(s, "ab cd");
    }
    let l = run(&t, &m);
    let w = spans.map(|e| l.border_box(e).unwrap().size.width.to_f32());
    for (got, by) in [(w[1], 15.0), (w[2], 7.0), (w[3], -5.0)] {
        assert!((got - w[0] - by).abs() < 0.05, "{w:?}");
    }
}

/// Ширина текстового элемента строки обрезается до нуля целиком: отрицательное слово вычитается
/// из соседних, а не считается нулём.
#[test]
fn negative_spacing_clamps_whole_item() {
    assert_eq!(text_lines("letter-spacing: -12px", "abc"), [[0.0, 0.0, 0.0]]);
    assert_eq!(text_lines("letter-spacing: -12px; word-spacing: 30px", "aaa b"), [[0.0, 0.0, 20.0]]);
}

/// Концы строк со знаками шириной меньше нуля после атомарного бокса, другого текста и пробелов.
/// Ожидания сняты с Chrome 157 при знаке в 10 px.
#[test]
fn negative_spacing_ends_lines() {
    // Верх строк последнего текста: сперва бокс 30 px или текст `before`, затем `text`.
    let tops = |css: &str, before: Option<&'static str>, inner: &str, text: &'static str| -> Vec<f32> {
        let (mut t, body) = doc();
        let d = t.el(body, "div", &format!("display: block; {css}"));
        match before {
            Some(s) => {
                let b = t.el(d, "b", "display: inline; letter-spacing: 0px");
                t.add_text(b, s);
            }
            None => {
                t.el(d, "i", "display: inline-block; width: 30px; height: 5px");
            }
        }
        let b = t.el(d, "b", &format!("display: inline; {inner}"));
        t.add_text(b, text);
        lines(&run(&t, &Spaced), u32::from(before.is_some())).iter().map(|r| r[1]).collect()
    };
    let narrow = "width: 0px; letter-spacing: -12px";
    let word = "width: 0px; letter-spacing: -12px; overflow-wrap: break-word";
    assert_eq!(tops(narrow, None, "", " ab cd e"), [20.0, 40.0, 60.0]);
    assert_eq!(tops(word, None, "", " ab cd"), [20.0, 40.0, 60.0, 80.0]);
    let spaces = "width: 0px; letter-spacing: -12px; white-space: break-spaces";
    assert!(tops(spaces, None, "", " ab cd e").iter().all(|&y| y == 20.0));
    assert_eq!(tops(narrow, Some("abc"), "", " ab cd"), [0.0]);
    assert_eq!(tops(word, Some("a"), "", " cd ef"), [20.0, 40.0, 60.0, 80.0]);
    assert_eq!(tops("width: 38px; word-spacing: -15px", Some("abcd "), "letter-spacing: -12px", "ef"), [0.0]);
}

/// Пробел в самом начале строчного контекста `word-spacing` не получает, если корень пробелы не
/// сохраняет.
#[test]
fn first_preserved_space_has_no_word_spacing() {
    let width = |root: &str| {
        let (mut t, body) = doc();
        let d = t.el(body, "div", &format!("display: block; word-spacing: 5px; {root}"));
        let s = t.el(d, "span", "display: inline; white-space: pre");
        t.add_text(s, " a b");
        run(&t, &Spaced).border_box(s).unwrap().size.width.to_f32()
    };
    assert_eq!(width(""), 45.0);
    assert_eq!(width("white-space: pre"), 50.0);
}

/// Интервалы входят в min-content, max-content и решают, где кончится строка.
#[test]
fn spacing_moves_breaks_and_intrinsic_sizes() {
    let (mut t, body) = doc();
    let min = t.el(body, "div", "display: block; width: min-content; letter-spacing: 2px");
    t.add_text(min, "abc de");
    let max = t.el(body, "div", "display: block; width: max-content; letter-spacing: 2px");
    t.add_text(max, "abc de");
    let l = run(&t, &Spaced);
    assert_eq!(l.border_box(min).unwrap().size.width, px(36.0));
    assert_eq!(l.border_box(max).unwrap().size.width, px(72.0));
    assert_eq!(text_lines("width: 60px", "abc de"), [[0.0, 0.0, 60.0]]);
    assert_eq!(text_lines("width: 60px; letter-spacing: 2px", "abc de"), [[0.0, 0.0, 36.0], [0.0, 20.0, 24.0]]);
}

/// Дефис мягкого переноса — без интервалов.
#[test]
fn hyphen_has_no_spacing() {
    let rows = text_lines("width: 40px; letter-spacing: 5px", "ab\u{AD}cd");
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(rows[0][2], 40.0);
}

/// `tab-size` — число пробелов с интервалами корня контекста или длина; табуляция — до позиции,
/// кратной ему.
#[test]
fn tab_size_and_spacing() {
    let after = |css: &str, tab: Option<Value>, text: &'static str| {
        let (mut t, body) = doc();
        let d = t.el(body, "div", &format!("display: block; white-space: pre; {css}"));
        if let Some(v) = tab {
            t.nodes[d as usize].style.set_value(PropertyId::TabSize, v);
        }
        t.add_text(d, text);
        let s = t.el(d, "span", "display: inline");
        t.add_text(s, "x");
        lines(&run(&t, &Spaced), 1)[0][0]
    };
    let n = |v| Some(Value::Numeric(v, Unit::Number));
    assert_eq!(after("", None, "a\t"), 80.0);
    assert_eq!(after("", n(4.0), "a\t"), 40.0);
    assert_eq!(after("letter-spacing: 1px; word-spacing: 2px", n(4.0), "a\t"), 52.0);
    assert_eq!(after("", Some(len(25.0)), "a\t"), 25.0);
    assert_eq!(after("letter-spacing: 3px", n(0.0), "a\t"), 16.0);
    assert_eq!(after("", n(4.0), "a\t\t"), 80.0);
}

/// Отступ первой строки; процент — от ширины блока; в ширину строки отступ входит.
#[test]
fn indent_shifts_first_line() {
    assert_eq!(indented("width: 100px", len(30.0), "abcd abcde ab"), [
        [30.0, 0.0, 40.0],
        [0.0, 20.0, 80.0]
    ]);
    assert_eq!(indented("width: 100px", len(70.0), "abcd ab"), [[70.0, 0.0, 40.0], [0.0, 20.0, 20.0]]);
    assert_eq!(indented("width: 200px", Value::Numeric(25.0, Unit::Percent), "ab"), [[50.0, 0.0, 20.0]]);
    assert_eq!(indented("width: 200px", len(-15.0), "ab"), [[-15.0, 0.0, 20.0]]);
    assert_eq!(indented("width: 100px; text-align: right", len(30.0), "ab"), [[80.0, 0.0, 20.0]]);
}

/// Справа налево отступ сужает строку, но начала не сдвигает (inline_layout_algorithm.cc:481).
#[test]
fn indent_in_rtl() {
    assert_eq!(indented("width: 100px; direction: rtl", len(30.0), "\u{5D0}\u{5D1}"), [[50.0, 0.0, 20.0]]);
}

/// `hanging` — все строки, кроме первой; `each-line` — и после принудительного разрыва.
#[test]
fn indent_keywords() {
    use ValueId::{EachLine, Hanging};
    let left = |flags: &[ValueId]| -> Vec<f32> {
        let rows = indented("width: 60px; white-space: pre-line", indent(len(10.0), flags), "aaaa bbbb\ncccc dddd");
        rows.iter().map(|r| r[0]).collect()
    };
    assert_eq!(left(&[]), [10.0, 0.0, 0.0, 0.0]);
    assert_eq!(left(&[EachLine]), [10.0, 0.0, 10.0, 0.0]);
    assert_eq!(left(&[Hanging]), [0.0, 10.0, 10.0, 10.0]);
    assert_eq!(left(&[Hanging, EachLine]), [0.0, 10.0, 0.0, 10.0]);
}

/// Отступ — у первой форматированной строки: у анонимного блока после блока его нет
/// (`CanContainFirstFormattedLine`), вложенный блок наследует.
#[test]
fn indent_skips_later_anonymous_block() {
    let (mut t, body) = doc();
    let d = t.el(body, "div", "display: block; width: 200px");
    t.nodes[d as usize].style.set_value(PropertyId::TextIndent, len(30.0));
    t.add_text(d, "a");
    let inner = t.el(d, "p", "display: block; margin: 0");
    t.add_text(inner, "b");
    t.add_text(d, "c");
    let l = run(&t, &Spaced);
    let left = [0, 1, 2].map(|i| lines(&l, i)[0][0]);
    assert_eq!(left, [30.0, 30.0, 0.0]);
}

/// В собственные размеры отступ входит, процент — от нуля; отрицательный min-content не меньше
/// остальных строк, и max-content не меньше min-content.
#[test]
fn indent_in_intrinsic_sizes() {
    let width = |kind: &str, v: Value| {
        let (mut t, body) = doc();
        let d = t.el(body, "div", &format!("display: block; width: {kind}"));
        t.nodes[d as usize].style.set_value(PropertyId::TextIndent, v);
        t.add_text(d, "abc de");
        run(&t, &Spaced).border_box(d).unwrap().size.width.to_f32()
    };
    assert_eq!(width("min-content", len(30.0)), 60.0);
    assert_eq!(width("max-content", len(30.0)), 90.0);
    assert_eq!(width("max-content", Value::Numeric(50.0, Unit::Percent)), 60.0);
    assert_eq!(width("min-content", len(-50.0)), 20.0);
    assert_eq!(width("max-content", len(-50.0)), 20.0);
}

/// Позиции табуляции — от края строки, а не от отступа.
#[test]
fn indent_counts_in_tab_position() {
    let (mut t, body) = doc();
    let d = t.el(body, "div", "display: block; white-space: pre");
    t.nodes[d as usize].style.set_value(PropertyId::TextIndent, len(30.0));
    t.add_text(d, "a\t");
    let s = t.el(d, "span", "display: inline");
    t.add_text(s, "x");
    assert_eq!(lines(&run(&t, &Spaced), 1)[0][0], 80.0);
}

/// Отрисовка берёт те же интервалы, что и замер.
#[test]
fn paint_spacing_matches_style() {
    let (mut t, body) = doc();
    let d = t.el(body, "div", "display: block; letter-spacing: 2px; word-spacing: 3px");
    t.add_text(d, "a b");
    let l = run(&t, &gfx());
    let items = l.paint(&t, &ScrollState::default());
    let text = items.iter().find_map(|i| match i {
        untra_layout::PaintItem::Text(t) => Some(t),
        _ => None,
    });
    assert_eq!(text_spacing(text.unwrap().style), untra_gfx::Spacing::new(2.0, 3.0));
}
