#![forbid(unsafe_code)]
//! `filter`, `mix-blend-mode` и `preserve-3d` на снимке и в кадре окна: `paint_effects.tsv` —
//! ячейки 200×150 (имя, HTML, точки `x,y=rrggbb` от угла ячейки) со снимка Chrome for Testing
//! 157.0.8103.78 linux64 без GPU (`paint_effects_capture.py`); `paint_effects_leaf.tsv` — то же для
//! листьев 3D-сцены без `transform`, `paint_effects_card.tsv` — карточек с оборотной стороной и
//! отсечений в сцене, `paint_effects_hidden.tsv` — потомков мимо скрытого листа и листьев строчного
//! `preserve-3d`, `paint_effects_joint.tsv` — теней, `drop-shadow` и вложенных кадров в сцене и вокруг
//! неё, каждый на своей странице. Ячейки `root-*` — своей страницей.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{
    DeviceMetrics, LoadError, LoadOptions, Page, Reply, Request, ResourceLoader, RunLimits, ScreenshotParams, Url,
};

use super::box_shadow::Font;

const LINUX: &str = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");
const COLUMNS: u32 = 6;

struct Cell {
    name: &'static str,
    html: &'static str,
    points: Vec<(u32, u32, &'static str)>,
}

const SHEETS: [&str; 5] = [
    include_str!("paint_effects.tsv"),
    include_str!("paint_effects_leaf.tsv"),
    include_str!("paint_effects_card.tsv"),
    include_str!("paint_effects_hidden.tsv"),
    include_str!("paint_effects_joint.tsv"),
];

fn cells(sheet: &'static str) -> Vec<Cell> {
    let point = |p: &'static str| {
        let (at, want) = p.split_once('=').expect("точка");
        let (x, y) = at.split_once(',').expect("координаты");
        (x.parse().expect("x"), y.parse().expect("y"), want)
    };
    let row = |l: &'static str| {
        let mut f = l.split('\t');
        let mut next = || f.next().expect("столбец");
        Cell { name: next(), html: next(), points: next().split(' ').map(point).collect() }
    };
    sheet.lines().map(row).collect()
}

/// Шрифт ячеек; прочего (значок страницы) в сети нет.
struct Ahem;

impl ResourceLoader for Ahem {
    fn start(&self, request: Request, reply: Reply) {
        if request.url.path() == "/Ahem.ttf" {
            Font::default().start(request, reply);
        } else {
            reply.send(Err(LoadError("net::ERR_NAME_NOT_RESOLVED".into())));
        }
    }
}

/// Пиксели RGBA и ширина: снимок страницы и кадр окна.
type Image = (Vec<u8>, usize);

fn shoot(html: &str, height: u32) -> [Image; 2] {
    let mut profile = untra_profile::load(LINUX).expect("пример профиля");
    // Эталон снят с `--hide-scrollbars`.
    profile.screen.scrollbar_thickness = 0;
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("адрес")),
        loader: Some(Arc::new(Ahem)),
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
    p.set_device_metrics_override(DeviceMetrics { width: 1200, height: height as i32, device_scale_factor: 1.0, ..DeviceMetrics::default() })
        .expect("метрики");
    let shot = p.capture_screenshot_pixels(ScreenshotParams::default()).expect("снимок");
    let shots = untra_dom::FrameShots::default();
    let frame = p.capture_frame_for_testing(1200, height, untra_dom::CaptureLayout::Allow, &shots).expect("кадр").expect("раскладка");
    let frame = frame.image.raster().expect("растр кадра");
    assert_eq!((frame.width, frame.height), (1200, height));
    let rgba = frame.bgra.as_chunks::<4>().0.iter().flat_map(|&[b, g, r, a]| [r, g, b, a]).collect();
    [(shot.rgba, 1200), (rgba, 1200)]
}

/// Точка, где цвет не тот, что у Chrome.
struct Miss {
    text: String,
    /// Наибольшая разница канала.
    levels: u8,
    /// В двух пикселях от точки у нас есть другой цвет: рядом проходит край.
    edge: bool,
}

fn wrong(cell: &Cell, (rgba, width): &Image, x0: u32, y0: u32) -> Vec<Miss> {
    let at = |x: usize, y: usize| rgba.get((y * width + x) * 4..).and_then(|p| p.first_chunk::<3>().copied());
    let mut bad = Vec::new();
    for &(x, y, want) in &cell.points {
        let (px, py) = ((x0 + x) as usize, (y0 + y) as usize);
        let got = at(px, py).expect("точка снимка");
        let chrome = [0, 2, 4].map(|c| u8::from_str_radix(&want[c..c + 2], 16).expect("цвет"));
        if got != chrome {
            let levels = (0..3).map(|c| got[c].abs_diff(chrome[c])).max().expect("каналы");
            let edge = (0..25).any(|i| at((px + i % 5).saturating_sub(2), (py + i / 5).saturating_sub(2)).is_some_and(|p| p != got));
            let [r, g, b] = got;
            bad.push(Miss { text: format!("{x},{y}: {r:02x}{g:02x}{b:02x}, Chrome {want}"), levels, edge });
        }
    }
    bad
}

