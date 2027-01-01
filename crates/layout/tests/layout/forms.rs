//! Поля форм на страницах `data/*.html`. Разметка и прямоугольники в комментарии конца страницы
//! (`id: x, y, ширина, высота`, первая строка — окно; `@x, y: id` — `elementFromPoint`) сняты
//! Chrome 157.0.8103.78 linux64:
//! `chrome --headless --window-size=… --dump-dom`, `getBoundingClientRect` всех `[id]`.

use super::*;
use std::sync::Arc;
use untra_css::{parse_declaration_list, parse_stylesheet};
use untra_layout::{FontMetrics, GfxText, TextMeasure};
use untra_style::{ComputedStyle, Origin, StyleSheet};

/// `GfxText` с шириной знаков DejaVu эталонной машины: `xAvgCharWidth` из OS/2 и
/// `round(xMax − xMin)` из head (Blink `SimpleFontData::PlatformInit`, Linux).
struct Dejavu(GfxText);

impl TextMeasure for Dejavu {
    fn width(&self, text: &str, style: &ComputedStyle) -> LayoutUnit {
        self.0.width(text, style)
    }
    fn text_width(&self, text: &str, style: &ComputedStyle) -> f32 {
        self.0.text_width(text, style)
    }
    fn metrics(&self, style: &ComputedStyle) -> FontMetrics {
        self.0.metrics(style)
    }
    fn x_height(&self, style: &ComputedStyle) -> Option<f32> {
        self.0.x_height(style)
    }
    fn char_widths(&self, style: &ComputedStyle) -> Option<(f32, f32)> {
        let text = |p: &str| {
            untra_style::computed_text(style, PropertyId::from_name(p).unwrap(), None).unwrap()
        };
        let size: f32 = text("font-size").strip_suffix("px")?.parse().ok()?;
        let (avg, width) = if text("font-family").starts_with("monospace") {
            (1233.0, 1470.0 + 1144.0)
        } else {
            (1038.0, 3673.0 + 2090.0)
        };
        Some((avg / 2048.0 * size, (width / 2048.0 * size).round()))
    }
}

fn gfx() -> Dejavu {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../profile/examples/linux-x64-cft157-ref.json"
    );
    let text = std::fs::read_to_string(path).unwrap();
    crate::testfonts::setup();
    Dejavu(GfxText::new(&untra_profile::load(&text).unwrap().fonts).unwrap())
}

fn leak(s: &str) -> &'static str {
    let s = s
        .replace("&quot;", "\"")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&");
    Box::leak(s.into_boxed_str())
}

/// Дерево сериализованной страницы (все теги закрыты, значения атрибутов в кавычках) и её
/// таблица стилей.
pub(super) fn parse(page: &str) -> (Tree, String) {
    let mut t = Tree::new("");
    let mut css = String::new();
    let mut open: Vec<u32> = Vec::new();
    let mut rest = page.trim_start();
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix("</") {
            open.pop();
            rest = &r[r.find('>').unwrap() + 1..];
            continue;
        }
        if !rest.starts_with('<') {
            let end = rest.find('<').unwrap_or(rest.len());
            if let Some(&p) = open.last() {
                t.add_text(p, leak(&rest[..end]));
            }
            rest = &rest[end..];
            continue;
        }
        let name = |s: &str| s.find([' ', '=', '>']).unwrap();
        rest = &rest[1..];
        let n = name(rest);
        let tag = leak(&rest[..n]);
        rest = &rest[n..];
        let el = match open.last() {
            _ if tag == "html" => 0,
            Some(&p) => t.el(p, tag, ""),
            None => u32::MAX,
        };
        while let Some(r) = rest.strip_prefix(' ') {
            let n = name(r);
            let (attr, mut value) = (leak(&r[..n]), "");
            rest = &r[n..];
            if let Some(r) = rest.strip_prefix("=\"") {
                let end = r.find('"').unwrap();
                value = leak(&r[..end]);
                rest = &r[end + 1..];
            }
            if el == u32::MAX {
                continue;
            }
            if attr == "style" {
                t.nodes[el as usize].style = parse_declaration_list(value, &CTX);
            }
            t.attr(el, attr, value);
        }
        rest = &rest[1..];
        if tag == "style" {
            let end = rest.find('<').unwrap();
            css.push_str(&rest[..end]);
            rest = &rest[end..];
        }
        if !matches!(tag, "!DOCTYPE" | "meta" | "input" | "br" | "img") {
            open.push(el);
        }
    }
    // `HTMLTableElement::AdditionalCellStyle` (html_table_element.cc:595): ячейке таблицы —
    // `padding` из `cellpadding` подсказкой (`padding_`, без атрибута 1, :65, :455-465).
    for i in 0..t.nodes.len() as u32 {
        let mut p = t.nodes[i as usize].parent;
        if !matches!(t.nodes[i as usize].tag, "td" | "th") {
            continue;
        }
        while let Some(a) = p {
            if t.nodes[a as usize].tag == "table" {
                let padding = match StyleTree::attribute(&t, a, "cellpadding") {
                    None | Some("") => 1,
                    Some(v) => leading_int(v).clamp(0, u16::MAX.into()),
                };
                if padding != 0 {
                    let decl = format!("padding: {padding}px");
                    t.hints.insert(i, parse_declaration_list(&decl, &CTX));
                }
                break;
            }
            p = t.nodes[a as usize].parent;
        }
    }
    (t, css)
}

