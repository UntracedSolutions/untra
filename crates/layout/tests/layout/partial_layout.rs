//! Сверка частичной раскладки с полной: страницы-образцы и серии случайных правок (стиль,
//! вставка, удаление, текст, собственный размер изображения), генератор с фиксированным зерном.
//! После каждого шага серии (одна правка или три сразу) раскладка из сохранённого дерева
//! ([`relayout`]) равна раскладке с нуля с той же подсказкой полос — геометрия, прокрутка и
//! команды отрисовки; при расхождении печатается наименьшая серия, на которой оно остаётся.
//!
//! Элементы и тексты нумеруются в порядке документа, как у `dom`: после правок номера сдвинуты.
//! Отказ ([`Refusal`]) раскладывает полный путь, доля отказов по причинам печатается. Затем
//! дерево перераскладывается без правок и со сменой размеров изображений (`relayout_natural`):
//! так сохранённое дерево проверяется на каждом документе серии.

use super::*;
use std::sync::Arc;
use untra_css::{PropertyId, Value, ValueId, parse_stylesheet};
use untra_layout::{
    Change, FontMetrics, LayoutCounts, Refusal, ScrollState, ScrollbarHint, TextMeasure,
    layout_counts_for_testing, layout_with_hint, relayout_natural, relayout_partial,
};
use untra_style::{ComputedStyle, Origin, StyleSheet};

#[path = "partial_children.rs"]
mod children;
#[path = "partial_items.rs"]
mod items;

/// Знак шириной 10 px, строка 20 px: от ширины бокса зависит перенос строк.
struct Cells;

impl TextMeasure for Cells {
    fn width(&self, text: &str, _: &ComputedStyle) -> LayoutUnit {
        px(10.0 * text.chars().count() as f32)
    }
    fn metrics(&self, _: &ComputedStyle) -> FontMetrics {
        FontMetrics {
            ascent: px(16.0),
            descent: px(4.0),
            line_spacing: px(20.0),
        }
    }
}

const TEXT: NoTextShaping = NoTextShaping {
    line_height: LayoutUnit::from_int(20),
};

/// Правок в серии и серий на страницу.
const EDITS: usize = 8;
const SERIES: u64 = 24;

/// Содержимое псевдоэлементов страниц `generated` и `counters`, подложка `top_layer`, свои полосы
/// страницы `own_bars`.
const GENERATED: &str = ".tail::after { content: 'хвост'; display: inline-block; padding: 3px }
    .head::before { content: 'начало'; display: block }
    .count::before { content: counter(c) ' '; counter-increment: c }
    .quote::before { content: open-quote }
    .quote::after { content: close-quote }
    ::backdrop { display: block; position: fixed; inset: 0; background-color: navy }
    .bars::backdrop { overflow: scroll; right: 400px }
    .wide::backdrop { right: 100px }
    .edge:first-child { padding-top: 7px }
    .edge:last-child { margin-bottom: 9px }
    .own::-webkit-scrollbar { width: 7px; height: 11px }
    .own::-webkit-scrollbar:disabled { width: 9px }
    .own::-webkit-scrollbar:corner-present { height: 5px }
    .wide::-webkit-scrollbar { width: 13px }
    .gone::-webkit-scrollbar { display: none }";

fn styles() -> Styles {
    Styles::new(
        vec![StyleSheet::new(
            Origin::Author,
            Arc::new(parse_stylesheet(GENERATED, &CTX)),
        )],
        Media {
            viewport_width: 800.0,
            viewport_height: 600.0,
            default_font_size: 16.0,
        },
    )
}

fn viewport() -> Viewport {
    Viewport {
        width: px(800.0),
        height: px(600.0),
    }
}

fn full(t: &Tree, hint: &ScrollbarHint) -> Layout {
    layout_with_hint(t, &mut styles(), viewport(), &TEXT, hint)
}

/// Всё, что раскладка отдаёт наружу: по строке на элемент, текст и окно.
fn snapshot(t: &Tree, l: &Layout) -> Vec<String> {
    let s = ScrollState::default();
    let mut out: Vec<String> = (0..t.nodes.len() as u32)
        .map(|e| {
            format!(
                "элемент {e}: {:?} {:?} {:?} прокрутка {:?} клиент {:?} сетка {:?} отступы {:?}",
                l.border_box(e),
                l.client_rects(&s, e),
                l.box_model(&s, e),
                l.scroll_size(t, e),
                l.client_size(t, e),
                l.grid_tracks(e),
                l.used_insets(e),
            )
        })
        .collect();
    out.extend((0..t.texts.len() as u32).map(|i| format!("текст {i}: {:?}", l.text_rects(&s, i))));
    out.extend(l.paint(t, &s).iter().map(|i| format!("отрисовка: {i:?}")));
    // Полосы контейнеров видны в `client_size`; порядок их `HashMap` у двух раскладок свой.
    out.push(format!(
        "окно: {:?} {:?} полосы {:?}",
        l.viewport(),
        l.content_viewport(),
        l.scrollbar_hint().window_only()
    ));
    out
}

/// Первая отличающаяся строка снимков.
fn same(what: &str, got: &[String], want: &[String]) -> Result<(), String> {
    match got.iter().zip(want).find(|(g, w)| g != w) {
        Some((g, w)) => Err(format!("{what}\n  сохранённое: {g}\n  с нуля:      {w}")),
        None if got.len() != want.len() => {
            Err(format!("{what}: строк снимка {} и {}", got.len(), want.len()))
        }
        None => Ok(()),
    }
}

/// Правка документа. Цели — номера по модулю числа подходящих: серия без части правок остаётся
/// серией.
#[derive(Clone, Copy, Debug)]
enum Edit {
    /// Стиль элемента.
    Style { at: usize, css: &'static str },
    /// Новое поддерево вида `what` (`PARTS`) в ребёнках элемента перед ребёнком `before`.
    Insert { at: usize, before: usize, what: usize },
    /// Ребёнок элемента с поддеревом убран.
    Remove { at: usize, child: usize },
    /// Данные текста.
    Text { at: usize, data: &'static str },
    /// Собственный размер изображения.
    Natural { at: usize, w: u16, h: u16 },
    /// Ребёнок элемента `at` перенесён в элемент `to` перед ребёнком `before`.
    Move { at: usize, child: usize, to: usize, before: usize },
    /// Класс: псевдоэлементы `GENERATED`.
    Class { at: usize, class: &'static str },
}

const CSS: &[&str] = &[
    "display: block",
    "display: block; width: 50%; height: 50%",
    "display: block; height: 40px; margin: 12px 0",
    "display: block; margin: -6px 0 20px; padding: 3px",
    "display: block; min-width: 30%; max-height: 70px",
    "display: block; width: calc(50% - 10px); min-height: calc(20px + 10%)",
    "display: block; float: left; width: 120px",
    "display: block; float: right; width: 30%; margin: 4px",
    "display: block; clear: both",
    "display: flow-root; padding: 5px",
    "display: block; overflow: hidden; height: 30px",
    "display: block; overflow: auto; height: 60px; width: 200px",
    "display: block; overflow: auto; max-height: 90px",
    "display: block; position: relative; top: 7px; left: 5px",
    "display: block; position: relative; height: 120px",
    "display: block; position: absolute; bottom: 4px; right: 10%",
    "display: block; position: absolute; width: 40px",
    "display: block; position: fixed; top: 10px; height: 25%",
    "display: inline",
    "display: inline; padding: 2px 6px; font-size: 24px",
    "display: inline-block; width: 90px; vertical-align: middle",
    "display: inline-block; padding: 4px",
    "display: flex; gap: 6px",
    "display: flex; flex-direction: column; height: 150px; align-items: center",
    "display: flex; flex-wrap: wrap; align-items: baseline",
    "display: block; flex: 1; min-width: 0",
    "display: grid; grid-template-columns: 1fr auto 60px; gap: 5px",
    "display: grid; grid-template-rows: minmax(20px, auto) 1fr; height: 140px",
    "display: block; grid-column: span 2",
    "display: table; width: 60%",
    "display: table-cell; padding: 3px; vertical-align: middle",
    "display: contents",
    "display: none",
    "display: block; content-visibility: hidden",
];

/// Подсетки и их родители: дорожки, промежутки, имена линий и областей.
const GRIDS: &[&str] = &[
    "display: grid; grid-template: subgrid / subgrid; grid-area: span 2 / span 2",
    "display: grid; grid-template-columns: subgrid [a] [b]; grid-column: span 2; padding: 3px",
    "display: grid; grid-template-columns: subgrid; grid-column: 1 / -1; column-gap: 12px",
    "display: grid; grid-template-rows: subgrid; grid-row: span 2",
    "display: grid; grid-template-rows: subgrid; grid-template-columns: 40px 1fr; grid-row: span 3",
    "display: grid; grid-template-columns: subgrid; grid-column: a / b; overflow: auto; height: 50px",
    "display: grid; grid-template-columns: [a] auto [b] 1fr; gap: 5px",
    "display: grid; grid-template-columns: [b] 1fr [a] auto auto; row-gap: 10%",
    "display: grid; grid-template-columns: repeat(auto-fill, [a] 70px [b]); overflow: auto; height: 90px",
    "display: grid; grid-template: 'a a' auto 'b c' 1fr / auto auto; height: 150px",
    "display: grid; grid-template: 'b a' 20px 'b c' auto / 30% 1fr; gap: 4px 9px",
    "display: block; grid-column: a",
    "display: block; grid-area: c",
    "display: block; grid-column: b / span 2",
];

/// Стили сверх `CSS` для случайных страниц ([`wide_edit`]).
const MORE: &[&str] = &[
    "display: block; order: 2",
    "display: block; order: -1; flex: 1 1 60px",
    "display: block; color: red; background-color: blue",
    "display: inline; color: green; visibility: hidden",
    "display: block; opacity: 0.5",
    "display: block; position: relative; z-index: 2; left: 3px",
    "display: block; position: absolute; z-index: -1; top: 0",
    "display: block; position: absolute; inset: 0; margin: auto; width: 50%; height: 50%",
    "display: block; position: sticky; top: 0",
    "display: block; transform: translate(10px, 5%)",
    "display: block; aspect-ratio: 2 / 1; width: 40%",
    "display: flex; aspect-ratio: 1 / 1; min-height: 20%",
    "display: block; width: max-content; max-width: 100%",
    "display: block; width: fit-content; float: left; clear: left",
    "display: block; height: 100%; box-sizing: border-box; padding: 4px",
    "display: block; min-height: 100%",
    "display: block; margin: 20px 0 -30px",
    "display: block; direction: rtl; text-align: end",
    "display: block; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; width: 80px",
    "display: block; contain: layout",
    "display: block; contain: size; height: 40px",
    "display: block; column-count: 2",
    "display: block; font-size: 30px; line-height: 1.5",
    "display: inline-flex; gap: 3px; vertical-align: top",
    "display: inline-grid; grid-template-columns: 40px 1fr",
    "display: inline-table; width: 100px",
    "display: table; border-collapse: collapse; border: 3px solid",
    "display: table-row",
    "display: table-caption",
    "display: list-item; list-style-position: inside",
    "display: block; writing-mode: vertical-rl",
];

/// Стили с линиями текста ([`decorated_edit`]).
const DECORATED: &[&str] = &[
    "display: block; text-decoration: underline",
    "display: block; text-decoration: overline wavy red; padding: 3px",
    "display: block; float: left; text-decoration: underline dotted",
    "display: inline; text-decoration: line-through 3px; font-size: 24px",
    "display: inline; text-decoration: underline; padding: 2px 6px",
    "display: inline-block; text-decoration: underline double; padding: 4px",
];

const WORDS: &[&str] = &[
    "",
    " ",
    "a",
    "слово",
    "несколько слов подряд",
    "длинный текст, которого хватает на перенос строки в узком боксе и на несколько строк в колонке",
    "неразрывноедлинноесловоширебокса",
];

const IMAGES: &[&str] = &[
    "display: inline; max-width: 100%; height: auto",
    "display: block; width: 50%; height: auto",
    "display: block; float: left; height: auto",
    "display: inline; vertical-align: middle",
    "display: block; position: absolute",
];

/// Виды вставок: голый текст, изображения `IMAGES`, элемент с текстом каждого стиля `CSS`.
const PARTS: usize = 1 + IMAGES.len() + CSS.len();

/// Плавающая ли вставка вида `what`.
fn floating(what: usize) -> bool {
    let css = match what {
        0 => "",
        n if n <= IMAGES.len() => IMAGES[n - 1],
        n => CSS[n - 1 - IMAGES.len()],
    };
    css.contains("float")
}

/// Генератор серий (SplitMix64): у зерна всегда одна и та же серия.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % n as u64) as usize
    }
    fn of<T: Copy>(&mut self, list: &[T]) -> T {
        list[self.below(list.len())]
    }
    fn edit(&mut self) -> Edit {
        let at = self.below(1 << 16);
        match self.below(10) {
            0..3 => Edit::Style { at, css: self.of(CSS) },
            3..6 => Edit::Insert { at, before: self.below(1 << 16), what: self.below(PARTS) },
            6..8 => Edit::Remove { at, child: self.below(1 << 16) },
            8 => Edit::Text { at, data: self.of(WORDS) },
            _ => Edit::Natural {
                at,
                w: self.of(&[0, 10, 90, 400, 900]),
                h: self.of(&[0, 15, 70, 300, 1000]),
            },
        }
    }
}

/// Правки страниц с подсетками: половина — стили `GRIDS`.
fn grid_edit(rng: &mut Rng) -> Edit {
    match rng.below(2) {
        0 => Edit::Style { at: rng.below(1 << 16), css: rng.of(GRIDS) },
        _ => rng.edit(),
    }
}

/// Правки страницы без линий текста: линии появляются и пропадают.
fn decorated_edit(rng: &mut Rng) -> Edit {
    match rng.below(2) {
        0 => Edit::Style { at: rng.below(1 << 16), css: rng.of(DECORATED) },
        _ => rng.edit(),
    }
}

/// Правки случайных страниц: ещё и стили `MORE` и `GRIDS`, переносы и классы.
fn wide_edit(rng: &mut Rng) -> Edit {
    let at = rng.below(1 << 16);
    match rng.below(10) {
        0..2 => Edit::Style { at, css: rng.of(MORE) },
        2 => Edit::Style { at, css: rng.of(GRIDS) },
        3 => Edit::Move {
            at,
            child: rng.below(1 << 16),
            to: rng.below(1 << 16),
            before: rng.below(1 << 16),
        },
        4 => Edit::Class { at, class: rng.of(&["", "tail", "head", "head tail", "count", "quote"]) },
        _ => rng.edit(),
    }
}

/// Элементы документа ниже `body` и он сам, в порядке дерева; изображения; тексты.
fn live(t: &Tree) -> (Vec<u32>, Vec<u32>, Vec<u32>) {
    let (mut els, mut imgs, mut texts) = (Vec::new(), Vec::new(), Vec::new());
    let mut stack = vec![Child::Element(t.body().expect("body"))];
    while let Some(c) = stack.pop() {
        match c {
            Child::Element(e) if t.nodes[e as usize].tag == "img" => imgs.push(e),
            Child::Element(e) => {
                els.push(e);
                stack.extend(t.nodes[e as usize].kids.iter().rev());
            }
            Child::Text(i) => texts.push(i),
        }
    }
    (els, imgs, texts)
}

/// Что изменил шаг серии: вход частичной раскладки.
#[derive(Default)]
struct Touched {
    styled: Vec<u32>,
    children: Vec<u32>,
    images: Vec<u32>,
    elements: Vec<Option<u32>>,
    texts: Vec<Option<u32>>,
}

impl Touched {
    /// Документ перенумерован ([`compact`]), номера правок — новые.
    fn renumber(&mut self, t: &mut Tree, elements: usize, texts: usize) {
        let (e, x) = compact(t);
        for list in [&mut self.styled, &mut self.children, &mut self.images] {
            *list = list.iter().filter_map(|&i| e[i as usize]).collect();
        }
        self.elements = e[..elements].to_vec();
        self.texts = x[..texts].to_vec();
    }
    fn change(&self) -> Change<'_> {
        Change {
            elements: Some(&self.elements),
            texts: Some(&self.texts),
            styled: &self.styled,
            children: &self.children,
            natural: &self.images,
        }
    }
}

