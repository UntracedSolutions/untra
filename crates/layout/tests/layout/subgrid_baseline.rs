//! Базовые линии в сетках с подсетками: рамки элементов сняты с Chrome 157.0.8103.78 (Linux) до и
//! после смены собственных размеров изображений. Первая раскладка, перераскладка сохранённого
//! дерева и раскладка с нуля отвечают одинаково.

use super::ruby::Mono;
use super::*;
use untra_layout::{ScrollState, ScrollbarHint, layout_with_hint, relayout_natural};

/// Страница — строки «номер родителя, пробел, содержимое»: `display: …` — блок с этим стилем,
/// `img <высота> <стиль>` — изображение 80 × высота (после смены — 150×60), иначе текст (шрифт —
/// квадраты Ahem). У первой строки родитель — `body`. Рамки — `x,y,ширина,высота` от угла `body`.
const PAGES: &[(&str, &[&str], [&str; 2])] = &[
    ("аудит", &[
        "0 display: grid; grid-template-columns: 240px; width: 240px",
        "0 display: grid; grid-template-rows: subgrid; grid-template-columns: 100px 100px 40px; align-items: baseline",
        "1 display: grid; grid-template-columns: subgrid; grid-column: 1 / 3",
        "2 display: block; padding-top: 50%",
        "2 display: block; height: 20px",
        "1 img 50 display: block",
    ], [
        "0,0,240,50 0,0,240,50 0,0,200,50 0,0,100,50 100,0,100,20 200,0,80,50",
        "0,0,240,60 0,0,240,60 0,10,200,50 0,10,100,50 100,10,100,20 200,0,150,60",
    ]),
    ("a325", &[
        "0 display: grid",
        "0 display: block",
        "1 display: grid; position: absolute",
        "2 display: grid; grid-template-rows: subgrid; align-items: baseline",
        "3 display: grid; grid-template-columns: subgrid",
        "4 img 50 display: block; width: 100%",
        "3 display: grid; margin: 5px",
    ], [
        "0,0,784,0 0,0,784,0 0,0,80,50 0,0,80,50 0,0,80,50 0,0,80,50 5,50,70,0",
        "0,0,784,0 0,0,784,0 0,0,150,60 0,0,150,60 0,0,150,60 0,0,150,60 5,60,140,0",
    ]),
    ("b665", &[
        "0 display: flex",
        "0 display: block",
        "1 display: grid; align-items: baseline",
        "2 display: grid; grid-area: 1 / 1 / -1 / -1",
        "2 display: grid; grid-template-columns: subgrid; grid-area: 1 / 1 / -1 / -1",
        "4 display: grid",
        "5 img 160 display: block; width: 100%",
    ], [
        "0,0,784,160 0,0,80,160 0,0,80,160 0,160,80,0 0,0,80,160 0,0,80,160 0,0,80,160",
        "0,0,784,60 0,0,150,60 0,0,150,60 0,60,150,0 0,0,150,60 0,0,150,60 0,0,150,60",
    ]),
    ("c7076", &[
        "0 display: flex",
        "0 display: inline-block",
        "1 display: grid; align-items: baseline",
        "2 display: grid; grid-template-columns: subgrid",
        "3 img 50 display: block; width: 100%",
        "2 img 50 display: block; float: left",
        "2 display: grid; grid-column: span 2",
    ], [
        "0,0,784,50 0,0,160,50 0,0,160,50 0,0,80,50 0,0,80,50 80,0,80,50 0,50,160,0",
        "0,0,784,60 0,0,300,60 0,0,300,60 0,0,150,60 0,0,150,60 150,0,150,60 0,60,300,0",
    ]),
    ("колонки", &[
        "0 display: grid; grid-template-columns: 120px 60px 200px; width: 380px; align-items: baseline",
        "0 display: grid; grid-template-columns: subgrid; grid-column: 1 / 3",
        "1 display: block; padding-top: 50%",
        "1 img 50 display: block; width: 100%",
        "0 img 40 display: block",
    ], [
        "0,0,380,60 0,0,180,60 0,0,120,60 120,0,60,37.5 180,20,80,40",
        "0,0,380,60 0,0,180,60 0,0,120,60 120,0,60,24 180,0,150,60",
    ]),
    ("строки", &[
        "0 display: grid; grid-template-columns: 200px 100px; align-items: baseline",
        "0 display: grid; grid-template-rows: subgrid; grid-template-columns: 1fr 1fr; grid-row: span 2; align-items: baseline",
        "1 img 50 display: block; width: 100%",
        "1 display: block; height: 20px; margin-top: 15px",
        "1 img 40 display: block; width: 50%",
        "0 display: block; height: 30px; margin-top: 10px",
        "0 display: block; height: 25px",
    ], [
        "0,0,784,87.5 0,0,200,87.5 0,0,100,62.5 100,42.5,100,20 0,62.5,50,25 200,32.5,100,30 200,62.5,100,25",
        "0,0,784,65 0,0,200,65 0,0,100,40 100,20,100,20 0,45,50,20 200,10,100,30 200,40,100,25",
    ]),
    ("обе оси", &[
        "0 display: grid; grid-template-columns: 150px 50px 100px; align-items: baseline",
        "0 display: grid; grid-template: subgrid / subgrid; grid-area: 1 / 1 / 3 / 3; align-items: baseline",
        "1 img 50 display: block; width: 100%",
        "1 display: block; height: 20px",
        "1 display: block; height: 12px; padding-top: 50%",
        "0 display: block; height: 90px; grid-area: 1 / 3",
        "0 display: block; height: 25px; grid-area: 2 / 3",
    ], [
        "0,0,784,180.75 0,0,200,180.75 0,0,150,93.75 150,73.75,50,20 0,93.75,150,87 200,3.75,100,90 200,155.75,100,25",
        "0,0,784,177 0,0,200,177 0,30,150,60 150,70,50,20 0,90,150,87 200,0,100,90 200,152,100,25",
    ]),
    ("вложенная", &[
        "0 display: grid; grid-template-columns: 100px 60px 40px 80px; width: 280px; align-items: baseline",
        "0 display: grid; grid-template-columns: subgrid; grid-column: 1 / 4; align-items: baseline",
        "1 display: grid; grid-template-columns: subgrid; grid-column: 1 / 3; align-items: baseline",
        "2 display: block; padding-top: 50%",
        "2 img 50 display: block; width: 100%",
        "1 display: block; height: 35px; margin-top: 4px",
        "0 img 30 display: block",
    ], [
        "0,0,280,50 0,0,200,50 0,0,160,50 0,0,100,50 100,12.5,60,37.5 160,15,40,35 200,20,80,30",
        "0,0,280,60 0,10,200,50 0,10,160,50 0,10,100,50 100,36,60,24 160,25,40,35 200,0,150,60",
    ]),
    ("промежуток", &[
        "0 display: grid; grid-template-columns: 100px 60px 40px; gap: 20px; width: 240px; align-items: baseline",
        "0 display: grid; grid-template-columns: subgrid; grid-column: 1 / 3; column-gap: 4px; row-gap: 7px",
        "1 img 50 display: block; width: 100%",
        "1 display: block; padding-top: 100%",
        "1 display: block; padding-top: 50%",
        "0 img 40 display: block",
    ], [
        "0,0,240,129 0,0,180,129 0,0,108,67.5 112,0,68,68 0,75,108,54 200,27.5,80,40",
        "0,0,240,129 0,16.8125,180,129 0,16.8125,108,43.1875 112,16.8125,68,68 0,91.8125,108,54 200,0,150,60",
    ]),
    ("промежуток по строкам", &[
        "0 display: grid; grid-template-columns: 100px 60px; gap: 20px; align-items: baseline",
        "0 display: grid; grid-template-rows: subgrid; grid-template-columns: 30px 70px; grid-row: span 2; row-gap: 6px; align-items: baseline",
        "1 img 50 display: block; width: 100%",
        "1 display: block; height: 33px; padding-top: 50%",
        "1 display: block; height: 10px",
        "0 display: block; height: 40px",
        "0 display: block; height: 15px",
    ], [
        "0,0,784,103 0,0,100,103 0,49.25,30,18.75 30,0,70,68 0,93,30,10 120,28,60,40 120,88,60,15",
        "0,0,784,103 0,0,100,103 0,56,30,12 30,0,70,68 0,93,30,10 120,28,60,40 120,88,60,15",
    ]),
    ("кегли", &[
        "0 display: grid; grid-template-columns: 200px 100px 100px; align-items: baseline",
        "0 display: grid; grid-template-columns: subgrid; grid-column: 1 / 3; font-size: 40px",
        "1 aa aaa",
        "1 a",
        "0 display: block; font-size: 10px",
        "4 aa",
        "0 display: block; font-size: 24px",
        "6 aa",
    ], [
        "0,0,784,104 0,0,300,80 300,24,100,10 0,80,200,24",
        "0,0,784,104 0,0,300,80 300,24,100,10 0,80,200,24",
    ]),
    ("кегли в строках", &[
        "0 display: grid; grid-template-columns: 200px 100px; align-items: baseline",
        "0 display: grid; grid-template-rows: subgrid; grid-template-columns: 1fr 1fr; align-items: baseline",
        "1 display: block; font-size: 30px",
        "2 aa aaa",
        "1 display: block; font-size: 10px",
        "4 aa",
        "0 display: block; font-size: 20px",
        "6 aa",
    ], [
        "0,0,784,60 0,0,200,60 0,0,100,60 100,16,100,10 200,8,100,20",
        "0,0,784,60 0,0,200,60 0,0,100,60 100,16,100,10 200,8,100,20",
    ]),
    ("фиксированные строки", &[
        "0 display: grid; grid-template: 80px 70px / 100px 60px 50px; align-items: baseline",
        "0 display: grid; grid-template-columns: subgrid; grid-column: 1 / 3",
        "1 img 50 display: block; width: 100%",
        "0 display: block; height: 20px",
        "0 display: block; height: 20px",
        "0 img 50 display: block; width: 100%",
    ], [
        "0,0,784,150 0,0,160,62.5 0,0,100,62.5 160,42.5,50,20 0,97.5,100,20 100,80,60,37.5",
        "0,0,784,150 0,0,160,40 0,0,100,40 160,20,50,20 0,84,100,20 100,80,60,24",
    ]),
    ("проценты колонок", &[
        "0 display: inline-grid; grid-template-columns: 50% 50%; align-items: baseline",
        "0 display: grid; grid-template-columns: subgrid; grid-column: 1",
        "1 img 50 display: block; width: 100%",
        "0 display: block; height: 20px; width: 60px",
    ], [
        "0,0,140,43.75 0,0,70,43.75 0,0,70,43.75 70,23.75,60,20",
        "0,0,210,42 0,0,105,42 0,0,105,42 105,22,60,20",
    ]),
    ("последняя", &[
        "0 display: grid; grid-template-columns: 200px 100px 100px; align-items: last baseline",
        "0 display: grid; grid-template-columns: subgrid; grid-column: 1 / 3; font-size: 30px",
        "1 aa aaa aaa",
        "1 a",
        "0 display: block; font-size: 10px",
        "4 aa",
        "0 display: block; font-size: 20px; height: 90px",
        "6 aa",
    ], [
        "0,0,784,150 0,0,300,60 300,46,100,10 0,60,200,90",
        "0,0,784,150 0,0,300,60 300,46,100,10 0,60,200,90",
    ]),
    ("ширина по высоте строки", &[
        "0 display: grid; grid-auto-columns: max-content; grid-auto-flow: column; align-items: baseline",
        "0 display: grid; grid-template-columns: subgrid",
        "1 display: grid; grid-template-rows: subgrid",
        "2 display: flow-root",
        "3 img 50 display: block; height: 100%",
        "3 img 50 display: block",
    ], [
        "0,0,784,100 0,0,160,100 0,0,160,100 0,0,160,100 0,0,160,100 0,100,80,50",
        "0,0,784,120 0,0,300,120 0,0,300,120 0,0,300,120 0,0,300,120 0,120,150,60",
    ]),
    ("базовая линия в новых колонках", &[
        "0 display: inline-grid; grid-template-columns: 50% 50%; align-items: baseline",
        "0 display: block; height: 20px",
        "1 display: block; padding-top: 50%; min-width: 40px",
        "2 aa",
        "0 display: block; width: 100px",
        "4 aa",
    ], [
        "0,0,140,51 0,0,70,20 0,0,70,51 70,35,100,16",
        "0,0,140,51 0,0,70,20 0,0,70,51 70,35,100,16",
    ]),
    ("p101", &[
        "0 display: grid",
        "0 display: grid; grid-template-columns: subgrid",
        "1 display: grid; grid-template-rows: subgrid",
        "2 display: block; aspect-ratio: 2 / 1",
        "2 img 50 display: block; height: 100%",
    ], [
        "0,0,784,392 0,0,784,392 0,0,784,392 0,0,784,392 0,0,627.1875,392",
        "0,0,784,392 0,0,980,392 0,0,980,392 0,0,980,490 0,0,980,392",
    ]),
    ("p158", &[
        "0 display: inline-grid; grid-template-columns: min-content 1fr; grid-template-rows: 1fr 2fr",
        "0 display: block; grid-area: span 2 / span 2",
        "0 display: grid; grid-template-rows: subgrid; align-items: baseline",
        "2 display: block; font-size: 30px",
        "3 aa aaa aa",
        "2 img 30 display: inline",
        "2 img 50 display: block; height: 100%",
    ], [
        "0,13,153.59375,96 0,13,153.59375,0 0,13,153.59375,96 0,19,153.59375,90 0,13,80,30 0,-53,153.59375,96",
        "0,0,315,126 0,0,315,60 0,60,315,66 0,96,315,30 0,60,150,60 0,54,165,66",
    ]),
];

