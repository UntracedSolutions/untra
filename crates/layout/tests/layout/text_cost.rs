//! Цена замера текста в раскладке: число вызовов и замеренных символов `TextMeasure` растёт
//! линейно с длиной текста, а не с квадратом числа слов. Blink формирует текстовый элемент один
//! раз (`InlineNode::ShapeText`, inline_node.cc:1541), а ширины подотрезков строки берёт из
//! результата (`ShapeResultView`, line_breaker.cc:1701). Замер времени страницы наподобие
//! статьи wiki с настоящими шрифтами профиля — `--ignored`, без порогов:
//! `cargo test -p untra-layout --test layout text_cost -- --ignored --nocapture`.

use super::*;
use std::cell::Cell;
use std::time::{Duration, Instant};
use untra_layout::{FontMetrics, GfxText, TextMeasure};
use untra_style::ComputedStyle;

/// Замер с подсчётом: вызовы ширины, замеренные символы, вызовы метрик и время внутри замера.
struct Counting<'a> {
    inner: &'a dyn TextMeasure,
    calls: Cell<u64>,
    chars: Cell<u64>,
    metrics: Cell<u64>,
    spent: Cell<Duration>,
}

impl<'a> Counting<'a> {
    fn new(inner: &'a dyn TextMeasure) -> Self {
        Counting {
            inner,
            calls: Cell::new(0),
            chars: Cell::new(0),
            metrics: Cell::new(0),
            spent: Cell::new(Duration::ZERO),
        }
    }

    fn count(&self, text: &str) {
        self.calls.set(self.calls.get() + 1);
        self.chars.set(self.chars.get() + text.chars().count() as u64);
    }

    fn timed<R>(&self, f: impl FnOnce() -> R) -> R {
        let t = Instant::now();
        let r = f();
        self.spent.set(self.spent.get() + t.elapsed());
        r
    }
}

impl TextMeasure for Counting<'_> {
    fn width(&self, text: &str, style: &ComputedStyle) -> LayoutUnit {
        self.count(text);
        self.timed(|| self.inner.width(text, style))
    }
    fn text_width(&self, text: &str, style: &ComputedStyle) -> f32 {
        self.count(text);
        self.timed(|| self.inner.text_width(text, style))
    }
    fn metrics(&self, style: &ComputedStyle) -> FontMetrics {
        self.metrics.set(self.metrics.get() + 1);
        self.timed(|| self.inner.metrics(style))
    }
    fn x_height(&self, style: &ComputedStyle) -> Option<f32> {
        self.metrics.set(self.metrics.get() + 1);
        self.timed(|| self.inner.x_height(style))
    }
}

/// Моноширинный замер без шрифтов: 8 px на символ.
struct Mono;

impl TextMeasure for Mono {
    fn width(&self, text: &str, _: &ComputedStyle) -> LayoutUnit {
        LayoutUnit::from_int(8 * text.chars().count() as i32)
    }
    fn metrics(&self, _: &ComputedStyle) -> FontMetrics {
        FontMetrics {
            ascent: LayoutUnit::from_int(12),
            descent: LayoutUnit::from_int(4),
            line_spacing: LayoutUnit::from_int(16),
        }
    }
}

fn measure_layout(t: &Tree, m: &dyn TextMeasure) -> Layout {
    let mut styles = Styles::new(
        vec![],
        Media {
            viewport_width: 1280.0,
            viewport_height: 800.0,
            default_font_size: 16.0,
        },
    );
    let viewport = Viewport {
        width: px(1280.0),
        height: px(800.0),
    };
    layout(t, &mut styles, viewport, m)
}

/// `n` слов из постоянного набора через пробел, с `from`-го.
fn words(n: usize, from: usize) -> &'static str {
    const W: [&str; 16] = [
        "lorem", "ipsum", "dolor", "sit", "amet", "consectetur", "adipiscing", "elit", "sed",
        "do", "eiusmod", "tempor", "incididunt", "ut", "labore", "magna",
    ];
    let s: Vec<&str> = (from..from + n).map(|k| W[k % W.len()]).collect();
    Box::leak(format!("{} ", s.join(" ")).into_boxed_str())
}