/// Номера элементов и текстов — по порядку документа, снятых в `t` нет; таблицы «старый → новый».
fn compact(t: &mut Tree) -> (Vec<Option<u32>>, Vec<Option<u32>>) {
    let mut old: Vec<Option<Node>> = std::mem::take(&mut t.nodes).into_iter().map(Some).collect();
    let data = std::mem::take(&mut t.texts);
    let (mut e, mut x) = (vec![None; old.len()], vec![None; data.len()]);
    let mut stack = vec![(Child::Element(0), None)];
    while let Some((c, parent)) = stack.pop() {
        match c {
            Child::Element(i) => {
                let new = t.nodes.len() as u32;
                e[i as usize] = Some(new);
                let mut node = old[i as usize].take().expect("узел в дереве один раз");
                node.parent = parent;
                stack.extend(node.kids.iter().rev().map(|&k| (k, Some(new))));
                t.nodes.push(node);
            }
            Child::Text(i) => {
                x[i as usize] = Some(t.texts.len() as u32);
                t.texts.push(data[i as usize]);
            }
        }
    }
    for node in &mut t.nodes {
        for k in &mut node.kids {
            *k = match *k {
                Child::Element(i) => Child::Element(e[i as usize].expect("ребёнок в дереве")),
                Child::Text(i) => Child::Text(x[i as usize].expect("текст в дереве")),
            };
        }
    }
    t.natural = t.natural.drain().filter_map(|(i, v)| Some((e[i as usize]?, v))).collect();
    t.spans = t.spans.drain().filter_map(|(i, v)| Some((e[i as usize]?, v))).collect();
    t.hints = t.hints.drain().filter_map(|(i, v)| Some((e[i as usize]?, v))).collect();
    t.top = t.top.drain(..).filter_map(|i| e[i as usize]).collect();
    (e, x)
}

/// Правка документа `t`, номера — прежние; `true` — изменились только размеры изображений.
fn apply(t: &mut Tree, e: Edit, touched: &mut Touched) -> bool {
    let (els, imgs, texts) = live(t);
    match e {
        Edit::Style { at, css } => {
            // `body` — контейнер образца, его стиль не меняется.
            if let Some(&el) = els.get(1 + at % els.len()) {
                t.nodes[el as usize].style = block(css);
                touched.styled.push(el);
            }
        }
        Edit::Insert { at, before, what } => {
            let p = els[at % els.len()];
            if what == 0 {
                t.add_text(p, "вставка");
            } else if let Some(css) = IMAGES.get(what - 1) {
                let i = t.el(p, "img", css);
                t.natural.insert(i, NaturalSize::fixed(60.0, 40.0));
            } else {
                let n = t.el(p, "div", CSS[what - 1 - IMAGES.len()]);
                t.add_text(n, "новый элемент");
            }
            let kids = &mut t.nodes[p as usize].kids;
            let new = kids.pop().expect("вставленный ребёнок");
            let i = before % (kids.len() + 1);
            kids.insert(i, new);
            touched.children.push(p);
        }
        Edit::Remove { at, child } => {
            let p = els[at % els.len()];
            let kids = &mut t.nodes[p as usize].kids;
            if !kids.is_empty() {
                kids.remove(child % kids.len());
                touched.children.push(p);
            }
        }
        Edit::Text { at, data } => {
            if !texts.is_empty() {
                let i = texts[at % texts.len()];
                t.texts[i as usize] = data;
                let parent = t.nodes.iter().position(|n| n.kids.contains(&Child::Text(i)));
                touched.children.push(parent.expect("родитель текста") as u32);
            }
        }
        Edit::Natural { at, w, h } => {
            if !imgs.is_empty() {
                let i = imgs[at % imgs.len()];
                t.natural.insert(i, NaturalSize::fixed(f32::from(w), f32::from(h)));
                touched.images.push(i);
            }
            return true;
        }
        Edit::Move { at, child, to, before } => {
            let from = els[at % els.len()];
            if t.nodes[from as usize].kids.is_empty() {
                return false;
            }
            let i = child % t.nodes[from as usize].kids.len();
            let moved = t.nodes[from as usize].kids[i];
            let to = els[to % els.len()];
            // В своё поддерево не переносится.
            let mut up = Some(to);
            while let Some(e) = up {
                if moved == Child::Element(e) {
                    return false;
                }
                up = t.nodes[e as usize].parent;
            }
            t.nodes[from as usize].kids.remove(i);
            let kids = &mut t.nodes[to as usize].kids;
            kids.insert(before % (kids.len() + 1), moved);
            if let Child::Element(e) = moved {
                t.nodes[e as usize].parent = Some(to);
            }
            touched.children.extend([from, to]);
        }
        Edit::Class { at, class } => {
            let el = els[at % els.len()];
            t.nodes[el as usize].attrs.retain(|(n, _)| *n != "class");
            t.attr(el, "class", class);
            touched.styled.push(el);
        }
    }
    false
}

/// Раскладка с нуля измерителем [`Cells`].
fn wrapped(t: &Tree, hint: &ScrollbarHint) -> Layout {
    layout_with_hint(t, &mut styles(), viewport(), &Cells, hint)
}

/// Перераскладка сохранённого дерева `prev` после смены размеров изображений `images`.
fn relayout(prev: &mut Layout, t: &Tree, images: &[u32]) -> Option<Layout> {
    relayout_natural(prev, t, &mut styles(), viewport(), &TEXT, images)
}

/// Частичная раскладка после правки.
fn partial(prev: &mut Layout, t: &Tree, change: &Change<'_>) -> Result<Layout, Refusal> {
    relayout_partial(prev, t, &mut styles(), viewport(), &Cells, change)
}

/// Шаги серий: разложенные частично и отказы по причинам.
#[derive(Default)]
struct Tally {
    partial: usize,
    refused: [usize; Refusal::ALL.len()],
}

/// Серия `edits` на странице `page`, по `step` правок сразу: после каждого шага — сверка.
fn play(
    page: &dyn Fn() -> Tree,
    edits: &[Edit],
    step: usize,
    tally: &mut Tally,
) -> Result<(), String> {
    let mut t = page();
    compact(&mut t);
    let mut prev = wrapped(&t, &ScrollbarHint::default());
    for (i, batch) in edits.chunks(step).enumerate() {
        let mut touched = Touched::default();
        let (elements, texts) = (t.nodes.len(), t.texts.len());
        let top = t.top.len();
        let mut only_images = true;
        for &e in batch {
            only_images &= apply(&mut t, e, &mut touched);
        }
        touched.renumber(&mut t, elements, texts);
        let hint = prev.scrollbar_hint().renumbered(&touched.elements);
        let want = wrapped(&t, &hint);
        // Смену одних размеров берут оба входа — по очереди.
        let next = if only_images && i % 2 == 0 {
            relayout_natural(&mut prev, &t, &mut styles(), viewport(), &Cells, &touched.images)
                .ok_or(Refusal::Replaced)
        } else if t.top.len() != top {
            // Смена списка верхнего слоя частичной не бывает (`dom`, `same_frame`).
            Err(Refusal::Root)
        } else {
            partial(&mut prev, &t, &touched.change())
        };
        // Документ с вертикальным режимом письма раскладывается только целиком.
        let whole = vertical_document(&t);
        if only_images
            && !whole
            && let Err(why) = &next
        {
            return Err(format!("шаг {i}: смена размера изображения без перераскладки: {why:?}"));
        }
        prev = match next {
            Ok(l) => {
                same(&format!("шаг {i}"), &snapshot(&t, &l), &snapshot(&t, &want))?;
                if let Some((all, lost @ 1..)) = l.retained_boxes_for_testing() {
                    return Err(format!("шаг {i}: потеряно боксов {lost} из {all}"));
                }
                tally.partial += 1;
                l
            }
            Err(why) => {
                tally.refused[why as usize] += 1;
                want
            }
        };
        // Дерево этого документа: без правок, затем с другими размерами всех изображений.
        let (_, imgs, _) = live(&t);
        for (what, size) in [("без правок", None), ("новые размеры", Some((70 + 40 * i as u16, 35u16)))] {
            let changed: &[u32] = if size.is_some() { &imgs } else { &[] };
            if let Some((w, h)) = size {
                for &m in &imgs {
                    t.natural.insert(m, NaturalSize::fixed(f32::from(w), f32::from(h)));
                }
            }
            let want = wrapped(&t, &prev.scrollbar_hint().clone());
            let Some(l) =
                relayout_natural(&mut prev, &t, &mut styles(), viewport(), &Cells, changed)
            else {
                if whole {
                    prev = want;
                    continue;
                }
                return Err(format!("шаг {i}, {what}: дерево не взято"));
            };
            same(&format!("шаг {i}, {what}"), &snapshot(&t, &l), &snapshot(&t, &want))?;
            prev = l;
        }
    }
    Ok(())
}

/// Есть ли в документе вертикальный режим письма.
fn vertical_document(t: &Tree) -> bool {
    let (els, imgs, _) = live(t);
    let mut s = styles();
    let horizontal = Value::Ident(ValueId::HorizontalTb);
    els.iter().chain(&imgs).any(|&e| {
        s.resolve(t, e)
            .get(PropertyId::WritingMode)
            .is_some_and(|v| *v != horizontal)
    })
}

/// Наименьшая серия, на которой расхождение остаётся: без любой одной её правки его нет.
fn shrink(page: &dyn Fn() -> Tree, mut edits: Vec<Edit>, step: usize) -> Vec<Edit> {
    let mut i = 0;
    while i < edits.len() {
        let mut less = edits.clone();
        less.remove(i);
        if play(page, &less, step, &mut Tally::default()).is_err() {
            edits = less;
            i = 0;
        } else {
            i += 1;
        }
    }
    edits
}

/// Паника внутри раскладки серию не печатает: её называет это значение.
struct Current<'a>(&'a str, u64, &'a [Edit]);

impl Drop for Current<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("{}: зерно {}, серия {:#?}", self.0, self.1, self.2);
        }
    }
}

fn check(name: &str, page: fn() -> Tree) {
    check_with(name, page, Rng::edit);
}

fn check_with(name: &str, page: fn() -> Tree, edit: fn(&mut Rng) -> Edit) {
    let page = &page;
    let mut tally = Tally::default();
    for seed in 0..SERIES {
        let step = if seed % 2 == 0 { 1 } else { 3 };
        let mut rng = Rng(seed);
        let edits: Vec<Edit> = (0..EDITS).map(|_| edit(&mut rng)).collect();
        let current = Current(name, seed, &edits);
        let failed = play(page, &edits, step, &mut tally).is_err();
        drop(current);
        if failed {
            let least = shrink(page, edits, step);
            let why = play(page, &least, step, &mut Tally::default())
                .expect_err("наименьшая серия расходится");
            panic!("{name}: зерно {seed}, по {step}, наименьшая серия {least:#?}\n{why}");
        }
    }
    let refused: usize = tally.refused.iter().sum();
    let reasons: Vec<String> = Refusal::ALL
        .iter()
        .filter(|&&r| tally.refused[r as usize] > 0)
        .map(|&r| format!("{r:?} {}", tally.refused[r as usize]))
        .collect();
    println!(
        "отказы: {name}: {refused} из {} шагов: {}",
        refused + tally.partial,
        reasons.join(", ")
    );
    assert!(tally.partial > 0, "{name}: частичный путь не сработал ни разу");
    assert_eq!(tally.refused[Refusal::Stale as usize], 0, "{name}: снятый бокс остался в дереве");
}