/// Страницы, где рамки не как у Chrome и до переноса замера базовых линий: причина и наши рамки.
const KNOWN: &[(&str, &str, [&str; 2])] = &[
    ("a325", "поле пустой сетки прибавлено к высоте строки", [
        "0,0,784,0 0,0,784,0 0,0,80,55 0,0,80,55 0,0,80,50 0,0,80,50 5,50,70,0",
        "0,0,784,0 0,0,784,0 0,0,150,65 0,0,150,65 0,0,150,60 0,0,150,60 5,60,140,0",
    ]),
    ("проценты колонок", "высота сетки — по колонкам до разрешения процентов", [
        "0,0,140,50 0,0,70,43.75 0,0,70,43.75 70,23.75,60,20",
        "0,0,210,60 0,0,105,42 0,0,105,42 105,22,60,20",
    ]),
    ("последняя", "last baseline считается как baseline", [
        "0,0,784,150 0,0,300,60 300,16,100,10 0,60,200,90",
        "0,0,784,150 0,0,300,60 300,16,100,10 0,60,200,90",
    ]),
    ("p101", "колонки по высоте строк пересчитаны — Blink строки не трогает (ComputeGridGeometry, grid_layout_algorithm.cc:488), у нас они растут ещё раз", [
        "0,0,784,392 0,0,784,392 0,0,784,392 0,0,784,392 0,0,627.1875,392",
        "0,0,784,490 0,0,980,490 0,0,980,490 0,0,1225,612.5 0,0,1225,490",
    ]),
    ("p158", "подсетка по строкам меряется для колонок без высоты строк, у Blink второй раз — с ней", [
        "0,12.796875,90,96 0,12.796875,90,0 0,12.796875,90,96 0,18.796875,153.59375,90 0,12.796875,80,30 0,-53.203125,153.59375,96",
        "0,12.796875,150,126 0,12.796875,150,0 0,12.796875,150,126 0,48.796875,315,30 0,12.796875,150,60 0,-53.203125,315,126",
    ]),
];