/// `StringToIntLoose`: необязательный знак и цифры после пробелов, остальное отбрасывается;
/// без цифр и при переполнении `int32` — 0 (`value_or(0)` у вызова).
fn leading_int(v: &str) -> i32 {
    let v = v.trim_start();
    let (sign, digits) = match v.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, v.strip_prefix('+').unwrap_or(v)),
    };
    let end = digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits.len());
    digits[..end].parse::<i32>().map_or(0, |n| sign * n)
}

/// Признаки `runtime_enabled_features.json5` со статусом `stable`, которые читают листы агента
/// и каскад (`Styles::set_features`; у `dom` — `untra_bindings::runtime_enabled`).
pub(super) fn stable(f: &str) -> bool {
    f == "InputMultipleFieldsUI" || f == "UnboundedElement"
}

/// Таблицы агента Linux (`:-internal-list-box` разбирается в режиме `ua_sheet`).
pub(super) fn user_agent() -> StyleSheet {
    let dir = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../third_party/chromium-data/third_party/blink/renderer/core/html/resources/"
    );
    let text = ["html.css", "input_multiple_fields.css", "linux.css"]
        .map(|f| std::fs::read_to_string(format!("{dir}{f}")).unwrap())
        .concat();
    let ctx = Context {
        enabled: &stable,
        ua_sheet: true,
        quirks: false,
    };
    StyleSheet::new(Origin::UserAgent, Arc::new(parse_stylesheet(&text, &ctx)))
}

fn check(page: &str) {
    check_within(page, 0.0);
}

/// `error` — допуск координат: у Chrome матрицы и углы в `f32`.
pub(super) fn check_within(page: &str, error: f32) {
    let bars = ScrollbarWidths {
        auto: px(15.0),
        thin: px(11.0),
    };
    check_with_bars(page, error, bars);
}

/// `bars` — ширины полос прокрутки, с которыми снят эталон.
pub(super) fn check_with_bars(page: &str, error: f32, bars: ScrollbarWidths) {
    let (html, rects) = page.split_once("<!--\n").unwrap();
    let (mut t, css) = parse(html);
    t.bars = bars;
    let mut lines = rects.lines();
    let (w, h) = lines
        .next()
        .and_then(|l| l.split(' ').next()?.split_once('x'))
        .unwrap();
    let (w, h): (f32, f32) = (w.parse().unwrap(), h.parse().unwrap());
    let author = StyleSheet::new(Origin::Author, Arc::new(parse_stylesheet(&css, &CTX)));
    let mut styles = Styles::new(
        vec![user_agent(), author],
        Media {
            viewport_width: w.into(),
            viewport_height: h.into(),
            default_font_size: 16.0,
        },
    );
    styles.set_features(stable);
    let viewport = Viewport {
        width: px(w),
        height: px(h),
    };
    let l = layout(&t, &mut styles, viewport, &gfx());
    let mut bad = Vec::new();
    for line in lines.filter(|l| *l != "-->") {
        let (id, r) = line.rsplit_once(": ").unwrap();
        let state = ScrollState::default();
        if let Some(p) = id.strip_prefix('@') {
            let (x, y) = p.split_once(", ").unwrap();
            let hit = l.hit_test(&t, &state, x.parse().unwrap(), y.parse().unwrap());
            let name = |&i: &u32| t.attribute(i, "id").unwrap_or(t.local_name(i));
            if hit.first().map(name) != Some(r) {
                bad.push(format!("{id}: {:?}, Chrome {r}", hit.first().map(name)));
            }
            continue;
        }
        let el = (0..t.nodes.len() as u32)
            .find(|&i| t.attribute(i, "id") == Some(id))
            .unwrap();
        let want: Vec<f32> = r.split(", ").map(|v| v.parse().unwrap()).collect();
        let got = l.bounding_client_rect_f(&state, el);
        let got = [got.x, got.y, got.width, got.height];
        if got.iter().zip(&want).any(|(a, b)| (a - b).abs() > error) {
            bad.push(format!("{id}: {got:?}, Chrome {want:?}"));
        }
    }
    assert!(bad.is_empty(), "{}:\n{}", bad.len(), bad.join("\n"));
}

