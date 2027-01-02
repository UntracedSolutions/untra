#![forbid(unsafe_code)]
//! Линии `text-decoration` пиксель в пиксель. `text_decoration.html` — страница из ячеек 320×60
//! (текст прозрачный, видны только линии), `text_decoration.txt` — её снимок в Linux Chrome
//! 157.0.8103.78 (`--headless=new --disable-gpu --hide-scrollbars --disable-lcd-text --screenshot`,
//! шрифт DejaVu Sans): ячейка, затем строки `y` с отрезками `x1-x2:цвет`, все до одного. Строка `! …`
//! под ячейкой — наш снимок, если он расходится: сверяется так же точно, а причина названа в `KNOWN*`.
//! `--disable-lcd-text` — наш растр рисует текст серым (`SPEC.md` gfx), а с LCD-текстом Chrome
//! начинает слой группы `opacity` с копии фона (`SaveLayerAlphaOp::Raster`), и округление другое.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use untra_page::{DeviceMetrics, LoadOptions, Page, RunLimits, ScreenshotImage, ScreenshotParams};

const HTML: &str = include_str!("text_decoration.html");
const CHROME: &str = include_str!("text_decoration.txt");
/// Те же ячейки, но отрезок — на плоскости 3D-сцены, а линии выходят за высоту шрифта; снято так же.
const PLANE_HTML: &str = include_str!("text_decoration_plane.html");
const PLANE_CHROME: &str = include_str!("text_decoration_plane.txt");
/// Модальные `dialog`, popover и `::backdrop` внутри предков с линиями; снято так же.
const TOP_HTML: &str = include_str!("text_decoration_top.html");
const TOP_CHROME: &str = include_str!("text_decoration_top.txt");
/// Линии, унесённые отступом на ±1e9px от текста; строка страницы — [`FAR_ROW`]. Снято
/// `text_decoration_far_capture.py` с плиткой растра 4096: `=` — в Chrome та же строка, что без линии.
const FAR_HTML: &str = include_str!("text_decoration_far.html");
const FAR_CHROME: &str = include_str!("text_decoration_far.txt");
const FAR_ROW: u32 = 30;
/// Кадры `srcdoc` со своей схемой: линии без букв (`&nbsp;`) и фон под прозрачным холстом; снято так же.
/// `<схема>-<цвет линии>` и `<схема родителя>-over-<схема кадра>`, у родителя фон `#369`.
const SCHEME_HTML: &str = include_str!("text_decoration_scheme.html");
const SCHEME_CHROME: &str = include_str!("text_decoration_scheme.txt");
/// Содержимое ячеек, где виновата не линия: без `text-decoration`, текст виден; снято так же.
/// `horizontal` — проверка самого сравнения: края глифов у нас другие (см. [`GLYPH_EDGES`]), но
/// строки точек и начало закрашенного в каждой ([`outline`]) обязаны совпадать.
const CONTROL_HTML: &str = include_str!("text_decoration_control.html");
const CONTROL_CHROME: &str = include_str!("text_decoration_control.txt");
/// Текст ячеек, где виноваты места букв, без линий: края каждой буквы (`Range`) в том же Chrome.
const TEXT_HTML: &str = "<!DOCTYPE html><meta charset=utf-8><style>body{margin:0;font:20px 'DejaVu Sans'}div{margin-left:10px;white-space:pre}</style><div id=horizontal>Hxmn</div><div id=pre>  Hx\tab  </div><div id=fallback>Hx بّب 中 ab</div>";
const TEXT_SNAP: &str = r#"[...document.querySelectorAll('div')].map(d=>{let t=d.firstChild,g=document.createRange();return d.id+[...t.data].map((_,i)=>{g.setStart(t,i);g.setEnd(t,i+1);let r=g.getBoundingClientRect();return ' '+r.left+'-'+r.right}).join('')}).join('\n')"#;
const TEXT_CHROME: &str = "\
horizontal 10-25.046875 25.03125-36.875 36.875-56.359375 56.34375-69.046875\n\
pre 10-16.359375 16.34375-22.71875 22.703125-37.765625 37.75-49.59375 49.59375-60.859375 60.859375-73.125 73.109375-85.8125 85.796875-92.171875 92.15625-98.53125\n\
fallback 10-25.046875 25.03125-36.875 36.875-43.234375 62.859375-68.453125 62.859375-68.453125 43.234375-62.875 68.453125-74.8125 74.796875-86.8125 86.8125-93.171875 93.15625-105.4375 105.421875-118.125";
/// Наши края букв там, где они другие (причины — [`KNOWN_TEXT_GEOMETRY`]).
const TEXT_OURS: [(&str, &str); 2] = [("pre", "10-16.359375 16.34375-22.71875 22.703125-37.765625 37.75-49.59375 49.578125-60.875 60.875-73.140625 73.125-85.828125 85.8125-92.1875 92.171875-98.546875"), ("fallback", "10-118.109375 10-118.109375 10-118.109375 10-118.109375 10-118.109375 10-118.109375 10-118.109375 10-118.109375 10-118.109375 10-118.109375 10-118.109375")];
const CELL: (u32, u32) = (320, 60);
const COLUMNS: u32 = 3;
/// Ячейки, где у нас нет свойства, и граница плиток растра.
const KNOWN: [&str; 5] = [
    // Из `text-decoration-inset` есть только `auto`; длин и процентов нет.
    "inset",
    // Нет `text-overflow` в раскладке и отрисовке: многоточия нет, текст не обрезан.
    "ellipsis",
    // Нет `zoom` в раскладке: бокс и шрифт без множителя.
    "scale",
    // Нет `::first-line` в раскладке: первая строка обычным кеглем.
    "first-line",
    // Плитка растра Chrome кончается посреди линии (x = 512 страницы), и край точек на ней сглажен иначе.
    // С `--default-tile-width=4096 --default-tile-height=4096 --max-untiled-layer-width=4096
    // --max-untiled-layer-height=4096` его снимок равен нашему.
    "dotted-36px",
];
/// Ячейки, где виновата не линия: расходятся и без неё (`control_without_lines`).
const KNOWN_WITHOUT_LINES: [&str; 4] = [
    // Вертикальный текст на снимке рисуется горизонтально.
    "vert",
    "vert-r",
    "vert-ja",
    // Нет системного вида кнопки (`appearance: auto`): рамка и углы — из таблицы стилей,
    // рамка чёрная, без оттенков `outset`.
    "btn",
];
/// Ячейки, где у нас другие места букв: расходятся и без линии (`control_text_geometry`).
const KNOWN_TEXT_GEOMETRY: [&str; 2] = [
    // Ширина пробела у FreeType — кратная 1/64 (6.359375), у Chrome Linux — Fontations
    // (`skia/ext/font_utils.cc:90`), без округления (6.357422): шаг табуляции на 1/64 px больше.
    "pre",
    // Нет bidi: арабское слово не отдельный отрезок со своими дробными краями и порядком букв,
    // а `Range` по части текста с арабским отдаёт строку целиком (`SPEC.md` dom, `text_part_rects`).
    "fallback",
];
/// Ячейки плоскости с видимыми глифами (их тени). Края глифов у нас другие: Chrome Linux собран с
/// `SK_GAMMA_EXPONENT=1.2`, `SK_GAMMA_CONTRAST=0.2` (`skia/BUILD.gn:117`), наша Skia — со своими
/// sRGB и 0.5. `*-no-line` — те же глифы без линии, расходятся так же. Саму линию и её тень поверх
/// глифов сверяет [`lines_among_glyph_shadows`].
const GLYPH_EDGES: [&str; 4] = ["shadow", "shadow-up", "shadow-no-line", "shadow-up-no-line"];
/// Строки [`FAR_HTML`], где Chrome меняет и сам текст, а у нас он ровный, как без линии. Отступ зажат до
/// -33554430px (css_primitive_value.cc:53), и слой начинается на столько же выше текста. Chrome режет его на плитки
/// и кладёт их матрицей и прямоугольниками в `f32` (`DrawTileQuad`, software_renderer.cc:574), где шаг таких
/// чисел 2-4px: текст сдвинут на 1-2px, а у шва плиток его строки точек выпадают или повторяются. Место шва задаёт
/// размер плитки, не страница; у нас видимая часть слоя — один растр. Снято с плиткой 4096, при обычной 256 — нет.
const TILE_ROUNDING: [&str; 3] = ["plane-auto-above", "plane-from-font-above", "plane-under-above"];

