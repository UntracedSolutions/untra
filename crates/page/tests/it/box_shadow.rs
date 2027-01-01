#![forbid(unsafe_code)]
//! `box-shadow` и `text-shadow` на странице: `box_shadow.tsv` — снимки Linux Chrome 157.0.8103.78
//! (`--headless --disable-gpu --screenshot`, масштаб 1 и 2). Страница — одной плиткой
//! (`--default-tile-width=4096 --default-tile-height=4096`, то же для `--max-untiled-layer-*`): по
//! умолчанию программный растр режет её по 256 px, и у границ плиток размытие и кромки под матрицей
//! другие. Текст без LCD (`--disable-lcd-text`): наш растр — серый (gfx/SPEC.md). Строка — сцена 150×120: страница, имя, место,
//! разметка и для каждого масштаба три линии точек `rrggbb*повторы`: строка `y = 60`, столбец
//! `x = 75`, диагональ `y = x - 10` через угол бокса.

use std::sync::{Arc, Mutex};
use std::time::Duration;
use untra_profile::Profile;
use untra_profile::types::Hinting;
use untra_page::{DeviceMetrics, LoadOptions, Page, Reply, Request, ResourceLoader, Response, RunLimits, ScreenshotImage, ScreenshotParams, Tainting, Url};

const LINUX: &str = include_str!("../../../profile/examples/linux-x64-cft157-ref.json");
const HEAD: &str = "<!doctype html><meta charset=utf8><style>*{box-sizing:border-box}html,body{margin:0;background:#fff}\
    body{height:600px;overflow:hidden;position:relative}.g{position:absolute;width:150px;height:120px;overflow:hidden}\
    .c{position:absolute;left:40px;top:30px;width:70px;height:60px;background:#48c}</style><body>";
const AHEM: &str = "<style>@font-face{font-family:Ahem;src:url(/Ahem.ttf)}</style>";
const SCROLL: &str = "<script>for(const c of document.querySelectorAll('.c'))c.scrollTop=30</script>";

/// Размытие Skia считает целыми: по каналу допускается 1.
const TOLERANCE: u8 = 1;

struct Scene {
    name: &'static str,
    at: (u32, u32),
    html: &'static str,
    /// Точки линий при масштабе 1 и 2.
    lines: [Vec<[u8; 3]>; 2],
}

fn pixels(runs: &str) -> impl Iterator<Item = [u8; 3]> + '_ {
    runs.split(' ').flat_map(|r| {
        let (hex, n) = r.split_once('*').map_or((r, 1), |(h, n)| (h, n.parse().expect("повторы")));
        let v = u32::from_str_radix(hex, 16).expect("цвет");
        std::iter::repeat_n([(v >> 16) as u8, (v >> 8) as u8, v as u8], n)
    })
}

fn scenes(page: &str) -> Vec<Scene> {
    include_str!("box_shadow.tsv")
        .lines()
        .map(|l| l.split('\t').collect::<Vec<_>>())
        .filter(|c| c[0] == page)
        .map(|c| Scene {
            name: c[1],
            at: (c[2].parse().expect("x"), c[3].parse().expect("y")),
            html: c[4],
            lines: [5, 8].map(|i| c[i..i + 3].iter().flat_map(|l| pixels(l)).collect()),
        })
        .collect()
}

/// Точки линий сцены в том же порядке, что в данных.
fn points(scale: u32) -> impl Iterator<Item = (u32, u32)> {
    let row = (0..150 * scale).map(move |x| (x, 60 * scale));
    let column = (0..120 * scale).map(move |y| (75 * scale, y));
    row.chain(column).chain((10 * scale..130 * scale).map(move |i| (i, i - 10 * scale)))
}

/// Отдаёт шрифт; значка вкладки нет. Прочие адреса запоминает: панику загрузчика движок ловит, и тест
/// от неё не падает.
#[derive(Default)]
pub(super) struct Font(Mutex<Vec<String>>);