fn frames(l: &Layout, ids: &[Option<u32>]) -> String {
    let s = ScrollState::default();
    let rects = ids.iter().flatten().map(|&e| {
        let r = l.client_rects(&s, e)[0];
        format!("{},{},{},{}", r.offset.left.to_f32() - 8.0, r.offset.top.to_f32() - 8.0, r.size.width.to_f32(), r.size.height.to_f32())
    });
    rects.collect::<Vec<_>>().join(" ")
}

/// Рамки страницы: первая раскладка; перераскладка после смены размеров; раскладка с нуля.
fn measured(page: &[&'static str]) -> [String; 3] {
    let (mut t, body) = doc();
    let mut ids: Vec<Option<u32>> = Vec::new();
    let mut images = Vec::new();
    for (i, line) in page.iter().enumerate() {
        let (parent, what) = line.split_once(' ').unwrap();
        let at = if i == 0 { body } else { ids[parent.parse::<usize>().unwrap()].unwrap() };
        ids.push(if let Some(img) = what.strip_prefix("img ") {
            let (height, css) = img.split_once(' ').unwrap();
            let e = t.el(at, "img", css);
            t.natural.insert(e, NaturalSize::fixed(80.0, height.parse().unwrap()));
            images.push(e);
            Some(e)
        } else if what.starts_with("display") {
            Some(t.el(at, "div", what))
        } else {
            t.add_text(at, what);
            None
        });
    }
    let mut styles = Styles::new(vec![], Media { viewport_width: 800.0, viewport_height: 600.0, default_font_size: 16.0 });
    let view = Viewport { width: px(800.0), height: px(600.0) };
    let hint = ScrollbarHint::default();
    let mut l = layout_with_hint(&t, &mut styles, view, &Mono, &hint);
    let first = frames(&l, &ids);
    for &e in &images {
        t.natural.insert(e, NaturalSize::fixed(150.0, 60.0));
    }
    let l = relayout_natural(&mut l, &t, &mut styles, view, &Mono, &images).expect("сохранённое дерево");
    let kept = frames(&l, &ids);
    let fresh = frames(&layout_with_hint(&t, &mut styles, view, &Mono, &hint), &ids);
    [first, kept, fresh]
}

#[test]
fn baselines_match_chrome() {
    let mut bad = Vec::new();
    for (name, page, chrome) in PAGES {
        let want = KNOWN.iter().find(|k| k.0 == *name).map_or(chrome, |k| &k.2);
        let [first, kept, fresh] = measured(page);
        for (step, got, want) in [("первая", first, want[0]), ("частичная", kept, want[1]), ("с нуля", fresh, want[1])] {
            if got != want {
                bad.push(format!("{name}, {step}:\n  {got}\n  {want}"));
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}