fn load(html: &str) -> Page {
    let profile = untra_profile::load(include_str!("../../../profile/examples/linux-x64-cft157-ref.json"));
    let mut profile = profile.expect("пример профиля");
    // Эталон снят с `--hide-scrollbars`.
    profile.screen.scrollbar_thickness = 0;
    let opts = LoadOptions {
        virtual_time: true,
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
    p
}

fn shot(html: &str, width: u32, height: u32) -> ScreenshotImage {
    shot_page(&mut load(html), width, height)
}

fn shot_page(p: &mut Page, width: u32, height: u32) -> ScreenshotImage {
    p.set_device_metrics_override(DeviceMetrics {
        width: width as i32,
        height: height as i32,
        device_scale_factor: 1.0,
        ..DeviceMetrics::default()
    })
    .expect("метрики");
    p.capture_screenshot_pixels(ScreenshotParams::default()).expect("снимок")
}

/// Закрашенное в ячейке `cell` — в записи `text_decoration.txt`.
fn painted(img: &ScreenshotImage, cell: u32) -> String {
    area(img, (cell % COLUMNS * CELL.0, cell / COLUMNS * CELL.1), CELL.1)
}

/// Запись, где ничего не закрашено.
const EMPTY: &str = "ПУСТО";

/// Закрашенное на ширине ячейки и `height` строках точек от угла `(left, top)`.
fn area(img: &ScreenshotImage, (left, top): (u32, u32), height: u32) -> String {
    let color = |x: u32, y: u32| {
        let [r, g, b, _] = img.pixel(left + x, top + y).expect("точка");
        format!("{r:02x}{g:02x}{b:02x}")
    };
    let mut rows = Vec::new();
    for y in 0..height {
        let mut runs = Vec::new();
        let mut x = 0;
        while x < CELL.0 {
            let (from, c) = (x, color(x, y));
            while x < CELL.0 && color(x, y) == c {
                x += 1;
            }
            if c != "ffffff" {
                runs.push(format!("{from}-{}:{c}", x - 1));
            }
        }
        if !runs.is_empty() {
            rows.push(format!("y{y} {}", runs.join(" ")));
        }
    }
    if rows.is_empty() { EMPTY.into() } else { rows.join(" ; ") }
}

/// Ячейка эталона: имя, запись Chrome и наша, если она расходится (строка `! …`).
struct Cell<'a> {
    name: &'a str,
    chrome: &'a str,
    ours: Option<&'a str>,
}

