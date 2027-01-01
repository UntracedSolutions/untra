#![forbid(unsafe_code)]
//! Содержимое `<iframe>` на снимке: страницы `iframe_paint*.html` с кадрами из
//! `iframe_paint_frames.txt`, эталоны `iframe_paint*.tsv` — Chrome for Testing 157 Linux
//! (`iframe_paint.py`), плотности 1 и 1.5; страница теней — ещё и 2, от её сцен — каждая [`SHADOW_STEP`]-я строка.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use untra_page::{
    DeviceMetrics, LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, ScreenshotParams, Tainting, Url,
};

const LINUX: &str = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");
const FONT: &[u8] = include_bytes!("../../../gfx/tests/data/webfont/KaTeX_Main-Regular.woff2");
const OWN: &str = "http://127.0.0.1:8001";
const PEER: &str = "http://127.0.0.1:8002";
const CROSS: &str = "http://localhost:8002";
const COLUMNS: usize = 6;
const TEXT: &str = include_str!("iframe_paint_text.tsv");
/// `filter`, `opacity` и `mix-blend-mode` на кадре, внутри его документа и вокруг него.
const EFFECTS: &str = include_str!("iframe_paint_effects.tsv");
const SHADOW: &str = include_str!("iframe_paint_shadow.tsv");
const SHADOW_STEP: usize = 4;
const CELL: (f64, f64) = (160.0, 120.0);

struct Server(HashMap<String, String>);

impl Server {
    fn new() -> Server {
        let mut docs = HashMap::new();
        for part in include_str!("iframe_paint_frames.txt").split("=== ").skip(1) {
            let (name, html) = part.split_once('\n').expect("имя кадра");
            docs.insert(name.to_owned(), html.to_owned());
        }
        for (name, html) in [
            ("iframe_paint", include_str!("iframe_paint.html")),
            ("iframe_paint_scrolled", include_str!("iframe_paint_scrolled.html")),
            ("iframe_paint_text", include_str!("iframe_paint_text.html")),
            ("iframe_paint_effects", include_str!("iframe_paint_effects.html")),
            ("iframe_paint_shadow", include_str!("iframe_paint_shadow.html")),
        ] {
            docs.insert(name.to_owned(), html.to_owned());
        }
        Server(docs)
    }
}

impl ResourceLoader for Server {
    fn start(&self, request: Request, reply: Reply) {
        let path = request.url.path().trim_start_matches('/').to_owned();
        let (status, kind, body) = match self.0.get(&path) {
            _ if path == "font.woff2" => (200, "font/woff2", FONT.to_vec()),
            Some(html) => (200, "text/html; charset=utf-8", html.replace("%PEER%", PEER).replace("%CROSS%", CROSS).into_bytes()),
            None => (404, "text/plain", Vec::new()),
        };
        reply.send(Ok(Response {
            status,
            headers: vec![("content-type".into(), kind.into())],
            body,
            url: request.url.clone(),
            redirects: vec![],
            status_text: String::new(),
            tainting: Tainting::Basic,
            nav: None,
        }));
    }
}

type Rows = Vec<Vec<[u8; 3]>>;

/// Сцены эталона: имя, плотность, пиксели.
fn scenes(tsv: &str) -> Vec<(&str, f64, Rows)> {
    tsv.split("# ")
        .skip(1)
        .map(|scene| {
            let (head, body) = scene.split_once('\n').expect("заголовок");
            let (name, density) = head.split_once(' ').expect("плотность");
            let mut rows = Vec::new();
            for line in body.lines() {
                let (span, runs) = line.split_once('\t').expect("строки");
                let (from, to) = span.split_once('-').expect("промежуток");
                let mut row = Vec::new();
                for run in runs.split(' ') {
                    let (color, n) = run.split_once('x').expect("повтор");
                    let v = u32::from_str_radix(color, 16).expect("цвет").to_be_bytes();
                    row.extend(std::iter::repeat_n([v[1], v[2], v[3]], n.parse().expect("число")));
                }
                let n = to.parse::<usize>().expect("конец") - from.parse::<usize>().expect("начало") + 1;
                rows.extend(std::iter::repeat_n(row, n));
            }
            (name, density.parse().expect("плотность"), rows)
        })
        .collect()
}