type Page = (&'static str, fn() -> Tree);

/// Страницы-образцы.
const PAGES: &[Page] = &[
    ("блоки", blocks),
    ("строки", lines),
    ("плавающие", floats),
    ("flex", flex),
    ("grid", grid),
    ("таблицы", tables),
    ("позиционированные", positioned),
    ("прокрутка", scrollers),
    ("проценты", percents),
    ("вложенные", nested),
    ("липкие", sticky),
    ("формы", forms),
    ("справа налево", rtl),
    ("сдерживание", contained),
    ("таблицы с процентами", percent_tables),
    ("подсетки", subgrids),
];

const P: &str = "display: block; margin: 10px 0";

fn img(t: &mut Tree, parent: u32, css: &str) {
    let i = t.el(parent, "img", css);
    t.natural.insert(i, NaturalSize::fixed(80.0, 50.0));
}

fn blocks() -> Tree {
    let (mut t, body) = doc();
    for _ in 0..3 {
        let s = t.el(body, "section", "display: block; margin: 8px; padding: 1px 4px");
        for _ in 0..2 {
            let p = t.el(s, "p", P);
            t.add_text(p, "абзац из нескольких слов");
        }
        img(&mut t, s, IMAGES[1]);
    }
    t
}

fn lines() -> Tree {
    let (mut t, body) = doc();
    for w in ["display: block; width: 180px", "display: block; text-align: right"] {
        let p = t.el(body, "p", w);
        t.add_text(p, "начало строки ");
        let b = t.el(p, "b", "display: inline; font-size: 20px");
        t.add_text(b, "вложенный строчный");
        let i = t.el(b, "i", "display: inline-block; padding: 2px");
        t.add_text(i, "атомарный");
        t.add_text(p, " и конец строки с переносом");
        img(&mut t, p, IMAGES[0]);
    }
    t
}

fn floats() -> Tree {
    let (mut t, body) = doc();
    let s = t.el(body, "div", "display: block; width: 300px");
    img(&mut t, s, IMAGES[2]);
    for _ in 0..3 {
        let p = t.el(s, "p", P);
        t.add_text(p, "текст рядом с плавающим, которого хватает на несколько строк");
    }
    let f = t.el(s, "div", "display: block; float: right; width: 40%");
    t.add_text(f, "правый");
    let q = t.el(body, "div", "display: block");
    t.add_text(q, "следующий блок обтекает то же плавающее");
    let c = t.el(body, "div", "display: block; clear: left");
    t.add_text(c, "под плавающим");
    t
}

fn flex() -> Tree {
    let (mut t, body) = doc();
    t.bars = LINUX_BARS;
    let row = t.el(body, "div", "display: flex; gap: 4px; align-items: baseline");
    for css in ["display: block; flex: 1", "display: block", "display: block; flex: 2 0 30%"] {
        let i = t.el(row, "div", css);
        t.add_text(i, "элемент строки");
        img(&mut t, i, IMAGES[0]);
    }
    let col = t.el(body, "div", "display: flex; flex-direction: column; height: 200px");
    for css in ["display: block; flex: 1", "display: block; overflow: auto"] {
        let i = t.el(col, "div", css);
        let p = t.el(i, "p", P);
        t.add_text(p, "элемент колонки");
    }
    t
}

fn grid() -> Tree {
    let (mut t, body) = doc();
    let g = t.el(body, "div", "display: grid; grid-template-columns: 1fr 2fr auto; gap: 6px");
    for _ in 0..5 {
        let i = t.el(g, "div", "display: block");
        let p = t.el(i, "p", P);
        t.add_text(p, "ячейка сетки");
        img(&mut t, i, IMAGES[1]);
    }
    let h = t.el(body, "div", "display: grid; grid-template-rows: auto 1fr; height: 160px");
    let a = t.el(h, "div", "display: block");
    t.add_text(a, "верх");
    let b = t.el(h, "div", "display: block; height: 50%");
    t.add_text(b, "низ");
    t
}

fn tables() -> Tree {
    let (mut t, body) = doc();
    let table = t.el(body, "table", "display: table; border-spacing: 2px");
    for _ in 0..3 {
        let row = t.el(table, "tr", "display: table-row");
        for data in ["ячейка", "ячейка с длинным текстом"] {
            let c = t.el(row, "td", "display: table-cell; padding: 2px");
            t.add_text(c, data);
            img(&mut t, c, IMAGES[0]);
        }
    }
    let after = t.el(body, "p", P);
    t.add_text(after, "после таблицы");
    t
}

fn positioned() -> Tree {
    let (mut t, body) = doc();
    let rel = t.el(body, "div", "display: block; position: relative; padding: 10px");
    img(&mut t, rel, IMAGES[1]);
    let a = t.el(rel, "div", "display: block; position: absolute");
    t.add_text(a, "статичное место");
    let b = t.el(rel, "div", "display: block; position: absolute; bottom: 0; right: 0; height: 30%");
    t.add_text(b, "у низа");
    let s = t.el(rel, "div", "display: block; position: relative; top: 10%; left: 5px");
    t.add_text(s, "сдвинутый");
    let f = t.el(body, "div", "display: block; position: fixed; bottom: 0; width: 50%");
    t.add_text(f, "закреплённый");
    t
}

/// Верхний слой: в прокручиваемом преобразованном предке, друг в друге, порядок списка не как в
/// документе.
fn top_layer() -> Tree {
    let (mut t, body) = doc();
    let up = t.el(body, "div", "display: block; position: relative; transform: translate(10px, 5px); overflow: hidden; height: 60px");
    t.add_text(up, "предок");
    let a = t.el(up, "dialog", "display: block; position: fixed; inset: 0; margin: auto; width: fit-content; height: fit-content");
    t.add_text(a, "первый");
    let inner = t.el(a, "div", "display: block; position: absolute; left: 10%");
    t.add_text(inner, "внутри");
    let b = t.el(a, "div", "display: block; position: absolute; opacity: 0.5");
    t.add_text(b, "вложенный");
    let c = t.el(body, "div", "display: flex");
    let d = t.el(c, "div", "display: contents");
    t.add_text(d, "третий");
    t.add_text(c, "после");
    t.top = vec![d, a, b];
    t
}

fn scrollers() -> Tree {
    let (mut t, body) = doc();
    t.bars = LINUX_BARS;
    for css in [
        "display: block; overflow: auto; height: 80px; width: 150px",
        "display: block; overflow: auto; max-height: 100px",
        "display: block; overflow: scroll; height: 60px",
    ] {
        let s = t.el(body, "div", css);
        img(&mut t, s, IMAGES[1]);
        let p = t.el(s, "p", "display: block; position: relative; top: 3px");
        t.add_text(p, "содержимое прокрутки, которого больше, чем места");
    }
    t
}

/// [`scrollers`] со своими полосами: толщина — от состояния полосы.
fn own_bars() -> Tree {
    let mut t = scrollers();
    for i in 0..t.nodes.len() as u32 {
        if t.nodes[i as usize].tag == "div" {
            t.attr(i, "class", "own");
        }
    }
    t
}

fn percents() -> Tree {
    let (mut t, body) = doc();
    let a = t.el(body, "div", "display: block; height: 300px; width: 80%");
    let b = t.el(a, "div", "display: block; height: 50%; padding: 2%");
    img(&mut t, b, "display: block; height: 100%");
    let c = t.el(a, "div", "display: block; height: calc(30% - 5px); margin: 0 10%");
    t.add_text(c, "высота от родителя");
    let d = t.el(body, "div", "display: block");
    let e = t.el(d, "div", "display: block; height: 50%; min-height: 10%");
    t.add_text(e, "проценты от неопределённой высоты");
    t
}

/// Как подвал и заголовок github: блок с обрезкой и строками внутри grid, flex и grid.
fn nested() -> Tree {
    let (mut t, body) = doc();
    t.bars = LINUX_BARS;
    let outer = t.el(body, "div", "display: grid; grid-template-columns: 2fr 1fr; gap: 8px");
    for _ in 0..2 {
        let g = t.el(outer, "div", "display: grid");
        let f = t.el(g, "div", "display: flex; align-items: center; gap: 4px");
        img(&mut t, f, "display: block; width: 24px; height: auto");
        let p = t.el(f, "p", "display: grid; margin: 0");
        let name = t.el(p, "span", "display: block; overflow: hidden; white-space: nowrap");
        t.add_text(name, "имя");
        let caret = t.el(name, "span", "display: inline-block; width: 2px");
        t.add_text(caret, "");
        let h = t.el(g, "h1", "display: block; position: relative");
        let line = t.el(h, "span", "display: block");
        t.add_text(line, "строка заголовка");
        let fl = t.el(h, "span", "display: block; float: left");
        t.add_text(fl, "сбоку");
    }
    t
}

fn sticky() -> Tree {
    let (mut t, body) = doc();
    t.bars = LINUX_BARS;
    let s = t.el(body, "div", "display: block; overflow: auto; height: 120px; width: 220px");
    for css in ["display: block; position: sticky; top: 0", "display: block; position: sticky; bottom: 10%; height: 30%"] {
        let sec = t.el(s, "section", "display: block; padding: 4px");
        let h = t.el(sec, "h2", css);
        t.add_text(h, "липкий заголовок");
        img(&mut t, sec, IMAGES[1]);
        let p = t.el(sec, "p", P);
        t.add_text(p, "содержимое раздела под заголовком");
    }
    t
}

fn forms() -> Tree {
    let (mut t, body) = doc();
    let form = t.el(body, "form", "display: block; width: 320px");
    for css in ["display: block; height: 120px; padding: 6px; border: 2px solid", "display: block; min-width: min-content"] {
        let f = t.el(form, "fieldset", css);
        let l = t.el(f, "legend", "display: block; padding: 0 2px");
        t.add_text(l, "подпись");
        let row = t.el(f, "div", "display: block; height: 50%");
        img(&mut t, row, IMAGES[0]);
        t.el(row, "input", "display: inline-block; width: 90px; height: 24px");
        let b = t.el(f, "button", "display: inline-block; height: 40px; padding: 1px 6px");
        t.add_text(b, "кнопка");
        img(&mut t, b, IMAGES[3]);
    }
    t
}

fn rtl() -> Tree {
    let (mut t, body) = doc();
    t.bars = LINUX_BARS;
    let r = t.el(body, "div", "display: block; direction: rtl; width: 400px; position: relative");
    let s = t.el(r, "div", "display: block; overflow: auto; height: 90px; width: 60%");
    img(&mut t, s, IMAGES[2]);
    let p = t.el(s, "p", "display: block; width: 300px");
    t.add_text(p, "текст справа налево рядом с плавающим");
    let f = t.el(r, "div", "display: flex; gap: 5px");
    for css in ["display: block; flex: 1", "display: block"] {
        let i = t.el(f, "div", css);
        t.add_text(i, "элемент");
        img(&mut t, i, IMAGES[0]);
    }
    let a = t.el(r, "div", "display: block; position: absolute; top: 20%");
    t.add_text(a, "статичное место");
    t
}

fn contained() -> Tree {
    let (mut t, body) = doc();
    t.bars = LINUX_BARS;
    let row = t.el(body, "div", "display: flex; align-items: baseline; height: 150px");
    for css in [
        "display: block; contain: layout; position: relative",
        "display: block; contain: size; width: 70px; height: 50%",
        "display: block; contain: inline-size; overflow: auto",
        "display: block; contain: strict; width: 25%; height: 60px",
    ] {
        let c = t.el(row, "div", css);
        img(&mut t, c, IMAGES[1]);
        let p = t.el(c, "p", P);
        t.add_text(p, "сдержанное содержимое");
        let a = t.el(c, "div", "display: block; position: fixed; right: 0; height: 20%");
        t.add_text(a, "вынесенный");
    }
    t
}

fn percent_tables() -> Tree {
    let (mut t, body) = doc();
    t.bars = LINUX_BARS;
    let outer = t.el(body, "div", "display: block; overflow: auto; height: 160px; width: 300px");
    for css in [
        "display: table; height: 50%; border-collapse: collapse; border: 3px solid",
        "display: table; height: 80%; width: 100%; table-layout: fixed",
    ] {
        let table = t.el(outer, "table", css);
        for h in ["display: table-row; height: 40%", "display: table-row"] {
            let row = t.el(table, "tr", h);
            for css in [
                "display: table-cell; border: 1px solid; vertical-align: baseline",
                "display: table-cell; border: 4px solid; height: 60%",
            ] {
                let c = t.el(row, "td", css);
                let d = t.el(c, "div", "display: block; height: 100%");
                t.add_text(d, "ячейка");
                img(&mut t, d, IMAGES[0]);
            }
        }
    }
    t
}

/// Режимы письма: вертикальный блок в горизонтальном и наоборот, с полосами. Сохранённое дерево
/// такой документ не держит, поэтому страница только в сверке сброса.
fn vertical() -> Tree {
    let (mut t, body) = doc();
    let s = t.el(body, "div", "display: block; overflow: auto; width: 260px; height: 140px");
    for (outer, inner) in [("vertical-rl", "horizontal-tb"), ("vertical-lr", "vertical-rl")] {
        let css: &'static str = match outer {
            "vertical-rl" => "display: block; writing-mode: vertical-rl; height: 50%; position: relative; top: 3px",
            _ => "display: block; writing-mode: vertical-lr; overflow: auto; max-height: 90px",
        };
        let v = t.el(s, "div", css);
        t.add_text(v, "вертикальный текст, которого хватает на несколько строк");
        let css: &'static str = match inner {
            "horizontal-tb" => "display: block; writing-mode: horizontal-tb; width: 50%; overflow: auto; height: 40px",
            _ => "display: flex; writing-mode: vertical-rl; width: 60%",
        };
        let h = t.el(v, "div", css);
        img(&mut t, h, IMAGES[1]);
        let p = t.el(h, "p", P);
        t.add_text(p, "содержимое в своём режиме письма");
    }
    t
}

