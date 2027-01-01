#![forbid(unsafe_code)]
//! `transform` на снимке: `transform_paint.tsv` — ячейки 200×150 (имя, место на странице, HTML, точки
//! `x,y=rrggbb` от угла ячейки) со снимка Chrome for Testing 157.0.8103.78 win64 без GPU (растр Skia
//! на ЦП).
//!
//! Chrome рисует страницу плитками, и место ячейки на странице видно на пикселях: контур, вышедший за
//! плитку, Skia обрезает по её краю, а новые вершины рёбер округляет до четверти пикселя
//! (`SkAnalyticEdge::SnapY`), отчего меняется покрытие соседних точек. Поэтому ячейки стоят на своих
//! местах, а снимок снимается теми же плитками.

use std::sync::Arc;
use std::time::Duration;
use untra_page::{ClipRect, DeviceMetrics, LoadOptions, Page, RunLimits, ScreenshotImage, ScreenshotParams};

const LINUX: &str = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");
const SIZE: (u32, u32) = (1200, 1500);

/// Плитка программного растра cc и её шаг: у соседних общий край в два пикселя
/// (`LayerTreeSettings::default_tile_size`, `PictureLayerTiling::kBorderTexels`).
const TILE: u32 = 256;
const STEP: u32 = TILE - 2;

/// Слои композитора (`LayerTree.compositingReasons` того же Chrome: `OverflowScrolling`,
/// `3DTransform`): содержимое растрировано до преобразования, и под матрицу viz кладёт готовые
/// пиксели с билинейной выборкой. Край внутри слоя размыт иначе, чем сглаженный контур, поэтому
/// точка сверяется с размахом цветов вокруг неё: край — на том же месте с точностью до пикселя. Где
/// вокруг точки цвет один, это сверка самого цвета; такая закрашенная точка нужна в каждой сцене.
const SAMPLED: [&str; 3] = ["tx-scroll", "persp", "p3d"];

/// Слой композитора со своей сеткой плиток: ячейка целиком в одной плитке слоя.
const OWN_TILES: &str = "p3d-flat";

/// Команды вне плитки cc не играет: в левой плитке от группы остаётся одна заливка, и альфу слоя
/// Chrome вносит в краску (`PlaybackFoldingIterator`), в правой — рисует слоем. Разница округления
/// этих двух путей — единица канала.
const FOLDED_BY_TILE: &str = "opacity";

fn shot(p: &mut Page, clip: Option<ClipRect>) -> ScreenshotImage {
    p.capture_screenshot_pixels(ScreenshotParams { clip, ..ScreenshotParams::default() }).expect("снимок")
}

#[test]
fn transforms_match_chrome() {
    let rows: Vec<Vec<&str>> = include_str!("transform_paint.tsv").lines().map(|l| l.split('\t').collect()).collect();
    let pair = |s: &str| -> (u32, u32) {
        let (x, y) = s.split_once(',').expect("координаты");
        (x.parse().expect("x"), y.parse().expect("y"))
    };
    let mut html = String::from("<!doctype html><meta charset=utf-8><style>body{margin:0;background:#fff}</style>");
    html += &format!("<div style='position:relative;width:{}px;height:{}px;overflow:hidden'>", SIZE.0, SIZE.1);
    for r in &rows {
        let (x, y) = pair(r[1]);
        html += &format!("<div style='position:absolute;left:{x}px;top:{y}px;width:200px;height:150px'>{}</div>", r[2]);
    }
    html += "</div><script>for(const e of document.querySelectorAll('.sc'))e.scrollTop=15</script>";

    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(untra_profile::load(LINUX).expect("пример профиля"))),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
    let m = DeviceMetrics { width: SIZE.0 as i32, height: SIZE.1 as i32, device_scale_factor: 1.0, ..DeviceMetrics::default() };
    p.set_device_metrics_override(m).expect("метрики");
    let whole = shot(&mut p, None);
    let columns = SIZE.0.div_ceil(STEP);
    let tiles: Vec<ScreenshotImage> = (0..SIZE.1.div_ceil(STEP) * columns)
        .map(|i| {
            let (x, y) = (i % columns * STEP, i / columns * STEP);
            let [x, y, width, height] = [x, y, TILE.min(SIZE.0 - x), TILE.min(SIZE.1 - y)].map(|v| v as f32);
            shot(&mut p, Some(ClipRect { x, y, width, height }))
        })
        .collect();
    let tiled = |x: u32, y: u32| {
        let (i, j) = (x.saturating_sub(1) / STEP, y.saturating_sub(1) / STEP);
        tiles[(j * columns + i) as usize].pixel(x - i * STEP, y - j * STEP)
    };

    let (mut bad, mut points, mut solid) = (Vec::new(), 0, std::collections::BTreeSet::new());
    for r in &rows {
        let (x0, y0) = pair(r[1]);
        for point in r[3].split(' ') {
            points += 1;
            let (at, want) = point.split_once('=').expect("точка");
            let (x, y) = pair(at);
            let (x, y) = (x0 + x, y0 + y);
            let rgb = [0, 2, 4].map(|c| u8::from_str_radix(&want[c..c + 2], 16).expect("цвет"));
            let own = if r[0] == OWN_TILES || SAMPLED.contains(&r[0]) { whole.pixel(x, y) } else { tiled(x, y) };
            let got = own.expect("точка снимка");
            let slack = u8::from(r[0] == FOLDED_BY_TILE);
            let fits = if SAMPLED.contains(&r[0]) {
                let near: Vec<_> = (0..9).filter_map(|i| whole.pixel(x + i % 3 - 1, y + i / 3 - 1)).collect();
                if rgb == got[..3] && rgb != [255; 3] && near.iter().all(|p| *p == got) {
                    solid.insert(r[0]);
                }
                (0..3).all(|c| {
                    let v = near.iter().map(|p| p[c]);
                    let (low, high) = (v.clone().min().expect("соседи"), v.max().expect("соседи"));
                    (low.saturating_sub(1)..=high.saturating_add(1)).contains(&rgb[c])
                })
            } else {
                (0..3).all(|c| got[c].abs_diff(rgb[c]) <= slack)
            };
            if !fits {
                bad.push(format!("{} {at}: {:02x}{:02x}{:02x}, Chrome {want}", r[0], got[0], got[1], got[2]));
            }
        }
    }
    assert!(points > 1000, "точек {points}");
    assert_eq!(solid.len(), SAMPLED.len(), "сцены с точным цветом внутри: {solid:?}");
    assert!(bad.is_empty(), "{} расхождений:\n{}", bad.len(), bad.join("\n"));
}