fn open(page: &str, density: f64) -> Page {
    let mut profile = untra_profile::load(LINUX).expect("пример профиля");
    // Эталон снят с `--hide-scrollbars`.
    profile.screen.scrollbar_thickness = 0;
    // Плотность экрана, как в съёмке: переопределение ширины рамок не усекает.
    profile.screen.device_pixel_ratio = density;
    let opts = LoadOptions {
        virtual_time: true,
        loader: Some(Arc::new(Server::new())),
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    crate::testfonts::setup();
    let mut p = Page::load_url(Url::parse(&format!("{OWN}/{page}")).expect("URL"), opts).expect("загрузка");
    p.set_device_metrics_override(DeviceMetrics { width: 960, height: 1300, device_scale_factor: density, ..DeviceMetrics::default() })
        .expect("метрики");
    p.run_until_idle(RunLimits { max_tasks: 20_000, max_time: Duration::from_secs(20) });
    p
}

fn shot(page: &str, density: f64) -> impl Fn(usize) -> Rows {
    let img = open(page, density).capture_screenshot_pixels(ScreenshotParams::default()).expect("снимок");
    let (w, h) = ((CELL.0 * density) as u32, (CELL.1 * density) as u32);
    move |i| {
        let (x0, y0) = ((i % COLUMNS) as u32 * w, (i / COLUMNS) as u32 * h);
        let at = |x, y| img.pixel(x0 + x, y0 + y).map(|[r, g, b, _]| [r, g, b]).expect("пиксель снимка");
        (0..h).map(|y| (0..w).map(|x| at(x, y)).collect()).collect()
    }
}

/// Расхождения сцены с эталоном.
#[derive(Default)]
struct Diff {
    total: usize,
    /// Из них не на границе цветов эталона: сосед по стороне того же цвета.
    inner: usize,
    /// Из них вне разрешённых мест.
    outside: usize,
    /// Наибольшее в уровнях канала и его место.
    levels: u8,
    worst: String,
}

fn compare(got: &Rows, want: &Rows, places: &[Place]) -> Diff {
    assert_eq!((got.len(), got[0].len()), (want.len(), want[0].len()), "размер сцены");
    let mut d = Diff::default();
    for y in 0..want.len() {
        for x in 0..want[y].len() {
            let (g, w) = (got[y][x], want[y][x]);
            if g == w {
                continue;
            }
            let near = |dx, dy| want.get(y.checked_add_signed(dy)?)?.get(x.checked_add_signed(dx)?).copied();
            let edge = [(1, 0), (-1, 0), (0, 1), (0, -1)].iter().any(|&(dx, dy)| near(dx, dy).is_some_and(|c| c != w));
            d.total += 1;
            d.inner += usize::from(!edge);
            d.outside += usize::from(!places.iter().any(|&(x0, y0, x1, y1)| (x0..=x1).contains(&x) && (y0..=y1).contains(&y)));
            let levels = (0..3).map(|i| g[i].abs_diff(w[i])).max().unwrap_or(0);
            if levels > d.levels {
                (d.levels, d.worst) = (levels, format!("{x},{y}: {g:02x?}, Chrome {w:02x?}"));
            }
        }
    }
    d
}

/// Прямоугольник сцены в физических пикселях, края включены.
type Place = (usize, usize, usize, usize);

/// Чем сцена при этой плотности может отличаться от эталона.
struct Limit {
    scene: &'static str,
    density: f64,
    pixels: usize,
    levels: u8,
    places: &'static [Place],
    /// Отличия только на границах цветов эталона.
    edges: bool,
    why: &'static str,
}

/// Край сглажен иначе: числа — нынешнее расхождение с эталоном, больше нельзя.
const fn edge(scene: &'static str, density: f64, pixels: usize, levels: u8, places: &'static [Place], why: &'static str) -> Limit {
    Limit { scene, density, pixels, levels, places, edges: true, why }
}

/// Известное расхождение не из-за кадра.
const fn known(scene: &'static str, density: f64, pixels: usize, levels: u8, places: &'static [Place], why: &'static str) -> Limit {
    Limit { scene, density, pixels, levels, places, edges: false, why }
}

/// Место кадра `.a` в сцене при плотностях 1 и 1.5.
const A1: &[Place] = &[(20, 16, 119, 95)];
const A15: &[Place] = &[(30, 24, 179, 143)];

const TILE: &str = "свой кадр рисует растр плитки, сглаживание края";
const QUAD: &str = "четырёхугольник ставит сборщик слоёв со своим сглаживанием края";
const RADIUS: &str = "border-radius не рисуется ни у одного бокса (`Layout::radii`)";
const CLIP_PATH: &str = "clip-path не рисуется ни у одного бокса";
const PLUGIN: &str = "содержимое <object> и <embed> не грузится";
/// Без кадра тот же текст расходится так же: `text_in_a_frame_is_plain_text`.
const GLYPHS: &str = "растр текста Linux";

/// Сцены, которым разрешено отличаться, — каждая обязана отличаться: начала совпадать — строка
/// лишняя. Остальные совпадают точно. Один и тот же поворот своего и чужого кадра у самого Chrome
/// расходится до 138 уровней, поэтому у них разные строки.
const LIMITS: [Limit; 22] = [
    edge("rotate", 1.0, 32, 9, &[(10, 44, 126, 108)], TILE),
    edge("rotate", 1.5, 53, 15, &[(20, 19, 191, 161)], TILE),
    edge("rotate-cross", 1.0, 661, 138, &[(9, 1, 130, 110)], QUAD),
    edge("rotate-cross", 1.5, 840, 56, &[(14, 2, 195, 165)], QUAD),
    // Только чужой из двух вложенных кадров: по строке на каждую горизонтальную границу цветов.
    edge(
        "scale",
        1.5,
        343,
        238,
        &[(117, 22, 206, 22), (139, 40, 206, 40), (139, 85, 206, 85), (180, 108, 206, 108), (117, 135, 206, 135)],
        "чужой кадр сборщик ставит на полпикселя ниже",
    ),
    known("object", 1.0, 8000, 238, A1, PLUGIN),
    known("object", 1.5, 18000, 238, A15, PLUGIN),
    known("embed", 1.0, 8000, 238, A1, PLUGIN),
    known("embed", 1.5, 18000, 238, A15, PLUGIN),
    known("radius", 1.0, 424, 221, A1, RADIUS),
    known("radius", 1.5, 902, 221, A15, RADIUS),
    known("radius-border-padding", 1.0, 1127, 255, &[(20, 16, 139, 115)], RADIUS),
    known("radius-border-padding", 1.5, 2388, 255, &[(30, 24, 209, 173)], RADIUS),
    known("radius-cross", 1.0, 424, 221, A1, RADIUS),
    known("radius-cross", 1.5, 900, 221, A15, RADIUS),
    known("clip-path", 1.0, 3288, 238, A1, CLIP_PATH),
    known("clip-path", 1.5, 7398, 238, A15, CLIP_PATH),
    // Окно просмотра кадра у нас — целые CSS px, у Chrome — целые физические: при плотности 1 одно и
    // то же, при 1.5 расходится край квадрата, стоящего от правого нижнего угла.
    known(
        "fraction-size",
        1.5,
        52,
        170,
        &[(148, 130, 165, 130), (149, 112, 165, 112), (148, 113, 148, 129)],
        "раскладка в CSS px",
    ),
    known("text-frame", 1.0, 696, 131, &[(0, 15, 69, 49)], GLYPHS),
    known("text-frame", 1.5, 1166, 255, &[(1, 22, 103, 76)], GLYPHS),
    known("text-plain", 1.0, 696, 131, &[(0, 15, 69, 49)], GLYPHS),
    known("text-plain", 1.5, 1166, 255, &[(1, 22, 103, 76)], GLYPHS),
];

#[test]
fn frames_match_chrome() {
    let mut bad = Vec::new();
    let mut used = Vec::new();
    for (page, tsv) in [
        ("iframe_paint", include_str!("iframe_paint.tsv")),
        ("iframe_paint_scrolled", include_str!("iframe_paint_scrolled.tsv")),
        ("iframe_paint_text", TEXT),
        ("iframe_paint_effects", EFFECTS),
    ] {
        let all = scenes(tsv);
        for density in [1.0, 1.5] {
            let got = shot(page, density);
            for (i, (name, _, want)) in all.iter().filter(|s| s.1 == density).enumerate() {
                let limit = LIMITS.iter().find(|l| l.scene == *name && l.density == density);
                let d = compare(&got(i), want, limit.map_or(&[], |l| l.places));
                if d.total == 0 {
                    continue;
                }
                let fits = |l: &Limit| d.total <= l.pixels && d.levels <= l.levels && d.outside == 0 && (!l.edges || d.inner == 0);
                if !limit.is_some_and(fits) {
                    let allowed = limit.map_or("0".to_owned(), |l| format!("{} до {} уровней: {}", l.pixels, l.levels, l.why));
                    bad.push(format!(
                        "{name} {density}: {} (внутри {}, вне места {}), до {} уровней: {}; разрешено {allowed}",
                        d.total, d.inner, d.outside, d.levels, d.worst
                    ));
                }
                used.push((*name, density));
            }
        }
    }
    let stale = LIMITS.iter().filter(|l| !used.contains(&(l.scene, l.density)));
    bad.extend(stale.map(|l| format!("{} {}: совпала с Chrome, а числится: {}", l.scene, l.density, l.why)));
    assert!(bad.is_empty(), "{} расхождений:\n{}", bad.len(), bad.join("\n"));
}

/// Кадр зрителя рисует эффекты кадров теми же пикселями, что снимок.
#[test]
fn viewer_sees_the_same_effects() {
    let names: Vec<&str> = scenes(EFFECTS).iter().filter(|s| s.1 == 1.0).map(|s| s.0).collect();
    for density in [1.0, 1.5] {
        let mut p = open("iframe_paint_effects", density);
        let want = p.capture_screenshot_pixels(ScreenshotParams::default()).expect("снимок");
        let shots = untra_dom::FrameShots::default();
        let shown = p.capture_frame_for_testing(4000, 4000, untra_dom::CaptureLayout::Ready, &shots).expect("съём").expect("кадр");
        assert!(!shown.partial, "{density}: раскладку кадров посчитал снимок");
        let got = shown.image.raster().expect("растр");
        assert_eq!((got.width, got.height), (want.width, want.height));
        let (w, h) = (CELL.0 * density, CELL.1 * density);
        let mut bad: Vec<&str> = Vec::new();
        for (i, (a, b)) in want.rgba.chunks(4).zip(got.bgra.chunks(4)).enumerate() {
            if [a[0], a[1], a[2]] != [b[2], b[1], b[0]] {
                let (x, y) = (i % want.width as usize, i / want.width as usize);
                bad.push(names.get((y as f64 / h) as usize * COLUMNS + (x as f64 / w) as usize).unwrap_or(&"вне сцен"));
            }
        }
        bad.dedup();
        assert!(bad.is_empty(), "{density}: {bad:?}");
    }
}

/// Веб-шрифт в кадре и тот же текст без кадра — одни пиксели: и у Chrome, и у нас.
#[test]
fn text_in_a_frame_is_plain_text() {
    let all = scenes(TEXT);
    for density in [1.0, 1.5] {
        let want: Vec<_> = all.iter().filter(|s| s.1 == density).collect();
        assert_eq!([want[0].0, want[1].0], ["text-frame", "text-plain"]);
        assert!(want[0].2 == want[1].2, "эталон {density}");
        let got = shot("iframe_paint_text", density);
        let (frame, plain) = (got(0), got(1));
        assert!(plain.iter().flatten().any(|c| *c == [0; 3]), "текста нет");
        let d = compare(&frame, &plain, &[]);
        assert_eq!(d.total, 0, "{density}: до {} уровней: {}", d.levels, d.worst);
    }
}

/// Тени внутри кадра и вокруг него: те же пиксели, что у Chrome, с допуском 1 на целое размытие Skia
/// (`box_shadow.rs`). Тень текста сверяется с тем же текстом без кадра: у обоих мешает растр глифов.
#[test]
fn shadows_in_a_frame_match_chrome() {
    let all = scenes(SHADOW);
    let mut bad = Vec::new();
    for density in [1.0, 1.5, 2.0] {
        let got = shot("iframe_paint_shadow", density);
        let mut text = Vec::new();
        for (i, (name, _, want)) in all.iter().filter(|s| s.1 == density).enumerate() {
            let rows: Rows = got(i).into_iter().step_by(SHADOW_STEP).collect();
            assert_eq!((rows.len(), rows[0].len()), (want.len(), want[0].len()), "{name}: размер");
            if name.starts_with("text-") {
                text.push((rows, want));
                continue;
            }
            let off = |x: usize, y: usize| (0..3).map(|c| rows[y][x][c].abs_diff(want[y][x][c])).max().unwrap_or(0);
            let points = (0..want.len()).flat_map(|y| (0..want[y].len()).map(move |x| (x, y)));
            let diff: Vec<_> = points.map(|(x, y)| (off(x, y), x, y * SHADOW_STEP, rows[y][x], want[y][x])).filter(|d| d.0 > 1).collect();
            if let Some(worst) = diff.iter().max() {
                bad.push(format!("{name} {density}: точек {}, худшая (отличие, x, y, у нас, Chrome) {worst:?}", diff.len()));
            }
        }
        let [(frame, want), (plain, same)] = &text[..] else { panic!("сцены текста") };
        assert!(want == same, "эталон {density}");
        assert!(plain.iter().flatten().any(|c| *c == [0, 0x88, 0xff]), "тени текста нет");
        assert!(frame == plain, "{density}: тень текста в кадре другая");
    }
    assert!(bad.is_empty(), "{} расхождений:\n{}", bad.len(), bad.join("\n"));
}

fn plain(html: &str) -> Page {
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(untra_profile::load(LINUX).expect("пример профиля"))),
        ..LoadOptions::DEFAULT
    };
    crate::testfonts::setup();
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 20_000, max_time: Duration::from_secs(20) });
    p
}