/// Подсетки по одной и по обеим осям, вложенные; дорожки родителей — от содержимого, от ширины
/// (полоса прокрутки меняет её и число повторов `auto-fill`) и от высоты.
fn subgrids() -> Tree {
    let (mut t, body) = doc();
    let cell = |t: &mut Tree, at: u32, css: &str| {
        let c = t.el(at, "div", &format!("display: block; {css}"));
        t.add_text(c, "ячейка подсетки");
        c
    };
    let g = t.el(
        body,
        "div",
        "display: grid; grid-template-columns: [a] auto [b] 1fr [c] auto; gap: 6px; width: 320px",
    );
    let s = t.el(
        g,
        "div",
        "display: grid; grid-template-columns: subgrid; grid-column: 1 / -1; padding: 0 8px",
    );
    let c = cell(&mut t, s, "");
    img(&mut t, c, IMAGES[1]);
    let both = "display: grid; grid-template: subgrid / subgrid; grid-area: span 2 / b / auto / -1";
    let deep = t.el(s, "div", both);
    for css in ["", "grid-column: span 2", "height: 100%"] {
        let c = cell(&mut t, deep, css);
        img(&mut t, c, "display: block; height: auto");
    }
    let rows = t.el(
        g,
        "div",
        "display: grid; grid-template-rows: subgrid; grid-row: span 2; grid-template-columns: auto 1fr",
    );
    let c = cell(&mut t, rows, "");
    img(&mut t, c, "display: block; height: auto");
    cell(&mut t, rows, "grid-row: 2; min-height: 30%");
    cell(&mut t, g, "grid-column: b / c");
    let scroller = t.el(
        body,
        "div",
        "display: grid; grid-template-columns: repeat(auto-fill, [a] 25%); overflow: auto; \
         width: 260px; height: 110px",
    );
    let s = t.el(
        scroller,
        "div",
        "display: grid; grid-template-columns: subgrid; grid-column: 1 / -1; column-gap: 10%",
    );
    for css in ["grid-column: a 2 / span 2", "", "grid-column: a -1"] {
        let c = cell(&mut t, s, css);
        img(&mut t, c, IMAGES[1]);
    }
    t
}

#[test]
fn partial_layout_subgrids() {
    check_with("подсетки", subgrids, grid_edit);
}

#[test]
fn partial_layout_sticky() {
    check("липкие", sticky);
}

#[test]
fn partial_layout_forms() {
    check("формы", forms);
}

#[test]
fn partial_layout_rtl() {
    check("справа налево", rtl);
}

#[test]
fn partial_layout_contained() {
    check("сдерживание", contained);
}

#[test]
fn partial_layout_percent_tables() {
    check("таблицы с процентами", percent_tables);
}

/// Высота основы процентов — в ключе замера (`Cache::key_parent_height`): `max-content` колонки с переносом меряется
/// от высоты прокрутки до полосы (100px, один столбец) и после неё (92.5px, два).
#[test]
fn percent_basis_change_remeasures() {
    let (mut t, body) = doc();
    t.bars = LINUX_BARS;
    let s = t.el(body, "div", "display: block; overflow: auto; width: 300px; height: 200px");
    let f = t.el(s, "div", "display: flex; flex-flow: column wrap; width: max-content; height: 50%");
    for _ in 0..2 {
        t.el(f, "div", "display: block; width: 40px; height: 50px; flex: none");
    }
    t.el(s, "div", "display: block; width: 500px; height: 1px");
    let l = full(&t, &ScrollbarHint::default());
    assert_eq!(l.border_box(f).map(|b| b.size.width), Some(px(80.0)));
}

/// Замеры многоколоночного контейнера (`Multicol::measured`) — от прежнего содержимого.
#[test]
fn multicol_measure_follows_content() {
    let mut bad = Vec::new();
    for outer in [
        "display: flex",
        "display: flex; flex-direction: column; align-items: flex-start",
        "display: grid; grid-template-columns: auto 1fr",
        "display: block; float: left",
    ] {
        let (mut t, body) = doc();
        let o = t.el(body, "div", outer);
        let c = t.el(o, "div", "display: block; column-count: 2; column-gap: 10px");
        img(&mut t, c, "display: block");
        let i = t.nodes.len() as u32 - 1;
        let mut prev = full(&t, &ScrollbarHint::default());
        t.natural.insert(i, NaturalSize::fixed(120.0, 90.0));
        let got = relayout(&mut prev, &t, &[i]).expect("дерево прошлой раскладки");
        let want = full(&t, &ScrollbarHint::default());
        if same("размер", &snapshot(&t, &got), &snapshot(&t, &want)).is_err() {
            bad.push(outer);
        }
    }
    assert!(bad.is_empty(), "{bad:?}");
}

#[test]
fn partial_layout_blocks() {
    check("блоки", blocks);
}

#[test]
fn partial_layout_lines() {
    check("строки", lines);
}

#[test]
fn partial_layout_decorations() {
    check_with("линии текста", lines, decorated_edit);
}

#[test]
fn partial_layout_floats() {
    check("плавающие", floats);
}

#[test]
fn partial_layout_flex() {
    check("flex", flex);
}

#[test]
fn partial_layout_grid() {
    check("grid", grid);
}

#[test]
fn partial_layout_tables() {
    check("таблицы", tables);
}

#[test]
fn partial_layout_positioned() {
    check("позиционированные", positioned);
}

#[test]
fn partial_layout_top_layer() {
    check("top_layer", top_layer);
}

/// Рядом с верхним слоем, у его предка и в нём самом подряд вставляют и снимают детей: его боксы
/// остаются на месте, новые боксы на номерах снятых им не мешают.
#[test]
fn partial_layout_top_layer_among_children() {
    let page = || {
        let (mut t, body) = doc();
        let p = t.el(body, "p", P);
        t.add_text(p, "до");
        let up = t.el(body, "section", "display: block; position: relative; left: 40px; opacity: 0.5; overflow: hidden");
        t.add_text(up, "текст рядом");
        let wrap = t.el(up, "div", "display: block; padding: 3px");
        let d = t.el(wrap, "dialog", "display: block; position: absolute; left: 10%; top: 20px; padding: 5px");
        let q = t.el(d, "p", P);
        t.add_text(q, "в диалоге");
        let e = t.el(d, "aside", "display: block; position: fixed; right: 0; bottom: 0; width: 25%");
        t.add_text(e, "вложенный");
        t.top = vec![e, d];
        t
    };
    let mut t = page();
    compact(&mut t);
    let mut prev = wrapped(&t, &ScrollbarHint::default());
    for step in 0..120 {
        // Один шаг вставляет в начало или конец, следующий снимает то же место.
        let (tag, first) = [("body", true), ("section", true), ("div", false), ("dialog", true), ("aside", false), ("body", false)][step / 2 % 6];
        let to = nth(&t, tag, 0);
        let (elements, texts) = (t.nodes.len(), t.texts.len());
        if step % 2 == 0 {
            let n = t.el(to, "article", ["display: block; height: 7px", "display: inline-block", "display: block; float: left"][step / 12 % 3]);
            let i = t.el(n, "b", "display: inline");
            t.add_text(i, "новый");
        }
        let kids = &mut t.nodes[to as usize].kids;
        match (step % 2 == 0, first) {
            (true, true) => kids.rotate_right(1),
            (false, true) => _ = kids.remove(0),
            (false, false) => _ = kids.pop(),
            (true, false) => {}
        }
        let mut touched = Touched { children: vec![to], ..Touched::default() };
        touched.renumber(&mut t, elements, texts);
        let want = wrapped(&t, &prev.scrollbar_hint().renumbered(&touched.elements));
        prev = partial(&mut prev, &t, &touched.change()).unwrap_or_else(|why| panic!("шаг {step}, {tag}: отказ {why:?}"));
        assert_eq!(prev.retained_boxes_for_testing().map(|(_, lost)| lost), Some(0), "шаг {step}, {tag}: потерянные боксы");
        same(&format!("шаг {step}, {tag}"), &snapshot(&t, &prev), &snapshot(&t, &want)).unwrap();
    }
}

/// Пересобранный `::backdrop` с полосами держит новый стиль и в следующих раскладках.
#[test]
fn partial_layout_fresh_backdrop() {
    let (mut t, body) = doc();
    t.bars = LINUX_BARS;
    let p = t.el(body, "p", P);
    t.add_text(p, "рядом");
    let d = t.el(body, "dialog", "display: block; position: fixed; left: 10px; top: 10px; width: 50px");
    t.attr(d, "class", "bars");
    t.top = vec![d];
    let mut prev = wrapped(&t, &ScrollbarHint::default());
    for (step, styled) in [("подложка шире", d), ("соседний абзац", p), ("ещё раз", p)] {
        if styled == d {
            t.nodes[d as usize].attrs = vec![("class", "bars wide")];
        } else {
            t.nodes[p as usize].style = block(if step == "ещё раз" { P } else { "display: block; height: 70px" });
        }
        let change = Change { elements: None, texts: None, styled: &[styled], children: &[], natural: &[] };
        let want = wrapped(&t, prev.scrollbar_hint());
        prev = partial(&mut prev, &t, &change).unwrap_or_else(|why| panic!("{step}: отказ {why:?}"));
        same(step, &snapshot(&t, &prev), &snapshot(&t, &want)).unwrap();
    }
}

/// Элемент верхнего слоя, у которого бокса не бывает, правкам рядом не мешает.
#[test]
fn partial_layout_top_layer_without_box() {
    for tag in ["br", "wbr", "noscript", "embed"] {
        let page = || {
            let (mut t, body) = doc();
            let up = t.el(body, "div", "display: block");
            let e = t.el(up, tag, "display: block; position: fixed; inset: 0");
            let p = t.el(up, "p", P);
            t.add_text(p, "рядом");
            t.top = vec![e];
            t
        };
        let (t, l) = agrees(page, text_in("div", 0));
        assert!(l.border_box(nth(&t, tag, 0)).is_none(), "{tag}");
        assert_eq!(refusal(page, text_in("p", 0)), None, "{tag}");
    }
}

/// Элемент верхнего слоя с пунктом списка переставлен среди пунктов: бокс его у окна, а номера
/// меняются — отказ. Без пунктов вокруг вставка рядом номеров не меняет.
#[test]
fn partial_layout_top_layer_renumbers() {
    const ITEM: &str = "display: list-item; list-style-type: decimal; list-style-position: inside";
    let page = |around: &'static str| {
        move || {
            let (mut t, body) = doc();
            // «9.» и «10.» разной ширины: номер виден по месту текста.
            let ol = t.el(body, "ol", "display: block");
            t.attr(ol, "start", "9");
            let s = t.el(ol, "div", "display: block");
            let d = t.el(s, "dialog", "display: block; position: absolute");
            let i = t.el(d, "li", ITEM);
            t.add_text(i, "в диалоге");
            let p = t.el(s, "p", around);
            t.add_text(p, "рядом");
            t.top = vec![d];
            t
        }
    };
    let turn = |t: &mut Tree| {
        let s = nth(t, "div", 0);
        t.nodes[s as usize].kids.reverse();
        Touched { children: vec![s], ..Touched::default() }
    };
    let (before, mut after) = (page(ITEM)(), page(ITEM)());
    turn(&mut after);
    let text = |t: &Tree| {
        let l = wrapped(t, &ScrollbarHint::default());
        l.paint(t, &ScrollState::default()).iter().map(|i| format!("{i:?}")).collect::<Vec<_>>()
    };
    assert_ne!(text(&before), text(&after), "номера от места диалога не зависят");
    assert_eq!(refusal(page(ITEM), turn), Some(Refusal::Generated));
    agrees(page(P), text_in("div", 0));
}

#[test]
fn partial_layout_scrollers() {
    check("прокрутка", scrollers);
}

/// Среди правок — снятие контейнера со своими полосами, появление и уход переполнения, смена
/// действующих правил полосы.
#[test]
fn partial_layout_own_bars() {
    check_with("свои полосы", own_bars, |rng| match rng.below(3) {
        0 => Edit::Class {
            at: rng.below(1 << 16),
            class: rng.of(&["", "own", "own wide", "own gone", "wide", "gone"]),
        },
        _ => rng.edit(),
    });
}

#[test]
fn partial_layout_percents() {
    check("проценты", percents);
}

#[test]
fn partial_layout_nested() {
    check("вложенные", nested);
}