impl ResourceLoader for Font {
    fn start(&self, request: Request, reply: Reply) {
        let (status, kind, body) = match request.url.path() {
            "/Ahem.ttf" => (200, "font/ttf", include_bytes!("../data/Ahem.ttf").to_vec()),
            path => {
                if path != "/favicon.ico" {
                    self.0.lock().expect("журнал").push(request.url.to_string());
                }
                (404, "text/plain", Vec::new())
            }
        };
        reply.send(Ok(Response {
            nav: None,
            status,
            headers: vec![("content-type".into(), kind.into())],
            body,
            url: request.url,
            redirects: vec![],
            status_text: String::new(),
            tainting: Tainting::Basic,
        }));
    }
}

/// Профиль экрана плотности `scale`, как у эталона (`--force-device-scale-factor`): при ней больше 1
/// Chrome Linux ставит глифы по долям пикселя и без хинтинга (`gfx::GetFontRenderParams`,
/// font_render_params_linux.cc:267-272).
fn profile(scale: u32) -> Profile {
    let mut p = untra_profile::load(LINUX).expect("пример профиля");
    if scale > 1 {
        p.screen.device_pixel_ratio = f64::from(scale);
        p.fonts.subpixel_positioning = true;
        p.fonts.hinting = Hinting::None;
    }
    p
}

fn load(html: &str, profile: Profile) -> Page {
    let font = Arc::new(Font::default());
    let opts = LoadOptions {
        virtual_time: true,
        url: Some(Url::parse("https://a.test/").expect("адрес")),
        loader: Some(font.clone()),
        profile: Some(Arc::new(profile)),
        ..LoadOptions::DEFAULT
    };
    crate::testfonts::setup();
    let mut p = Page::load_with(html.as_bytes(), opts).expect("загрузка");
    p.run_until_idle(RunLimits { max_tasks: 10_000, max_time: Duration::from_secs(10) });
    assert!(font.0.lock().expect("журнал").is_empty(), "неожиданные запросы: {:?}", font.0);
    p
}

fn shot(p: &mut Page, scale: u32) -> ScreenshotImage {
    let m = DeviceMetrics { width: 1200, height: 600, device_scale_factor: f64::from(scale), ..DeviceMetrics::default() };
    p.set_device_metrics_override(m).expect("метрики");
    let img = p.capture_screenshot_pixels(ScreenshotParams::default()).expect("снимок");
    assert_eq!((img.width, img.height), (1200 * scale, 600 * scale));
    img
}

/// Предел известного расхождения: число точек и отличие по каналу.
type Limit = Option<(usize, u8)>;

/// Сцены страницы `page` против Chrome. `known` — причина вне теней и её сцены: расходиться должны
/// ровно они и не сильнее замера 26.12.2026. Сцена — `имя:точек/отличие:точек/отличие`, пределы при
/// масштабе 1 и 2; `-` — расхождения нет.
fn check(page: &str, known: &[(&str, &str)]) {
    let scenes = scenes(page);
    let body: String = scenes
        .iter()
        .map(|s| format!("<div class=g style=\"left:{}px;top:{}px\">{}</div>\n", s.at.0, s.at.1, s.html))
        .collect();
    let extra = match page {
        "edge" => SCROLL,
        "ahem" => AHEM,
        _ => "",
    };
    let limits: Vec<(&str, [Limit; 2])> = known
        .iter()
        .flat_map(|(_, scenes)| scenes.split(' '))
        .map(|s| {
            let mut parts = s.split(':');
            let name = parts.next().expect("имя");
            let limits = [(); 2].map(|()| {
                let (n, off) = parts.next().expect("пределы").split_once('/')?;
                Some((n.parse().expect("точек"), off.parse().expect("отличие")))
            });
            (name, limits)
        })
        .collect();
    for (n, _) in &limits {
        assert!(scenes.iter().any(|s| s.name == *n), "{page}: нет сцены {n}");
    }
    let mut bad = Vec::new();
    for scale in [1u32, 2] {
        let img = shot(&mut load(&format!("{HEAD}{body}{extra}"), profile(scale)), scale);
        for s in &scenes {
            let want = &s.lines[scale as usize - 1];
            assert_eq!(want.len(), points(scale).count(), "{}: точки", s.name);
            let diff: Vec<_> = points(scale)
                .zip(want)
                .filter_map(|((x, y), want)| {
                    let [r, g, b, _] = img.pixel(s.at.0 * scale + x, s.at.1 * scale + y).expect("точка");
                    let off = [r, g, b].iter().zip(want).map(|(a, b)| a.abs_diff(*b)).max()?;
                    (off > TOLERANCE).then_some((off, x, y, [r, g, b], *want))
                })
                .collect();
            let limit = limits.iter().find(|(n, _)| *n == s.name).and_then(|(_, l)| l[scale as usize - 1]);
            let worst = diff.iter().map(|d| d.0).max();
            let known = match (limit, worst) {
                (None, None) => true,
                (Some((n, off)), Some(worst)) => diff.len() <= n && worst <= off,
                _ => false,
            };
            if !known {
                bad.push(format!("{} x{scale}: точек {}, худшая (отличие, x, y, у нас, Chrome) {:?}", s.name, diff.len(), diff.iter().max()));
            }
        }
    }
    assert!(bad.is_empty(), "{page}: {} неожиданных:\n{}", bad.len(), bad.join("\n"));
}

