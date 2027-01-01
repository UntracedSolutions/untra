#![forbid(unsafe_code)]
//! Боксы псевдоэлементов на снимке и в кадре окна: ячейки 200×150 на общей странице,
//! `pseudo_paint.tsv`; столбцы и режимы описаны в `pseudo_paint_capture.py`, которым эталон снят в Chrome for Testing 157.0.8103.78 win64 и linux64 без GPU.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;
use untra_page::{DeviceMetrics, LoadOptions, Page, RunLimits, ScreenshotParams};

/// Профили в порядке столбцов эталона.
const PROFILES: [(&str, &str); 2] = [
    (
        "win64",
        include_str!("../../../profile/examples/windows-x64-cft157-ref.json"),
    ),
    (
        "linux64",
        include_str!("../../../profile/examples/linux-x64-cft157-ref.json"),
    ),
];
const HEAD: &str = "<!doctype html><meta charset=utf-8>";
const FONT: &str = "<style>@font-face{font-family:Ahem;src:url(%AHEM%)}</style>";
const COLUMNS: u32 = 6;

struct Cell {
    name: &'static str,
    mode: &'static str,
    html: &'static str,
    /// Эталон платформы при масштабе 1 и 2.
    want: [[&'static str; 2]; 2],
}

fn cells(sheet: &'static str) -> Vec<Cell> {
    let row = |l: &'static str| {
        let mut f = l.split('\t');
        let mut next = || f.next().expect("столбец");
        let [name, mode, html, win1, win2, linux1, linux2] = std::array::from_fn(|_| next());
        let same = |linux, win| if linux == "=" { win } else { linux };
        Cell {
            name,
            mode,
            html,
            want: [[win1, win2], [same(linux1, win1), same(linux2, win2)]],
        }
    };
    sheet.lines().map(row).collect()
}

fn base64(data: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in data.chunks(3) {
        let n = c.iter().fold(0u32, |n, &b| n << 8 | u32::from(b)) << (8 * (3 - c.len()));
        for i in 0..4 {
            out.push(if i > c.len() {
                '='
            } else {
                ABC[(n >> (18 - 6 * i) & 63) as usize] as char
            });
        }
    }
    out
}

/// Подстановки `pseudo_paint_capture.py`; плитки — PNG его функции `tile`.
fn fill(html: &str) -> String {
    let ahem = base64(include_bytes!("../data/Ahem.ttf"));
    html.replace("%T%", &format!("data:image/png;base64,{TILE}"))
        .replace("%A%", &format!("data:image/png;base64,{TILE_ALPHA}"))
        .replace("%AHEM%", &format!("data:font/ttf;base64,{ahem}"))
}

const TILE: &str = "iVBORw0KGgoAAAANSUhEUgAAACgAAAAeCAYAAABe3VzdAAAAP0lEQVR42u3OoREAIAwEsM7ykzMTHssaZYka7iLiUyfpSVmzSlBQUFBQUFDw72ByetLdGSUoKCgoKCgo+HfwAWoch+cyUb5AAAAAAElFTkSuQmCC";
const TILE_ALPHA: &str = "iVBORw0KGgoAAAANSUhEUgAAACgAAAAeCAYAAABe3VzdAAAAQklEQVR42u3OMREAIAwEMLS8UqSgiZ0VG8VEF+4yZM84SXXKyuw0BAUFBQUFBQX/DianOt2d2UlQUFBQUFBQ8O/gAxFIXjDpctctAAAAAElFTkSuQmCC";

fn idle(p: &mut Page) {
    p.run_until_idle(RunLimits {
        max_tasks: 10_000,
        max_time: Duration::from_secs(10),
    });
}

/// Плотность — и у экрана профиля, и у переопределения, как в съёмке (`--force-device-scale-factor`).
fn load(profile: &str, html: &str, height: u32, scale: u32) -> Page {
    load_on(scale, profile, html, height, scale)
}

/// Страница на экране плотности `density` с переопределением `scale`: в пикселях экрана Chrome
/// раскладывает, переопределение раскладку не меняет.
fn load_on(density: u32, profile: &str, html: &str, height: u32, scale: u32) -> Page {
    let mut profile = untra_profile::load(profile).expect("пример профиля");
    profile.screen.device_pixel_ratio = f64::from(density);
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(fill(html).as_bytes(), opts).expect("загрузка");
    p.set_device_metrics_override(DeviceMetrics {
        width: 1200,
        height: height as i32,
        device_scale_factor: f64::from(scale),
        ..DeviceMetrics::default()
    })
    .expect("метрики");
    idle(&mut p);
    p
}

/// Пиксели RGBA и ширина.
type Image = (Vec<u8>, usize);

fn shot(p: &mut Page) -> Image {
    let s = p
        .capture_screenshot_pixels(ScreenshotParams::default())
        .expect("снимок");
    (s.rgba, s.width as usize)
}

fn frame(p: &mut Page, height: u32, scale: u32) -> Image {
    let f = p
        .capture_frame_for_testing(
            1200 * scale,
            height * scale,
            untra_dom::CaptureLayout::Allow,
            &untra_dom::FrameShots::default(),
        )
        .expect("кадр")
        .expect("раскладка");
    let f = f.image.raster().expect("растр кадра");
    assert_eq!((f.width, f.height), (1200 * scale, height * scale));
    (
        f.bgra
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|&[b, g, r, a]| [r, g, b, a])
            .collect(),
        f.width as usize,
    )
}