/// Пиксели снимка страницы `html` и кадра зрителя после правки `edit`. Раскладку кадров затем читает
/// страница: зритель берёт только посчитанную ею с нынешней плотностью и стилями.
fn both(html: &str, edit: &str, density: f64) -> (Vec<u8>, Vec<u8>) {
    let mut p = plain(html);
    p.set_device_metrics_override(DeviceMetrics { width: 929, height: 861, device_scale_factor: density, ..DeviceMetrics::default() })
        .expect("метрики");
    p.capture_screenshot_pixels(ScreenshotParams::default()).expect("раскладка");
    p.evaluate(edit).expect("правка");
    p.run_until_idle(RunLimits { max_tasks: 20_000, max_time: Duration::from_secs(20) });
    p.evaluate("for (const f of Array.from(frames)) f.document.documentElement.offsetWidth").expect("раскладка кадров");
    let shots = untra_dom::FrameShots::default();
    let shown = p.capture_frame_for_testing(4000, 4000, untra_dom::CaptureLayout::Allow, &shots).expect("съём").expect("кадр");
    assert!(!shown.partial, "кадр не готов: {density}, правка {edit}");
    let shown = shown.image.raster().expect("растр").bgra.chunks(4).flat_map(|p| [p[2], p[1], p[0], p[3]]).collect();
    (p.capture_screenshot_pixels(ScreenshotParams::default()).expect("снимок").rgba, shown)
}