fn cells(text: &str) -> Vec<Cell<'_>> {
    let mut out: Vec<Cell<'_>> = Vec::new();
    for l in text.lines() {
        if let Some(ours) = l.strip_prefix("! ") {
            out.last_mut().expect("ячейка перед `!`").ours = Some(ours);
        } else if let Some((name, chrome)) = l.split_once(" | ") {
            out.push(Cell { name, chrome, ours: None });
        }
    }
    out
}

/// Наши записи ячеек страницы `html`.
fn records(html: &str, count: usize) -> Vec<String> {
    let img = shot(html, COLUMNS * CELL.0, (count as u32).div_ceil(COLUMNS) * CELL.1);
    (0..count as u32).map(|i| painted(&img, i)).collect()
}

/// Каждая ячейка — точно запись Chrome, а названная в `known` — точно наша запись эталона.
pub(crate) fn compare(html: &str, chrome: &str, known: &[&str]) -> Vec<String> {
    let cells = cells(chrome);
    let got = records(html, cells.len());
    let bad: Vec<String> = cells
        .iter()
        .zip(&got)
        .filter(|(c, got)| {
            c.ours.is_some() != known.contains(&c.name)
                || c.ours == Some(c.chrome)
                || *got != c.ours.unwrap_or(c.chrome)
        })
        .map(|(c, got)| {
            let ours = c.ours.map_or(String::new(), |o| format!("\n  было   {o}"));
            format!("{}\n  у нас  {got}{ours}\n  Chrome {}", c.name, c.chrome)
        })
        .collect();
    assert!(bad.is_empty(), "расходятся {} из {}:\n{}", bad.len(), cells.len(), bad.join("\n"));
    got
}

#[test]
fn lines_match_chrome() {
    compare(HTML, CHROME, &[&KNOWN[..], &KNOWN_WITHOUT_LINES, &KNOWN_TEXT_GEOMETRY].concat());
}