/// Снимки страницы в режиме ячейки: чем снято и пиксели.
fn shoot(
    profile: &str,
    html: &str,
    mode: &str,
    height: u32,
    scale: u32,
) -> Vec<(&'static str, Image)> {
    let mut p = load(profile, html, height, scale);
    let run = |p: &mut Page, js: &str| {
        p.evaluate(js).expect("сценарий ячейки");
        idle(p);
    };
    let on = "document.documentElement.classList.add('on');0";
    if mode != "swap" {
        return vec![
            ("снимок", shot(&mut p)),
            ("кадр окна", frame(&mut p, height, scale)),
        ];
    }
    shot(&mut p);
    frame(&mut p, height, scale);
    run(&mut p, on);
    let out = vec![
        ("кадр окна", frame(&mut p, height, scale)),
        ("снимок", shot(&mut p)),
    ];
    drop(p);
    // Правка нарисованной страницы даёт то же, что страница, сразу такая.
    let html = html.replacen(HEAD, &format!("{HEAD}<script>{on}</script>"), 1);
    let fresh = shot(&mut load(profile, &html, height, scale));
    assert!(
        out.iter().all(|(_, i)| *i == fresh),
        "после смены класса пиксели не те, что у новой страницы"
    );
    out
}

/// Точки, где цвет не тот, что у Chrome.
fn wrong(want: &str, (rgba, width): &Image, x0: usize, y0: usize) -> Vec<String> {
    let mut bad = Vec::new();
    for point in want.split(' ') {
        let (at, chrome) = point.split_once('=').expect("точка");
        let (x, y) = at.split_once(',').expect("координаты");
        let (x, y): (usize, usize) = (x.parse().expect("x"), y.parse().expect("y"));
        let got = rgba
            .get(((y0 + y) * width + x0 + x) * 4..)
            .and_then(|p| p.first_chunk::<3>());
        let got = got.map_or("нет точки".into(), |[r, g, b]| {
            format!("{r:02x}{g:02x}{b:02x}")
        });
        if got != chrome {
            bad.push(format!("{at}: {got}, Chrome {chrome}"));
        }
    }
    bad
}

fn check(report: Vec<String>, all: usize) {
    assert!(
        report.is_empty(),
        "расхождений {} при {all} ячейках:\n{}",
        report.len(),
        report.join("\n")
    );
}