/// Повтор раскладки таблицы: ячейки нетронутой строки отвечают замером из кэша вместе с базовой
/// линией, и высота строки прежняя.
#[test]
fn table_repeat_keeps_cell_baselines() {
    let (mut t, body) = doc();
    let table = t.el(body, "table", "display: table; border-spacing: 0");
    let mut images = Vec::new();
    for _ in 0..2 {
        let row = t.el(table, "tr", "display: table-row");
        let a = t.el(row, "td", "display: table-cell; vertical-align: baseline; padding: 0 0 30px");
        img(&mut t, a, IMAGES[0]);
        images.push(t.nodes.len() as u32 - 1);
        let b = t.el(row, "td", "display: table-cell; vertical-align: baseline; padding: 0 0 5px");
        t.add_text(b, "первая строка");
        // Ниже базовой линии есть содержимое: замер без неё взял бы низ ячейки.
        let below = t.el(b, "div", "display: block; height: 40px");
        t.add_text(below, "ниже");
    }
    let mut prev = full(&t, &ScrollbarHint::default());
    let want = snapshot(&t, &prev);
    for _ in 0..2 {
        let l = relayout(&mut prev, &t, &images[1..]).expect("дерево прошлой раскладки");
        assert_eq!(same("повтор", &snapshot(&t, &l), &want), Ok(()));
        prev = l;
    }
}

/// Вложенные контейнеры прокрутки с плавающими, колонками, `aspect-ratio` и процентами высоты:
/// всё, что зависит от данных вне ключа кэша раскладки.
fn unkeyed() -> Tree {
    let (mut t, body) = doc();
    let row = t.el(body, "div", "display: flex; gap: 4px; width: 420px");
    for css in ["display: block; flex: 1", "display: flex; flex: 1; flex-direction: column"] {
        let outer = t.el(row, "div", css);
        let s = t.el(outer, "div", "display: block; overflow: auto; height: 120px");
        let moved = t.el(s, "p", "display: block; position: relative; top: 5px; left: 9px");
        t.add_text(moved, "сдвинутый ребёнок контейнера");
        let fixed = t.el(s, "div", "display: block; width: 150px");
        let f = t.el(fixed, "div", "display: block; float: right; width: 60px; height: 50px");
        t.add_text(f, "сбоку");
        let p = t.el(fixed, "p", P);
        t.add_text(p, "текст рядом с плавающим в боксе заданной ширины");
        let inner = t.el(s, "div", "display: block; overflow: auto; height: 50%");
        img(&mut t, inner, "display: block; width: 300px; height: 80%");
        let cols = t.el(s, "div", "display: block; column-count: 2; column-gap: 10px");
        for _ in 0..3 {
            let c = t.el(cols, "p", P);
            t.add_text(c, "абзац в колонках, которого хватает на перенос");
        }
        let ratio = t.el(s, "div", "display: flex; height: 40%");
        let r = t.el(ratio, "div", "display: block; aspect-ratio: 2 / 1; min-height: 10%");
        t.add_text(r, "доля");
        let abs = t.el(s, "div", "display: block; position: absolute; height: 20%; right: 0");
        t.add_text(abs, "вынесенный");
    }
    t
}

/// Точный сброс кэшей между проходами (сдвиги `relative`, полосы контейнеров) даёт то же, что
/// полный: страницы-образцы с полосами, занимающими место, без подсказки, и повтор их дерева.
#[test]
fn precise_reset_matches_full_reset() {
    for (name, page) in PAGES.iter().chain(&[("вне ключа", unkeyed as fn() -> Tree), ("режимы письма", vertical)]) {
        let (mut mine, mut full_work) = (0, 0);
        for seed in 0..SERIES {
            let mut rng = Rng(1000 + seed);
            let mut t = page();
            t.bars = LINUX_BARS;
            for i in 0..=EDITS {
                let run = |t: &Tree| {
                    let before = layout_counts_for_testing();
                    let mut l = full(t, &ScrollbarHint::default());
                    let first = (snapshot(t, &l), l.scrollbar_hint().clone());
                    let again = relayout(&mut l, t, &live(t).1).map(|l| snapshot(t, &l));
                    (first, again, layout_counts_for_testing().since(before))
                };
                let (got, got_again, work) = run(&t);
                let (want, want_again, all) = LayoutCounts::with_full_reset(|| run(&t));
                let at = format!("{name}: зерно {seed}, правок {i}");
                assert_eq!(same(&at, &got.0, &want.0), Ok(()));
                assert_eq!(got.1, want.1, "{at}: полосы");
                assert_eq!(got_again.is_some(), want_again.is_some(), "{at}: повтор");
                if let (Some(g), Some(w)) = (&got_again, &want_again) {
                    assert_eq!(same(&format!("{at}, повтор"), g, w), Ok(()));
                }
                assert_eq!(work.computes, all.computes, "{at}");
                mine += work.performs;
                full_work += all.performs;
                apply(&mut t, rng.edit(), &mut Touched::default());
            }
        }
        // Вертикальный режим письма сбрасывает всё сам (`invalidate`).
        if *name != "режимы письма" {
            assert!(mine * 20 <= full_work * 19, "{name}: {mine} против {full_work}");
        }
    }
}

/// Повтор сохранённого дерева без правок отвечает из кэша целиком. Где полосы контейнеров или
/// `sticky` меняют стиль между проходами, раскладывается заново не больше половины.
#[test]
fn repeat_without_edits_is_cached() {
    let work = || layout_counts_for_testing();
    for (name, page) in PAGES {
        let t = page();
        let before = work();
        let mut l = full(&t, &ScrollbarHint::default());
        let fresh = work().since(before).performs;
        let before = work();
        drop(relayout(&mut l, &t, &[]).expect("дерево прошлой раскладки"));
        let kept = work().since(before).performs;
        let limit = match *name {
            "прокрутка" | "липкие" | "сдерживание" => fresh / 2,
            _ => 0,
        };
        assert!(kept <= limit, "{name}: {kept} из {fresh}");
    }
}

/// Страница из 16 вложенных уровней; вид уровня `i` — `kinds[i % kinds.len()]`: `flex` или
/// `ячейка` — контекст с плавающим, прочее — стиль flex-элемента с `aspect-ratio`.
fn nested_levels(kinds: &[&str]) -> Tree {
    let mut t = Tree::new("display: block");
    t.bars = LINUX_BARS;
    let body = t.el(0, "body", "display: block");
    let mut at = body;
    for i in 0..16 {
        let (outer, inner) = match kinds[i % kinds.len()] {
            "flex" => ("display: flex", "display: block"),
            "ячейка" => ("display: table", "display: table-cell"),
            css => {
                at = t.el(at, "div", &format!("display: flex; aspect-ratio: 2 / 1; {css}"));
                let p = t.el(at, "div", "display: block");
                t.add_text(p, "lorem ipsum");
                continue;
            }
        };
        let c = t.el(at, "div", outer);
        let c = t.el(c, "div", inner);
        let f = t.el(c, "div", "display: block; float: left; width: 10px; height: 30px");
        t.add_text(f, "a");
        let p = t.el(c, "div", "display: block");
        t.add_text(p, "lorem ipsum");
        at = t.el(c, "div", "display: block");
    }
    t.add_text(at, "lorem ipsum");
    t.el(body, "div", "display: block; height: 2000px");
    t
}

/// Вложенные подсетки: по колонкам, по строкам, по обеим осям, с чередованием и через свою сетку;
/// число уровней и предел. С `baseline` замер базовой линии и раскладка — разные вычисления, и
/// работа растёт с глубиной в разы: таких уровней меньше.
const SUBGRID_LEVELS: [(&[&str], usize, u64); 15] = [
    (&["grid-template-columns: subgrid"], 16, 300),
    (&["grid-template-rows: subgrid"], 16, 450),
    (&["grid-template: subgrid / subgrid"], 16, 200),
    (&["grid-template-columns: subgrid", "grid-template-rows: subgrid"], 16, 242),
    (&["", "grid-template-columns: subgrid"], 16, 350),
    (&["grid-template-rows: subgrid; align-items: baseline"], 16, 500),
    (&["grid-template: subgrid / subgrid; align-items: baseline"], 16, 250),
    (&["grid-template-columns: subgrid; align-items: baseline", "grid-template-rows: subgrid"], 16, 258),
    (&["grid-template-columns: subgrid; align-items: baseline", "grid-template: subgrid / subgrid; align-items: baseline"], 16, 1_692),
    (&["", "grid-template-columns: subgrid; align-items: baseline"], 16, 600),
    (&["align-items: baseline", "grid-template-columns: subgrid"], 16, 600),
    (&["align-items: baseline"], 8, 1_900),
    (&["grid-template-columns: subgrid; align-items: baseline"], 8, 1_900),
    (&["grid-template-columns: subgrid; align-items: baseline", "grid-template-rows: subgrid; align-items: baseline"], 10, 1_900),
    (&["align-items: baseline", "grid-template-columns: subgrid; align-items: baseline"], 8, 1_900),
];

/// `levels` вложенных подсеток внутри сетки 2×2; стиль уровня `i` — `kinds[i % kinds.len()]`.
fn nested_subgrids(kinds: &[&str], levels: usize) -> Tree {
    let mut t = Tree::new("display: block");
    t.bars = LINUX_BARS;
    let body = t.el(0, "body", "display: block");
    let mut at = t.el(body, "div", "display: grid; grid-template: auto auto / auto 1fr");
    for i in 0..levels {
        let p = t.el(at, "div", "display: block; grid-area: 1 / 1");
        t.add_text(p, "lorem ipsum");
        let css = kinds[i % kinds.len()];
        at = t.el(at, "div", &format!("display: grid; grid-area: 1 / 1 / span 2 / span 2; {css}"));
    }
    t.add_text(at, "lorem ipsum");
    t.el(body, "div", "display: block; height: 2000px");
    t
}

/// Число вычислений мимо кэша, замеры тоже, на вложенных контейнерах, чьи данные идут потомкам
/// вне ключа кэша: сброс потомков при каждой раскладке контейнера удваивал бы его на каждом
/// уровне. С нуля прохода два (полоса окна), с подсказкой полос — один.
#[test]
fn nested_unkeyed_work_is_bounded() {
    for (kinds, limit) in [
        (&[""][..], 500),
        (&["align-items: flex-start"], 700),
        (&["flex-wrap: wrap"], 600),
        (&["flex-wrap: wrap; align-items: flex-start"], 700),
        (&["flex-direction: column"], 400),
        (&["flex-direction: column; align-items: flex-start"], 35_000),
        (&["flex-flow: column wrap"], 450),
        (&["flex-flow: column wrap; align-items: flex-start"], 700),
        (&["flex"], 700),
        (&["ячейка"], 650),
        (&["", "flex"], 700),
        (&["flex-direction: column", "ячейка"], 450),
        (&["flex-wrap: wrap", "flex"], 700),
    ] {
        bounded(kinds, &nested_levels(kinds), limit);
    }
    for (kinds, levels, limit) in SUBGRID_LEVELS {
        bounded(kinds, &nested_subgrids(kinds, levels), limit);
    }
}

fn bounded(kinds: &[&str], t: &Tree, limit: u64) {
    let work = layout_counts_for_testing;
    let before = work();
    let l = full(t, &ScrollbarHint::default());
    let fresh = work().since(before).uncached;
    let before = work();
    full(t, l.scrollbar_hint());
    let hinted = work().since(before).uncached;
    assert!(fresh <= limit, "{kinds:?}: с нуля {fresh}");
    assert!(hinted <= limit / 2, "{kinds:?}: с подсказкой {hinted}");
}

/// Замер руками: `performs` раскладок с нуля и перераскладок сохранённого дерева по страницам.
#[test]
#[ignore = "замер, не проверка"]
fn performs_by_page() {
    let work = || layout_counts_for_testing();
    for (name, page) in PAGES {
        let (mut fresh, mut kept) = (0, 0);
        for seed in 0..SERIES {
            let mut rng = Rng(seed);
            let mut t = page();
            for _ in 0..EDITS {
                apply(&mut t, rng.edit(), &mut Touched::default());
                let before = work();
                let mut l = full(&t, &ScrollbarHint::default());
                fresh += work().since(before).performs;
                let before = work();
                drop(relayout(&mut l, &t, &[]));
                kept += work().since(before).performs;
            }
        }
        println!("{name}: с нуля {fresh}, повтор без правок {kept}");
    }
}