/// Крайние значения `transform`, градиентов и размеров фона (`extreme_paint.tsv`, без кадров сверены с
/// Chrome в `gradient_paint`): внутри кадра и на самом кадре — те же пиксели, что без него, и в снимке,
/// и у зрителя.
#[test]
fn extreme_values_in_a_frame_are_plain_values() {
    const FILL: &str = "background:#0a6cd6;";
    /// Половина [`FILL`] на белом.
    const HALF: [u8; 4] = [0x84, 0xb5, 0xea, 255];
    let rows: Vec<Vec<&str>> = include_str!("extreme_paint.tsv").lines().map(|l| l.split('\t').collect()).collect();
    let page = |cell: &dyn Fn(&str, &str) -> String| {
        let cells: String = rows.iter().map(|r| cell(&format!("position:absolute;left:{}px;top:{}px;width:100px;height:60px", r[1], r[2]), r[3])).collect();
        format!("<!doctype html><meta charset=utf-8><style>body{{margin:0;background:#fff}}</style>{cells}")
    };
    let bare = page(&|at, html| format!("<div class=c style='{at};overflow:hidden'>{html}</div>"));
    let inside = page(&|at, html| {
        let doc = format!("<!doctype html><style>html{{overflow:hidden}}body{{margin:0}}</style><div class=c style='height:60px'>{html}</div>").replace('"', "&quot;");
        format!("<iframe style='{at};border:0' srcdoc=\"{doc}\"></iframe>")
    });
    // Преобразованный бокс сам становится кадром того же цвета.
    let owner = page(&|at, html| {
        let html = html.find(FILL).map_or_else(String::new, |fill| {
            let open = html[..fill].rfind("<div").expect("бокс");
            let (tag, rest) = html[open + 4..].split_once("></div>").expect("конец бокса");
            let tag = tag.replace(FILL, "border:0;");
            format!("{}<iframe srcdoc='<body style=\"background:#0a6cd6\">'{tag}></iframe>{rest}", &html[..open])
        });
        format!("<div class=c style=\"{at};overflow:hidden\">{html}</div>")
    });
    let fills = page(&|at, html| {
        let html = if html.contains(FILL) { html } else { "" };
        format!("<div class=c style=\"{at};overflow:hidden\">{html}</div>")
    });
    let recolor = "for (const d of [document, ...Array.from(frames, f => f.document)])
        for (const e of d.querySelectorAll('.c')) e.style.backgroundImage = 'linear-gradient(90deg, #fff0, #0a03)'";
    let mut bad = Vec::new();
    for density in [1.0, 1.5] {
        for edit in ["0", recolor] {
            for (name, plain, framed) in [("внутри", &bare, &inside), ("на кадре", &fills, &owner)] {
                let ((want, want_shown), (got, shown)) = (both(plain, edit, density), both(framed, edit, density));
                assert!(want.chunks(4).any(|p| p == [10, 108, 214, 255]), "сцен нет");
                let width = (929.0 * density).round() as usize;
                for (what, a, b) in [("снимок", &want, &got), ("зритель", &got, &shown), ("зритель без кадра", &want, &want_shown)] {
                    let diff: Vec<usize> = (0..a.len() / 4).filter(|i| a[i * 4..i * 4 + 4] != b[i * 4..i * 4 + 4]).collect();
                    let Some(&i) = diff.first() else { continue };
                    let cell = |i: usize| (((i % width) as f64 / density / 100.0) as usize * 100, ((i / width) as f64 / density / 60.0) as usize * 60);
                    let mut names: Vec<&str> = diff
                        .iter()
                        .filter_map(|&i| {
                            let (x, y) = cell(i);
                            rows.iter().find(|r| r[1] == x.to_string() && r[2] == y.to_string()).map(|r| r[0])
                        })
                        .collect();
                    names.sort_unstable();
                    names.dedup();
                    // Край на половине точки: у Chrome 157 (снят и бокс, и кадр) покрытие 1/2 в обоих случаях,
                    // у нас кадр под объёмным преобразованием сглажен дважды — 1/4. Долг в SPEC `untra-dom`.
                    let columns: std::collections::BTreeSet<usize> = diff.iter().map(|i| i % width).collect();
                    // После правки под краем градиент, а не белый.
                    let recolored = edit == recolor;
                    let near = |&i: &usize| (recolored || a[i * 4..i * 4 + 4] == HALF) && (0..4).all(|c| a[i * 4 + c].abs_diff(b[i * 4 + c]) <= 62);
                    let edges = names == ["t-p39"] && columns.len() == 2 && diff.len() == 90 && diff.iter().all(near);
                    if (name, what, density) == ("на кадре", "снимок", 1.5) && edges {
                        continue;
                    }
                    bad.push(format!(
                        "{name}, {what}, {density}, {}: {} пикселей, первый {:?} {:?} {:?}, сцены {names:?}",
                        edit.len() > 1,
                        diff.len(),
                        (i % width, i / width),
                        &a[i * 4..i * 4 + 4],
                        &b[i * 4..i * 4 + 4]
                    ));
                }
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// Снимок дальше окна ни отчётов CSP кадра, ни размеров скрытых кадров не добавляет (Chrome 157:
/// отчёт приходит при расчёте стиля, у кадров снимок событий не вызывает).
#[test]
fn frames_do_not_notice_the_screenshot() {
    let log = "<script>for (const e of ['resize', 'scroll', 'securitypolicyviolation']) addEventListener(e, () => top.r.push(name + e))</script>";
    let csp = format!(
        "<meta http-equiv=content-security-policy content=\"img-src 'self'\">{log}<style>div {{ height: 9px; background: url(data:image/gif;base64,R0lGODlhAQABAAAAACw=) }}</style><div></div>"
    );
    let nest = format!("{log}<iframe name=in srcdoc=\"{}\" style='width: 120px; height: 40px'></iframe>", log.replace('"', "&quot;"));
    let html = format!(
        "<!DOCTYPE html><body style='height: 3000px'><script>r = []; const add = (name, style, html) => {{
           const f = document.createElement('iframe'); f.name = name; f.style = style; f.srcdoc = html; document.body.append(f) }};
           add('csp', '', `{}`); add('hidden', 'display: none', `{nest}`); add('far', 'position: absolute; top: 2000px', `{nest}`);</script>",
        csp.replace("</script>", "<\\/script>"), nest = nest.replace("</script>", "<\\/script>")
    );
    let mut p = plain(&html);
    let seen = "JSON.stringify([0, 1, 2].map(i => [frames[i].innerWidth, frames[i][0]?.innerWidth]))";
    let run = |p: &mut Page| p.run_until_idle(RunLimits { max_tasks: 20_000, max_time: Duration::from_secs(20) });
    let taken = |p: &mut Page, beyond| {
        p.capture_screenshot_pixels(ScreenshotParams { capture_beyond_viewport: beyond, ..ScreenshotParams::default() }).expect("снимок");
    };
    let before = (p.evaluate("JSON.stringify(r)").expect("журнал"), p.console_log().len());
    for beyond in [false, true] {
        taken(&mut p, beyond);
        run(&mut p);
        assert_eq!((p.evaluate("JSON.stringify(r)").expect("журнал"), p.console_log().len()), before, "{beyond}");
    }
    assert!(p.evaluate(seen).expect("размеры").contains("120"), "вложенных кадров нет");
    // Скрытый кадр с вложенным не раскладывается, видимый — да.
    let mut layouts = |edit: &str| {
        p.evaluate(edit).expect("правка");
        let before = untra_dom::layout_count_for_testing();
        taken(&mut p, true);
        untra_dom::layout_count_for_testing() - before
    };
    // Первый снимок берёт раскладку верхнего документа, оставшуюся от прежнего.
    layouts("0");
    let own = layouts("0");
    for (i, more) in [(1, 0), (2, 1)] {
        assert_eq!(layouts(&format!("frames[{i}].document.body.append('x')")), own + more, "кадр {i}");
    }
}

/// Предел вложенных кадров страницы — 1000 (Blink `Page::kMaxNumberOfFrames`), и все могут быть вложены друг в
/// друга: половины стека потока страницы (`untra-cli` даёт 64 МБ) хватает и снимку, и зрителю.
#[test]
fn deepest_nesting_fits_the_stack() {
    let run = || {
        let mut p = plain("<!DOCTYPE html><body style='margin: 0'>");
        let mut depth = Ok("0".to_owned());
        // Частями: у одного вычисления есть предел времени.
        for _ in 0..26 {
            depth = p.evaluate(
                "globalThis.d ??= document; globalThis.n ??= 0;
                 for (let i = 0; i < 40; i++) { const f = d.createElement('iframe'); f.style = 'position: absolute; left: 0; top: 0; border: 0; width: 60px; height: 50px';
                 d.body.append(f); if (!f.contentDocument) break; d = f.contentDocument; d.body.style.margin = 0; n++ }
                 d.body.style.background = 'rgb(200 0 0)'; n",
            );
        }
        assert_eq!(depth.as_deref(), Ok("1000"));
        for beyond in [false, true] {
            let img = p.capture_screenshot_pixels(ScreenshotParams { capture_beyond_viewport: beyond, ..ScreenshotParams::default() }).expect("снимок");
            assert_eq!(img.pixel(30, 25), Some([200, 0, 0, 255]), "{beyond}");
        }
        let shots = untra_dom::FrameShots::default();
        for n in [1000, 1000] {
            let c = p.capture_frame_for_testing(4000, 4000, untra_dom::CaptureLayout::Ready, &shots).expect("съём").expect("кадр");
            let f = c.image.raster().expect("растр");
            let at = (25 * f.width as usize + 30) * 4;
            assert_eq!((&f.bgra[at..at + 3], c.partial, shots.recorded()), (&[0, 0, 200][..], false, n));
        }
    };
    std::thread::Builder::new().stack_size(32 << 20).spawn(run).expect("поток").join().expect("предел вложенности");
}