fn note(report: &mut Vec<String>, name: &str, what: &str, scale: u32, bad: &[String]) {
    if !bad.is_empty() {
        report.push(format!(
            "{name}, {what}, масштаб {scale}: точек {}; {}",
            bad.len(),
            bad[..bad.len().min(6)].join("; ")
        ));
    }
}

/// Ячейки листа, которые расходятся с Chrome, — `gaps`: долги `SPEC.md`, `имя@2` — только при масштабе 2, `имя@linux64` —
/// только на этой системе;
/// сошедшаяся — ошибка теста.
fn compare(sheet: &'static str, gaps: &[&str]) {
    compare_with(sheet, gaps, "");
}

/// `debts` — точные расхождения: ячейка, система, масштаб и все точки через табуляцию. Снимок и кадр
/// окна должны расходиться ровно так; другие точки или их отсутствие — ошибка теста.
fn compare_with(sheet: &'static str, gaps: &[&str], debts: &str) {
    let all = cells(sheet);
    let mut report = Vec::new();
    let mut open = BTreeSet::new();
    for mode in ["view", "swap"] {
        let grid: Vec<&Cell> = all.iter().filter(|c| c.mode == mode).collect();
        let place = |i: usize| (i as u32 % COLUMNS * 200, i as u32 / COLUMNS * 150);
        let height = (grid.len() as u32).div_ceil(COLUMNS) * 150;
        let mut html = format!("{HEAD}{FONT}<style>body{{margin:0;background:#fff}}</style>");
        html += &format!(
            "<div style='position:relative;width:1200px;height:{height}px;overflow:hidden'>"
        );
        for (i, c) in grid.iter().enumerate() {
            let (x, y) = place(i);
            html += &format!(
                "<div style='position:absolute;left:{x}px;top:{y}px;width:200px;height:150px'>{}</div>",
                c.html
            );
        }
        html += "</div>";
        for (scale, (at, (os, profile))) in [1, 2]
            .into_iter()
            .flat_map(|k| PROFILES.into_iter().enumerate().map(move |p| (k, p)))
        {
            for (what, image) in shoot(profile, &html, mode, height, scale) {
                for (i, c) in grid.iter().enumerate() {
                    let (x, y) = place(i);
                    let bad = wrong(
                        c.want[at][scale as usize - 1],
                        &image,
                        (x * scale) as usize,
                        (y * scale) as usize,
                    );
                    let row = format!("{}\t{os}\t{scale}\t", c.name);
                    if let Some(debt) = debts.lines().find_map(|l| l.strip_prefix(&row)) {
                        let got = bad.join("; ");
                        if got != debt {
                            report.push(format!("{}, {os}, {what}, масштаб {scale}: не как в долге: {got}", c.name));
                        }
                        continue;
                    }
                    let known = [c.name.into(), format!("{}@{scale}", c.name), format!("{}@{os}", c.name)];
                    match gaps.iter().find(|g| known.iter().any(|k| k == *g)) {
                        None => note(&mut report, c.name, &format!("{os}, {what}"), scale, &bad),
                        Some(g) if !bad.is_empty() => _ = open.insert(*g),
                        Some(_) => {}
                    }
                }
            }
        }
    }
    report.extend(
        gaps.iter()
            .filter(|g| !open.contains(*g))
            .map(|g| format!("{g}: долга больше нет")),
    );
    check(report, all.len());
}

/// `nested-marker` — `::before::marker`; `swap-mask-shadow` — `:host-context()`; `radius` — скругления
/// фона; `opacity`, `swap-opacity` — округление слоя непрозрачности, как у элементов.
#[test]
fn pseudo_boxes_match_chrome() {
    compare(include_str!("pseudo_paint.tsv"), &["nested-marker", "swap-mask-shadow", "radius", "opacity", "swap-opacity"]);
}