#[test]
fn natural_sizes_and_baselines() {
    check(include_str!("../data/forms-1.html"));
}

#[test]
fn block_flex_grid_and_percent() {
    check(include_str!("../data/forms-2.html"));
}

#[test]
fn content_and_flex_baseline() {
    check(include_str!("../data/forms-3.html"));
}

#[test]
fn dates_by_font_size() {
    check(include_str!("../data/forms-4.html"));
}

#[test]
fn fieldset_and_legend() {
    check(include_str!("../data/fieldset.html"));
}

#[test]
fn transforms() {
    check_within(include_str!("../data/transform.html"), 0.001);
}

/// Страница из полей без полей и рамок, прямоугольники `[x, y, ширина, высота]` по `id`.
fn rects_of(body: &str, ids: &[&str]) -> Vec<[f32; 4]> {
    let html = format!(
        "<html><head><style>body {{ margin: 0; font-size: 16px }}</style></head><body>{body}</body></html>"
    );
    let (mut t, css) = parse(&html);
    // Ожидания сняты с Chrome, где полосы прокрутки занимают место (`textarea`: `overflow: auto`).
    t.bars = LINUX_BARS;
    let author = StyleSheet::new(Origin::Author, Arc::new(parse_stylesheet(&css, &CTX)));
    let mut styles = Styles::new(
        vec![user_agent(), author],
        Media {
            viewport_width: 800.0,
            viewport_height: 600.0,
            default_font_size: 16.0,
        },
    );
    styles.set_features(stable);
    let viewport = Viewport {
        width: px(800.0),
        height: px(600.0),
    };
    let l = layout(&t, &mut styles, viewport, &gfx());
    ids.iter()
        .map(|name| {
            let el = (0..t.nodes.len() as u32)
                .find(|&i| t.attribute(i, "id") == Some(name))
                .unwrap();
            let r = l.bounding_client_rect_f(&ScrollState::default(), el);
            [r.x, r.y, r.width, r.height]
        })
        .collect()
}

/// `fieldset` — всегда `LayoutFieldset` (html_field_set_element.cc:238-239), блочный бокс: при
/// `display: inline` он атомарный строчный, стоит в строке между соседями со своими размерами.
#[test]
fn inline_fieldset_is_atomic() {
    let r = rects_of(
        "<span id=\"a\">AB</span><fieldset id=\"f\" style=\"display:inline;border:0;padding:0;margin:0;\
         width:20px;height:7px\"></fieldset><span id=\"b\">CD</span>",
        &["a", "f", "b"],
    );
    assert_eq!((r[1][2], r[1][3]), (20.0, 7.0));
    assert_eq!(r[1][0], r[0][0] + r[0][2]);
    assert_eq!(r[2][0], r[1][0] + 20.0);
}

/// `display: inline` у checkbox и radio при `appearance: none` остаётся строчным боксом
/// (`CheckableInputTypeLayoutInline`): `width` и `height` ему не применяются — он пуст, шириной 0.
/// У `meter` и `progress` тень блочная (block-in-inline, html.css:1435-1443), бокс остаётся
/// атомарным: размеры автора применяются.
#[test]
fn inline_fields_with_appearance_none() {
    for kind in ["checkbox", "radio"] {
        let body = format!(
            "<span>AB</span><input type=\"{kind}\" id=\"f\" style=\"appearance:none;display:inline;margin:0;width:20px;height:20px\">"
        );
        let r = rects_of(&body, &["f"]);
        assert_eq!(r[0][2], 0.0, "{kind}: строчный бокс без содержимого");
    }
    for tag in ["meter", "progress"] {
        let body = format!(
            "<{tag} id=\"f\" style=\"appearance:none;display:inline;margin:0;width:20px;height:20px\"></{tag}>"
        );
        let r = rects_of(&body, &["f"]);
        assert_eq!((r[0][2], r[0][3]), (20.0, 20.0), "{tag}: атомарный бокс");
    }
}

/// С видом темы `display: inline` — `inline-block`: размеры автора применяются.
#[test]
fn inline_fields_with_theme_appearance_are_atomic() {
    for tag in ["meter", "progress"] {
        let body =
            format!("<{tag} id=\"f\" style=\"display:inline;margin:0;width:20px;height:20px\"></{tag}>");
        let r = rects_of(&body, &["f"]);
        assert_eq!((r[0][2], r[0][3]), (20.0, 20.0), "{tag}");
    }
}