/// Абзац из `n` слов в блоке со стилем `css`; число символов текста.
fn paragraph(n: usize, css: &str) -> (Tree, u64) {
    let (mut t, body) = doc();
    let div = t.el(body, "div", css);
    let text = words(n, 0);
    t.add_text(div, text);
    (t, text.chars().count() as u64)
}

/// Замеренных символов на символ текста абзаца из `n` слов.
fn measured(n: usize, css: &str) -> (u64, u64) {
    let (t, len) = paragraph(n, css);
    let m = Counting::new(&Mono);
    measure_layout(&t, &m);
    (m.chars.get(), len)
}

/// Замеренных символов у текста вчетверо длиннее — не больше чем вчетверо больше (с запасом на края
/// строк): линейно, а не квадратично; и не больше `per_char` на символ текста. Строка с пределом
/// ширины меряет текстовый элемент строки не до каждой возможности разрыва, а два раза (конец, до
/// которого он помещается, и следующий), поэтому `per_char` не зависит от числа слов в строке.
fn assert_linear(css: &str, per_char: u64) {
    let (small, small_len) = measured(500, css);
    let (big, big_len) = measured(2000, css);
    assert!(
        big * small_len <= small * big_len * 5 / 4,
        "{css}: 500 слов — {small} символов замера на {small_len}; 2000 слов — {big} на {big_len}"
    );
    assert!(
        big <= big_len * per_char,
        "{css}: {big} символов замера на {big_len} символов текста"
    );
}

/// Плавающий блок: ширина по содержимому (min- и max-content абзаца целиком в одну строку), затем
/// строки по 1280px — 160 символов, около 25 слов.
#[test]
fn max_content_measures_linearly() {
    assert_linear("display: block; float: left", 5);
}

/// Строка без возможностей разрыва длиннее контейнера: текстовый элемент меряется один раз.
#[test]
fn nowrap_measures_linearly() {
    assert_linear("display: block; width: 300px; white-space: nowrap", 4);
}

/// Строки по ширине контейнера (50 символов, около 8 слов): каждое слово и два конца элемента
/// строки на строку.
#[test]
fn wrapped_lines_measure_linearly() {
    assert_linear("display: block; width: 400px", 5);
}

/// Число замеров на символ не растёт с длиной строки: строки в 25 слов меряются так же, как в 4.
#[test]
fn measures_do_not_grow_with_line_length() {
    let (narrow, len) = measured(2000, "display: block; width: 200px");
    let (wide, _) = measured(2000, "display: block; width: 1200px");
    assert!(
        wide <= narrow + len / 4,
        "строки 1200px — {wide} символов замера, 200px — {narrow} (текст {len})"
    );
}

/// Замер, у которого ширина префикса растёт не монотонно: `z` — минус 12 px (как отрицательный
/// `letter-spacing` больше ширины знака), прочие символы — 8 px, и стыки как кернинг: пара «знак,
/// пробел» — ещё `end` px, «пробел, знак» — `start` px. Конец элемента строки со следующим словом
/// может быть левее конца без него.
struct Signed {
    end: i32,
    start: i32,
}

impl Signed {
    fn px(&self, text: &str) -> i32 {
        let chars: i32 = text.chars().map(|c| if c == 'z' { -12 } else { 8 }).sum();
        let pairs: i32 = text
            .as_bytes()
            .windows(2)
            .map(|p| match (p[0] == b' ', p[1] == b' ') {
                (false, true) => self.end,
                (true, false) => self.start,
                _ => 0,
            })
            .sum();
        chars + pairs
    }
}

impl TextMeasure for Signed {
    fn width(&self, text: &str, _: &ComputedStyle) -> LayoutUnit {
        LayoutUnit::from_int(self.px(text))
    }
    fn metrics(&self, style: &ComputedStyle) -> FontMetrics {
        Mono.metrics(style)
    }
}