/// Строка страницы [`FAR_HTML`]: её запись в Chrome (`=` — как без линии), наша запись и наибольшее отличие
/// канала от нашей же строки без линии.
struct FarRow {
    name: &'static str,
    chrome: &'static str,
    got: String,
    most: u8,
}

/// Строки страницы дальних линий с отступами `above` вместо `-1e9px` и `below` вместо `1e9px`.
fn far_rows(above: &str, below: &str) -> Vec<FarRow> {
    let rows = cells(FAR_CHROME);
    let page = |html: &str| shot(html, CELL.0, rows.len() as u32 * FAR_ROW);
    let bare = page(&FAR_HTML.replace("text-decoration:underline", "text-decoration:none"));
    let lined = page(&FAR_HTML.replace("-1e9px", above).replace("1e9px", below));
    let row = (CELL.0 * FAR_ROW * 4) as usize;
    assert_eq!((lined.rgba.len(), bare.rgba.len()), (rows.len() * row, rows.len() * row));
    rows.iter()
        .enumerate()
        .map(|(i, c)| {
            let [a, b] = [&lined, &bare].map(|img| &img.rgba[i * row..(i + 1) * row]);
            let most = a.iter().zip(b).map(|(a, b)| a.abs_diff(*b)).max().unwrap_or(0);
            FarRow { name: c.name, chrome: c.chrome, got: area(&lined, (0, i as u32 * FAR_ROW), FAR_ROW), most }
        })
        .collect()
}

/// Линия, унесённая огромным отступом за край `LayoutUnit`, не рисуется и ничего вокруг не меняет:
/// ни в потоке, ни с тенью, ни в группе, ни на плоскости 3D-сцены, — везде, где так в Chrome. Остальные строки
/// (запись вместо `=`) — ровно [`TILE_ROUNDING`], их сверяет [`far_lines_debt`].
#[test]
fn far_lines_paint_nothing() {
    let rows = far_rows("-1e9px", "1e9px");
    let bad: Vec<String> = rows
        .iter()
        .filter(|r| !TILE_ROUNDING.contains(&r.name))
        .filter(|r| r.chrome != "=" || r.most != 0 || r.got == EMPTY)
        .map(|r| format!("{}: от строки без линии до {}\n  у нас  {}\n  Chrome {}", r.name, r.most, r.got, r.chrome))
        .collect();
    assert!(bad.is_empty(), "расходятся {} из {}:\n{}", bad.len(), rows.len(), bad.join("\n"));
}