/// Место шириной `avail`, в нём блок шириной `outer` с блочным полем `css`: ширины блока и поля.
fn field_in(avail: f32, outer: &str, (open, close): (&str, &str), css: &str) -> (f32, f32) {
    let body = format!(
        "<div style=\"width:{avail}px\"><div id=\"o\" style=\"width:{outer}\">\
         <{open} id=\"f\" style=\"display:block;margin:0;{css}\">{close}</div></div>"
    );
    let r = rects_of(&body, &["o", "f"]);
    (r[0][2], r[1][2])
}

const INPUT: (&str, &str) = ("input", "");

/// Процентная ширина полей, которые сжимает Blink `ContentMinimumInlineSize` (`block_node.cc`):
/// текстовые, `select`, `type=file`, `type=range`. min-content — рамка с отступами, max-content —
/// собственная ширина (`forms-1.html`, `forms-2.html`): блок — min(max, max(min, место)).
#[test]
fn percent_width_of_compressible_fields() {
    let select = "<option>x</option></select>";
    // Поле, собственная ширина, рамка с отступами, прибавка `content-box` к 100%.
    let cases = [
        (INPUT, 179.0, 8.0, 8.0),
        (("textarea", "</textarea>"), 182.0, 6.0, 6.0),
        (("select", select), 30.0, 2.0, 0.0),
        (("select multiple=\"\"", select), 28.890625, 2.0, 0.0),
        (("input type=\"file\"", ""), 289.0, 0.0, 0.0),
        (("input type=\"range\"", ""), 129.0, 0.0, 0.0),
    ];
    for (field, natural, edges, add) in cases {
        let name = field.0;
        let at = |avail, outer| field_in(avail, outer, field, "width:100%");
        assert_eq!(at(10.0, "fit-content"), (10.0, 10.0 + add), "{name}");
        assert_eq!(at(500.0, "fit-content"), (natural, natural + add), "{name}");
        assert_eq!(at(500.0, "max-content").0, natural, "{name}");
        assert_eq!(at(500.0, "min-content").0, edges, "{name}");
    }
}

/// Прочие поля Blink не сжимает: min-content — собственная ширина. Поля времени —
/// `MultipleFieldsTemporalInputTypeView`, не `IsTextControl`; `field-sizing: content` отменяет
/// `ApplyControlFixedSize`. У `progress` и `meter` своей ширины нет (`10em` и `5em` листа агента
/// заменены процентом), содержимое тени — в процентах.
#[test]
fn percent_width_of_other_fields() {
    let by_content = "field-sizing:content";
    let cases = [
        (("button", "Bt</button>"), "", 30.375),
        (("input type=\"button\" value=\"Bt\"", ""), "", 30.375),
        (("input type=\"checkbox\"", ""), "", 13.0),
        (("input type=\"radio\"", ""), "", 13.0),
        (("input type=\"time\"", ""), "", 104.0),
        (("input value=\"abc\"", ""), by_content, 31.96875),
        (("progress", "</progress>"), "", 0.0),
        (("meter", "</meter>"), "", 0.0),
    ];
    for (field, css, natural) in cases {
        for outer in ["fit-content", "min-content", "max-content"] {
            let (block, _) = field_in(10.0, outer, field, &format!("width:100%;{css}"));
            assert_eq!(block, natural, "{} {outer}", field.0);
        }
    }
}

/// Ограничения вклада (`ComputeMinAndMaxContentContributionInternal`): процент в `max-width` без
/// основы не ограничивает и без процента в `width` не сжимает, в `min-width` — берётся от нуля.
#[test]
fn percent_width_of_fields_with_limits() {
    let cases = [
        // min(100, 50 + 8) = 58; 100% — 66, но не больше 58.
        (100.0, "width:100%;max-width:50px", (58.0, 58.0)),
        // max(30 + 8, 10) = 38; 100% — 46.
        (10.0, "width:100%;min-width:30px", (38.0, 46.0)),
        // Блок — 100; 100% — 108, но не больше 50 + 8.
        (100.0, "width:100%;max-width:50%", (100.0, 58.0)),
        // Сжатия нет: блок — 179; `max-width` — 89,5 + 8.
        (100.0, "max-width:50%", (179.0, 97.5)),
        // `calc()` от нуля — 20 + 8; при раскладке 14 + 20 + 8.
        (10.0, "width:calc(50% + 20px)", (28.0, 42.0)),
        (10.0, "width:100%;min-width:calc(10% + 20px)", (28.0, 36.0)),
        // `border-box`: наименьшая — max(8, 0).
        (4.0, "width:100%;box-sizing:border-box", (8.0, 8.0)),
    ];
    for (avail, css, want) in cases {
        assert_eq!(field_in(avail, "fit-content", INPUT, css), want, "{css}");
    }
}