/// Строк у слов `words` через пробел при ширине `l` по замеру каждого конца: строка кончается
/// перед первым словом, конец которого за пределом (Blink `ShapingLineBreaker::ShapeLine`: разрыв —
/// перед первым переполнением). Конец — замер текста строки до него.
fn lines_measuring_every_end(m: &Signed, words: &[&str], l: i32) -> i32 {
    let (mut lines, mut i) = (0, 0);
    while i < words.len() {
        let mut k = i + 1;
        while k < words.len() && m.px(&words[i..=k].join(" ")) <= l {
            k += 1;
        }
        lines += 1;
        i = k;
    }
    lines
}

/// Повторяет слова трижды; для узла нужен текст, живущий до конца процесса.
fn thrice(words: &[&'static str]) -> (Vec<&'static str>, &'static str) {
    let words = words.repeat(3);
    let text = Box::leak(format!("{} ", words.join(" ")).into_boxed_str());
    (words, text)
}

/// Число строк текста `text` в блоке шириной `width` со стилем `style`.
fn line_count(m: &Signed, text: &'static str, style: &str, width: i32) -> LayoutUnit {
    let (mut t, body) = doc();
    let div = t.el(body, "div", &format!("display: block; width: {width}px; {style}"));
    t.add_text(div, text);
    measure_layout(&t, m).border_box(div).unwrap().size.height / 16
}

/// Выводы из замеров концов текстового элемента строки (поместился конец — помещаются и ближние)
/// не расходятся с замером каждого конца, когда из-за стыков ширина конца растёт не монотонно:
/// строк столько же при любой ширине блока, где каждое слово помещается одно (у слова шире строки
/// свой путь — аварийный разрыв).
#[test]
fn breaks_match_measuring_every_end_when_width_falls() {
    let (words, text) = thrice(&[
        "abcd", "ab", "abcdefgh", "a", "abcde", "abc", "abcdefghij", "ab", "zaaaaz", "abcd", "a", "ab",
        "abcdefg", "aaz", "abc", "abcdef", "aaaz", "a", "abcdefghi", "aaaz",
    ]);
    for (end, start) in [(0, 0), (-30, 0), (20, 0), (0, -60), (0, 30), (20, -60), (-20, 30)] {
        let m = Signed { end, start };
        for width in (80..=320).step_by(4) {
            let lines = lines_measuring_every_end(&m, &words, width);
            assert_eq!(
                line_count(&m, text, "", width),
                LayoutUnit::from_int(lines),
                "стыки {end}, {start} px, ширина {width}px"
            );
        }
    }
}

/// Строк у текста со знаками шириной меньше нуля: разрыв ищется не по ширине строки, а двоичным
/// поиском предела среди позиций знаков, которые не возрастают (`LineBreaker::BreakText`,
/// line_breaker.cc:1701 → `ShapingLineBreaker::ShapeLine` → `ShapeResult::CachedOffsetForPosition`,
/// shape_result.cc:2328). Текст — один элемент, разрывы — после одиночных пробелов.
fn lines_by_positions(m: &Signed, text: &str, l: i32) -> i32 {
    let text = text.trim_end();
    let n = text.len();
    // В 1/64 px; у предела — запас в одну долю (`AvailableWidthToFit`, line_breaker.h:312).
    let at: Vec<i32> = (0..=n).map(|k| m.px(&text[..k]) * 64).collect();
    let l = l * 64 + 1;
    let opportunity = |k: &usize| text.as_bytes()[k - 1] == b' ';
    let offset = |x: i32| {
        if x <= 0 {
            return 0;
        }
        if x >= at[n] {
            return n;
        }
        let (mut low, mut high) = (0, n as i32 - 1);
        while low <= high {
            let mid = low + (high - low) / 2;
            let k = mid as usize;
            if at[k] <= x && (k + 1 == n || at[k + 1] > x) {
                return k;
            }
            if x < at[k] {
                high = mid - 1;
            } else {
                low = mid + 1;
            }
        }
        0
    };
    let (mut lines, mut start) = (0, 0);
    while start < n {
        lines += 1;
        if start == 0 && l >= at[n] {
            break;
        }
        let c = offset(at[start] + l).max(start);
        if c == n {
            break;
        }
        // На пробеле — после него; в слове — перед ним, а у первого слова строки — после.
        let before = (start + 1..=c).rev().find(opportunity).filter(|_| text.as_bytes()[c] != b' ');
        start = before.unwrap_or_else(|| (c.max(start) + 1..n).find(opportunity).unwrap_or(n));
    }
    lines
}

/// Строки текста, где есть слова шириной меньше нуля (`letter-spacing` меньше минус ширины знака),
/// — как у Blink, при любой ширине блока.
#[test]
fn falling_positions_break_as_shape_line() {
    let m = Signed { end: 0, start: 0 };
    let rows: [&[&str]; 3] = [
        &[
            "abcd", "ab", "abcdefgh", "a", "abcde", "abc", "abcdefghij", "ab", "zzzzzz", "abcd", "a", "ab",
            "abcdefg", "zz", "abc", "abcdef", "azz", "a", "abcdefghi", "aaaz",
        ],
        &["abcdefgh", "zzzzzzzz", "abcd", "zzz", "abcdefghijkl", "zzzzzzzzzz", "ab"],
        &["zzz", "ab", "zz", "a", "zzzz", "abc"],
    ];
    for row in rows {
        let (_, text) = thrice(row);
        for width in (80..=320).step_by(4) {
            assert_eq!(
                line_count(&m, text, "letter-spacing: -20px", width),
                LayoutUnit::from_int(lines_by_positions(&m, text, width)),
                "{row:?}, ширина {width}px"
            );
        }
    }
}

/// Повторная раскладка того же текста замеряет то же самое: число замеров не растёт.
#[test]
fn relayout_measures_the_same() {
    let (t, _) = paragraph(300, "display: block; float: left; max-width: 500px");
    let first = Counting::new(&Mono);
    let a = measure_layout(&t, &first);
    let second = Counting::new(&Mono);
    let b = measure_layout(&t, &second);
    assert_eq!(first.calls.get(), second.calls.get());
    assert_eq!(first.chars.get(), second.chars.get());
    assert_eq!(a.border_box(2), b.border_box(2));
}

/// Страница наподобие статьи wiki (Vector 2022): сетка «меню | статья», плавающая врезка-таблица,
/// разделы из абзацев со ссылками и сносками, списки, таблицы, список источников, навигационная
/// таблица. Число элементов и символов текста.
fn wiki_page() -> (Tree, usize, usize) {
    let (mut t, body) = doc();
    let grid = t.el(
        body,
        "div",
        "display: grid; grid-template-columns: 12.25em minmax(0, 1fr); column-gap: 24px; \
         padding: 0 24px; font-family: sans-serif; font-size: 14px; line-height: 1.6",
    );
    let nav = t.el(grid, "div", "display: block");
    for k in 0..60 {
        let li = t.el(nav, "div", "display: block");
        let a = t.el(li, "a", "display: inline");
        t.add_text(a, words(2, k));
    }
    let main = t.el(grid, "div", "display: block");
    let h1 = t.el(main, "h1", "display: block; font-size: 28px");
    t.add_text(h1, words(2, 0));
    let content = t.el(main, "div", "display: flow-root");
    let infobox = t.el(
        content,
        "table",
        "display: table; float: right; width: 22em; margin: 0 0 8px 16px; border: 1px solid",
    );
    for k in 0..25 {
        let tr = t.el(infobox, "tr", "display: table-row");
        let th = t.el(tr, "th", "display: table-cell; padding: 2px");
        t.add_text(th, words(2, k));
        let td = t.el(tr, "td", "display: table-cell; padding: 2px");
        t.add_text(td, words(5, k + 3));
        let a = t.el(td, "a", "display: inline");
        t.add_text(a, words(3, k + 1));
    }
    for s in 0..20 {
        let h2 = t.el(content, "h2", "display: block; font-size: 21px");
        t.add_text(h2, words(3, s));
        for k in 0..4 {
            let p = t.el(content, "p", "display: block; margin: 7px 0");
            for j in 0..24 {
                t.add_text(p, words(4, s + k + j));
                let a = t.el(p, "a", "display: inline");
                t.add_text(a, words(1 + j % 3, j));
                if j % 8 == 7 {
                    let sup = t.el(p, "sup", "display: inline; font-size: 11px");
                    let a = t.el(sup, "a", "display: inline");
                    t.add_text(a, "[12]");
                }
            }
        }
        let ul = t.el(content, "ul", "display: block; margin-left: 1.6em");
        for k in 0..6 {
            let li = t.el(ul, "li", "display: block");
            t.add_text(li, words(12, s + k));
            let a = t.el(li, "a", "display: inline");
            t.add_text(a, words(3, k));
        }
        if s % 4 == 0 {
            let table = t.el(content, "table", "display: table; border: 1px solid");
            for r in 0..8 {
                let tr = t.el(table, "tr", "display: table-row");
                for c in 0..4 {
                    let td = t.el(tr, "td", "display: table-cell; padding: 4px");
                    t.add_text(td, words(3 + (r + c) % 5, r + c));
                }
            }
        }
    }
    let refs = t.el(content, "ol", "display: block; font-size: 12px; margin-left: 3.2em");
    for k in 0..150 {
        let li = t.el(refs, "li", "display: block");
        let span = t.el(li, "span", "display: inline");
        t.add_text(span, words(14, k));
        let a = t.el(span, "a", "display: inline");
        t.add_text(a, words(4, k + 2));
        let i = t.el(span, "i", "display: inline");
        t.add_text(i, words(3, k + 5));
    }
    let navbox = t.el(content, "table", "display: table; width: 100%; border: 1px solid");
    for r in 0..10 {
        let tr = t.el(navbox, "tr", "display: table-row");
        let th = t.el(tr, "th", "display: table-cell; white-space: nowrap; padding: 0 8px");
        t.add_text(th, words(2, r));
        let td = t.el(tr, "td", "display: table-cell; padding: 0 4px");
        for k in 0..15 {
            let li = t.el(td, "span", "display: inline");
            let a = t.el(li, "a", "display: inline");
            t.add_text(a, words(2, r + k));
            t.add_text(li, " · ");
        }
    }
    let chars = t.texts.iter().map(|s| s.chars().count()).sum();
    let elements = t.nodes.len();
    (t, elements, chars)
}

/// Страница наподобие статьи wiki: тот же предел на символ текста, что и у абзаца.
#[test]
fn wiki_page_measures_linearly() {
    let (t, _, chars) = wiki_page();
    let m = Counting::new(&Mono);
    measure_layout(&t, &m);
    assert!(
        m.chars.get() <= chars as u64 * 5,
        "{} символов замера на {chars} символов текста, {} вызовов",
        m.chars.get(),
        m.calls.get()
    );
}

fn timed(name: &str, t: &Tree, m: &dyn TextMeasure) {
    let c = Counting::new(m);
    let start = Instant::now();
    measure_layout(t, &c);
    let total = start.elapsed();
    println!(
        "{name}: раскладка {total:?}, из неё замер текста {:?}: ширин {}, символов {}, метрик {}",
        c.spent.get(),
        c.calls.get(),
        c.chars.get(),
        c.metrics.get()
    );
}

pub(super) fn gfx_text() -> GfxText {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../profile/examples/linux-x64-cft157-ref.json"
    );
    let text = std::fs::read_to_string(path).unwrap();
    crate::testfonts::setup();
    GfxText::new(&untra_profile::load(&text).unwrap().fonts).unwrap()
}

/// Время раскладки с настоящими шрифтами профиля (первая и повторная).
#[test]
#[ignore = "замер времени, без порогов"]
fn timings() {
    let m = gfx_text();
    for n in [1000, 5000] {
        let (t, len) = paragraph(n, "display: block; float: left");
        timed(&format!("max-content, {n} слов ({len} символов)"), &t, &m);
        let (t, _) = paragraph(n, "display: block; width: 600px");
        timed(&format!("строки 600px, {n} слов"), &t, &m);
    }
    let (t, elements, chars) = wiki_page();
    timed(&format!("wiki ({elements} элементов, {chars} символов)"), &t, &m);
    timed("wiki повторно", &t, &m);
}