/// Долг [`TILE_ROUNDING`]: текст у нас на своём месте, как без линии, с точностью до единицы цвета. Строка,
/// совпавшая с Chrome, — уже не долг.
#[test]
fn far_lines_debt() {
    let rows = far_rows("-1e9px", "1e9px");
    let mut bad = Vec::new();
    for name in TILE_ROUNDING {
        let r = rows.iter().find(|r| r.name == name).expect("строка долга");
        // Края глифов у нас другие ([`GLYPH_EDGES`]): с записью Chrome сравниваются строки точек.
        if r.chrome == "=" && r.most == 0 || lines_of(&r.got) == lines_of(r.chrome) {
            bad.push(format!("{name}: совпало с Chrome, уберите из TILE_ROUNDING"));
        } else if r.most > 1 || r.got == EMPTY {
            bad.push(format!("{name}: от строки без линии до {}, нужно не больше 1\n  у нас  {}", r.most, r.got));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// Процент и `calc` с процентом Blink не зажимает, как длину (`ConvertToLength`, css_primitive_value.cc:556): линия
/// на ∓2e9px. Её область — в пределах `LayoutUnit` (`LogicalRect::EnclosingRect`), пустая и слой не расширяет.
/// Кроме `under` вверх: там отступ сам проходит через `LayoutUnit` (`ComputeUnderlineOffsetForUnder`), и слой
/// начинается на 2²⁵px выше, как в [`TILE_ROUNDING`]. Ожидание — по коду Blink, в Chrome не снималось.
#[test]
fn far_percent_lines_paint_nothing() {
    for (above, below) in [("-1e10%", "1e10%"), ("calc(-1e10% + 1px)", "calc(1e10% + 1px)")] {
        let bad: Vec<String> = far_rows(above, below)
            .iter()
            .filter(|r| r.most > u8::from(r.name == "plane-under-above") || r.got == EMPTY)
            .map(|r| format!("{}: от строки без линии до {}\n  у нас  {}", r.name, r.most, r.got))
            .collect();
        assert!(bad.is_empty(), "{above}: расходятся {}:\n{}", bad.len(), bad.join("\n"));
    }
}

/// Номера закрашенных строк точек записи.
fn lines_of(record: &str) -> Vec<&str> {
    record.split(" ; ").filter_map(|r| r.split(' ').next()).collect()
}

/// Поверхность плоскости вмещает линии и их тени.
#[test]
fn lines_on_a_plane_match_chrome() {
    compare(PLANE_HTML, PLANE_CHROME, &GLYPH_EDGES);
}

/// Линия предка до верхнего слоя не доходит (бокс вынесен из потока, style_adjuster.cc:387), а своя
/// выходит за бокс и предком не обрезана.
#[test]
fn lines_in_the_top_layer_match_chrome() {
    compare(TOP_HTML, TOP_CHROME, &[]);
}

/// Новый цвет линий верхнего слоя на готовой странице — как у страницы, загруженной с ним.
#[test]
fn recolored_lines_in_the_top_layer() {
    let (width, height) = (COLUMNS * CELL.0, 300);
    let mut p = load(TOP_HTML);
    let before = shot_page(&mut p, width, height);
    p.evaluate("document.querySelectorAll('[style*=\"#000\"], [style*=\"rgb(0, 0, 0)\"]').forEach(e => e.style.textDecorationColor = '#00f')")
        .expect("смена цвета");
    let after = shot_page(&mut p, width, height);
    drop(p);
    assert!(before.rgba != after.rgba);
    assert!(after.rgba == shot(&TOP_HTML.replace("#000", "#00f"), width, height).rgba);
}

/// Кадр зрителя (`--show`) в тех же пикселях, что снимок.
fn viewed(p: &mut Page) -> ScreenshotImage {
    let shots = untra_dom::FrameShots::default();
    let frame = p.capture_frame_for_testing(4000, 4000, untra_dom::CaptureLayout::Ready, &shots).expect("съём").expect("раскладка готова");
    assert!(!frame.partial, "кадры нарисованы не все");
    let f = frame.image.raster().expect("растр");
    let rgba = f.bgra.chunks(4).flat_map(|c| [c[2], c[1], c[0], c[3]]).collect();
    ScreenshotImage { width: f.width, height: f.height, rgba }
}

/// `currentColor`, системный цвет и `light-dark()` линии — по схеме документа кадра, а под его прозрачным
/// холстом непрозрачный цвет схемы, только если она не та, что у родителя. Затем схема каждого кадра
/// меняется на готовой странице: ячейка становится записью Chrome для другой схемы.
fn frame_schemes(shot: fn(&mut Page) -> ScreenshotImage) {
    let cells = cells(SCHEME_CHROME);
    let check = |step: &str, img: &ScreenshotImage, want: &dyn Fn(&str) -> String| {
        let bad: Vec<String> = (0..)
            .zip(&cells)
            .filter_map(|(i, c)| {
                let name = want(c.name);
                let chrome = cells.iter().find(|c| c.name == name).expect("ячейка другой схемы").chrome;
                let got = painted(img, i);
                (got != chrome).then(|| format!("{}\n  у нас  {got}\n  Chrome {chrome}", c.name))
            })
            .collect();
        assert!(bad.is_empty(), "{step}: расходятся {} из {}:\n{}", bad.len(), cells.len(), bad.join("\n"));
    };
    let mut p = load(SCHEME_HTML);
    // Размер окна — тот же, что у снимка; раскладка после него готова.
    shot_page(&mut p, COLUMNS * CELL.0, (cells.len() as u32).div_ceil(COLUMNS) * CELL.1);
    check("загрузка", &shot(&mut p), &str::to_owned);
    p.evaluate(
        "for(const c of document.querySelectorAll('.c')){let d=c.querySelector('iframe').contentDocument;\
         d=d.querySelector('iframe')?.contentDocument??d;const s=d.documentElement.style;\
         s.colorScheme=d.defaultView.getComputedStyle(d.documentElement).colorScheme=='dark'?'light':'dark'}",
    )
    .expect("смена схемы");
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
    check("смена схемы", &shot(&mut p), &|name| {
        let flip = |s: &str| if s == "dark" { "light" } else { "dark" };
        match name.split_once("-over-") {
            Some((owner, own)) => format!("{owner}-over-{}", flip(own)),
            None => name.split_once('-').map(|(own, line)| format!("{}-{line}", flip(own))).expect("имя ячейки"),
        }
    });
}

#[test]
fn lines_and_ground_follow_frame_scheme() {
    frame_schemes(|p| p.capture_screenshot_pixels(ScreenshotParams::default()).expect("снимок"));
}

#[test]
fn viewer_lines_and_ground_follow_frame_scheme() {
    frame_schemes(viewed);
}

/// Линия и её тень среди глифов другого растра: точка, которую линия в Chrome меняет (против ячейки
/// `*-no-line`), у нас точно того же цвета, а прочие линия не трогает и у нас.
#[test]
fn lines_among_glyph_shadows() {
    let cells = cells(PLANE_CHROME);
    let got = records(PLANE_HTML, cells.len());
    let at = |name: &str| cells.iter().position(|c| c.name == name).expect("ячейка");
    for name in ["shadow", "shadow-up"] {
        let (line, bare) = (at(name), at(&format!("{name}-no-line")));
        let (chrome, chrome_bare) = (points(cells[line].chrome), points(cells[bare].chrome));
        let (ours, ours_bare) = (points(&got[line]), points(&got[bare]));
        let (mut changed, mut bad) = (0, Vec::new());
        for p in (0..CELL.1).flat_map(|y| (0..CELL.0).map(move |x| (x, y))) {
            let want = if chrome.get(&p) == chrome_bare.get(&p) {
                ours_bare.get(&p)
            } else {
                changed += 1;
                chrome.get(&p)
            };
            if ours.get(&p) != want {
                bad.push(format!("{p:?}: {:?}, нужно {want:?}", ours.get(&p)));
            }
        }
        assert!(changed > 0, "{name}: в Chrome линии не видно");
        assert!(bad.is_empty(), "{name}: {} точек\n{}", bad.len(), bad.join("\n"));
    }
}

/// Закрашенные точки записи и их цвет.
fn points(record: &str) -> HashMap<(u32, u32), &str> {
    let number = |s: &str| s.parse::<u32>().expect("число");
    let mut out = HashMap::new();
    for row in record.split(" ; ") {
        let (y, runs) = row.split_once(' ').expect("строка точек");
        for run in runs.split(' ') {
            let (xs, color) = run.split_once(':').expect("цвет");
            let (from, to) = xs.split_once('-').expect("отрезок");
            out.extend((number(from)..=number(to)).map(|x| ((x, number(&y[1..])), color)));
        }
    }
    out
}

/// Без линий: те же ячейки расходятся сами, а у `horizontal` другие только края глифов.
#[test]
fn control_without_lines() {
    let got = compare(
        CONTROL_HTML,
        CONTROL_CHROME,
        &[&KNOWN_WITHOUT_LINES[..], &["horizontal"]].concat(),
    );
    let first = &cells(CONTROL_CHROME)[0];
    assert_eq!((first.name, outline(&got[0])), ("horizontal", outline(first.chrome)));
}

/// Без линий: места букв расходятся сами, а у `horizontal` совпадают.
#[test]
fn control_text_geometry() {
    let mut p = load(TEXT_HTML);
    let got = p.evaluate(TEXT_SNAP).expect("места букв");
    let mut lines = got.lines();
    for l in TEXT_CHROME.lines() {
        let (name, chrome) = l.split_once(' ').expect("имя");
        let ours = TEXT_OURS.iter().find(|(n, _)| *n == name).map(|(_, at)| *at);
        assert_eq!(ours.is_some(), KNOWN_TEXT_GEOMETRY.contains(&name), "{name}");
        assert_ne!(ours, Some(chrome), "{name}");
        assert_eq!(lines.next(), Some(&*format!("{name} {}", ours.unwrap_or(chrome))), "Chrome {chrome}");
    }
    assert_eq!(lines.next(), None);
}

/// Номера закрашенных строк точек и начало закрашенного в каждой.
fn outline(cell: &str) -> String {
    cell.split(" ; ").map(|r| r.split('-').next().unwrap()).collect::<Vec<_>>().join(" ; ")
}