/// `border-radius` раскладка ещё не передаёт в кадр: скругления теней сверены по контурам в
/// `gfx/tests/it/shadow.rs`.
const ROUND: &str = "скругления нет";
/// Маски глифов отличаются от Chrome и без теней. Сами тени текста — в `text_shadow_is_a_copy` и, против
/// Chrome, на странице `ahem`.
const GLYPHS: &str = "растр текста";

#[test]
fn outer() {
    check(
        "outset",
        &[
            (ROUND, "r-spread:16/255:29/255 r-blur:57/182:60/182 r-small:4/255:8/255 r-circle:82/238:177/243 r-neg:5/187:11/204 r-nobg:39/163:129/184 r-mixed:18/255:33/255"),
        ],
    );
}

#[test]
fn inset() {
    check(
        "inset",
        &[
            (ROUND, "r:9/255:17/255 r-border:16/255:31/255"),
        ],
    );
}

#[test]
fn boxes() {
    check(
        "inline",
        &[
            (GLYPHS, "wrap:6/32:6/49 wrap-blur:6/32:6/49 wrap-inset:3/72:5/64"),
            ("box-decoration-break", "clone:21/255:36/255"),
            ("подпись таблицы входит в её бокс", "table:152/255:304/255"),
            ("рамки ячеек не сливаются", "collapse:15/192:30/192"),
            ("фон строки закрашивает зазор ячеек", "row-inset:6/255:12/255"),
            ("рамка fieldset не сдвинута к legend", "fieldset:29/255:58/255"),
            ("рамки полей формы", "input:8/85:16/85 button:8/239:16/239"),
            ("кромка картинки SVG", "img:3/163:6/204"),
        ],
    );
}

#[test]
fn edges() {
    check(
        "edge",
        &[
            (ROUND, "ring-radius:66/255:132/255 neg-r:1/187:3/187 ellipse:23/255:43/255 over-r:4/128:8/128"),
            ("background-clip", "ring:60/204:120/204 ring-alpha:60/189:120/189 ring-inline:46/187:86/187"),
        ],
    );
}

#[test]
fn text() {
    check(
        "text",
        &[
            (GLYPHS, "offset:33/67:37/77 blur:33/67:35/74 order:35/56:42/74 current:24/55:29/67 transparent:49/6:51/3 neighbour:29/67:34/74 neighbour2:31/67:41/74 clip:14/41:12/60 alpha:43/40:53/84 frac:31/67:40/74 underline:31/67:40/84 under-blur:37/67:53/74"),
            ("-webkit-text-fill-color", "fill:74/255:124/255 fillred:101/255:183/255"),
        ],
    );
}

/// Под неравным масштабом размытие в пикселях одинаково по осям (`SkMatrix::mapRadius`), а Chrome
/// обрезает его по visual overflow бокса — 3 sigma до матрицы. У нас хвост размытия цел: отличие до 6.
const STRETCH: &str = "хвост размытия под неравным масштабом";