/// Расхождения ячеек страницы: снимок и кадр окна.
fn compare(sheet: &'static str) -> Vec<(&'static str, [Vec<Miss>; 2])> {
    let (pages, grid): (Vec<Cell>, Vec<Cell>) = cells(sheet).into_iter().partition(|c| c.name.starts_with("root-"));
    let place = |i: usize| (i as u32 % COLUMNS * 200, i as u32 / COLUMNS * 150);
    let height = (grid.len() as u32).div_ceil(COLUMNS) * 150;
    let head = "<!doctype html><meta charset=utf-8>";
    let mut html = format!("{head}<style>body{{margin:0;background:#fff}}</style>");
    html += &format!("<div style='position:relative;width:1200px;height:{height}px;overflow:hidden'>");
    for (i, c) in grid.iter().enumerate() {
        let (x, y) = place(i);
        html += &format!("<div style='position:absolute;left:{x}px;top:{y}px;width:200px;height:150px'>{}</div>", c.html);
    }
    let shots = shoot(&(html + "</div>"), height);
    let mut out: Vec<_> = grid
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let (x, y) = place(i);
            (c.name, [0, 1].map(|k| wrong(c, &shots[k], x, y)))
        })
        .collect();
    for c in &pages {
        let shots = shoot(&format!("{head}<style>body{{margin:0}}</style>{}", c.html), 800);
        out.push((c.name, [0, 1].map(|k| wrong(c, &shots[k], 0, 0))));
    }
    out
}

const EDGE: &str = "сглаженный край повёрнутой группы; причина не установлена, смена формата растра не помогает";
const RADIUS: &str = "отсечение по border-radius: радиусы ещё нулевые (g/border-radius)";
const FACE: &str = "грань в Chrome сводит viz: сглаживание края другое, внутри — единица округления";
const COVERED: &str = "закрытая грань у нас просвечивает в сглаженном крае верхней, в Chrome — нет";
const SCENE_BLEND: &str = "группа изоляции корня сцены — поверхность cc: грани ложатся в её плоскость без perspective, у нас с ней";
const LAYER: &str = "перспектива — слой композитора: viz кладёт готовые пиксели с билинейной выборкой, края внутри размыты иначе \
    (`SAMPLED` в transform_paint.rs)";
const SURFACE_OPACITY: &str = "группу вокруг трёхмерного viz кладёт шейдером, наш слой — спрайтовый блиттер Skia: единица округления";
const TURNED_OPACITY: &str = "полупрозрачная группа в повёрнутом предке: единица округления; причина не проверена";
const LAYER_OPACITY: &str = "группа с перспективой: полупрозрачный слой кладёт viz, единица округления; причина не проверена";
const SCALED_AWAY: &str = "корень без группы под scale(0): Chrome прячет фон холста, а под rotateY(90deg) и matrix(1,1,1,1) — нет; \
    причина не установлена";

/// Ячейка, которая пока расходится, и насколько: не больше чем в `points` точках и на `levels`
/// уровней, а вдали от края — на `inside`. Перестала расходиться — строка лишняя.
struct Known {
    name: &'static str,
    points: usize,
    levels: u8,
    inside: u8,
    why: &'static str,
}

const fn known(name: &'static str, points: usize, levels: u8, inside: u8, why: &'static str) -> Known {
    Known { name, points, levels, inside, why }
}

const KNOWN: [Known; 17] = [
    known("root-t0", 48, 51, 51, SCALED_AWAY),
    known("root-persp", 12, 38, 0, LAYER),
    known("root-persp-opacity", 70, 28, 2, LAYER_OPACITY),
    known("f-clip-round", 3, 209, 30, RADIUS),
    known("b-scale", 7, 7, 0, EDGE),
    known("b-in-clip", 3, 147, 147, RADIUS),
    known("c-cube-flat-opacity", 24, 96, 1, COVERED),
    known("c-cube-bg", 11, 36, 0, FACE),
    known("c-cross-3", 6, 37, 0, FACE),
    known("c-nested-flat", 12, 59, 0, FACE),
    known("c-face-blend", 18, 221, 0, SCENE_BLEND),
    known("h-inline-past-2d", 2, 6, 0, FACE),
    known("h-inline-opacity", 18, 1, 1, SURFACE_OPACITY),
    known("c-flat-opacity", 10, 1, 1, TURNED_OPACITY),
    known("c-flat-opacity-own", 5, 1, 1, TURNED_OPACITY),
    known("c-inline-atom-turned", 1, 1, 0, FACE),
    known("c-inline-atom-scene", 1, 1, 0, FACE),
];

#[test]
fn effects_match_chrome() {
    let all: Vec<_> = SHEETS.into_iter().flat_map(compare).collect();
    let mut report: Vec<String> = KNOWN
        .iter()
        .filter(|k| !all.iter().any(|(name, _)| *name == k.name))
        .map(|k| format!("{}: в KNOWN есть, в эталоне нет", k.name))
        .collect();
    for (k, what) in ["снимок", "кадр окна"].into_iter().enumerate() {
        let good = all.iter().filter(|(_, bad)| bad[k].is_empty()).count();
        println!("{what}: сошлось {good} из {}", all.len());
        for (name, bad) in &all {
            let bad = &bad[k];
            let levels = bad.iter().map(|m| m.levels).max().unwrap_or(0);
            let inside = bad.iter().filter(|m| !m.edge).map(|m| m.levels).max().unwrap_or(0);
            let known = KNOWN.iter().find(|k| k.name == *name);
            let fits = known.map_or(bad.is_empty(), |k| {
                !bad.is_empty() && bad.len() <= k.points && levels <= k.levels && inside <= k.inside
            });
            if !fits {
                let why = known.map_or("", |k| k.why);
                let some: Vec<&str> = bad.iter().take(6).map(|m| m.text.as_str()).collect();
                report.push(format!("{what} {name}: точек {}, уровней {levels}, вдали от края {inside}; {why}; {}", bad.len(), some.join("; ")));
            }
        }
    }
    assert!(report.is_empty(), "{}:\n{}", report.len(), report.join("\n"));
}