/// Случайные страницы: раскладка по запомненному против полного сброса перед каждым проходом.
mod search {
    use super::{
        Edit, LINUX_BARS, LayoutCounts, NaturalSize, Refusal, Rng, ScrollbarHint, Tally, Tree, doc,
        full, live, play, relayout, same, shrink, snapshot, wide_edit,
    };

enum What {
    Text(&'static str),
    Img(&'static str, f32),
    Div(String),
}
struct Item {
    parent: usize,
    what: What,
}

/// Сетка со случайными дорожками, именами, промежутками и местом у родителя; через одну ось —
/// подсетка.
fn grid(rng: &mut Rng) -> String {
    let mut s = String::from("display: grid");
    for axis in ["columns", "rows"] {
        s += &match rng.below(2) {
            0 => format!("; grid-template-{axis}: {}", rng.of(&["subgrid", "subgrid", "subgrid [b] [a]"])),
            _ => match rng.of(&["", "", "auto auto", "[a] auto [b] 1fr", "1fr 2fr", "[b] 30% [a] auto", "50px min-content", "100px 60px 40px",
                "40px 80px", "repeat(auto-fill, [a] 40px)", "repeat(auto-fill, [a] 20% [b])", "fit-content(60px) auto", "minmax(0, 1fr) max-content"]) {
                "" => String::new(),
                tracks => format!("; grid-template-{axis}: {tracks}"),
            },
        };
    }
    s += rng.of(&["", "", "; gap: 4px", "; column-gap: 10%", "; row-gap: 9px", "; gap: 10% 3px"]);
    s += rng.of(&["", "", "", "; padding: 3px", "; margin: 5px", "; border: 2px solid"]);
    s += rng.of(&["", "", "", "; overflow: auto", "; width: 120px", "; height: 90px", "; height: 50%", "; min-height: 100%",
        "; align-items: start", "; justify-items: center", "; direction: rtl", "; position: relative; top: 4px",
        "; aspect-ratio: 1 / 1", "; grid-auto-flow: column", "; position: absolute", "; contain: size"]);
    s += rng.of(&["", "", "", "; align-items: baseline"]);
    s
}

/// `grids` — страницы с вложенными сетками и подсетками.
fn spec(rng: &mut Rng, vertical: bool, grids: bool) -> Vec<Item> {
    fn css(rng: &mut Rng, vertical: bool) -> String {
        let mut s = String::from("display: ");
        s += rng.of(&["inline", "inline", "block", "block", "block", "flex", "flex; flex-direction: column", "inline-block", "flow-root", "grid", "table; border-collapse: collapse", "table-cell", "flex; flex-flow: column wrap"]);
        s += rng.of(&["", "", "", "; width: 50%", "; width: 120px", "; width: 600px", "; width: max-content"]);
        s += rng.of(&["", "", "", "; height: 50%", "; height: 100%", "; height: 90px"]);
        s += rng.of(&["", "", "", "; overflow: auto", "; float: left", "; float: right", "; aspect-ratio: 1 / 1",
            "; aspect-ratio: 2 / 1", "; column-count: 2", "; position: relative; top: 4px", "; position: absolute",
            "; min-height: 30%", "; max-height: 60%", "; flex: none", "; flex: 1", "; min-width: 0", "; clear: left",
            "; align-items: flex-start", "; margin: 7px 0", "; position: sticky; top: 0", "; direction: rtl", "; contain: layout", "; contain: size"]);
        s += rng.of(&["", "", "", "", "; overflow: auto", "; float: left", "; position: relative; left: 3px", "; aspect-ratio: 1 / 1"]);
        if vertical {
            s += rng.of(&["", "", "; writing-mode: vertical-rl", "; writing-mode: horizontal-tb"]);
        }
        s
    }
    fn place(rng: &mut Rng) -> &'static str {
        rng.of(&["", "", "; grid-column: span 2", "; grid-row: span 2", "; grid-area: span 2 / span 2", "; grid-area: 1 / 1 / -1 / -1",
            "; grid-column: a / b", "; grid-column: 2", "; grid-row: 2 / span 2", "; grid-column: 1 / -1"])
    }
    fn fill(v: &mut Vec<Item>, rng: &mut Rng, at: usize, depth: usize, vertical: bool, grids: bool) {
        for _ in 0..1 + rng.below(3) {
            let what = match rng.below(if depth == 0 { 2 } else { 6 }) {
                0 => What::Text(rng.of(&["слово", "несколько слов подряд", "текст, которого хватает на перенос в узком боксе"])),
                1 => What::Img(rng.of(&["display: inline", "display: inline; height: 100%", "display: block; height: 100%",
                        "display: block; height: 50%", "display: block; width: 100%", "display: block; float: left", "display: block"]),
                        rng.of(&[50.0, 80.0, 160.0])),
                n if grids => What::Div(if n < 5 { grid(rng) } else { css(rng, vertical) } + place(rng)),
                _ => What::Div(css(rng, vertical)),
            };
            let deep = matches!(what, What::Div(_));
            v.push(Item { parent: at, what });
            if deep {
                fill(v, rng, v.len() - 1, depth - 1, vertical, grids);
            }
        }
    }
    let c = format!("{}; overflow: auto; width: {}px; height: {}px",
        rng.of(&["display: block", "display: flex", "display: flex; flex-direction: column", "display: grid"]),
        rng.of(&[90, 140, 200, 300]), rng.of(&[60, 90, 120]));
    let mut v = vec![Item { parent: 0, what: What::Div(c) }];
    fill(&mut v, rng, 0, if grids { 4 } else { 3 }, vertical, grids);
    v
}

fn build(v: &[Item]) -> Tree {
    let (mut t, body) = doc();
    t.bars = LINUX_BARS;
    let mut ids = Vec::new();
    for (i, x) in v.iter().enumerate() {
        let at = if i == 0 { body } else { ids[x.parent] };
        ids.push(match &x.what {
            What::Text(s) => {
                t.add_text(at, s);
                0
            }
            What::Img(c, h) => {
                let e = t.el(at, "img", c);
                t.natural.insert(e, NaturalSize::fixed(80.0, *h));
                e
            }
            What::Div(c) => t.el(at, "div", c),
        });
    }
    t
}

fn check(v: &[Item]) -> Result<(), String> {
    let mut t = build(v);
    let run = |t: &mut Tree| {
        let mut l = full(t, &ScrollbarHint::default());
        let mut out = vec![snapshot(t, &l)];
        let imgs = live(t).1;
        let old = t.natural.clone();
        for i in 0..3 {
            if i == 1 {
                for &m in &imgs {
                    t.natural.insert(m, NaturalSize::fixed(150.0, 60.0));
                }
            }
            let Some(n) = relayout(&mut l, t, if i == 1 { &imgs } else { &[] }) else { break };
            l = n;
            out.push(snapshot(t, &l));
        }
        t.natural = old;
        out
    };
    let got = run(&mut t);
    let want = LayoutCounts::with_full_reset(|| run(&mut t));
    if got.len() != want.len() {
        return Err("число повторов".into());
    }
    let mut steps = got.iter().zip(&want).enumerate();
    steps.try_for_each(|(i, (g, w))| same(&format!("шаг {i}"), g, w))
}

/// Серии правок [`wide_edit`] на случайных страницах: частичная раскладка против полной.
fn partial_pages(seeds: std::ops::Range<u64>) {
    let mut tally = Tally::default();
    for (vertical, grids) in [(false, false), (false, true)] {
        for seed in seeds.clone() {
            let items = spec(&mut Rng(seed), vertical, grids);
            let page = || build(&items);
            let mut rng = Rng(seed ^ 0x5eed);
            let edits: Vec<Edit> = (0..6).map(|_| wide_edit(&mut rng)).collect();
            let step = 1 + (seed % 2) as usize;
            if play(&page, &edits, step, &mut tally).is_ok() {
                continue;
            }
            let least = shrink(&page, edits, step);
            let why = play(&page, &least, step, &mut Tally::default()).expect_err("расходится");
            let t = page();
            let tree: Vec<String> = (0..t.nodes.len())
                .map(|i| format!("{i} в {:?} {}: {:?}", t.nodes[i].parent, t.nodes[i].tag, items.get(i.wrapping_sub(2)).map(|x| match &x.what {
                    What::Text(s) => (*s).to_owned(),
                    What::Img(c, h) => format!("img {h} {c}"),
                    What::Div(c) => c.clone(),
                })))
                .collect();
            panic!("зерно {seed}, подсетки {grids}, по {step}: {least:#?}\n{tree:#?}\n{why}");
        }
    }
    let refused: usize = tally.refused.iter().sum();
    println!("отказы: случайные страницы {seeds:?} x2: {refused} из {} шагов", refused + tally.partial);
    for r in Refusal::ALL {
        println!("отказы:   {r:?} {}", tally.refused[r as usize]);
    }
}

#[test]
fn random_pages_match_partial() {
    partial_pages(0..100);
}

/// Поиск руками: больше страниц.
#[test]
#[ignore = "долгий поиск"]
fn random_pages_match_partial_long() {
    partial_pages(100..5_000);
}

/// Зёрна постоянные.
#[test]
fn random_pages_match_full_reset() {
    for (vertical, grids) in [(false, false), (true, false), (false, true), (true, true)] {
        for seed in 0..150 {
            let r = check(&spec(&mut Rng(seed), vertical, grids));
            assert_eq!(r, Ok(()), "зерно {seed}, режимы письма {vertical}, подсетки {grids}");
        }
    }
}

fn page(v: &[(usize, &'static str)]) -> Vec<Item> {
    v.iter().map(|&(parent, c)| Item { parent, what: match c.strip_prefix("img ") {
        Some(c) => {
            let (h, c) = c.split_once(' ').expect("высота");
            What::Img(c, h.parse().expect("число"))
        }
        None if c.starts_with("display") => What::Div(c.to_owned()),
        None => What::Text(c),
    } }).collect()
}

/// Наименьшие страницы, на которых раскладка по запомненному расходилась с полным сбросом: по
/// одной на каждую зависимость вне ключа кэша (SPEC, «Вне ключа кэша Taffy»).
#[test]
fn kept_state_examples() {
    let mut bad = Vec::new();
    for (name, v) in [
        ("процент от основы", page(&[(0, "display: block; overflow: auto; width: 90px; height: 120px"), (0, "display: flex; flex-flow: column wrap; width: max-content; height: 50%"), (1, "display: block; min-height: 30%; aspect-ratio: 1 / 1"), (2, "display: block; width: 600px; height: 100%")])),
        ("плавающие", page(&[(0, "display: block; overflow: auto"), (0, "слово"), (0, "img 50 display: block; float: left"), (0, "display: block; position: relative; left: 3px")])),
        ("замер колонок", page(&[(0, "display: flex; overflow: auto; width: 90px; height: 120px"), (0, "display: flex; flex-flow: column wrap"), (1, "display: block; column-count: 2"), (2, "display: block"), (3, "img 50 display: block")])),
        ("таблица с процентом", page(&[(0, "display: flex; flex-direction: column; height: 90px"), (0, "display: grid; width: max-content; overflow: auto"), (1, "display: block; width: 120px"), (2, "display: block; width: 600px"), (3, "несколько слов подряд"), (2, "display: table; height: 100%"), (5, "слово"), (0, "display: block; height: 50%")])),
        ("вторая раскладка за проход", page(&[(0, "display: flex; flex-direction: column; overflow: auto; width: 90px; height: 90px"), (0, "display: block; width: 600px; height: 100%"), (1, "display: block; column-count: 2"), (2, "display: block"), (3, "img 50 display: block; float: left")])),
        ("колонки после замера", page(&[(0, "display: flex; flex-direction: column; width: 300px; height: 300px"), (0, "img 50 display: block; flex: none"), (0, "display: flex; flex-direction: column; flex: 1"), (2, "display: flex; flex-direction: column; flex: none"), (3, "display: flex; flex-direction: column; flex: none"), (4, "display: block; column-count: 2"), (5, "display: block; height: 30px"), (5, "display: block; height: 30px")])),
        ("блок в строчном", page(&[(0, "display: flex; width: 300px; height: 120px; overflow: auto"), (0, "display: block; height: 50%"), (1, "display: inline"), (2, "img 50 display: block; height: 100%"), (0, "display: block; width: 600px; height: 200px")])),
        ("дорожки подсетки", page(&[(0, "display: block; width: 300px"), (0, "display: grid; grid-template-columns: auto 1fr"), (1, "img 50 display: block"), (1, "display: grid; grid-template-columns: subgrid; grid-column: 1 / -1"), (3, "display: block"), (3, "display: block"), (5, "слово")])),
        ("базовая линия подсетки", page(&[(0, "display: flex"), (0, "display: block"), (1, "display: grid; align-items: baseline"), (2, "display: grid; grid-area: 1 / 1 / -1 / -1"), (2, "display: grid; grid-template-columns: subgrid; grid-area: 1 / 1 / -1 / -1"), (4, "display: grid"), (5, "img 160 display: block; width: 100%")])),
        ("замер базовой линии подсетки", page(&[(0, "display: block"), (0, "display: grid; align-items: baseline"), (1, "display: grid; grid-area: 1 / 1"), (1, "display: grid; grid-template-columns: subgrid; grid-area: 1 / 1"), (3, "img 50 display: block")])),
        ("базовая линия вложенной подсетки", page(&[(0, "display: grid"), (0, "display: block"), (1, "display: grid; position: absolute"), (2, "display: grid; grid-template-rows: subgrid; align-items: baseline"), (3, "display: grid; grid-template-columns: subgrid"), (4, "img 50 display: block; width: 100%"), (3, "display: grid; margin: 5px")])),
        ("подсетка под своими колонками подсетки", page(&[(0, "display: grid; grid-template-columns: 240px; width: 240px"), (0, "display: grid; grid-template-rows: subgrid; grid-template-columns: 100px 100px 40px; align-items: baseline"), (1, "display: grid; grid-template-columns: subgrid; grid-column: 1 / 3"), (2, "display: block; padding-top: 50%"), (2, "display: block; height: 20px"), (1, "img 50 display: block")])),
        ("ширина по высоте строки вложенной подсетки", page(&[(0, "display: flex; overflow: auto; height: 90px"), (0, "display: grid; grid-auto-flow: column; align-items: baseline"), (1, "display: table-cell"), (1, "display: grid; grid-template-columns: subgrid"), (3, "display: grid; grid-template-rows: subgrid"), (4, "display: flow-root"), (5, "img 50 display: block; height: 100%"), (5, "img 50 display: inline")])),
        ("она же под колонкой в процентах", page(&[(0, "display: block; overflow: auto; width: 90px; height: 90px"), (0, "display: grid; grid-template-columns: [b] 30% [a] auto"), (1, "display: grid; grid-template-columns: subgrid; direction: rtl; align-items: baseline; grid-column: 1 / -1"), (2, "display: grid; grid-template-columns: subgrid; grid-row: 2 / span 2"), (3, "display: grid; grid-template-rows: subgrid; gap: 10% 3px; grid-row: span 2"), (4, "img 50 display: block; height: 100%"), (2, "display: grid; grid-template-rows: 50px min-content; grid-column: a / b"), (2, "display: grid")])),
    ] {
        if let Err(e) = check(&v) {
            bad.push((name, e.chars().take(150).collect::<String>()));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}
}

/// Содержимое псевдоэлементов без счётчиков.
fn generated() -> Tree {
    let (mut t, body) = doc();
    for class in ["tail", "head", "head tail"] {
        let s = t.el(body, "div", "display: block; width: 240px");
        t.attr(s, "class", class);
        t.add_text(s, "текст с псевдоэлементом ");
        let b = t.el(s, "b", "display: inline");
        t.attr(b, "class", "tail");
        t.add_text(b, "строчный");
        let p = t.el(s, "p", P);
        t.add_text(p, "абзац");
    }
    t
}

/// Счётчики, пункты списка и кавычки рядом с обычными блоками.
fn counters() -> Tree {
    let (mut t, body) = doc();
    for class in ["count", "quote"] {
        let s = t.el(body, "div", "display: block; counter-reset: c");
        for _ in 0..2 {
            let p = t.el(s, "p", P);
            t.attr(p, "class", class);
            t.add_text(p, "нумерованный абзац");
        }
        let plain = t.el(body, "div", "display: block");
        let q = t.el(plain, "p", P);
        t.add_text(q, "обычный абзац");
    }
    let ul = t.el(body, "ul", "display: block; padding-left: 40px; list-style-position: inside");
    for _ in 0..3 {
        let li = t.el(ul, "li", "display: list-item; list-style-type: decimal; list-style-position: inside");
        t.add_text(li, "пункт");
    }
    t
}

fn form_page() -> Tree {
    let (mut t, body) = doc();
    let f = t.el(body, "fieldset", "display: block; padding: 6px; border: 2px solid");
    let g = t.el(f, "legend", "display: block; padding: 0 2px");
    t.add_text(g, "подпись");
    let d = t.el(f, "div", "display: block");
    t.add_text(d, "внутри группы");
    let b = t.el(body, "button", "display: inline-block; padding: 2px 6px");
    t.add_text(b, "кнопка");
    let s = t.el(body, "details", "display: block");
    let h = t.el(s, "summary", "display: block");
    t.add_text(h, "заголовок");
    let p = t.el(s, "p", P);
    t.add_text(p, "скрытое");
    let after = t.el(body, "div", "display: block; padding: 3px");
    let q = t.el(after, "p", P);
    t.add_text(q, "после формы");
    t
}

fn collapsed() -> Tree {
    let (mut t, body) = doc();
    let table = t.el(body, "table", "display: table; border-collapse: collapse");
    for _ in 0..2 {
        let row = t.el(table, "tr", "display: table-row");
        for w in [1, 4] {
            let c = t.el(row, "td", if w == 1 {
                "display: table-cell; border: 1px solid; padding: 2px"
            } else {
                "display: table-cell; border: 4px solid; padding: 2px"
            });
            let d = t.el(c, "div", "display: block");
            t.add_text(d, "ячейка");
        }
    }
    let after = t.el(body, "div", "display: block");
    let p = t.el(after, "p", P);
    t.add_text(p, "после таблицы");
    t
}

/// Блок внутри строчного: анонимные блоки вокруг половин.
fn split() -> Tree {
    let (mut t, body) = doc();
    for _ in 0..2 {
        let s = t.el(body, "div", "display: block; width: 260px");
        t.add_text(s, "до ");
        let i = t.el(s, "span", "display: inline; padding: 0 4px");
        t.add_text(i, "первая половина ");
        let b = t.el(i, "div", "display: block; margin: 5px 0");
        t.add_text(b, "блок внутри строчного");
        t.add_text(i, " вторая половина");
        t.add_text(s, " после");
    }
    t
}

fn columns() -> Tree {
    let (mut t, body) = doc();
    let c = t.el(body, "div", "display: block; column-count: 2; column-gap: 10px");
    for _ in 0..3 {
        let p = t.el(c, "p", P);
        t.add_text(p, "абзац в колонке из нескольких слов");
    }
    let after = t.el(body, "div", "display: block");
    let p = t.el(after, "p", P);
    t.add_text(p, "после колонок");
    t
}

fn ruby_page() -> Tree {
    let (mut t, body) = doc();
    let p = t.el(body, "p", P);
    t.add_text(p, "текст ");
    let r = t.el(p, "ruby", "display: ruby");
    t.add_text(r, "основа");
    let rt = t.el(r, "rt", "display: ruby-text; font-size: 8px");
    t.add_text(rt, "чтение");
    let after = t.el(body, "div", "display: block");
    t.add_text(after, "после");
    t
}

#[test]
fn partial_layout_generated() {
    check("псевдоэлементы", generated);
}

#[test]
fn partial_layout_counters() {
    check("счётчики", counters);
}

#[test]
fn partial_layout_fieldsets() {
    check("группы полей", form_page);
}

#[test]
fn partial_layout_collapsed() {
    check("схлопнутые рамки", collapsed);
}

#[test]
fn partial_layout_split() {
    check("блок в строчном", split);
}

#[test]
fn partial_layout_columns() {
    check("колонки", columns);
}

#[test]
fn partial_layout_ruby() {
    // Плавающий внутри `ruby` роняет и полную раскладку (`inline.rs`, «плавающий размещён»).
    check_with("ruby", ruby_page, |rng| {
        loop {
            match rng.edit() {
                Edit::Style { css, .. } if css.contains("float") => {}
                Edit::Insert { what, .. } if floating(what) => {}
                e => return e,
            }
        }
    });
}

/// Причина отказа после `edit` документа `page`.
fn refusal(page: impl Fn() -> Tree, edit: impl FnOnce(&mut Tree) -> Touched) -> Option<Refusal> {
    let mut t = page();
    compact(&mut t);
    let mut prev = wrapped(&t, &ScrollbarHint::default());
    let (elements, texts) = (t.nodes.len(), t.texts.len());
    let mut touched = edit(&mut t);
    touched.renumber(&mut t, elements, texts);
    partial(&mut prev, &t, &touched.change()).err()
}

/// `n`-й элемент с тегом `tag`.
fn nth(t: &Tree, tag: &str, n: usize) -> u32 {
    let mut all = (0..t.nodes.len()).filter(|&i| t.nodes[i].tag == tag);
    all.nth(n).expect("элемент страницы") as u32
}

fn text_in(tag: &'static str, n: usize) -> impl FnOnce(&mut Tree) -> Touched {
    move |t| {
        let p = nth(t, tag, n);
        t.add_text(p, "ещё");
        Touched { children: vec![p], ..Touched::default() }
    }
}

fn restyle(tag: &'static str, n: usize, css: &'static str) -> impl FnOnce(&mut Tree) -> Touched {
    move |t| {
        let e = nth(t, tag, n);
        t.nodes[e as usize].style = block(css);
        Touched { styled: vec![e], ..Touched::default() }
    }
}

#[test]
fn partial_layout_refusals() {
    // Без отказа: текст в абзаце, в кнопке целиком, в самом `fieldset`.
    assert_eq!(refusal(blocks, text_in("p", 0)), None);
    assert_eq!(refusal(form_page, text_in("button", 0)), None);
    assert_eq!(refusal(form_page, text_in("fieldset", 0)), None);

    assert_eq!(refusal(blocks, text_in("html", 0)), Some(Refusal::Root));
    assert_eq!(refusal(blocks, restyle("body", 0, "display: block")), Some(Refusal::Root));
    assert_eq!(refusal(blocks, restyle("html", 0, "display: block")), Some(Refusal::Root));
    agrees(flex, text_in("div", 0));
    let table = "display: table; width: 300px";
    assert_eq!(refusal(tables, restyle("table", 0, table)), Some(Refusal::Table));
    assert_eq!(refusal(tables, text_in("td", 0)), Some(Refusal::Table));
    assert_eq!(refusal(collapsed, text_in("div", 0)), Some(Refusal::Table));
    assert_eq!(refusal(columns, text_in("p", 0)), Some(Refusal::Columns));
    assert_eq!(refusal(columns, text_in("div", 0)), Some(Refusal::Columns));
    assert_eq!(
        refusal(blocks, restyle("p", 0, "display: block; writing-mode: vertical-rl")),
        Some(Refusal::Vertical),
    );
    assert_eq!(refusal(counters, text_in("li", 0)), Some(Refusal::Generated));
    assert_eq!(refusal(counters, text_in("p", 0)), Some(Refusal::Generated));
    assert_eq!(
        refusal(blocks, restyle("p", 0, "display: list-item")),
        Some(Refusal::Generated),
    );
    assert_eq!(refusal(form_page, text_in("legend", 0)), Some(Refusal::Special));
    assert_eq!(refusal(form_page, text_in("p", 0)), Some(Refusal::Special));
    // Пункт списка перестал им быть; счётчик без содержимого; содержимое из одних кавычек.
    assert_eq!(
        refusal(counters, restyle("li", 0, "display: block")),
        Some(Refusal::Generated),
    );
    assert_eq!(
        refusal(blocks, restyle("p", 0, "display: block; counter-increment: c")),
        Some(Refusal::Generated),
    );
    assert_eq!(refusal(counters, text_in("p", 3)), Some(Refusal::Generated));
    // Внутри элемента с особой сборкой детей: `button`, `ruby`.
    for (tag, css) in [("button", "display: inline-block"), ("ruby", "display: ruby")] {
        let page = || {
            let (mut t, body) = doc();
            let s = t.el(body, tag, css);
            let i = t.el(s, "b", "display: inline-block");
            t.add_text(i, "внутри");
            t
        };
        assert_eq!(refusal(page, text_in("b", 0)), Some(Refusal::Special), "{tag}");
    }
    let clamp = || {
        let (mut t, body) = doc();
        let s = t.el(body, "div", "display: -webkit-box");
        t.add_text(s, "строка");
        t
    };
    assert_eq!(refusal(clamp, text_in("div", 0)), Some(Refusal::Items));
    // Другой `order` в flex: место среди соседей новое, собирается контейнер.
    let ordered = || {
        let (mut t, body) = doc();
        let f = t.el(body, "div", "display: flex");
        for _ in 0..2 {
            t.el(f, "p", P);
        }
        t
    };
    agrees(ordered, restyle("p", 0, "display: block; order: 1"));
    let quirks = || {
        let mut t = blocks();
        t.quirks = QuirksMode::Quirks;
        t
    };
    assert_eq!(refusal(quirks, text_in("p", 0)), Some(Refusal::Window));
    // Снятый элемент без названного родителя.
    let unnamed = |t: &mut Tree| {
        let s = nth(t, "section", 0);
        t.nodes[s as usize].kids.pop();
        Touched::default()
    };
    assert_eq!(refusal(blocks, unnamed), Some(Refusal::Stale));
    let replaced = |t: &mut Tree| {
        let i = nth(t, "p", 0);
        t.natural.insert(i, NaturalSize::fixed(5.0, 5.0));
        Touched { images: vec![i], ..Touched::default() }
    };
    assert_eq!(refusal(blocks, replaced), Some(Refusal::Replaced));
}

/// Дерево прошлой раскладки одноразовое; quirks-высота `body` считается от окна при сборке.
#[test]
fn partial_layout_refuses_without_tree() {
    let t = blocks();
    let mut prev = wrapped(&t, &ScrollbarHint::default());
    let before = layout_counts_for_testing();
    assert!(partial(&mut prev, &t, &Change::default()).is_ok());
    assert_eq!(partial(&mut prev, &t, &Change::default()).err(), Some(Refusal::Tree));
    let counts = layout_counts_for_testing().since(before);
    assert_eq!((counts.partials, counts.refusals[Refusal::Tree as usize]), (1, 1));
}

/// Правок одного абзаца стиля `css` до отказа `Garbage`; `None` — за 2000 правок отказа нет.
fn edits_until_garbage(css: &str) -> Option<usize> {
    let (mut t, body) = doc();
    let p = t.el(body, "p", css);
    t.add_text(p, WORDS[2]);
    compact(&mut t);
    let mut prev = wrapped(&t, &ScrollbarHint::default());
    for i in 0..2000 {
        t.texts[0] = WORDS[2 + i % 3];
        match partial(&mut prev, &t, &Change { children: &[p], ..Change::default() }) {
            Ok(l) => prev = l,
            Err(why) => {
                assert_eq!(why, Refusal::Garbage);
                return Some(i);
            }
        }
    }
    None
}

/// Сотни правок одного элемента: мёртвые боксы занимают новые, а дерево с мёртвыми выражениями
/// `calc()` заменяет полная раскладка.
#[test]
fn partial_layout_refuses_garbage() {
    let boxes = edits_until_garbage("display: block; margin: 1px; padding: 2px; width: 50%");
    assert_eq!(boxes, None, "мёртвые боксы копятся");
    let calc = edits_until_garbage(
        "display: block; margin: calc(1% + 1px); padding: calc(1% + 2px); width: calc(50% + 3px)",
    );
    assert!(calc.is_some_and(|n| n > 20), "отказ на правке {calc:?}");
}

/// Частичная раскладка после `edit` документа `page` равна полной.
fn agrees(page: impl Fn() -> Tree, edit: impl FnOnce(&mut Tree) -> Touched) -> (Tree, Layout) {
    let mut t = page();
    compact(&mut t);
    let mut prev = wrapped(&t, &ScrollbarHint::default());
    let (elements, texts) = (t.nodes.len(), t.texts.len());
    let mut touched = edit(&mut t);
    touched.renumber(&mut t, elements, texts);
    let want = wrapped(&t, &prev.scrollbar_hint().renumbered(&touched.elements));
    let l = partial(&mut prev, &t, &touched.change()).expect("правка без отказа");
    same("правка", &snapshot(&t, &l), &snapshot(&t, &want)).unwrap();
    assert_eq!(l.retained_boxes_for_testing().map(|(_, lost)| lost), Some(0), "потерянные боксы");
    (t, l)
}

/// Дети колонок таблицы боксов не получают (Blink `LayoutTableColumn::IsChildAllowed`): собранные и
/// отброшенные, они отдают номера следующим правкам — дерево за тысячу правок не растёт.
#[test]
fn boxes_dropped_from_columns_are_reused() {
    let mut t = {
        let (mut t, body) = doc();
        let d = t.el(body, "section", "display: block");
        let table = t.el(d, "table", "display: table");
        let group = t.el(table, "colgroup", "display: table-column-group");
        let col = t.el(group, "col", "display: table-column");
        for parent in [col, group] {
            let s = t.el(parent, "span", "display: block");
            let inner = t.el(s, "b", "display: block");
            t.add_text(inner, "текст в колонке");
        }
        let row = t.el(table, "tr", "display: table-row");
        let c = t.el(row, "td", "display: table-cell");
        t.add_text(c, "ячейка");
        t
    };
    compact(&mut t);
    let mut prev = wrapped(&t, &ScrollbarHint::default());
    let first = prev.retained_boxes_for_testing().expect("дерево сохранено");
    let s = nth(&t, "section", 0);
    for i in 0..1000 {
        t.nodes[s as usize].style = block(["display: block; padding: 1px", "display: block"][i % 2]);
        let mut touched = Touched { styled: vec![s], ..Touched::default() };
        let (elements, texts) = (t.nodes.len(), t.texts.len());
        touched.renumber(&mut t, elements, texts);
        prev = partial(&mut prev, &t, &touched.change()).unwrap_or_else(|why| panic!("правка {i}: {why:?}"));
    }
    let last = prev.retained_boxes_for_testing().expect("дерево сохранено");
    println!("боксов и потерянных: {first:?}, после правок {last:?}");
    assert_eq!((first.1, last.1), (0, 0), "потерянные боксы");
    assert!(last.0 <= 2 * first.0, "боксов {} после {}", last.0, first.0);
}

/// Абзац рядом со схлопнутой таблицей сам становится таблицей: её рамки уже переписаны прошлой
/// сборкой, повторный проход по таблицам их не меняет.
#[test]
fn paragraph_becomes_table_beside_collapsed_one() {
    for css in [
        "display: table; width: 50px",
        "display: table; width: 50px; border-collapse: collapse; border: 3px solid",
    ] {
        agrees(collapsed, restyle("p", 0, css));
    }
}

/// Правки внутри поддерева, которое пересобирается целиком: причина отказа между ним и вложенной
/// правкой не в счёт — вложенный корень входит в пересборку верхнего.
#[test]
fn partial_layout_joins_nested_edits() {
    let nested = |css: &'static str, inner: &'static str, cell: Option<&'static str>| {
        move || {
            let (mut t, body) = doc();
            let outer = t.el(body, "section", "display: block; padding: 3px");
            let mut at = t.el(outer, "div", css);
            if let Some(cell) = cell {
                let row = t.el(at, "tr", "display: table-row");
                at = t.el(row, "td", cell);
            }
            let p = t.el(at, "p", inner);
            t.add_text(p, "вложенный абзац из нескольких слов");
            let after = t.el(body, "p", P);
            t.add_text(after, "после");
            t
        }
    };
    let columns = nested("display: block; column-count: 2", P, None);
    let table = nested("display: table; border-collapse: collapse", P, Some("display: table-cell; border: 2px solid"));
    let inner = |t: &mut Tree| {
        let p = nth(t, "p", 0);
        t.nodes[p as usize].style = block("display: block; height: 37px");
        p
    };
    for (page, alone) in [(&columns as &dyn Fn() -> Tree, Refusal::Columns), (&table, Refusal::Table)] {
        let one = |t: &mut Tree| Touched { styled: vec![inner(t)], ..Touched::default() };
        assert_eq!(refusal(page, one), Some(alone), "одна вложенная правка");
        agrees(page, |t| {
            let (s, p) = (nth(t, "section", 0), inner(t));
            t.nodes[s as usize].style = block("display: block; padding: 9px");
            Touched { styled: vec![p, s], ..Touched::default() }
        });
        agrees(page, |t| {
            let (s, p) = (nth(t, "section", 0), inner(t));
            t.add_text(s, "рядом");
            t.add_text(p, "внутри");
            Touched { children: vec![s, p], ..Touched::default() }
        });
    }
}

/// `display` элемента с детьми меняется туда и обратно через сохранённое дерево, соседи перед ним
/// уходят (номера сдвигаются, прежний номер элемента переходит к его ребёнку с
/// `display: contents`): список `display: none`, который не обходит отрисовка, следует за правками.
#[test]
fn partial_layout_follows_display_none() {
    let (mut t, body) = doc();
    let wrap = t.el(body, "main", "display: block");
    for _ in 0..3 {
        t.el(wrap, "i", "display: block; height: 5px");
    }
    let e = t.el(wrap, "section", "display: none");
    let inner = t.el(e, "div", "display: contents");
    t.add_text(inner, "внутри");
    t.el(inner, "p", "display: block; height: 10px; position: relative");
    t.add_text(e, "текст");
    t.el(wrap, "b", "display: block; height: 7px");
    compact(&mut t);
    let mut prev = wrapped(&t, &ScrollbarHint::default());
    // Стиль `section` (`None` — прежний), снять ли соседа, виден ли текст внутри.
    let steps = [
        (Some("display: contents"), false, true),
        (Some("display: none"), false, false),
        (None, true, false),
        (Some("display: contents"), false, true),
        (Some("display: none"), false, false),
        (Some("display: block"), false, true),
        (Some("display: none"), true, false),
        (Some("display: contents"), true, true),
    ];
    for (i, (css, remove, shown)) in steps.into_iter().enumerate() {
        let (elements, texts) = (t.nodes.len(), t.texts.len());
        let mut touched = Touched::default();
        if let Some(css) = css {
            touched = restyle("section", 0, css)(&mut t);
        }
        if remove {
            let wrap = nth(&t, "main", 0);
            t.nodes[wrap as usize].kids.remove(0);
            touched.children.push(wrap);
        }
        touched.renumber(&mut t, elements, texts);
        let want = wrapped(&t, &prev.scrollbar_hint().renumbered(&touched.elements));
        let l = partial(&mut prev, &t, &touched.change()).expect("правка без отказа");
        same(&format!("шаг {i}"), &snapshot(&t, &l), &snapshot(&t, &want)).unwrap();
        let s = ScrollState::default();
        let texts = l.paint(&t, &s).iter().filter(|c| matches!(c, untra_layout::PaintItem::Text(_))).count();
        assert_eq!(texts > 0, shown, "шаг {i}");
        prev = l;
    }
}

/// Номера сдвинула правка раньше по документу, а место с `none` не пересобрано: `contents` за ним
/// получил прежний номер `none`, но рисуется; `none` под новым номером не обходится.
#[test]
fn partial_layout_shifts_display_none() {
    let (mut t, body) = doc();
    let early = t.el(body, "main", "display: block");
    for _ in 0..2 {
        t.el(early, "i", "display: block; height: 5px");
    }
    let late = t.el(body, "section", "display: block");
    t.el(late, "u", "display: none");
    let contents = t.el(late, "div", "display: contents");
    t.add_text(contents, "видно");
    t.el(contents, "p", "display: block; height: 10px");
    compact(&mut t);
    let mut prev = wrapped(&t, &ScrollbarHint::default());
    let (elements, texts) = (t.nodes.len(), t.texts.len());
    let (early, none) = (nth(&t, "main", 0), nth(&t, "u", 0));
    t.nodes[early as usize].kids.remove(0);
    let mut touched = Touched { children: vec![early], ..Touched::default() };
    touched.renumber(&mut t, elements, texts);
    assert_eq!(nth(&t, "div", 0), none);
    let want = wrapped(&t, &prev.scrollbar_hint().renumbered(&touched.elements));
    let l = partial(&mut prev, &t, &touched.change()).expect("правка без отказа");
    same("сдвиг", &snapshot(&t, &l), &snapshot(&t, &want)).unwrap();
    let s = ScrollState::default();
    let shown = paint_seq(&l, &t, &s);
    assert!(shown.contains(&"T0".to_string()), "{shown:?}");
    // Текст с отрезками, показанный деревом ещё и внутри `none`, второй раз не рисуется.
    let none = nth(&t, "u", 0);
    t.nodes[none as usize].kids.push(Child::Text(0));
    assert_eq!(paint_seq(&l, &t, &s), shown);
}

/// `overflow-clip-margin` появляется в документе, где его не было.
#[test]
fn partial_layout_adds_clip_margin() {
    let css = "display: block; height: 10px; overflow: clip; overflow-clip-margin: 20px";
    agrees(blocks, restyle("p", 0, css));
}

/// Окно получает полосу после правки: новый контейнер прокрутки начинает раскладку заново, как
/// после сборки, и своей полосы, нужной только в широком окне, не оставляет.
#[test]
fn partial_layout_restarts_new_scroller() {
    let page = || {
        let (mut t, body) = doc();
        t.bars = LINUX_BARS;
        for css in ["display: block; aspect-ratio: 2 / 1", "display: block"] {
            let s = t.el(body, "section", "display: block");
            t.el(s, "div", css);
        }
        t
    };
    let (t, l) = agrees(page, |t| {
        let (s, tall) = (nth(t, "section", 0), nth(t, "section", 1));
        t.nodes[s as usize].style = block("display: block; overflow: auto; height: 388px");
        t.nodes[tall as usize].style = block("display: block; height: 2000px");
        Touched { styled: vec![s, tall], ..Touched::default() }
    });
    let inner = nth(&t, "div", 0);
    assert_eq!(l.border_box(inner).unwrap().size.width, px(769.0));
}

/// Контейнеры прокрутки прежнего поддерева забыты: повтор без правок ничего не раскладывает.
#[test]
fn partial_layout_forgets_old_scrollers() {
    let page = || {
        let (mut t, body) = doc();
        t.bars = LINUX_BARS;
        let s = t.el(body, "section", "display: block; overflow: auto; height: 90px");
        let inner = t.el(s, "div", "display: block; overflow: auto; height: 30px");
        t.add_text(inner, "внутри");
        t
    };
    let (t, mut l) = agrees(page, |t| {
        let s = nth(t, "section", 0);
        t.nodes[s as usize].style = block("display: block; overflow: auto; height: 70px");
        t.nodes[s as usize].kids.clear();
        Touched { styled: vec![s], children: vec![s], ..Touched::default() }
    });
    let before = layout_counts_for_testing();
    relayout(&mut l, &t, &[]).expect("дерево частичной раскладки");
    assert_eq!(layout_counts_for_testing().since(before).performs, 0);
}

/// Номер `body`, чей `overflow` ушёл окну, сдвигается вставкой перед ним.
#[test]
fn partial_layout_keeps_viewport_defining_body() {
    let page = || {
        let mut t = Tree::new("display: block");
        t.el(0, "head", "display: none");
        let body = t.el(0, "body", "display: block; height: 50px; overflow: scroll");
        t.bars = LINUX_BARS;
        t.add_text(body, "текст в окне");
        t
    };
    agrees(page, |t| {
        let (head, body) = (nth(t, "head", 0), nth(t, "body", 0));
        t.el(head, "style", "display: none");
        t.add_text(body, "ещё");
        Touched { children: vec![head, body], ..Touched::default() }
    });
}

/// Дети глубже предела сборки не строятся и в пересобранном поддереве.
#[test]
fn partial_layout_keeps_depth_limit() {
    let page = || {
        let (mut t, mut p) = doc();
        for _ in 0..1040 {
            p = t.el(p, "div", "display: block; padding: 1px 0");
        }
        t
    };
    let check = move || {
        agrees(page, restyle("div", 1000, "display: block; padding: 2px 0"));
    };
    let h = std::thread::Builder::new().stack_size(64 << 20).spawn(check).unwrap();
    h.join().unwrap();
}

/// Страница из 2000 элементов, меняется текст одного абзаца: раскладываются его бокс и предки.
#[test]
fn partial_layout_performs_on_large_page() {
    let (mut t, body) = doc();
    for _ in 0..40 {
        let s = t.el(body, "section", "display: block; padding: 4px");
        for _ in 0..49 {
            let p = t.el(s, "p", P);
            t.add_text(p, "абзац из нескольких слов");
        }
    }
    compact(&mut t);
    let mut prev = wrapped(&t, &ScrollbarHint::default());
    let p = nth(&t, "p", 1000);
    t.texts[1000] = WORDS[5];
    let before = layout_counts_for_testing();
    let want = wrapped(&t, prev.scrollbar_hint());
    let whole = layout_counts_for_testing().since(before);
    let before = layout_counts_for_testing();
    let got = partial(&mut prev, &t, &Change { children: &[p], ..Change::default() })
        .expect("правка текста без отказа");
    let part = layout_counts_for_testing().since(before);
    same("2000 элементов", &snapshot(&t, &got), &snapshot(&t, &want)).unwrap();
    println!("performs: {} -> {}", whole.performs, part.performs);
    assert_eq!((part.partials, part.builds), (1, 0));
    assert!(part.performs * 20 < whole.performs, "{} из {}", part.performs, whole.performs);
}