/// Под матрицей, `opacity` и клипом.
#[test]
fn under() {
    check(
        "under",
        &[
            (ROUND, "rotate-r:14/243:15/255 rotate-r-blur:59/83:82/187 rotate-inset-r:12/96:15/255 clip-r:10/109:20/115 clip-inset:13/255:24/255 modal-r:5/77:11/77 modal-rotate:6/33:5/75"),
            (STRETCH, "stretch:12/5:24/6"),
        ],
    );
}

/// `LayoutImage::BackgroundShouldAlwaysBeClipped` (`kBackgroundBleedClipOnly`): сглаженная кромка фона
/// умножается на себя, и без тени тоже. Вырез под тенью замещаемого сверяет `canvas-turned`.
const CLIPPED: &str = "фон img не отсечён рамкой";

/// Фрагменты строчного бокса: у стороны без края тень продолжается, но за фрагмент не выходит; под
/// непрозрачным фоном строчного бокса кромка тени не прячется. Тень без длин не рисуется и там, где под
/// матрицей её выдала бы сглаженная кромка.
#[test]
fn fragments() {
    check("fragment", &[(CLIPPED, "img-turned:8/55:7/64 img-clear-turned:7/22:7/32")]);
}

/// Системные слова в тенях и остановках градиента — по схеме элемента.
#[test]
fn scheme() {
    check("scheme", &[]);
}

/// Тени вместе с `filter`, `opacity`, маской и `mix-blend-mode`: своими и предка.
#[test]
fn effects() {
    check("effect", &[]);
}

/// Тени текста, в том числе размытые, под теми же эффектами. Глифы Ahem — прямоугольники по целым
/// точкам, растр текста сверке не мешает.
#[test]
fn text_effects() {
    check("ahem", &[]);
}

#[test]
fn glyphs() {
    check(
        "glyphs",
        &[
            (GLYPHS, "rotate:49/45:49/51 rotate-blur:32/45:28/51 scale:20/44:22/39 opacity:32/21:31/23 spacing:25/41:24/45 clip:20/41:17/43"),
        ],
    );
}

/// Бесконечные и огромные длины.
#[test]
fn limits() {
    check(
        "limits",
        &[
            (ROUND, "spread-r:5/187:11/187 blur-r:5/187:11/187 all:5/187:11/187 in-blur-r:5/187:11/187 in-offset-blur:5/187:11/187 big-blur-r:205/187:62/187 in-big-blur-r:5/202:11/208 mid-blur-r:204/187:411/187 rotate-blur:6/79:7/184 rotate-spread:6/79:7/184 rotate-in-blur:6/79:7/184"),
            (GLYPHS, "text-blur:21/41:18/43 text-offset:21/41:18/43 text-big:21/41:18/43"),
        ],
    );
}

/// Тень текста без размытия — тот же текст цветом тени со сдвигом: слои снизу вверх, у каждого отрезка
/// тень сразу под ним самим и поверх предыдущих. Бесконечные размытие и сдвиг не рисуют ничего. Та же
/// пара разметок одинакова и в Chrome.
#[test]
fn text_shadow_is_a_copy() {
    let pairs = [
        (
            "offset",
            "<div style='position:absolute;left:20px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:#000;text-shadow:3px 4px red;'>Abg</div>",
            "<div style='position:absolute;left:23px;top:34px;font:bold 34px/40px monospace;white-space:pre;color:red;'>Abg</div><div style='position:absolute;left:20px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:#000;'>Abg</div>",
        ),
        (
            "order",
            "<div style='position:absolute;left:20px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:#000;text-shadow:3px 3px red,6px 6px lime,9px 9px blue;'>Abg</div>",
            "<div style='position:absolute;left:29px;top:39px;font:bold 34px/40px monospace;white-space:pre;color:blue;'>Abg</div><div style='position:absolute;left:26px;top:36px;font:bold 34px/40px monospace;white-space:pre;color:lime;'>Abg</div><div style='position:absolute;left:23px;top:33px;font:bold 34px/40px monospace;white-space:pre;color:red;'>Abg</div><div style='position:absolute;left:20px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:#000;'>Abg</div>",
        ),
        (
            "current",
            "<div style='position:absolute;left:20px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:#080;text-shadow:4px 4px;'>Abg</div>",
            "<div style='position:absolute;left:24px;top:34px;font:bold 34px/40px monospace;white-space:pre;color:#080;'>Abg</div><div style='position:absolute;left:20px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:#080;'>Abg</div>",
        ),
        (
            "alpha",
            "<div style='position:absolute;left:20px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:rgba(0,0,0,.4);text-shadow:4px 4px rgba(255,0,0,.5);'>Abg</div>",
            "<div style='position:absolute;left:24px;top:34px;font:bold 34px/40px monospace;white-space:pre;color:rgba(255,0,0,.5);'>Abg</div><div style='position:absolute;left:20px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:rgba(0,0,0,.4);'>Abg</div>",
        ),
        (
            "transparent",
            "<div style='position:absolute;left:20px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:transparent;text-shadow:-5px -6px #06c;'>Abg</div>",
            "<div style='position:absolute;left:15px;top:24px;font:bold 34px/40px monospace;white-space:pre;color:#06c;'>Abg</div>",
        ),
        (
            "neighbour",
            "<div style='position:absolute;left:20px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:#000;text-shadow:12px 0 red;'>A<b style=text-shadow:none;color:blue>b</b>g</div>",
            "<div style='position:absolute;left:32px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:red;'>A</div><div style='position:absolute;left:20px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:#000;'>A</div><div style='position:absolute;left:20px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:rgba(0,0,0,0);'>A<b style=color:blue>b</b></div><div style='position:absolute;left:32px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:rgba(0,0,0,0);'>Ab<b style=color:red>g</b></div><div style='position:absolute;left:20px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:rgba(0,0,0,0);'>Ab<b style=color:#000>g</b></div>",
        ),
        (
            "neighbour2",
            "<div style='position:absolute;left:20px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:#000;text-shadow:-14px 0 red;'>A<b style=color:blue>b</b>g</div>",
            "<div style='position:absolute;left:6px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:red;'>A</div><div style='position:absolute;left:20px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:#000;'>A</div><div style='position:absolute;left:6px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:rgba(0,0,0,0);'>A<b style=color:red>b</b></div><div style='position:absolute;left:20px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:rgba(0,0,0,0);'>A<b style=color:blue>b</b></div><div style='position:absolute;left:6px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:rgba(0,0,0,0);'>Ab<b style=color:red>g</b></div><div style='position:absolute;left:20px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:rgba(0,0,0,0);'>Ab<b style=color:#000>g</b></div>",
        ),
        (
            "spacing",
            "<div style='position:absolute;left:20px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:#000;text-shadow:3px 3px red;letter-spacing:5px;'>Abg</div>",
            "<div style='position:absolute;left:23px;top:33px;font:bold 34px/40px monospace;white-space:pre;color:red;letter-spacing:5px;'>Abg</div><div style='position:absolute;left:20px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:#000;letter-spacing:5px;'>Abg</div>",
        ),
        (
            "clip",
            "<div style='position:absolute;left:0;top:0;width:150px;height:120px;width:50px;height:62px;overflow:hidden'><div style='position:absolute;left:20px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:#000;text-shadow:4px 4px red;'>Abg</div></div>",
            "<div style='position:absolute;left:0;top:0;width:150px;height:120px;width:50px;height:62px;overflow:hidden'><div style='position:absolute;left:24px;top:34px;font:bold 34px/40px monospace;white-space:pre;color:red;'>Abg</div><div style='position:absolute;left:20px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:#000;'>Abg</div></div>",
        ),
        (
            "opacity",
            "<div style='position:absolute;left:0;top:0;width:150px;height:120px;opacity:.5'><div style='position:absolute;left:20px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:#000;text-shadow:3px 3px red;'>Abg</div></div>",
            "<div style='position:absolute;left:0;top:0;width:150px;height:120px;opacity:.5'><div style='position:absolute;left:23px;top:33px;font:bold 34px/40px monospace;white-space:pre;color:red;'>Abg</div><div style='position:absolute;left:20px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:#000;'>Abg</div></div>",
        ),
        (
            "rotate",
            "<div style='position:absolute;left:0;top:0;width:150px;height:120px;transform:rotate(20deg)'><div style='position:absolute;left:20px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:#000;text-shadow:4px 5px red;'>Abg</div></div>",
            "<div style='position:absolute;left:0;top:0;width:150px;height:120px;transform:rotate(20deg)'><div style='position:absolute;left:24px;top:35px;font:bold 34px/40px monospace;white-space:pre;color:red;'>Abg</div><div style='position:absolute;left:20px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:#000;'>Abg</div></div>",
        ),
        (
            "scale",
            "<div style='position:absolute;left:0;top:0;width:150px;height:120px;transform:scale(1.3)'><div style='position:absolute;left:20px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:#000;text-shadow:2px 3px blue;'>Abg</div></div>",
            "<div style='position:absolute;left:0;top:0;width:150px;height:120px;transform:scale(1.3)'><div style='position:absolute;left:22px;top:33px;font:bold 34px/40px monospace;white-space:pre;color:blue;'>Abg</div><div style='position:absolute;left:20px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:#000;'>Abg</div></div>",
        ),
        (
            "infinite blur",
            "<div style='position:absolute;left:20px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:#000;text-shadow:0 0 calc(infinity*1px) red;'>Abg</div>",
            "<div style='position:absolute;left:20px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:#000;'>Abg</div>",
        ),
        (
            "infinite offset",
            "<div style='position:absolute;left:20px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:#000;text-shadow:calc(infinity*1px) 0 red;'>Abg</div>",
            "<div style='position:absolute;left:20px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:#000;'>Abg</div>",
        ),
        (
            "infinite rotate",
            "<div style='position:absolute;left:0;top:0;width:150px;height:120px;transform:rotate(20deg)'><div style='position:absolute;left:20px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:#000;text-shadow:0 0 calc(infinity*1px) red;'>Abg</div></div>",
            "<div style='position:absolute;left:0;top:0;width:150px;height:120px;transform:rotate(20deg)'><div style='position:absolute;left:20px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:#000;'>Abg</div></div>",
        ),
        (
            "filter",
            "<div style='position:absolute;left:0;top:0;width:150px;height:120px;filter:invert(1)'><div style='position:absolute;left:20px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:#000;text-shadow:3px 3px red;'>Abg</div></div>",
            "<div style='position:absolute;left:0;top:0;width:150px;height:120px;filter:invert(1)'><div style='position:absolute;left:23px;top:33px;font:bold 34px/40px monospace;white-space:pre;color:red;'>Abg</div><div style='position:absolute;left:20px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:#000;'>Abg</div></div>",
        ),
        (
            "filter blur",
            "<div style='position:absolute;left:0;top:0;width:150px;height:120px;filter:blur(2px)'><div style='position:absolute;left:20px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:#000;text-shadow:3px 3px red;'>Abg</div></div>",
            "<div style='position:absolute;left:0;top:0;width:150px;height:120px;filter:blur(2px)'><div style='position:absolute;left:23px;top:33px;font:bold 34px/40px monospace;white-space:pre;color:red;'>Abg</div><div style='position:absolute;left:20px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:#000;'>Abg</div></div>",
        ),
        (
            "filter drop",
            "<div style='position:absolute;left:0;top:0;width:150px;height:120px;filter:drop-shadow(6px 5px 0 #080)'><div style='position:absolute;left:20px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:#000;text-shadow:3px 3px red;'>Abg</div></div>",
            "<div style='position:absolute;left:0;top:0;width:150px;height:120px;filter:drop-shadow(6px 5px 0 #080)'><div style='position:absolute;left:23px;top:33px;font:bold 34px/40px monospace;white-space:pre;color:red;'>Abg</div><div style='position:absolute;left:20px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:#000;'>Abg</div></div>",
        ),
        (
            "mask",
            "<div style='position:absolute;left:0;top:0;width:150px;height:120px;mask-image:linear-gradient(90deg,#000 20%,transparent 80%)'><div style='position:absolute;left:20px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:#000;text-shadow:3px 3px red;'>Abg</div></div>",
            "<div style='position:absolute;left:0;top:0;width:150px;height:120px;mask-image:linear-gradient(90deg,#000 20%,transparent 80%)'><div style='position:absolute;left:23px;top:33px;font:bold 34px/40px monospace;white-space:pre;color:red;'>Abg</div><div style='position:absolute;left:20px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:#000;'>Abg</div></div>",
        ),
        (
            "blend",
            "<div style='position:absolute;left:0;top:0;width:150px;height:120px;background:#fc8;mix-blend-mode:multiply'><div style='position:absolute;left:20px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:#000;text-shadow:3px 3px red;'>Abg</div></div>",
            "<div style='position:absolute;left:0;top:0;width:150px;height:120px;background:#fc8;mix-blend-mode:multiply'><div style='position:absolute;left:23px;top:33px;font:bold 34px/40px monospace;white-space:pre;color:red;'>Abg</div><div style='position:absolute;left:20px;top:30px;font:bold 34px/40px monospace;white-space:pre;color:#000;'>Abg</div></div>",
        ),
    ];
    let cell = |i: usize, dy: usize, html: &str| format!("<div class=g style=\"left:{}px;top:{}px\">{html}</div>\n", i % 8 * 150, i / 8 * 240 + dy);
    // Страница высотой 600: 16 пар. Место `scale` не случайно: базовая линия под 1.3 приходится на
    // половину точки, и её округление зависит от строки пар (у Chrome тоже, но в другой строке).
    for pairs in pairs.chunks(16) {
        let body: String = pairs.iter().enumerate().map(|(i, (_, a, b))| cell(i, 0, a) + &cell(i, 120, b)).collect();
        let mut p = load(&format!("{HEAD}{body}"), profile(1));
        for scale in [1u32, 2] {
            let img = shot(&mut p, scale);
            for (i, (name, ..)) in pairs.iter().enumerate() {
                let (left, top) = ((i % 8 * 150) as u32 * scale, (i / 8 * 240) as u32 * scale);
                let at = |x: u32, y: u32| img.pixel(left + x, top + y).expect("точка");
                let cells = || (0..120 * scale).flat_map(|y| (0..150 * scale).map(move |x| (x, y)));
                assert!(cells().any(|(x, y)| at(x, y) != [255; 4]), "{name} x{scale}: сцена пуста");
                let off = cells().find(|&(x, y)| at(x, y) != at(x, y + 120 * scale));
                assert_eq!(off, None, "{name} x{scale}: тень не равна копии");
            }
        }
    }
}

/// Высота текста, высота строки `normal` и базовая линия. Blink округляет метрики шрифта в пикселях
/// раскладки (`AscentDescentWithHacks`, font_metrics.cc:95-135): кегль 68 — 63.12 и 16.04, перенос
/// единицы — 62 и 17. Переопределение плотности раскладку не масштабирует (dev_tools_emulator.cc:340).
#[test]
fn line_metrics_follow_screen_density() {
    let html = "<!doctype html><body style='margin:0;font:bold 34px monospace'><div id=d><span id=s>Ag</span>\
        <i id=b style='display:inline-block;width:1px;height:1px'></i></div>";
    let read = |p: &mut Page| {
        p.evaluate("[s.getBoundingClientRect().height, d.getBoundingClientRect().height, b.getBoundingClientRect().bottom].join()")
            .expect("сценарий")
    };
    {
        let mut p = load(html, profile(1));
        assert_eq!(read(&mut p), "40,40,32");
        shot(&mut p, 2);
        assert_eq!(read(&mut p), "40,40,32", "переопределение плотности");
    }
    assert_eq!(read(&mut load(html, profile(2))), "39.5,39.5,31");
}
